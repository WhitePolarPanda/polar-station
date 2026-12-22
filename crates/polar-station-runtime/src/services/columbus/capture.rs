//! A PSH-wide FIFO. Admission and fences share a short lock, never the archive lock.
use super::{with_archive, SessionDocument, SharedArchive};
use anyhow::{Context, Result};
use polar_ideacave_ledger::Snapshot;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};

pub(super) const MAX_ITEMS: usize = 1024;
const MAX_BYTES: usize = 4 << 20;
const BATCH: usize = 64;
const WAIT: Duration = Duration::from_millis(15);
// Sparse input is synchronized on demand. Sustained capture publishes in bulk.
const INDEX_ITEMS: usize = 256;

const MAX_READERS: usize = 32;
const MAX_GAPS: usize = 1024;
type SnapshotResult = Result<Arc<Snapshot>>;
type Reply = oneshot::Sender<SnapshotResult>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::services) enum Admission {
    Accepted,
    Full,
    Closed,
    Filtered,
}
enum Command {
    Input(Box<[u8]>),
    Snapshot(u64),
    Close(Reply),
}

#[derive(Default, Debug, Clone, Copy)]
pub struct CaptureStats {
    pub accepted: u64,
    pub written: u64,
    pub searchable: u64,
    pub dropped: u64,
    pub failed: u64,
    pub gap_sources: usize,
    pub gap_overflow: bool,
    pub waiting: usize,
    pub snapshots: u64,
}
#[derive(Default)]
struct State {
    stats: CaptureStats,
    items: usize,
    bytes: usize,
    closed: bool,
    fences: BTreeMap<u64, Vec<Reply>>,
    gaps: std::collections::BTreeSet<uuid::Uuid>,
}
impl State {
    fn mark_gap(&mut self, key: uuid::Uuid) {
        if self.gaps.len() < MAX_GAPS {
            self.gaps.insert(key);
            self.stats.gap_sources = self.gaps.len();
        } else if !self.gaps.contains(&key) {
            self.stats.gap_overflow = true;
        }
    }
}
#[derive(Clone)]
pub(super) struct Writer {
    tx: mpsc::Sender<Command>,
    state: Arc<Mutex<State>>,
}
impl Writer {
    pub fn new(directory: &Path, archive: &SharedArchive, changed: &watch::Sender<u64>) -> Self {
        let (tx, rx) = mpsc::channel();
        let state = Arc::<Mutex<State>>::default();
        let worker = Worker {
            directory: directory.to_owned(),
            archive: archive.clone(),
            state: state.clone(),
            changed: changed.clone(),
        };
        std::thread::Builder::new()
            .name("columbus-capture".into())
            .spawn(move || worker.run(rx))
            .expect("start Columbus writer");
        Self { tx, state }
    }
    pub fn stats(&self) -> CaptureStats {
        self.state.lock().expect("capture admission").stats
    }

    pub fn mark_gap(&self, key: uuid::Uuid) {
        self.state.lock().expect("capture admission").mark_gap(key);
    }

    pub fn has_gap(&self, key: uuid::Uuid) -> bool {
        let state = self.state.lock().expect("capture admission");
        state.stats.gap_overflow || state.gaps.contains(&key)
    }

    pub fn offer(&self, doc: SessionDocument) -> Result<Admission> {
        let key = super::endpoint_key(&doc.source.owner, &doc.source.endpoint);
        let data = serde_json::to_vec(&doc)?.into_boxed_slice();
        let bytes = data.len();
        let mut state = self.state.lock().expect("capture admission");
        let result = if state.closed {
            Admission::Closed
        } else if state.items >= MAX_ITEMS || bytes > MAX_BYTES - state.bytes {
            Admission::Full
        } else if self.tx.send(Command::Input(data)).is_err() {
            state.closed = true;
            Admission::Closed
        } else {
            state.items += 1;
            state.bytes += bytes;
            state.stats.accepted += 1;
            return Ok(Admission::Accepted);
        };
        state.stats.dropped += 1;
        state.mark_gap(key);
        Ok(result)
    }

    pub fn snapshot(&self) -> Result<oneshot::Receiver<SnapshotResult>> {
        let mut state = self.state.lock().expect("capture admission");
        anyhow::ensure!(!state.closed, "Columbus capture closed");
        anyhow::ensure!(state.stats.waiting < MAX_READERS, "Columbus search busy");
        let (tx, rx) = oneshot::channel();
        let sequence = state.stats.accepted;
        if !state.fences.contains_key(&sequence) {
            self.tx
                .send(Command::Snapshot(sequence))
                .map_err(|_| anyhow::anyhow!("Columbus writer stopped"))?;
        }
        state.fences.entry(sequence).or_default().push(tx);
        state.stats.waiting += 1;
        Ok(rx)
    }

    pub fn close(&self) -> Result<oneshot::Receiver<SnapshotResult>> {
        let mut state = self.state.lock().expect("capture admission");
        anyhow::ensure!(!state.closed, "Columbus capture closed");
        let (tx, rx) = oneshot::channel();
        state.closed = true;
        self.tx
            .send(Command::Close(tx))
            .map_err(|_| anyhow::anyhow!("Columbus writer stopped"))?;
        Ok(rx)
    }
}

struct Worker {
    directory: PathBuf,
    archive: SharedArchive,
    state: Arc<Mutex<State>>,
    changed: watch::Sender<u64>,
}
impl Worker {
    fn checkpoint(&self) -> Result<Snapshot> {
        let snapshot = with_archive(&self.directory, &self.archive, |_, archive| {
            archive.snapshot()
        })?;
        let mut state = self.state.lock().expect("capture admission");
        state.stats.searchable = state.stats.written;
        Ok(snapshot)
    }
    fn write(&self, batch: &[Box<[u8]>]) {
        let mut groups = BTreeMap::new();
        for bytes in batch {
            let doc: SessionDocument =
                serde_json::from_slice(bytes).expect("serialized Columbus input");
            groups
                .entry(doc.source.uuid())
                .or_insert_with(Vec::new)
                .push(doc);
        }
        let mut written = 0;
        let mut changed = false;
        let mut last_error = None;
        let mut gaps = Vec::new();
        for docs in groups.into_values() {
            let append = |docs: &[SessionDocument]| {
                with_archive(&self.directory, &self.archive, |_, a| a.capture(docs))
            };
            match append(&docs) {
                Ok(updated) => {
                    written += docs.len();
                    changed |= updated;
                }
                Err(e) if docs.len() == 1 => {
                    gaps.push(super::endpoint_key(&docs[0].source.owner, &docs[0].source.endpoint));
                    last_error = Some(e);
                }
                // Isolate conflicting provenance. Reopening after ambiguous I/O replays
                // the stable keys before changing any already accepted evidence.
                Err(_) => {
                    for doc in &docs {
                        match append(std::slice::from_ref(doc)) {
                            Ok(updated) => {
                                written += 1;
                                changed |= updated;
                            }
                            Err(e) => {
                                gaps.push(super::endpoint_key(&doc.source.owner, &doc.source.endpoint));
                                last_error = Some(e);
                            }
                        }
                    }
                }
            }
        }
        let mut state = self.state.lock().expect("capture admission");
        for key in gaps {
            state.mark_gap(key);
        }
        state.items -= batch.len();
        state.bytes -= batch.iter().map(|b| b.len()).sum::<usize>();
        state.stats.written += written as u64;
        state.stats.failed += (batch.len() - written) as u64;
        drop(state);
        if let Some(error) = last_error {
            tracing::warn!(%error, written, attempted=batch.len(), "Columbus batch incomplete");
        }
        if changed {
            self.changed.send_modify(|v| *v = v.wrapping_add(1));
        }
    }
    fn run(self, rx: mpsc::Receiver<Command>) {
        let mut pending = None;
        let mut since_checkpoint = 0;
        loop {
            let next = pending.take().or_else(|| rx.recv().ok());
            match next {
                Some(Command::Input(first)) => {
                    let until = Instant::now() + WAIT;
                    let mut batch = vec![first];
                    while batch.len() < BATCH && Instant::now() < until {
                        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                            Ok(Command::Input(input)) => batch.push(input),
                            Ok(cmd) => {
                                pending = Some(cmd);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    self.write(&batch);
                    since_checkpoint += batch.len();
                    if since_checkpoint >= INDEX_ITEMS {
                        if let Err(error) = self.checkpoint() {
                            tracing::warn!(%error, "Columbus checkpoint deferred");
                        }
                        since_checkpoint = 0;
                    }
                }
                Some(Command::Snapshot(sequence)) => {
                    // Detach before reading the archive. A later metadata write
                    // can then never join a snapshot already being evaluated.
                    let waiting = self
                        .state
                        .lock()
                        .expect("capture admission")
                        .fences
                        .remove(&sequence)
                        .expect("registered fence");
                    let result = self.checkpoint().map(Arc::new);
                    if result.is_ok() {
                        since_checkpoint = 0;
                    }
                    let mut state = self.state.lock().expect("capture admission");
                    state.stats.waiting -= waiting.len();
                    state.stats.snapshots += 1;
                    drop(state);
                    for reply in waiting {
                        let _ = reply.send(match &result {
                            Ok(s) => Ok(s.clone()),
                            Err(error) => Err(anyhow::anyhow!("{error:#}")),
                        });
                    }
                }
                Some(Command::Close(reply)) => {
                    let result = self
                        .checkpoint()
                        .map(Arc::new)
                        .context("drain Columbus capture");
                    // A successful shutdown acknowledgment also releases the index writer lock.
                    if let Ok(mut archive) = self.archive.lock() {
                        archive.take();
                    }
                    let _ = reply.send(result);
                    break;
                }
                None => {
                    if since_checkpoint > 0 {
                        let _ = self.checkpoint();
                    }
                    break;
                }
            }
        }
    }
}
