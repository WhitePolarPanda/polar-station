use crate::{HostDatabase, StoreError};
use polar_station_inbox::{InboxMessage, RETENTION_MS};
use rusqlite::{params, OptionalExtension};

pub struct SqliteInboxStore {
    database: HostDatabase,
}

impl SqliteInboxStore {
    pub fn from_database(database: HostDatabase) -> Result<Self, InboxStoreError> {
        database.runtime()?;
        Ok(Self { database })
    }
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self, InboxStoreError> {
        Self::from_database(HostDatabase::new(path.as_ref().to_path_buf()))
    }
    pub fn open_in_memory() -> Result<Self, InboxStoreError> {
        Self::from_database(HostDatabase::new("sqlite::memory:".into()))
    }
    pub fn save(&self, message: &InboxMessage) -> Result<(), InboxStoreError> {
        let created_at =
            i64::try_from(message.created_at_ms).map_err(|_| InboxStoreError::Timestamp)?;
        let id = message.id.as_str().to_owned();
        let payload = serde_json::to_string(message)?;
        self.database.runtime()?.write_blocking(move |connection| {
            connection.execute("INSERT INTO station_inbox_message(id,created_at_ms,payload_json) VALUES (?1,?2,?3)
                ON CONFLICT(id) DO UPDATE SET created_at_ms=excluded.created_at_ms,payload_json=excluded.payload_json",
                params![id,created_at,payload])?;
            Ok(())
        })?;
        Ok(())
    }
    pub fn page(
        &self,
        before_created_at_ms: Option<u64>,
        limit: usize,
    ) -> Result<Vec<InboxMessage>, InboxStoreError> {
        self.page_before(before_created_at_ms, None, limit)
    }

    pub fn page_before(
        &self,
        before_created_at_ms: Option<u64>,
        before_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<InboxMessage>, InboxStoreError> {
        let limit = limit.clamp(1, 200) as i64;
        let before = before_created_at_ms.and_then(|time| i64::try_from(time).ok());
        let before_id = before_id.unwrap_or("").to_owned();
        let payloads = self.database.runtime()?.read_blocking(move |connection| {
            let mut statement = connection.prepare(
                "SELECT payload_json FROM station_inbox_message
                WHERE record_kind='terminal'
                  AND created_at_ms <= COALESCE(?1,9223372036854775807)
                  AND (?1 IS NULL OR (created_at_ms,id) < (?1,?2))
                ORDER BY created_at_ms DESC,id DESC LIMIT ?3",
            )?;
            let rows = statement.query_map(params![before, before_id, limit], |row| {
                row.get::<_, String>(0)
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        payloads
            .into_iter()
            .map(|p| Ok(serde_json::from_str(&p)?))
            .collect()
    }
    pub fn get(&self, id: &str) -> Result<Option<InboxMessage>, InboxStoreError> {
        let id = id.to_owned();
        let payload = self.database.runtime()?.read_blocking(move |connection| {
            connection
                .query_row(
                    "SELECT payload_json FROM station_inbox_message WHERE id=?1 AND record_kind='terminal'",
                    [id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
        })?;
        payload.map(|p| Ok(serde_json::from_str(&p)?)).transpose()
    }
    pub fn prune(&self, now_ms: u64) -> Result<usize, InboxStoreError> {
        let cutoff = i64::try_from(now_ms.saturating_sub(RETENTION_MS))
            .map_err(|_| InboxStoreError::Timestamp)?;
        Ok(self.database.runtime()?.write_blocking(move |connection| {
            connection.execute(
                "DELETE FROM station_inbox_message WHERE created_at_ms < ?1",
                [cutoff],
            )
        })?)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InboxStoreError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Runtime(#[from] polar_sqlite_runtime::SqliteRuntimeError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("Notification scope is too large")]
    Scope,
    #[error("Inbox timestamp is outside SQLite range")]
    Timestamp,
}

pub enum Notice {
    Terminal(InboxMessage),
    Codex(polar_station_inbox::CodexCompletion),
}

pub struct NoticePage {
    pub rows: Vec<Notice>,
    pub more: bool,
    pub revision: i64,
}

// SQLite merges the ordered index seeks lazily. A global time index can
// scan every excluded owner's keys when the caller has a narrow grant.
// MobileAuthorizationV1 allows at most 128 targets (256 UNION ALL terms).
fn notice_keys(targets: usize, codex: bool) -> String {
    let mut branches = Vec::with_capacity(targets * 2);
    for index in 0..targets {
        for owner in ["''", "?4"].into_iter().take(if codex { 2 } else { 1 }) {
            branches.push(format!("SELECT id,created_at_ms FROM station_notice_key INDEXED BY station_notice_target
                WHERE target=?{} AND owner={owner} AND (created_at_ms,id)<(?1,?2) AND created_at_ms>?3",index+5));
        }
    }
    format!(
        "{} ORDER BY created_at_ms DESC,id DESC LIMIT 21",
        branches.join(" UNION ALL ")
    )
}
const NOTICE_REVISION: &str = "SELECT revision FROM station_notice_epoch WHERE singleton=1";

impl SqliteInboxStore {
    pub fn notice_revision(&self) -> Result<i64, InboxStoreError> {
        Ok(self
            .database
            .runtime()?
            .read_blocking(|db| db.query_row(NOTICE_REVISION, [], |r| r.get(0)))?)
    }

    pub fn notice_allowed(
        &self,
        owner: &str,
        targets: &[String],
        id: &str,
        now_ms: u64,
    ) -> Result<bool, InboxStoreError> {
        let targets = serde_json::to_string(targets)?;
        let owner = owner.to_owned();
        let id = id.to_owned();
        let start = i64::try_from(now_ms.saturating_sub(RETENTION_MS))
            .map_err(|_| InboxStoreError::Timestamp)?;
        Ok(self.database.runtime()?.read_blocking(move |db| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM station_notice_key WHERE id=?1 AND created_at_ms>?2
            AND target IN (SELECT value FROM json_each(?3)) AND owner=?4)",
                params![id, start, targets, owner],
                |r| r.get(0),
            )
        })?)
    }

    pub fn notice_page(
        &self,
        owner: &str,
        targets: &[String],
        before: Option<(u64, String)>,
        now_ms: u64,
    ) -> Result<NoticePage, InboxStoreError> {
        if targets.len() > 128 {
            return Err(InboxStoreError::Scope);
        }
        let targets: Vec<_> = targets
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if targets.is_empty() {
            return Ok(NoticePage {
                rows: Vec::new(),
                more: false,
                revision: self.notice_revision()?,
            });
        }
        let owner = owner.to_owned();
        let (stamp, key) = before.unwrap_or((i64::MAX as u64, String::new()));
        let stamp = i64::try_from(stamp).map_err(|_| InboxStoreError::Timestamp)?;
        let start = i64::try_from(now_ms.saturating_sub(RETENTION_MS))
            .map_err(|_| InboxStoreError::Timestamp)?;
        let (payloads, more, revision) = self.database.runtime()?.read_blocking(move |db| {
            let tx = db.unchecked_transaction()?;
            let revision = tx.query_row(NOTICE_REVISION, [], |r| r.get::<_, i64>(0))?;
            let sql = notice_keys(targets.len(), !owner.is_empty());
            let mut keys = tx.prepare(&sql)?;
            let mut arguments: Vec<&dyn rusqlite::ToSql> = vec![&stamp, &key, &start, &owner];
            arguments.extend(targets.iter().map(|target| target as &dyn rusqlite::ToSql));
            let mut ids = keys
                .query_map(arguments.as_slice(), |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let more = ids.len() > 20;
            ids.truncate(20);
            // JSON array order follows the exact SQLite key order, irrespective
            // of prefixes used by the external presentation.
            let ids = serde_json::to_string(&ids).expect("serialize notice keys");
            let mut rows = tx.prepare_cached(
                "SELECT m.record_kind,m.payload_json FROM json_each(?1) AS k
                 CROSS JOIN station_inbox_message AS m ON m.id=k.value ORDER BY k.key",
            )?;
            let values = rows
                .query_map([ids], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((values, more, revision))
        })?;
        let mut rows = Vec::with_capacity(payloads.len());
        for (kind, body) in payloads {
            rows.push(if kind == "terminal" {
                Notice::Terminal(serde_json::from_str(&body)?)
            } else {
                Notice::Codex(serde_json::from_str(&body)?)
            });
        }
        Ok(NoticePage {
            rows,
            more,
            revision,
        })
    }
}
