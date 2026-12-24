//! Completed receipts are Local copies with no SSH account or remote path.
use crate::{SqliteFileDownloads, StoreError};
use rusqlite::{params, OptionalExtension, Row};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileReceivedRecord {
    pub receipt_id: String,
    pub created_unix_ms: i64,
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub local_path: String,
    pub size_bytes: i64,
    pub sha256: [u8; 32],
}

pub(crate) fn read_received(row: &Row<'_>) -> rusqlite::Result<FileReceivedRecord> {
    Ok(FileReceivedRecord {
        receipt_id: row.get(0)?,
        created_unix_ms: row.get(1)?,
        device_id: row.get(2)?,
        device_name: row.get(3)?,
        platform: row.get(4)?,
        local_path: row.get(5)?,
        size_bytes: row.get(6)?,
        sha256: row.get(7)?,
    })
}

impl SqliteFileDownloads {
    pub fn record_received(&self, record: FileReceivedRecord) -> Result<(), StoreError> {
        self.database.runtime()?.write_blocking(move|db|{
            let transaction = db.unchecked_transaction()?;
            transaction.execute("INSERT INTO station_file_received
              (receipt_id,created_unix_ms,device_id,device_name,platform,local_path,size_bytes,sha256)
              VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",params![record.receipt_id,record.created_unix_ms,record.device_id,record.device_name,record.platform,record.local_path,record.size_bytes,record.sha256])?;
            transaction.execute("DELETE FROM station_file_transfer WHERE id=?1", [&record.receipt_id])?;
            transaction.commit()
        })?;
        Ok(())
    }
    pub fn received(&self, id: &str) -> Result<Option<FileReceivedRecord>, StoreError> {
        let id = id.to_owned();
        Ok(self.database.runtime()?.read_blocking(move|db|{
            db.query_row("SELECT receipt_id,created_unix_ms,device_id,device_name,platform,local_path,size_bytes,sha256
                FROM station_file_received WHERE receipt_id=?1",[id],read_received).optional()
        })?)
    }
}
