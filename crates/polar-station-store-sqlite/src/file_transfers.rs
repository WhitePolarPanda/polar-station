//! Durable transfer jobs. Only the worker holding the runtime reservation may
//! write a checkpoint. Completion consumes it in the history transaction.
use crate::{HostDatabase, StoreError};
use rusqlite::params;

#[derive(Clone)]
pub struct SqliteFileTransfers(pub HostDatabase);

pub struct FileCheckpoint {
    pub payload: String,
    pub phase: String,
    pub message: Option<String>,
}

impl SqliteFileTransfers {
    pub fn list(&self) -> Result<Vec<FileCheckpoint>, StoreError> {
        Ok(self.0.runtime()?.read_blocking(|db| {
            let mut stmt = db.prepare(
                "SELECT payload,phase,message FROM station_file_transfer ORDER BY rowid DESC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(FileCheckpoint {
                    payload: r.get(0)?,
                    phase: r.get(1)?,
                    message: r.get(2)?,
                })
            })?;
            rows.collect()
        })?)
    }

    pub fn create(&self, id: &str, payload: String) -> Result<(), StoreError> {
        let id = id.to_owned();
        self.0.runtime()?.write_blocking(move |db| {
            if db.execute(
                "INSERT INTO station_file_transfer(id,payload,phase)
                 SELECT ?1,?2,'copying'
                 WHERE NOT EXISTS (SELECT 1 FROM station_file_download WHERE download_id=?1)
                   AND NOT EXISTS (SELECT 1 FROM station_file_upload WHERE upload_id=?1)",
                (id, payload),
            )? != 1 {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn update(
        &self,
        id: &str,
        payload: String,
        phase: String,
        message: Option<String>,
    ) -> Result<(), StoreError> {
        let id = id.to_owned();
        self.0.runtime()?.write_blocking(move |db| {
            if db.execute(
                "UPDATE station_file_transfer SET payload=?2,phase=?3,message=?4 WHERE id=?1",
                params![id, payload, phase, message],
            )? != 1
            {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn discard(&self, id: &str) -> Result<(), StoreError> {
        let id = id.to_owned();
        self.0.runtime()?.write_blocking(move |db| {
            db.execute("DELETE FROM station_file_transfer WHERE id=?1", [id])?;
            Ok(())
        })?;
        Ok(())
    }
}
