//! Thread routing never needs session presentation, credentials or history.
use super::SqliteCodexStore;
use crate::StoreError;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

// Keep the partial-index predicates literal. The same statements run in the
// read snapshot and when checking a revision again under the writer lock.
const ACTIVE: &str = "SELECT b.id, b.revision FROM station_agent_session a
    JOIN station_codex_binding b ON b.agent_session_id=a.id
    WHERE a.kind='codex' AND a.owner_host_id=?1 AND a.endpoint_id=?2 AND a.thread_id=?3
    AND b.enabled=1 LIMIT 1";
const RELEASED: &str = "SELECT b.id, b.revision FROM station_agent_session a
    JOIN station_codex_binding b ON b.agent_session_id=a.id
    WHERE a.kind='codex' AND a.owner_host_id=?1 AND a.endpoint_id=?2 AND a.thread_id=?3
    AND b.enabled=0 LIMIT 2";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadBinding {
    Active { id: String, revision: i64 },
    Released { id: String, revision: i64 },
    Ambiguous,
}

fn active(db: &Connection, key: &[String; 3]) -> rusqlite::Result<Option<(String, i64)>> {
    db.prepare_cached(ACTIVE)?
        .query_row(rusqlite::params_from_iter(key), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
}

fn lookup(db: &Connection, key: &[String; 3]) -> rusqlite::Result<Option<ThreadBinding>> {
    if let Some((id, revision)) = active(db, key)? {
        return Ok(Some(ThreadBinding::Active { id, revision }));
    }
    let mut stmt = db.prepare_cached(RELEASED)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(key))?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let released = ThreadBinding::Released {
        id: row.get(0)?,
        revision: row.get(1)?,
    };
    Ok(Some(if rows.next()?.is_some() {
        ThreadBinding::Ambiguous
    } else {
        released
    }))
}

impl SqliteCodexStore {
    /// Incoming replies may only target the single active destination.
    pub fn active_thread_binding(
        &self,
        owner: &str,
        endpoint: &str,
        thread: &str,
    ) -> Result<Option<(String, i64)>, StoreError> {
        let key = [owner, endpoint, thread].map(str::to_owned);
        Ok(self
            .database
            .runtime()?
            .read_blocking(move |db| active(db, &key))?)
    }

    pub fn thread_binding(
        &self,
        owner: &str,
        endpoint: &str,
        thread: &str,
    ) -> Result<Option<ThreadBinding>, StoreError> {
        let key = [owner, endpoint, thread].map(str::to_owned);
        Ok(self.database.runtime()?.read_blocking(move |db| {
            let tx = db.unchecked_transaction()?;
            let result = lookup(&tx, &key)?;
            tx.commit()?;
            Ok(result)
        })?)
    }

    /// Recheck the exact pre-RPC decision. A changed revision, replacement or
    /// second released candidate cannot be silently accepted after the await.
    pub fn transition_thread_binding(
        &self,
        owner: &str,
        endpoint: &str,
        thread: &str,
        expected: ThreadBinding,
    ) -> Result<bool, StoreError> {
        let (id, revision, enable) = match &expected {
            ThreadBinding::Active { id, revision } => (id.clone(), *revision, false),
            ThreadBinding::Released { id, revision } => (id.clone(), *revision, true),
            ThreadBinding::Ambiguous => return Ok(false),
        };
        let key = [owner, endpoint, thread].map(str::to_owned);
        let changed = self.database.runtime()?.write_blocking(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if lookup(&tx, &key)?.as_ref() != Some(&expected) {
                return Ok(None);
            }
            if tx.execute(
                "UPDATE station_codex_binding SET enabled=?1, revision=revision+1
                WHERE id=?2 AND revision=?3 AND revision<9223372036854775807 AND enabled<>?1",
                params![enable, id, revision],
            )? != 1
            {
                return Ok(None);
            }
            tx.commit()?;
            Ok(Some(id))
        })?;
        if let Some(id) = changed {
            self.transient
                .lock()
                .map_err(|_| StoreError::Poisoned)?
                .remove(&id);
            return Ok(true);
        }
        Ok(false)
    }
}


