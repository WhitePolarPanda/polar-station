//! Freeze a physical file without changing its indexed identity or byte offsets.
use super::*;
use polar_cas::ContentRef;
use polar_ideacave::ledger_directory::{DirectoryEdit, LedgerDirectory};
use std::io::{BufReader, Seek, SeekFrom, Write};

pub struct PublishedFile {
    pub content: ContentRef,
    pub loose_path: PathBuf,
}

/// The publisher owns payload admission and the directory's forward/reverse bindings.
/// Replaying after an uncertain result must return the same accepted file.
pub trait SealPublisher: Send {
    fn publish(
        &mut self,
        id: Uuid,
        directory: &LedgerDirectory,
        position: BatchPosition,
        source: &Path,
    ) -> Result<PublishedFile>;
}

impl Ledger {
    /// Byte boundary within the currently writable physical file.
    pub fn active_position(&self, id: Uuid) -> Option<BatchPosition> {
        let active = self.streams.get(&id)?;
        (!active.sealed).then_some(BatchPosition {
            file: active.file,
            end: active.end - active.base,
        })
    }
    pub(super) fn intent(&self, id: Uuid) -> PathBuf {
        self.root.join(format!("{id}.sealing"))
    }
    pub(super) fn clear_intent(&self, id: Uuid) -> Result<()> {
        fs::remove_file(self.intent(id))?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    /// Freeze this exact prefix. Replaying its receipt after rotation returns the same payload.
    pub fn seal(&mut self, id: Uuid, position: BatchPosition) -> Result<ContentRef> {
        ensure!(!self.unusable, "reopen Ledger after I/O failure");
        let dir_path = self.root.join(format!("{id}.itree.json"));
        let mut directory = batches::load_directory(id, &dir_path)?;
        if let Some(content) = directory.file_content(position.file) {
            ensure!(content.size_bytes == position.end, "stale seal boundary");
            return Ok(content.clone());
        }
        ensure!(
            position.end > 0 && self.active_position(id) == Some(position),
            "stale seal boundary"
        );
        ensure!(self.publisher.is_some(), "Ledger has no seal publisher");
        let source = self.streams[&id].path.clone();
        let input = File::open(&source)?;
        ensure!(
            input.metadata()?.len() == position.end,
            "Ledger length changed"
        );
        self.unusable = true;
        input.sync_all()?;
        let intent = self.intent(id);
        if intent.try_exists()? {
            ensure!(
                serde_json::from_slice::<BatchPosition>(&fs::read(intent)?)? == position,
                "conflicting seal intent"
            );
        } else {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.root)?;
            tmp.write_all(&serde_json::to_vec(&position)?)?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(intent)?;
            File::open(&self.root)?.sync_all()?;
        }
        let published = self
            .publisher
            .as_mut()
            .unwrap()
            .publish(id, &directory, position, &source)?;
        ensure!(
            published.content.size_bytes == position.end,
            "published length mismatch"
        );
        // Atomic replacement also keeps already-open file descriptors valid.
        let staging = tempfile::tempdir_in(&self.root)?;
        let alias = staging.path().join("sealed");
        fs::hard_link(&published.loose_path, &alias)?;
        fs::rename(alias, &source)?;
        File::open(&self.root)?.sync_all()?;
        directory.apply(&DirectoryEdit::Seal {
            file: position.file,
            content: published.content.clone(),
        })?;
        batches::publish_directory(&self.root, id, &directory, false)?;
        self.clear_intent(id)?;
        let active = self.streams.get_mut(&id).unwrap();
        active.sealed = true;
        active.sealed_files.insert(position.file);
        active.buffered = false;
        self.unusable = false;
        Ok(published.content)
    }

    pub(super) fn recover_stream(
        &mut self,
        id: Uuid,
        manifest: &Path,
        frozen: Option<BatchPosition>,
    ) -> Result<()> {
        let dir = batches::load_directory(id, manifest)?;
        let checkpoint = self.index.lookup(id, "")?;
        let mut skipping = checkpoint.is_some();
        let mut base = 0u64;
        for (file, content) in dir.files() {
            let path = self.root.join(format!("{file}.jsonl"));
            let start = checkpoint
                .filter(|(f, _)| *f == file)
                .map(|(_, span)| span.offset);
            if start.is_some() {
                skipping = false;
            }
            let start = start.unwrap_or(0);
            let active = self.streams.entry(id).or_insert_with(|| StreamState {
                file,
                path: path.clone(),
                end: 0,
                base: 0,
                files: BTreeMap::new(),
                sealed_files: BTreeSet::new(),
                sealed: false,
                tail: BTreeMap::new(),
                buffered: false,
            });
            active.file = file;
            active.base = base;
            active.path = path.clone();
            active.sealed = content.is_some();
            if active.sealed {
                active.sealed_files.insert(file);
            }
            active.files.insert(base, file);
            let size = content
                .map(|c| c.size_bytes)
                .or_else(|| frozen.filter(|p| p.file == file).map(|p| p.end));
            if skipping {
                base = base
                    .checked_add(size.context("unknown Ledger checkpoint file")?)
                    .context("Ledger stream too large")?;
                continue;
            }
            active.end = base.checked_add(start).context("Ledger stream too large")?;
            let mut accept = |end, rows: &mut Vec<(String, Span)>| {
                self.unindexed_rows += rows.len();
                let active = self.streams.get_mut(&id).context("missing stream")?;
                active.end = base.checked_add(end).context("Ledger stream too large")?;
                active
                    .tail
                    .extend(rows.drain(..).map(|(k, s)| (k, (file, s))));
                if self.unindexed_rows >= INDEX_BATCH {
                    self.flush()?;
                }
                Ok(())
            };
            let project = |entry: Entry, span| (entry.key, span);
            let end = if let Some(size) = size {
                ensure!(start <= size, "sealed checkpoint out of range");
                ensure!(
                    fs::metadata(&path)?.len() == size,
                    "sealed Ledger length mismatch"
                );
                if start < size {
                    let mut src = File::open(&path)?;
                    src.seek(SeekFrom::Start(start))?;
                    ensure!(
                        stream::scan(BufReader::new(src), start, project, &mut accept)? == size,
                        "incomplete sealed Ledger file"
                    );
                }
                size
            } else {
                stream::recover(&path, start, project, &mut accept)?
            };
            base = base.checked_add(end).context("Ledger stream too large")?;
        }
        ensure!(
            !skipping && self.streams.contains_key(&id),
            "missing Ledger file or checkpoint"
        );
        Ok(())
    }
}
