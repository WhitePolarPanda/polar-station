//! A single-writer Ledger stream for consumers with their own durable projection.
use crate::{stream, Entry};
use anyhow::{ensure, Context, Result};
use polar_ideacave::{
    encode_idea,
    ledger_directory::{DirectoryEdit, LedgerDirectory},
    parse_idea, Limits,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

/// Create the Ledger directory and durably register newly created ancestors.
pub fn prepare_directory(root: &Path) -> Result<()> {
    let missing: Vec<_> = root
        .ancestors()
        .take_while(|p| !p.as_os_str().is_empty() && !p.exists())
        .collect();
    fs::create_dir_all(root)?;
    for created in missing {
        let parent = created
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}
pub(super) fn resolve(root: &Path, id: Uuid, path: &Path) -> Result<(Uuid, PathBuf)> {
    let dir = load_directory(id, path)?;
    ensure!(
        dir.files().count() == 1,
        "dedicated projection requires a single-file stream"
    );
    let (file, content) = dir
        .files()
        .next_back()
        .context("missing active Ledger file")?;
    ensure!(content.is_none(), "Ledger stream is sealed");
    let path = root.join(format!("{file}.jsonl"));
    Ok((file, path))
}
pub(super) fn load_directory(id: Uuid, path: &Path) -> Result<LedgerDirectory> {
    let tree = parse_idea(&fs::read(path)?, &Limits::default())?;
    ensure!(
        tree.root_node().uuid() == Some(id),
        "Ledger stream identity mismatch"
    );
    LedgerDirectory::from_tree(&tree).map_err(Into::into)
}

pub(super) fn publish_directory(
    root: &Path,
    id: Uuid,
    dir: &LedgerDirectory,
    first: bool,
) -> Result<()> {
    let limits = Limits::default();
    let bytes = encode_idea(&dir.to_tree(&limits)?, &limits)?;
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(bytes.bytes())?;
    tmp.as_file().sync_all()?;
    let path = root.join(format!("{id}.itree.json"));
    if first {
        tmp.persist_noclobber(path)?;
    } else {
        tmp.persist(path)?;
    }
    File::open(root)?.sync_all()?;
    Ok(())
}

type Appended = (u64, Vec<stream::Span>);
pub(super) fn register(
    root: &Path,
    id: Uuid,
    entries: &[Entry],
    durable: bool,
) -> Result<((Uuid, PathBuf), Appended)> {
    register_next(root, id, LedgerDirectory::new(id)?, entries, durable)
}

pub(super) fn register_next(
    root: &Path,
    id: Uuid,
    mut directory: LedgerDirectory,
    entries: &[Entry],
    durable: bool,
) -> Result<((Uuid, PathBuf), Appended)> {
    let first = directory.files().next().is_none();
    let file = polar_identity::generation::new_uuid_v7();
    let path = root.join(format!("{file}.jsonl"));
    directory.apply(&DirectoryEdit::Register { file })?;
    let mut data = File::create_new(&path)?;
    let appended = stream::append(&mut data, 0, entries, durable)?;
    publish_directory(root, id, &directory, first)?;
    Ok(((file, path), appended))
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub struct BatchPosition {
    pub file: Uuid,
    pub end: u64,
}

/// Commit order is owned by one writer for this directory. A materialized
/// projection may store the returned position together with its own changes.
pub struct DurableStream {
    _lock: File,
    root: PathBuf,
    id: Uuid,
    active: Option<(Uuid, PathBuf)>,
    end: u64,
    needs_reopen: bool,
}
impl DurableStream {
    pub fn open(
        root: &Path,
        id: Uuid,
        checkpoint: Option<BatchPosition>,
        mut apply: impl FnMut(BatchPosition, &[Entry]) -> Result<()>,
    ) -> Result<Self> {
        prepare_directory(root)?;
        let lock = File::open(root)?;
        lock.try_lock().context("lock dedicated Ledger directory")?;
        let manifest = root.join(format!("{id}.itree.json"));
        let mut active = None;
        let mut end = 0;
        if manifest.try_exists()? {
            let (file, path) = resolve(root, id, &manifest)?;
            if let Some(position) = checkpoint {
                ensure!(
                    position.file == file,
                    "Ledger checkpoint refers to another file"
                );
            }
            end = stream::recover(
                &path,
                checkpoint.map_or(0, |p| p.end),
                |entry, _| entry,
                |end, rows| apply(BatchPosition { file, end }, rows),
            )?;
            active = Some((file, path));
        } else {
            ensure!(
                checkpoint.is_none(),
                "Missing Ledger stream for projection checkpoint"
            );
        }
        Ok(Self {
            _lock: lock,
            root: root.to_owned(),
            id,
            active,
            end,
            needs_reopen: false,
        })
    }
    /// Read complete committed frames between positions from this stream.
    /// No fsync, truncation or reads beyond the supplied boundary.
    pub fn visit(
        &self,
        after: Option<BatchPosition>,
        through: BatchPosition,
        mut apply: impl FnMut(&[Entry]) -> Result<()>,
    ) -> Result<()> {
        ensure!(!self.needs_reopen, "Reopen Ledger after write failure");
        let (file, path) = self.active.as_ref().context("Missing stream")?;
        let start = after.map_or(0, |p| p.end);
        ensure!(
            *file == through.file
                && after.is_none_or(|p| p.file == *file)
                && start <= through.end
                && through.end <= self.end,
            "Invalid Ledger interval"
        );
        if start == through.end {
            return Ok(());
        }
        let mut src = File::open(path)?;
        src.seek(SeekFrom::Start(start))?;
        let end = stream::scan(
            BufReader::new(src.take(through.end - start)),
            start,
            |e, _| e,
            |_, entries| apply(entries),
        )?;
        ensure!(end == through.end, "Invalid Ledger end boundary");
        Ok(())
    }
    /// Return only after the frame and, on first write, the directory registration are durable.
    pub fn append(&mut self, entries: &[Entry]) -> Result<BatchPosition> {
        ensure!(!self.needs_reopen, "Reopen Ledger after write failure");
        ensure!(
            !entries.is_empty() && entries.iter().all(|e| !e.key.is_empty()),
            "Empty Ledger batch or key"
        );
        self.needs_reopen = true;
        let (file, end) = if let Some((file, path)) = &self.active {
            let mut writer = fs::OpenOptions::new().write(true).open(path)?;
            (
                *file,
                stream::append(&mut writer, self.end, entries, true)?.0,
            )
        } else {
            let (active, (end, _)) = register(&self.root, self.id, entries, true)?;
            let file = active.0;
            self.active = Some(active);
            (file, end)
        };
        self.end = end;
        self.needs_reopen = false;
        Ok(BatchPosition { file, end })
    }
}
