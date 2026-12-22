use crate::{HostDatabase, StoreError};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

#[derive(Clone)]
pub struct MobileSnapshots(HostDatabase);

impl MobileSnapshots {
    pub fn new(database: HostDatabase) -> Self {
        Self(database)
    }

    pub fn save(&self, id: String, scope: String, at: i64, notice: Option<String>, body: Vec<u8>) -> Result<(), StoreError> {
        self.0.runtime()?.write_blocking(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute("DELETE FROM station_mobile_snapshot WHERE captured_at_ms < ?1",
                [at.saturating_sub(polar_station_inbox::RETENTION_MS as i64)])?;
            tx.execute("INSERT INTO station_mobile_snapshot VALUES (?1,?2,?3,?4,?5)
                ON CONFLICT DO NOTHING", params![id, scope, at, notice, body])?;
            tx.execute("DELETE FROM station_mobile_snapshot WHERE id IN (
                SELECT id FROM station_mobile_snapshot ORDER BY captured_at_ms DESC,id DESC LIMIT -1 OFFSET 10000)", [])?;
            tx.commit()
        })?;
        Ok(())
    }

    pub fn notice(&self, id: String) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.0.runtime()?.read_blocking(move |db| {
            db.query_row("SELECT body FROM station_mobile_snapshot WHERE notice=?1",
                [id], |r| r.get(0)).optional()
        })?)
    }

    pub fn adjacent(&self, scope: String, before: Option<(i64, String, bool)>) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.0.runtime()?.read_blocking(move |db| {
            if let Some((time, id, older)) = before {
                let query = if older {
                    "SELECT body FROM station_mobile_snapshot WHERE scope=?1 AND (captured_at_ms,id)<(?2,?3)
                     ORDER BY captured_at_ms DESC,id DESC LIMIT 1"
                } else {
                    "SELECT body FROM station_mobile_snapshot WHERE scope=?1 AND (captured_at_ms,id)>(?2,?3)
                     ORDER BY captured_at_ms,id LIMIT 1"
                };
                db.query_row(query, params![scope,time,id], |r| r.get(0)).optional()
            } else {
                db.query_row("SELECT body FROM station_mobile_snapshot WHERE scope=?1
                    ORDER BY captured_at_ms DESC,id DESC LIMIT 1", [scope], |r| r.get(0)).optional()
            }
        })?)
    }
}
