//! Bridge the synchronous Ledger writer to Compact's existing document transaction.
use super::*;
use polar_cas_local::shared_index::SharedPackStore;
use polar_ideacave::ledger_directory::{DirectoryEdit, LedgerDirectory};
use polar_ideacave_ledger::{BatchPosition, PublishedFile, SealPublisher};
use std::{fs::File, path::PathBuf, sync::atomic::AtomicBool};

/// The CAS and document index are opened on the first seal, outside event reception.
pub struct CompactLedgerPublisher {
    root: PathBuf,
    scope: Uuid,
    documents: Option<CompactDocuments>,
}
impl CompactLedgerPublisher {
    pub fn new(root: PathBuf, scope: Uuid) -> Self {
        Self {
            root,
            scope,
            documents: None,
        }
    }
}
impl SealPublisher for CompactLedgerPublisher {
    fn publish(
        &mut self,
        id: Uuid,
        local: &LedgerDirectory,
        position: BatchPosition,
        source: &Path,
    ) -> anyhow::Result<PublishedFile> {
        if self.documents.is_none() {
            self.documents = Some(CompactDocuments::open(&self.root, self.scope)?);
        }
        self.documents
            .as_ref()
            .unwrap()
            .publish_ledger(id, local, position, source)
    }
}
impl CompactDocuments {
    fn publish_ledger(
        &self,
        id: Uuid,
        local: &LedgerDirectory,
        pos: BatchPosition,
        source: &Path,
    ) -> anyhow::Result<PublishedFile> {
        let limits = Limits::default();
        let view = self.index.version_snapshot(self.scope)?;
        let head = view.head(id, "main")?;
        let mut directory = match &head {
            Some(r) => {
                LedgerDirectory::from_tree(&polar_ideacave::parse_idea(&self.load(r)?, &limits)?)?
            }
            None => LedgerDirectory::new(id)?,
        };
        let mut before = local.files();
        anyhow::ensure!(
            before.next_back() == Some((pos.file, None)),
            "unexpected active Ledger file"
        );
        let mut published = directory.files();
        let registered = directory
            .files()
            .next_back()
            .is_some_and(|(id, _)| id == pos.file);
        if registered {
            published.next_back();
        }
        anyhow::ensure!(
            before.eq(published),
            "published Ledger prefix differs from local directory"
        );

        let payload = self.cas.publish_shared_reader(File::open(source)?)?;
        anyhow::ensure!(payload.size_bytes == pos.end, "frozen Ledger size changed");
        SharedPackStore::open(self.cas.clone())?
            .publish_contents(std::slice::from_ref(&payload), &AtomicBool::new(false))?;
        let edit = if registered {
            DirectoryEdit::Seal {
                file: pos.file,
                content: payload.clone(),
            }
        } else {
            DirectoryEdit::RegisterSealed {
                file: pos.file,
                content: payload.clone(),
            }
        };
        if directory.apply(&edit)? {
            let bytes = polar_ideacave::encode_idea(&directory.to_tree(&limits)?, &limits)?;
            let key = RequestKey::new(format!("ledger-seal-{}", pos.file))?;
            self.save_with_edit(bytes.bytes(), head, key, Some(&edit))?;
        }
        let bound = self
            .index
            .version_snapshot(self.scope)?
            .contents(pos.file, 0, 1)?;
        anyhow::ensure!(
            bound == Some((1, vec![payload.id.clone()])),
            "missing Ledger payload binding"
        );
        Ok(PublishedFile {
            loose_path: self.cas.root().join(payload.id.content_key()),
            content: payload,
        })
    }
}






