//! Durable records of completed Station downloads.

use rusqlite::{params, OptionalExtension, Row, TransactionBehavior};

use crate::{HostDatabase, StoreError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadCodexSession {
    pub owner_host_id: String,
    pub endpoint_id: String,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDownloadRecord {
    pub download_id: String,
    pub created_unix_ms: i64,
    pub target_id: String,
    pub account: String,
    pub system_identity: Option<String>,
    pub remote_path: String,
    pub local_path: String,
    pub size_bytes: i64,
    pub sha256: [u8; 32],
    pub codex_session: Option<DownloadCodexSession>,
}

#[derive(Debug, thiserror::Error)]
pub enum FileDownloadStoreError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("Download ID is already recorded with different contents.")]
    Conflict,
    #[error("A download metadata field was empty or invalid.")]
    InvalidRecord,
    #[error("The download history page size must be between 1 and 500.")]
    InvalidPageSize,
}

#[derive(Clone)]
pub struct SqliteFileDownloads {
    pub(crate) database: HostDatabase,
}

#[derive(Debug)]
pub enum FileTransferRecord {
    Download(FileDownloadRecord),
    Upload(i64, crate::FileUploadRecord),
    Received(crate::FileReceivedRecord),
}

impl SqliteFileDownloads {
    /// Page all three sources in one read snapshot, breaking ties by kind.
    pub fn history_page(
        &self,
        before: Option<(i64, String, u8)>,
        limit: u16,
    ) -> Result<Vec<FileTransferRecord>, FileDownloadStoreError> {
        if !(1..=500).contains(&limit) {
            return Err(FileDownloadStoreError::InvalidPageSize);
        }
        let (time, id, kind) = before.unwrap_or((i64::MAX, String::new(), 0));
        Ok(self
            .database
            .runtime()?
            .read_blocking(move |db| {
                let mut statement = db.prepare(
                    "WITH page AS (
                    SELECT created_unix_ms AS ts, download_id AS id, 0 AS kind
                      FROM station_file_download
                     WHERE (created_unix_ms,download_id,0) < (?1,?2,?3)
                    UNION ALL
                    SELECT created_unix_ms,upload_id,1 FROM station_file_upload
                     WHERE phase!='prepared' AND NOT EXISTS (SELECT 1 FROM station_file_transfer WHERE id=upload_id) AND (created_unix_ms,upload_id,1) < (?1,?2,?3)
                    UNION ALL
                    SELECT created_unix_ms,receipt_id,2 FROM station_file_received
                     WHERE (created_unix_ms,receipt_id,2) < (?1,?2,?3)
                    ORDER BY ts DESC,id DESC,kind DESC LIMIT ?4
                 )
                 SELECT p.id,p.ts,coalesce(d.target_id,r.device_id),coalesce(d.account,r.device_name),
                        coalesce(d.remote_path,r.platform),coalesce(d.local_path,r.local_path),
                        coalesce(d.size_bytes,r.size_bytes),coalesce(d.sha256,r.sha256),d.codex_owner_host_id,d.codex_endpoint_id,
                        d.codex_session_id,d.system_identity,p.kind,
                        u.confirmed,u.phase,u.notification,u.message,u.payload
                   FROM page p
                   LEFT JOIN station_file_download d ON p.kind=0 AND d.download_id=p.id
                   LEFT JOIN station_file_upload u ON p.kind=1 AND u.upload_id=p.id
                   LEFT JOIN station_file_received r ON p.kind=2 AND r.receipt_id=p.id
                  ORDER BY p.ts DESC,p.id DESC,p.kind DESC",
                )?;
                let rows = statement.query_map(params![time, id, kind, limit], |row| {
                    if row.get::<_, u8>(12)? == 2 {
                        crate::file_received::read_received(row).map(FileTransferRecord::Received)
                    } else if row.get::<_, bool>(12)? {
                        Ok(FileTransferRecord::Upload(
                            row.get(1)?,
                            crate::FileUploadRecord {
                                id: row.get(0)?,
                                source: row.get(17)?,
                                confirmation: row.get(13)?,
                                phase: row.get(14)?,
                                notification: row.get(15)?,
                                message: row.get(16)?,
                            },
                        ))
                    } else {
                        read_row(row).map(FileTransferRecord::Download)
                    }
                })?;
                rows.collect()
            })
            .map_err(StoreError::from)?)
    }

    pub fn new(database: HostDatabase) -> Self {
        Self { database }
    }

    pub fn record(&self, record: FileDownloadRecord) -> Result<(), FileDownloadStoreError> {
        if record.download_id.is_empty()
            || record.target_id.is_empty()
            || record.account.is_empty()
            || !record.remote_path.starts_with('/')
            || !std::path::Path::new(&record.local_path).is_absolute()
            || record.created_unix_ms < 0
            || record.size_bytes < 0
            || record.codex_session.as_ref().is_some_and(|source| {
                source.owner_host_id.is_empty()
                    || source.endpoint_id.is_empty()
                    || source.session_id.is_empty()
            })
        {
            return Err(FileDownloadStoreError::InvalidRecord);
        }

        let unchanged = self
            .database
            .runtime()?
            .write_blocking(move |db| {
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let (owner, endpoint, session) = record
                    .codex_session
                    .as_ref()
                    .map(|source| {
                        (
                            Some(source.owner_host_id.as_str()),
                            Some(source.endpoint_id.as_str()),
                            Some(source.session_id.as_str()),
                        )
                    })
                    .unwrap_or((None, None, None));
                let count = tx.execute(
                    "INSERT INTO station_file_download
                 (download_id, created_unix_ms, target_id, account, remote_path, local_path,
                  size_bytes, sha256, codex_owner_host_id, codex_endpoint_id, codex_session_id, system_identity)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT (download_id) DO NOTHING",
                    params![
                        record.download_id,
                        record.created_unix_ms,
                        record.target_id,
                        record.account,
                        record.remote_path,
                        record.local_path,
                        record.size_bytes,
                        &record.sha256[..],
                        owner,
                        endpoint,
                        session,
                        record.system_identity,
                    ],
                )?;
                let matched = count == 1
                    || tx
                        .query_row(
                            concat!(download_columns!(), " WHERE download_id = ?1"),
                            [&record.download_id],
                            read_row,
                        )
                        .optional()?
                        .as_ref()
                        == Some(&record);
                if matched {
                    tx.execute("DELETE FROM station_file_transfer WHERE id=?1",[&record.download_id])?;
                }
                tx.commit()?;
                Ok(matched)
            })
            .map_err(StoreError::from)?;
        if unchanged {
            Ok(())
        } else {
            Err(FileDownloadStoreError::Conflict)
        }
    }

    pub fn get(&self, id: &str) -> Result<Option<FileDownloadRecord>, StoreError> {
        let id = id.to_owned();
        Ok(self.database.runtime()?.read_blocking(move |db| {
            db.query_row(
                concat!(download_columns!(), " WHERE download_id = ?1"),
                [&id],
                read_row,
            )
            .optional()
        })?)
    }

    /// Pass the last returned row's time and ID to fetch the next page.
    pub fn recent(
        &self,
        before: Option<(i64, String)>,
        limit: u16,
    ) -> Result<Vec<FileDownloadRecord>, FileDownloadStoreError> {
        if !(1..=500).contains(&limit) {
            return Err(FileDownloadStoreError::InvalidPageSize);
        }
        let (time, id) = match before {
            Some((time, id)) => (Some(time), Some(id)),
            None => (None, None),
        };
        Ok(self
            .database
            .runtime()?
            .read_blocking(move |db| {
                let mut statement = db.prepare(concat!(
                    download_columns!(),
                    " WHERE ?1 IS NULL OR (created_unix_ms, download_id) < (?1, ?2)
                  ORDER BY created_unix_ms DESC, download_id DESC LIMIT ?3"
                ))?;
                let rows = statement.query_map(params![time, id, limit], read_row)?;
                rows.collect()
            })
            .map_err(StoreError::from)?)
    }
}

macro_rules! download_columns {
    () => {
        "SELECT download_id, created_unix_ms, target_id, account, remote_path, local_path,
                size_bytes, sha256, codex_owner_host_id, codex_endpoint_id, codex_session_id, system_identity
         FROM station_file_download"
    };
}
use download_columns;

fn read_row(row: &Row<'_>) -> rusqlite::Result<FileDownloadRecord> {
    let codex_session = if let Some(owner_host_id) = row.get(8)? {
        Some(DownloadCodexSession {
            owner_host_id,
            endpoint_id: row.get(9)?,
            session_id: row.get(10)?,
        })
    } else {
        None
    };
    Ok(FileDownloadRecord {
        download_id: row.get(0)?,
        created_unix_ms: row.get(1)?,
        target_id: row.get(2)?,
        account: row.get(3)?,
        system_identity: row.get(11)?,
        remote_path: row.get(4)?,
        local_path: row.get(5)?,
        size_bytes: row.get(6)?,
        sha256: row.get(7)?,
        codex_session,
    })
}


