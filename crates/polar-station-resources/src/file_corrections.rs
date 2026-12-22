//! A correction is scoped to one displayed occurrence and rechecked by the Host.
use crate::{FileOrigin, FileReferenceInput, ResolvedFile};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub(crate) fn case_key(origin: &FileOrigin, input: &FileReferenceInput) -> Option<String> {
    let FileReferenceInput::Recognized {
        text,
        recognized,
        trace,
        flavor,
        ..
    } = input
    else {
        return None;
    };
    let rows = &trace.as_ref()?.rows;
    let bytes = serde_json::to_vec(&(1, origin, flavor, text, rows, &recognized.ranges)).ok()?;
    Some(format!("{:x}", Sha256::digest(bytes)))
}

#[derive(Default)]
pub(crate) struct Corrections {
    directory: Option<PathBuf>,
    volatile: BTreeMap<String, ResolvedFile>,
}

impl Corrections {
    pub(crate) fn in_directory(directory: PathBuf) -> Self {
        Self {
            directory: Some(directory),
            volatile: BTreeMap::new(),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<ResolvedFile> {
        if let Some(dir) = &self.directory {
            let bytes = std::fs::read(dir.join(key)).ok()?;
            serde_json::from_slice(&bytes).ok()
        } else {
            self.volatile.get(key).cloned()
        }
    }

    pub(crate) fn remember(&mut self, key: &str, file: &ResolvedFile) {
        if file.source.origin.cwd.is_none() {
            return;
        }
        let Some(dir) = &self.directory else {
            self.volatile.insert(key.into(), file.clone());
            return;
        };
        // One private atomic file per occurrence lets independent windows learn
        // different corrections without a shared lock or lost updates.
        let save = || -> std::io::Result<()> {
            std::fs::create_dir_all(dir)?;
            let tmp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(tmp.as_file(), file)?;
            tmp.persist(dir.join(key))?;
            Ok(())
        };
        let _ = save();
    }
}
