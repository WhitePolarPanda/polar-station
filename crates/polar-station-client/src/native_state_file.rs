//! Shared native snapshot IO, extracted from the desktop layout worker.
//! Call only on a background worker; callers own schemas and recovery policy.
use anyhow::{bail, Context, Result};
use polar_station_workspace::{DesktopCatalog, DesktopCommand, LayoutFormat};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

pub fn exchange(path: &Path, document: Option<&str>, maximum: usize) -> Result<Option<String>> {
    if path
        .file_name()
        .is_some_and(|name| name == "native-layout.json" || name == "native-layout.json.previous")
    {
        bail!("use the layout file owner");
    }
    exchange_bytes(path, document, maximum)
}

fn exchange_bytes(path: &Path, document: Option<&str>, maximum: usize) -> Result<Option<String>> {
    if let Some(document) = document {
        if document.len() > maximum {
            bail!("native state exceeds bound");
        }
        let parent = path.parent().context("native state directory")?;
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(document.as_bytes())?;
        temporary.as_file().sync_all()?;
        temporary.persist(path)?;
        fs::File::open(parent)?.sync_all()?;
        if fs::read(path)? != document.as_bytes() {
            bail!("native state read-back mismatch");
        }
        Ok(None)
    } else {
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut document = String::new();
        file.take(maximum as u64 + 1)
            .read_to_string(&mut document)?;
        if document.len() > maximum {
            bail!("native state exceeds bound");
        }
        Ok(Some(document))
    }
}

/// One instance per desktop profile. Only the serial persistence worker uses it.
/// The native decoder must accept the document before it may submit edits.
#[derive(Default)]
pub struct LayoutFile {
    observed: Option<Stamp>,
    writer: Option<(std::path::PathBuf, fs::File)>,
    blocked: bool,
    committed: Option<DesktopCatalog>,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    path: std::path::PathBuf,
    length: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn read(path: &Path) -> Result<Option<Self>> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        if !meta.is_file() || meta.len() > LayoutFile::LIMIT as u64 {
            bail!("invalid layout file");
        }
        Ok(Some(Self {
            path: path.to_owned(),
            length: meta.len(),
            modified: meta.modified()?,
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            },
        }))
    }
}

impl LayoutFile {
    pub const LIMIT: usize = polar_station_workspace::LAYOUT_LIMIT;

    fn writer(&mut self, path: &Path) -> Result<()> {
        if let Some((owned, _)) = &self.writer {
            anyhow::ensure!(owned == path, "layout profile changed");
            return Ok(());
        }
        let parent = path.parent().context("layout directory")?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(parent)?;
        let mut options = fs::File::options();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(path.with_extension("json.lock"))?;
        lock.try_lock()?;
        self.writer = Some((path.to_owned(), lock));
        Ok(())
    }

    fn check_previous(path: &Path) -> Result<()> {
        if Stamp::read(&path.with_extension("json.previous"))?.is_some() {
            bail!("missing primary layout with previous version available");
        }
        Ok(())
    }

    pub fn load(&mut self, path: &Path) -> Result<Option<String>> {
        self.blocked = true;
        self.writer(path)?;
        self.observed = None;
        let before = Stamp::read(path)?;
        if before.is_none() {
            Self::check_previous(path)?;
        }
        let document = exchange_bytes(path, None, Self::LIMIT)?;
        if before.is_some() != document.is_some() || before != Stamp::read(path)? {
            bail!("layout changed while reading");
        }
        let decoded = document
            .as_deref()
            .map(DesktopCatalog::decode)
            .transpose()
            .map_err(anyhow::Error::msg)?;
        self.observed = before;
        let mut response = document;
        if let Some(catalog) = decoded {
            let (next, scopes) = catalog.cold_start().map_err(anyhow::Error::msg)?;
            if next.revision() != catalog.revision() {
                let bytes = next.encode().map_err(anyhow::Error::msg)?;
                // Hints restore Settings UI only. They are never saved to disk.
                let mut result: serde_json::Value = serde_json::from_str(&bytes)?;
                result["legacy_settings"] = scopes.into_iter().map(|(workspace_id,remote)|
                    serde_json::json!({"workspace_id":workspace_id,"remote":remote})).collect::<Vec<_>>().into();
                response = Some(serde_json::to_string(&result)?);
                self.write(path, &bytes)?;
            }
            self.committed = Some(next);
        } else {
            self.committed = None;
        }
        self.blocked = false;
        Ok(response)
    }

    /// Executed on the existing serial persistence lane. The mutable borrow
    /// lasts through fsync and read-back. No event is emitted on admission.
    pub fn apply(&mut self, path: &Path, request: &str, format: LayoutFormat) -> Result<String> {
        anyhow::ensure!(
            request.len() <= Self::LIMIT
                && !self.blocked
                && self.writer.as_ref().is_some_and(|(p, _)| p == path),
            "layout unavailable"
        );
        let command: DesktopCommand = serde_json::from_str(request)?;
        let initial;
        let previous = match &self.committed {
            Some(catalog) => catalog,
            None => {
                initial = command
                    .initial_catalog(format)
                    .map_err(anyhow::Error::msg)?;
                &initial
            }
        };
        anyhow::ensure!(previous.format() == format, "layout dialect changed");
        let next = previous.plan(command).map_err(anyhow::Error::msg)?;
        let change = next.changes_since(previous).map_err(anyhow::Error::msg)?;
        if next.revision() != previous.revision() {
            let bytes = next.encode().map_err(anyhow::Error::msg)?;
            self.write(path, &bytes)?;
            self.committed = Some(next);
        }
        Ok(change)
    }

    fn write(&mut self, path: &Path, document: &str) -> Result<()> {
        self.writer(path)?;
        let parent = path.parent().context("layout directory")?;
        if self.observed.is_none() {
            Self::check_previous(path)?;
        }
        if self.observed != Stamp::read(path)? {
            bail!("layout changed outside this writer");
        }
        if self.observed.is_some() {
            // Preserve the verified inode without reading or copying its contents.
            let temporary = tempfile::tempdir_in(parent)?;
            let link = temporary.path().join("previous");
            fs::hard_link(path, &link)?;
            let result = fs::rename(link, path.with_extension("json.previous"));
            // Both creation and cleanup of a link change the original ctime.
            // Refresh the stamp only after cleanup, never adopting a replacement.
            drop(temporary);
            let current = Stamp::read(path)?.context("layout disappeared during backup")?;
            let prior = self.observed.as_ref().context("missing layout stamp")?;
            #[cfg(unix)]
            anyhow::ensure!(
                current.identity.0 == prior.identity.0 && current.identity.1 == prior.identity.1,
                "layout replaced during backup"
            );
            anyhow::ensure!(
                current.modified == prior.modified && current.length == prior.length,
                "layout modified during backup"
            );
            self.observed = Some(current);
            result?;
        }
        // An error after rename must never cause a retry over an unknown file.
        if let Err(error) = exchange_bytes(path, Some(document), Self::LIMIT) {
            self.blocked = Stamp::read(path).map_or(true, |current| current != self.observed);
            return Err(error);
        }
        self.observed = Some(Stamp::read(path)?.context("layout disappeared")?);
        Ok(())
    }
}


