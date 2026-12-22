//! Durable exclusive-upload operations and their optional notification outbox.

use rusqlite::{params, OptionalExtension};

use crate::{HostDatabase, StoreError};

#[derive(Clone, Debug)]
pub struct SqliteFileUploads(HostDatabase);

#[derive(Debug)]
pub struct FileUploadRecord {
    pub id: String,
    pub source: String,
    pub confirmation: Option<String>,
    pub phase: String,
    pub notification: Option<String>,
    pub message: Option<String>,
}

impl SqliteFileUploads {
    pub fn new(database: HostDatabase) -> Self {
        Self(database)
    }

    pub fn prepare(&self, id: &str, source: String) -> Result<(), StoreError> {
        let id = id.to_owned();
        self.0
            .runtime()?
            .write_blocking(move |db| {
                db.execute(
                    "INSERT INTO station_file_upload (upload_id,created_unix_ms,payload,phase)
                VALUES (?1,unixepoch('subsec')*1000,?2,'prepared')",
                    (id, source),
                )?;
                Ok(())
            })
            .map_err(StoreError::from)?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Option<FileUploadRecord>, StoreError> {
        let id = id.to_owned();
        Ok(self.0.runtime()?.read_blocking(move |db| {
            db.query_row(
                "SELECT payload,confirmed,phase,notification,message FROM station_file_upload
                WHERE upload_id=?1",
                [&id],
                |row| {
                    Ok(FileUploadRecord {
                        id: id.clone(),
                        source: row.get(0)?,
                        confirmation: row.get(1)?,
                        phase: row.get(2)?,
                        notification: row.get(3)?,
                        message: row.get(4)?,
                    })
                },
            )
            .optional()
        })?)
    }

    pub fn claim(&self, id: &str, confirmation: String) -> Result<bool, StoreError> {
        self.claim_transfer(id,confirmation,None)
    }

    pub fn claim_transfer(&self,id:&str,confirmation:String,checkpoint:Option<String>)->Result<bool,StoreError>{
        self.claim_review(id,false,confirmation,checkpoint)
    }

    pub fn claim_review(&self,id:&str,retry_rejected:bool,confirmation:String,checkpoint:Option<String>)->Result<bool,StoreError>{
        let id = id.to_owned();
        Ok(self.0.runtime()?.write_blocking(move |db| {
            let tx=db.transaction()?;
            let claimed=tx.execute(
                "UPDATE station_file_upload SET confirmed=?2,phase='uploading',message=NULL
                WHERE upload_id=?1 AND (phase='prepared' OR (?3 AND phase='rejected'))",
                (&id, confirmation, retry_rejected),
            )? == 1;
            if let (true,Some(payload)) = (claimed,checkpoint) {
                tx.execute("INSERT INTO station_file_transfer(id,payload,phase) VALUES(?1,?2,'copying')",(id,payload))?;
            }
            tx.commit()?;
            Ok(claimed)
        })?)
    }

    pub fn finish(
        &self,
        id: &str,
        phase: &'static str,
        notify: bool,
        message: Option<String>,
    ) -> Result<(), StoreError> {
        let id = id.to_owned();
        self.0.runtime()?.write_blocking(move |db| {
            let tx=db.transaction()?;
            tx.execute(
                "UPDATE station_file_upload SET phase=?2,notification=?3,message=?4
                WHERE upload_id=?1 AND phase='uploading'",
                params![id, phase, notify.then_some("pending"), message],
            )?;
            tx.execute("DELETE FROM station_file_transfer WHERE id=?1",[id])?;
            tx.commit()?;
            Ok(())
        })?;
        Ok(())
    }

    pub fn interrupted(&self) -> Result<(), StoreError> {
        self.0.runtime()?.write_blocking(move |db| {
            db.execute("UPDATE station_file_transfer SET phase=CASE WHEN phase='publishing' THEN 'check_result' ELSE 'waiting' END
              WHERE phase IN ('copying','verifying','publishing')", [])?;
            db.execute("UPDATE station_file_upload SET phase='unknown',message='The Host restarted before confirming publication.'
                WHERE phase='uploading' AND NOT EXISTS(SELECT 1 FROM station_file_transfer WHERE id=upload_id)", [])?;
            Ok(())
        })?;
        Ok(())
    }

    /// Only one history action can replace the displayed rejected attempt.
    pub fn retry_rejected_notification(
        &self,
        id: &str,
        previous: &str,
        next: String,
    ) -> Result<bool, StoreError> {
        let id = id.to_owned();
        let previous = previous.to_owned();
        Ok(self.0.runtime()?.write_blocking(move |db| {
            Ok(db.execute(
                "UPDATE station_file_upload SET notification='pending', confirmed=?3
                 WHERE upload_id=?1 AND phase='published' AND notification='rejected' AND confirmed=?2",
                (id, previous, next),
            )? == 1)
        })?)
    }

    /// Claim before writing to a terminal without an idempotent receipt API.
    pub fn claim_terminal_notification(&self, id: &str, confirmation: &str) -> Result<bool, StoreError> {
        let id = id.to_owned();
        let confirmation = confirmation.to_owned();
        Ok(self.0.runtime()?.write_blocking(move |db| {
            Ok(db.execute("UPDATE station_file_upload SET notification='unknown'
                WHERE upload_id=?1 AND phase='published' AND notification='pending' AND confirmed=?2",
                (id, confirmation))? == 1)
        })?)
    }

    pub fn notification(&self, id: &str, confirmation: &str, status: &'static str) -> Result<(), StoreError> {
        let id = id.to_owned();
        let confirmation = confirmation.to_owned();
        self.0.runtime()?.write_blocking(move |db| {
            db.execute("UPDATE station_file_upload SET notification=?2
                WHERE upload_id=?1 AND phase='published' AND notification IN ('pending','unknown') AND confirmed=?3
                AND (notification!='unknown' OR ?2!='pending')", (id, status, confirmation))?;
            Ok(())
        })?;
        Ok(())
    }

    pub fn cancel(&self, id: &str) -> Result<bool, StoreError> {
        self.cancel_review(id, false)
    }

    pub fn cancel_review(&self, id: &str, include_rejected: bool) -> Result<bool, StoreError> {
        let id = id.to_owned();
        Ok(self.0.runtime()?.write_blocking(move |db| {
            Ok(db.execute(
                "DELETE FROM station_file_upload WHERE upload_id=?1 AND (phase='prepared' OR (?2 AND phase='rejected'))",
                (id,include_rejected),
            )? == 1)
        })?)
    }

    pub fn recent(&self, limit: u16) -> Result<Vec<FileUploadRecord>, StoreError> {
        Ok(self.0.runtime()?.read_blocking(move |db| {
            let mut statement = db.prepare("SELECT upload_id,payload,confirmed,phase,notification,message
                FROM station_file_upload WHERE phase!='prepared' ORDER BY created_unix_ms DESC,upload_id DESC LIMIT ?1")?;
            let rows = statement.query_map([limit], |row| Ok(FileUploadRecord {
                id: row.get(0)?, source: row.get(1)?, confirmation: row.get(2)?,
                phase: row.get(3)?, notification: row.get(4)?, message: row.get(5)?,
            }))?;
            rows.collect()
        })?)
    }
}


