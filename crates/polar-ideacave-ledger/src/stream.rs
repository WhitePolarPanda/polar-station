//! Checksummed JSONL. Only a single-record frame or a verified multi-row footer commits a batch.
use crate::Entry;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Span {
    pub offset: u64,
    pub length: u64,
}

pub(crate) fn read_from(f: &mut File, span: Span) -> Result<Entry> {
    f.seek(SeekFrom::Start(span.offset))?;
    let mut bytes = vec![0; usize::try_from(span.length)?];
    f.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
fn frame(bytes: &mut Vec<u8>, tag: &str, body: &[u8]) -> Span {
    bytes.extend_from_slice(b"[\"");
    bytes.extend_from_slice(tag.as_bytes());
    bytes.extend_from_slice(b"\",");
    let offset = bytes.len() as u64;
    bytes.extend_from_slice(body);
    bytes.extend_from_slice(b"]\n");
    Span {
        offset,
        length: body.len() as u64,
    }
}
fn encode(expected: u64, entries: &[Entry]) -> Result<(Vec<u8>, Vec<Span>)> {
    let mut bytes = Vec::new();
    let mut spans = Vec::with_capacity(entries.len());
    let mut digest = Sha256::new();
    for entry in entries {
        let body = serde_json::to_vec(entry)?;
        let tag = if entries.len() == 1 {
            format!("{:x}", Sha256::digest(&body))
        } else {
            digest.update(&body);
            digest.update(b"\n");
            "row".into()
        };
        let mut span = frame(&mut bytes, &tag, &body);
        span.offset += expected;
        spans.push(span);
    }
    if entries.len() > 1 {
        let footer = (entries.len(), format!("{:x}", digest.finalize()));
        frame(&mut bytes, "commit", &serde_json::to_vec(&footer)?);
    }
    Ok((bytes, spans))
}
pub(crate) fn replay(path: &Path, expected: u64, entries: &[Entry], confirmed: u64) -> Result<u64> {
    ensure!(!entries.is_empty(), "stale Ledger end");
    let (bytes, _) = encode(expected, entries)?;
    let end = expected
        .checked_add(bytes.len() as u64)
        .context("invalid Ledger end")?;
    ensure!(end <= confirmed, "conflicting Ledger batch");
    let mut file = File::open(path)?;
    if expected != 0 {
        file.seek(SeekFrom::Start(expected - 1))?;
        let mut previous = [0];
        file.read_exact(&mut previous)?;
        ensure!(previous == *b"\n", "invalid Ledger batch boundary");
    }
    let mut buf = [0; 8192];
    for chunk in bytes.chunks(buf.len()) {
        file.read_exact(&mut buf[..chunk.len()])?;
        ensure!(chunk == &buf[..chunk.len()], "conflicting Ledger batch");
    }
    Ok(end)
}
pub(crate) fn append(
    file: &mut File,
    expected: u64,
    entries: &[Entry],
    durable: bool,
) -> Result<(u64, Vec<Span>)> {
    let (bytes, spans) = encode(expected, entries)?;
    ensure!(
        file.seek(SeekFrom::End(0))? == expected,
        "Ledger file length changed"
    );
    file.write_all(&bytes)?;
    if durable {
        file.sync_data()?;
    }
    Ok((expected + bytes.len() as u64, spans))
}

// The published Tantivy checkpoint covers a verified prefix. Recovery streams only the suffix.
pub(crate) fn recover<T>(
    path: &Path,
    start: u64,
    project: impl FnMut(Entry, Span) -> T,
    accepted: impl FnMut(u64, &mut Vec<T>) -> Result<()>,
) -> Result<u64> {
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    let length = file.metadata()?.len();
    ensure!(start <= length, "Ledger index is ahead of file");
    if start == length {
        return Ok(start);
    }
    // A previous process may have written a complete frame and died before sync.
    // The index checkpoint must never become durable before its source bytes.
    file.sync_data()?;
    let mut reader = BufReader::new(&file);
    reader.seek(SeekFrom::Start(start))?;
    let committed = scan(reader, start, project, accepted)?;
    if length != committed {
        file.set_len(committed)?;
        file.sync_data()?;
    }
    Ok(committed)
}

/// Scan verified frames without changing the underlying storage.
pub(crate) fn scan<T>(
    mut reader: impl BufRead,
    start: u64,
    mut project: impl FnMut(Entry, Span) -> T,
    mut accepted: impl FnMut(u64, &mut Vec<T>) -> Result<()>,
) -> Result<u64> {
    let mut cursor = start;
    let mut committed = start;
    let mut batch = Vec::new();
    let mut digest = Sha256::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 || !line.ends_with(b"\n") {
            break;
        }
        let frame = line
            .strip_prefix(b"[\"")
            .and_then(|s| s.strip_suffix(b"]\n"))
            .context("invalid Ledger frame")?;
        let split = frame
            .windows(2)
            .position(|w| w == b"\",")
            .context("invalid Ledger tag")?;
        let tag = std::str::from_utf8(&frame[..split])?;
        let body = &frame[split + 2..];
        let span = Span {
            offset: cursor + 4 + split as u64,
            length: body.len() as u64,
        };
        cursor += line.len() as u64;
        match tag {
            "row" => {
                digest.update(body);
                digest.update(b"\n");
                let entry: Entry = serde_json::from_slice(body)?;
                batch.push(project(entry, span));
            }
            "commit" => {
                let (count, hash): (usize, String) = serde_json::from_slice(body)?;
                ensure!(
                    count > 1
                        && count == batch.len()
                        && hash == format!("{:x}", digest.finalize_reset()),
                    "invalid Ledger batch"
                );
                accepted(cursor, &mut batch)?;
                batch.clear();
                committed = cursor;
            }
            hash if batch.is_empty() && hash == format!("{:x}", Sha256::digest(body)) => {
                let entry: Entry = serde_json::from_slice(body)?;
                batch.push(project(entry, span));
                accepted(cursor, &mut batch)?;
                batch.clear();
                committed = cursor;
            }
            _ => bail!("invalid Ledger checksum or missing commit"),
        }
    }
    Ok(committed)
}
