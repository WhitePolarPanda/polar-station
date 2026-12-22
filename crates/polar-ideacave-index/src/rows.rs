//! Portable IDEA-CAVE UUID rows. The section layout is shared with existing libraries.
use polar_cas::{ContentRef, ObjectId};
use polar_cas_local::shared_index::binary::{Decoder, Encoder};
use polar_ideacave::NodeRef;
use std::collections::BTreeMap;
use uuid::Uuid;

pub const LIMIT: usize = 64 << 20;

#[derive(Debug, thiserror::Error)]
pub enum RowError {
    #[error("invalid UUID row")]
    Conflict,
    #[error("UUID row exceeds its size limit")]
    Limit,
    #[error("{0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Cas(#[from] polar_cas::Error),
}
type Error = RowError;
type Result<T> = std::result::Result<T, RowError>;
pub fn key(scope: Uuid, tag: u8, suffix: &[u8]) -> Vec<u8> {
    let mut key = b"ICVK1".to_vec();
    key.extend_from_slice(scope.as_bytes());
    key.push(tag);
    key.extend_from_slice(suffix);
    key
}
pub fn identity(id: &ObjectId) -> Vec<u8> {
    let mut bytes = id.digest_bytes().to_vec();
    bytes.push(u8::from(
        id.algorithm() == polar_cas::DigestAlgorithm::Blake3,
    ));
    bytes
}
pub fn encode_list(rows: &[(u64, ContentRef)]) -> Result<Vec<u8>> {
    let mut w = Encoder::new(b"ICLST001", LIMIT)?;
    w.u64(rows.len() as u64)?;
    for (height, reference) in rows {
        w.u64(*height)?;
        w.content(reference)?;
    }
    Ok(w.finish())
}
pub fn list_page(
    bytes: &[u8],
    offset: usize,
    limit: usize,
) -> Result<(usize, Vec<(u64, ContentRef)>)> {
    let bytes = if bytes.starts_with(b"ICUID001") || bytes.starts_with(b"ICUID002") {
        parts(bytes)?.0
    } else {
        bytes
    };
    let mut r = Decoder::new(bytes, b"ICLST001", LIMIT)?;
    let count = usize::try_from(r.u64()?).map_err(|_| Error::Limit)?;
    if count.checked_mul(49) != Some(r.remaining()) {
        return Err(Error::Conflict);
    }
    let start = offset.min(count);
    r.raw(start * 49)?;
    let mut rows = Vec::new();
    for _ in start..start.saturating_add(limit).min(count) {
        rows.push((r.u64()?, r.content()?));
    }
    Ok((count, rows))
}
pub fn encode_subject(
    history: &[(u64, ContentRef)],
    contents: &BTreeMap<Vec<u8>, ObjectId>,
) -> Result<Vec<u8>> {
    let history = encode_list(history)?;
    let mut w = Encoder::new(b"ICUID001", LIMIT)?;
    w.u64(history.len() as u64)?;
    w.raw(&history)?;
    w.u64(contents.len() as u64)?;
    for (key, id) in contents {
        if *key != identity(id) {
            return Err(Error::Conflict);
        }
        w.object(id)?;
    }
    Ok(w.finish())
}

/// Validate section lengths without decoding unrelated history or content rows.
pub fn parts(bytes: &[u8]) -> Result<(&[u8], usize, &[u8])> {
    let bytes = base(bytes)?;
    let mut r = Decoder::new(bytes, b"ICUID001", LIMIT)?;
    let len = usize::try_from(r.u64()?).map_err(|_| Error::Limit)?;
    let history = r.raw(len)?;
    let mut h = Decoder::new(history, b"ICLST001", LIMIT)?;
    let count = usize::try_from(h.u64()?).map_err(|_| Error::Limit)?;
    if count.checked_mul(49) != Some(h.remaining()) {
        return Err(Error::Conflict);
    }
    let count = usize::try_from(r.u64()?).map_err(|_| Error::Limit)?;
    if count.checked_mul(33) != Some(r.remaining()) {
        return Err(Error::Conflict);
    }
    let values = r.raw(r.remaining())?;
    Ok((history, count, values))
}

pub fn content_page(bytes: &[u8], offset: usize, limit: usize) -> Result<(usize, Vec<ObjectId>)> {
    if bytes.starts_with(b"ICLST001") {
        if list_page(bytes, 0, 0)?.0 == 0 {
            return Ok((0, vec![]));
        }
        return Err(Error::Invalid(
            "UUID content index requires write-side upgrade",
        ));
    }
    let (_, count, values) = parts(bytes)?;
    let start = offset.min(count);
    let end = start.saturating_add(limit).min(count);
    let mut r = Decoder::new(&values[start * 33..end * 33], b"", LIMIT)?;
    let ids = (start..end)
        .map(|_| r.object())
        .collect::<polar_cas::Result<Vec<_>>>()?;
    r.finish()?;
    Ok((count, ids))
}

pub fn contents(bytes: &[u8]) -> Result<BTreeMap<Vec<u8>, ObjectId>> {
    let (_, ids) = content_page(bytes, 0, usize::MAX)?;
    let mut out = BTreeMap::new();
    let mut previous = None;
    for id in ids {
        let k = identity(&id);
        if previous.as_ref().is_some_and(|p| p >= &k) {
            return Err(Error::Conflict);
        }
        previous = Some(k.clone());
        out.insert(k, id);
    }
    Ok(out)
}

fn base(bytes: &[u8]) -> Result<&[u8]> {
    if !bytes.starts_with(b"ICUID002") {
        return Ok(bytes);
    }
    let mut r = Decoder::new(bytes, b"ICUID002", LIMIT)?;
    let n = usize::try_from(r.u64()?).map_err(|_| Error::Limit)?;
    let base = r.raw(n)?;
    if !base.starts_with(b"ICUID001") {
        return Err(Error::Conflict);
    }
    Ok(base)
}
fn section(bytes: &[u8]) -> Result<Option<&[u8]>> {
    if !bytes.starts_with(b"ICUID002") {
        return Ok(None);
    }
    let base = base(bytes)?;
    Ok(Some(&bytes[16 + base.len()..]))
}
pub fn encode_definitions(base: &[u8], nodes: &BTreeMap<String, NodeRef>) -> Result<Vec<u8>> {
    let base = self::base(base)?;
    let mut values = Encoder::new(b"", LIMIT)?;
    let mut offsets = vec![0u64];
    for node in nodes.values() {
        values.content(&node.document)?;
        values.string(&node.node)?;
        offsets.push(offsets.last().copied().unwrap() + 45 + node.node.len() as u64);
    }
    let mut w = Encoder::new(b"ICUID002", LIMIT)?;
    w.u64(base.len() as u64)?;
    w.raw(base)?;
    w.u64(nodes.len() as u64)?;
    for offset in offsets {
        w.u64(offset)?;
    }
    w.raw(&values.finish())?;
    Ok(w.finish())
}
pub fn definition_page(
    bytes: &[u8],
    subject: Uuid,
    offset: usize,
    limit: usize,
) -> Result<(usize, Vec<NodeRef>)> {
    let Some(bytes) = section(bytes)? else {
        return Ok((0, vec![]));
    };
    let mut r = Decoder::new(bytes, b"", LIMIT)?;
    let count = usize::try_from(r.u64()?).map_err(|_| Error::Limit)?;
    let table_len = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(8))
        .ok_or(Error::Limit)?;
    let table = r.raw(table_len)?;
    let values = r.raw(r.remaining())?;
    let at = |n: usize| -> Result<usize> {
        usize::try_from(u64::from_le_bytes(
            table[n * 8..n * 8 + 8]
                .try_into()
                .map_err(|_| Error::Conflict)?,
        ))
        .map_err(|_| Error::Limit)
    };
    if at(0)? != 0 || at(count)? != values.len() {
        return Err(Error::Conflict);
    }
    let start = offset.min(count);
    let mut out = vec![];
    for i in start..start.saturating_add(limit).min(count) {
        let bytes = values.get(at(i)?..at(i + 1)?).ok_or(Error::Conflict)?;
        let mut row = Decoder::new(bytes, b"", LIMIT)?;
        out.push(NodeRef {
            document: row.content()?,
            node: row.string()?.into(),
            expected_uuid: Some(subject),
        });
        row.finish()?;
    }
    Ok((count, out))
}
