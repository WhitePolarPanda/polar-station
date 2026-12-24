//! Only PSH-confirmed, fully published versions are eligible for offline reading.
use super::{now_ms, MobileCache};
use crate::mobile::files::CachedFile;
use anyhow::{ensure, Context, Result};
use polar_station_protocol::mobile_file_wire::{MobileFileReadyV1, MobileFileVersionV1};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, Serialize, PartialEq)]
pub(in crate::mobile) struct Preview {
    pub id: String,
    pub name: String,
    pub saved_at_ms: i64,
    pub version: MobileFileVersionV1,
    offer: uuid::Uuid,
    revision: u64,
    expires_at_ms: i64,
    object: String,
}

impl Preview {
    pub fn path(&self, root: &Path) -> Result<PathBuf> {
        ensure!(
            self.object.len() == 64 && self.object.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid preview key"
        );
        Ok(crate::mobile::files::preview_path(
            &root.join(&self.object),
            &self.ready(),
        ))
    }
    pub fn ready(&self) -> MobileFileReadyV1 {
        MobileFileReadyV1 {
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.version,
            unchanged: true,
            prefix: None,
            preview_token: None,
        }
    }
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({"id":self.id,"name":self.name,"size":self.version.size,"saved_at_ms":self.saved_at_ms})
    }
}

impl MobileCache {
    pub(in crate::mobile) fn index_preview(
        &mut self,
        host: &str,
        offer: uuid::Uuid,
        revision: u64,
        expires_at_ms: i64,
        copy: &CachedFile,
    ) -> Result<()> {
        let object = copy
            .path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|v| v.to_str())
            .context("Invalid preview key")?
            .to_owned();
        let id = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(&object, copy.ready.version))?)
        );
        let saved_at_ms = now_ms();
        let entry = Preview {
            id,
            object,
            offer,
            revision,
            expires_at_ms,
            saved_at_ms,
            name: copy.ready.name.clone(),
            version: copy.ready.version,
        };
        let tx = self.cache.transaction()?;
        let count=tx.execute("INSERT OR REPLACE INTO file_preview(host,id,entry,saved)
            SELECT ?1,?2,?3,?4 WHERE EXISTS (SELECT 1 FROM feed_owner WHERE host=?1 AND offer=?5 AND revision=?6)",
            params![host,entry.id,serde_json::to_string(&entry)?,saved_at_ms,offer.to_string(),i64::try_from(revision)?])?;
        ensure!(
            count == 1 && saved_at_ms < expires_at_ms,
            "File authorization changed"
        );
        tx.commit()?;
        Ok(())
    }

    pub(in crate::mobile) fn preview_entries(
        &self,
        host: &str,
        offer: uuid::Uuid,
        id: Option<&str>,
    ) -> Result<Vec<Preview>> {
        self.cache.execute(
            "DELETE FROM file_preview WHERE host=?1 AND json_extract(entry, '$.expires_at_ms')<=?2",
            params![host, now_ms()],
        )?;
        let revision:Option<i64>=self.cache.query_row(
            "SELECT revision FROM feed_owner WHERE host=?1 AND offer=?2 AND revision IS NOT NULL",
            params![host,offer.to_string()],|r|r.get(0)).optional()?;
        let Some(revision) = revision else {
            return Ok(Vec::new());
        };
        let mut query=self.cache.prepare(
            "SELECT entry FROM file_preview WHERE host=?1 AND (?2 IS NULL OR id=?2) ORDER BY saved DESC,id")?;
        let rows = query.query_map(params![host, id], |row| row.get::<_, String>(0))?;
        let mut result = Vec::new();
        let now = now_ms();
        for row in rows {
            let entry: Preview = serde_json::from_str(&row?)?;
            if i64::try_from(entry.revision)? == revision
                && entry.offer == offer
                && id.is_none_or(|v| v == entry.id)
                && (entry.saved_at_ms..entry.expires_at_ms).contains(&now)
            {
                result.push(entry);
            }
        }
        Ok(result)
    }

    pub(in crate::mobile) fn forget_previews(
        &self,
        host: &str,
        offer: uuid::Uuid,
        entry: Option<&Preview>,
    ) -> Result<()> {
        self.cache.execute(
            "DELETE FROM file_preview WHERE host=?1 AND (?2 IS NULL OR entry=?2)
            AND EXISTS(SELECT 1 FROM feed_owner WHERE host=?1 AND offer=?3)",
            params![
                host,
                entry.map(serde_json::to_string).transpose()?,
                offer.to_string()
            ],
        )?;
        Ok(())
    }
}


