//! Local append storage and a rebuildable record search index.
mod batches;
pub use batches::{prepare_directory, BatchPosition, DurableStream};
mod sealing;
pub use sealing::{PublishedFile, SealPublisher};
mod search;
mod stream;
use anyhow::{ensure, Context, Result};
pub use search::{RecordQuery, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
};
use stream::Span;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub key: String,
    pub value: Value,
}
#[derive(Default)]
pub struct SearchFields {
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
}
pub type Project = fn(&str, &Value) -> SearchFields;
const INDEX_BATCH: usize = 1024;
struct StreamState {
    file: Uuid,
    path: PathBuf,
    end: u64,
    tail: BTreeMap<String, (Uuid, Span)>,
    base: u64,
    files: BTreeMap<u64, Uuid>,
    sealed_files: BTreeSet<Uuid>,
    sealed: bool,
    buffered: bool,
}
pub struct Ledger {
    _writer_lock: File,
    root: PathBuf,
    project: Project,
    publisher: Option<Box<dyn SealPublisher>>,
    seal_bytes: u64,
    streams: BTreeMap<Uuid, StreamState>,
    index: search::IndexStore,
    unindexed_rows: usize,
    unusable: bool,
}
impl Ledger {
    pub fn open(root: &Path, project: Project) -> Result<Self> {
        Self::open_inner(root, project, None, u64::MAX)
    }
    /// Seal complete batches at this physical size and finish interrupted publications on open.
    pub fn open_with_sealing(
        root: &Path,
        project: Project,
        seal_bytes: u64,
        publisher: Box<dyn SealPublisher>,
    ) -> Result<Self> {
        ensure!(seal_bytes > 0, "empty Ledger seal threshold");
        Self::open_inner(root, project, Some(publisher), seal_bytes)
    }
    fn open_inner(
        root: &Path,
        project: Project,
        publisher: Option<Box<dyn SealPublisher>>,
        seal_bytes: u64,
    ) -> Result<Self> {
        prepare_directory(root)?;
        let writer_lock = File::open(root)?;
        writer_lock.try_lock().context("lock Ledger directory")?;
        let index = search::IndexStore::open(&root.join("search-v1"))?;
        let mut ledger = Self {
            _writer_lock: writer_lock,
            root: root.to_owned(),
            project,
            publisher,
            seal_bytes,
            index,
            streams: BTreeMap::new(),
            unindexed_rows: 0,
            unusable: false,
        };
        for item in fs::read_dir(root)? {
            let path = item?.path();
            let Some(name) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_suffix(".itree.json"))
            else {
                continue;
            };
            let id: Uuid = name.parse()?;
            let pending = ledger.intent(id);
            let frozen = if pending.try_exists()? {
                Some(serde_json::from_slice(&fs::read(&pending)?)?)
            } else {
                None
            };
            ledger.recover_stream(id, &path, frozen)?;
            if let Some(position) = frozen {
                ledger.seal(id, position)?;
                if pending.try_exists()? {
                    ledger.clear_intent(id)?;
                }
            }
        }
        Ok(ledger)
    }
    pub fn needs_reopen(&self) -> bool {
        self.unusable
    }
    pub fn streams(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.streams.keys().copied()
    }
    pub fn end(&self, id: Uuid) -> u64 {
        self.streams.get(&id).map_or(0, |s| s.end)
    }
    fn register(&mut self, id: Uuid, entries: &[Entry], durable: bool) -> Result<(u64, Vec<Span>)> {
        if let Some(active) = self.streams.get_mut(&id) {
            ensure!(active.sealed, "Ledger file still active");
            let dir = batches::load_directory(id, &self.root.join(format!("{id}.itree.json")))?;
            let ((file, path), appended) =
                batches::register_next(&self.root, id, dir, entries, durable)?;
            active.base = active.end;
            active.files.insert(active.base, file);
            active.file = file;
            active.path = path;
            active.sealed = false;
            return Ok(appended);
        }
        let ((file, path), appended) = batches::register(&self.root, id, entries, durable)?;
        self.streams.insert(
            id,
            StreamState {
                file,
                path,
                end: 0,
                base: 0,
                files: BTreeMap::from([(0, file)]),
                sealed_files: BTreeSet::new(),
                sealed: false,
                tail: BTreeMap::new(),
                buffered: false,
            },
        );
        Ok(appended)
    }
    pub fn append(&mut self, id: Uuid, expected: u64, entries: &[Entry]) -> Result<u64> {
        self.append_with_policy(id, expected, entries, true)
    }
    /// Accept a complete batch into the OS cache. A snapshot synchronizes the source
    /// before publishing its checkpoint. Strict callers continue to use append.
    pub fn append_buffered(&mut self, id: Uuid, expected: u64, entries: &[Entry]) -> Result<u64> {
        self.append_with_policy(id, expected, entries, false)
    }
    fn append_with_policy(
        &mut self,
        id: Uuid,
        expected: u64,
        entries: &[Entry],
        durable: bool,
    ) -> Result<u64> {
        ensure!(!self.unusable, "reopen Ledger after I/O failure");
        let confirmed = self.end(id);
        if expected != confirmed {
            ensure!(expected < confirmed, "stale Ledger end");
            let active = &self.streams[&id];
            let (&base, file) = active
                .files
                .range(..=expected)
                .next_back()
                .context("missing Ledger interval")?;
            let path = self.root.join(format!("{file}.jsonl"));
            let limit = if *file == active.file {
                confirmed - base
            } else {
                fs::metadata(&path)?.len()
            };
            let end = base + stream::replay(&path, expected - base, entries, limit)?;
            if durable && active.buffered && *file == active.file {
                File::open(&active.path)?.sync_data()?;
            }
            return Ok(end);
        }
        ensure!(
            entries.iter().all(|e| !e.key.is_empty()),
            "reserved Ledger key"
        );
        if entries.is_empty() {
            return Ok(expected);
        }
        self.unusable = true;
        let (end, spans) = if let Some(active) = self.streams.get(&id).filter(|a| !a.sealed) {
            let mut file = fs::OpenOptions::new().write(true).open(&active.path)?;
            stream::append(&mut file, expected - active.base, entries, durable)?
        } else {
            self.register(id, entries, durable)?
        };
        let active = self.streams.get_mut(&id).context("missing stream")?;
        active.buffered = !durable;
        active.end = active
            .base
            .checked_add(end)
            .context("Ledger stream too large")?;
        for (entry, span) in entries.iter().zip(spans) {
            active.tail.insert(entry.key.clone(), (active.file, span));
        }
        self.unusable = false;
        self.unindexed_rows = self.unindexed_rows.saturating_add(entries.len());
        if self.unindexed_rows >= INDEX_BATCH {
            self.flush()?;
        }
        let logical_end = self.end(id);
        if end >= self.seal_bytes && self.publisher.is_some() {
            self.seal(
                id,
                BatchPosition {
                    file: self.streams[&id].file,
                    end,
                },
            )?;
        }
        Ok(logical_end)
    }
    pub fn get(&self, id: Uuid, key: &str) -> Result<Option<Value>> {
        ensure!(!key.is_empty(), "reserved Ledger key");
        let Some(active) = self.streams.get(&id) else {
            return Ok(None);
        };
        let span = match active.tail.get(key) {
            Some(s) => Some(*s),
            None => self.index.lookup(id, key)?,
        };
        span.map(|(file, span)| {
            let mut reader = if file == active.file {
                File::open(&active.path)?
            } else {
                ensure!(
                    active.sealed_files.contains(&file),
                    "Ledger file is not registered for stream"
                );
                File::open(self.root.join(format!("{file}.jsonl")))?
            };
            let row = stream::read_from(&mut reader, span)?;
            ensure!(row.key == key, "Ledger location mismatch");
            Ok(row.value)
        })
        .transpose()
    }
    pub fn keys(&self, id: Uuid, prefix: &str) -> Result<Vec<String>> {
        let mut keys = self.index.keys(id, prefix)?;
        if let Some(s) = self.streams.get(&id) {
            keys.extend(
                s.tail
                    .range(prefix.to_string()..)
                    .map(|(k, _)| k)
                    .take_while(|k| k.starts_with(prefix))
                    .cloned(),
            );
            keys.sort();
            keys.dedup();
        }
        Ok(keys)
    }
    fn flush(&mut self) -> Result<()> {
        ensure!(!self.unusable, "reopen Ledger after I/O failure");
        if self.unindexed_rows == 0 {
            return Ok(());
        }
        self.unusable = true;
        for (id, active) in &self.streams {
            if active.tail.is_empty() {
                continue;
            }
            let mut reader = File::open(&active.path)?;
            if active.buffered {
                reader.sync_data()?;
            }
            let mut reading = active.file;
            for (key, (file, span)) in &active.tail {
                if *file != reading {
                    reader = File::open(self.root.join(format!("{file}.jsonl")))?;
                    reading = *file;
                }
                let record = stream::read_from(&mut reader, *span)?;
                ensure!(record.key == *key, "Ledger location mismatch");
                let fields = (self.project)(key, &record.value);
                self.index.put(*id, key, (*file, *span), fields)?;
            }
            self.index.put(
                *id,
                "",
                (
                    active.file,
                    Span {
                        offset: active.end - active.base,
                        length: 0,
                    },
                ),
                SearchFields::default(),
            )?;
        }
        self.index.commit()?;
        for active in self.streams.values_mut() {
            active.tail.clear();
            active.buffered = false;
        }
        self.unindexed_rows = 0;
        self.unusable = false;
        Ok(())
    }
    pub fn snapshot(&mut self) -> Result<Snapshot> {
        self.flush()?;
        let mut snapshot = self.index.snapshot();
        snapshot.streams = self.streams().collect();
        Ok(snapshot)
    }
}


