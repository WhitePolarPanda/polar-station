//! The runtime document holds revision metadata. Terminals reference shared conversations.
pub(crate) mod ssh_setup;
use polar_station_store_sqlite::{read_document, write_document, HostDatabase, HostDocument};
use polar_station_workspace::SessionRuntimeState;
use rusqlite::TransactionBehavior;

#[derive(Debug, Clone)]
pub struct SessionStore {
    database: HostDatabase,
}

pub(super) struct SessionOperationProgress {
    pub target: Option<String>,
    pub endpoint: Option<String>,
    pub thread: Option<String>,
    pub stage: String,
}
fn restore_key(record: &polar_station_workspace::ManagedSessionRecord) -> String {
    format!("command-restore/{}/{}", record.id, record.server_generation)
}

fn runtime_metadata(state: &SessionRuntimeState) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "schema_version":state.schema_version, "revision":state.revision,
        "operation_receipts":state.operation_receipts,
    }))
    .expect("Session metadata serializes")
}
impl SessionStore {
    pub fn from_database(database: HostDatabase) -> Self {
        Self { database }
    }
    pub(super) fn settings_repository(&self) -> polar_station_store_sqlite::SettingsRepository {
        polar_station_store_sqlite::SettingsRepository::from_database(self.database.clone())
    }
    
    pub fn load_runtime_or_initialize(&self) -> anyhow::Result<SessionRuntimeState> {
        self.database
            .runtime()?
            .write_blocking(|connection| {
                let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let mut state: SessionRuntimeState = if let Some(bytes) =
                    read_document(&tx, HostDocument::SessionRuntime)?
                {
                    serde_json::from_slice(&bytes)
                        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?
                } else {
                    let state = SessionRuntimeState::new();
                    write_document(&tx, HostDocument::SessionRuntime, &runtime_metadata(&state))?;
                    state
                };
                if !state.sessions.is_empty() {
                    return Err(rusqlite::Error::InvalidQuery);
                }
                {
                    let mut rows = tx.prepare_cached(
                        "SELECT record FROM station_terminal_record ORDER BY ordinal",
                    )?;
                    for record in rows.query_map([], |row| row.get::<_, String>(0))? {
                        state.sessions.push(
                            serde_json::from_str(&record?).map_err(|e| {
                                rusqlite::Error::ToSqlConversionFailure(Box::new(e))
                            })?,
                        );
                    }
                }
                state
                    .validate()
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                tx.commit()?;
                Ok(state)
            })
            .map_err(Into::into)
    }
    pub(super) fn admit_operation(
        &self,
        key: String,
        fingerprint: String,
    ) -> anyhow::Result<super::session_lifecycle::OperationAdmission> {
        use super::session_lifecycle::OperationAdmission;
        Ok(self.database.runtime()?.write_blocking(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let inserted = tx.execute("INSERT INTO station_session_operation(operation_key,fingerprint,stage,updated_ms) VALUES(?1,?2,'admitted',unixepoch('subsec')*1000) ON CONFLICT(operation_key) DO NOTHING", (&key,&fingerprint))?;
            let result = if inserted == 1 { OperationAdmission::Started } else {
                let (old, response): (String,Option<String>) = tx.query_row("SELECT fingerprint,response FROM station_session_operation WHERE operation_key=?1",[key],|r| Ok((r.get(0)?,r.get(1)?)))?;
                if old != fingerprint { OperationAdmission::Conflict } else { response.map_or(OperationAdmission::Unknown,OperationAdmission::Completed) }
            };
            tx.commit()?;
            Ok(result)
        })?)
    }
    pub(super) fn interrupt_previous_operations(&self) -> anyhow::Result<()> {
        self.database.runtime()?.write_blocking(|db| {
            db.execute("UPDATE station_session_operation SET status='interrupted' WHERE status='running' AND response IS NULL",[])?;
            Ok(())
        })?;
        Ok(())
    }
    pub(super) fn operation_step(
        &self,
        key: String,
        stage: String,
        target: Option<String>,
        endpoint: Option<String>,
        thread: Option<String>,
        terminal: Option<String>,
    ) -> anyhow::Result<()> {
        self.database.runtime()?.write_blocking(move |db| {
            db.execute("UPDATE station_session_operation SET stage=?2, updated_ms=unixepoch('subsec')*1000,target_id=coalesce(?3,target_id),endpoint_id=coalesce(?4,endpoint_id),thread_id=coalesce(?5,thread_id),terminal_id=coalesce(?6,terminal_id) WHERE operation_key=?1 AND response IS NULL",rusqlite::params![key,stage,target,endpoint,thread,terminal])?;
            Ok(())
        })?;
        Ok(())
    }
    /// Called only by the live owner of this receipt after verifying its fingerprint.
    pub(super) fn resume_operation(&self, key: String) -> anyhow::Result<()> {
        Ok(self.database.runtime()?.write_blocking(move |db| {
            db.execute("UPDATE station_session_operation SET response=NULL,status='running' WHERE operation_key=?1",[key])?;
            Ok(())
        })?)
    }
    pub(super) fn operation_result(&self, key: String) -> anyhow::Result<Option<String>> {
        Ok(self.database.runtime()?.read_blocking(move |db| db.query_row(
            "SELECT response FROM station_session_operation WHERE operation_key=?1", [key], |r| r.get(0)
        ))?)
    }

    pub(super) fn operation_progress(&self, key: &str) -> anyhow::Result<SessionOperationProgress> {
        let key = key.to_owned();
        Ok(self.database.runtime()?.read_blocking(move |db| db.query_row(
            "SELECT target_id,endpoint_id,thread_id,stage FROM station_session_operation WHERE operation_key=?1",[key],
            |row|Ok(SessionOperationProgress {target:row.get(0)?,endpoint:row.get(1)?,thread:row.get(2)?,stage:row.get(3)?})
        ))?)
    }
    pub(super) fn finish_operation(&self, key: String, response: String) -> anyhow::Result<()> {
        self.database.runtime()?.write_blocking(move |db| {
            let count=db.execute("UPDATE station_session_operation SET response=?2,status=CASE WHEN json_valid(?2) AND json_extract(CASE WHEN json_valid(?2) THEN ?2 ELSE '{}' END,'$.result.type')='error' THEN 'failed' ELSE 'completed' END,updated_ms=unixepoch('subsec')*1000 WHERE operation_key=?1 AND response IS NULL",(&key,response))?;
            if count != 1 { return Err(rusqlite::Error::QueryReturnedNoRows); }
            Ok(())
        })?;
        Ok(())
    }
    #[cfg(feature = "codex-control")]
    pub(super) fn pending_codex(
        &self,
        target: &str,
        id: &str,
    ) -> anyhow::Result<Option<(String, String, String)>> {
        use rusqlite::OptionalExtension;
        let key = (target.to_owned(), id.to_owned());
        Ok(self.database.runtime()?.read_blocking(move |db| {
            db.query_row(
                "SELECT a.owner_host_id,a.endpoint_id,a.thread_id
                FROM station_terminal t JOIN station_agent_session a ON a.id=t.agent_session_id
                WHERE t.target_id=?1 AND t.id=?2 AND t.details IS NULL AND a.kind='codex'",
                key,
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
        })?)
    }

    // One durable admission per previous incarnation of each work item.
    // A process crash or lost reply cannot authorize another dispatch.
    pub(super) fn admit_restores(
        &self,
        records: &[polar_station_workspace::ManagedSessionRecord],
    ) -> anyhow::Result<Vec<bool>> {
        let intents: Vec<_> = records.iter().map(|record| (
            restore_key(record), record.execution_target_id.to_string(), record.id.to_string(),
        )).collect();
        Ok(self.database.runtime()?.write_blocking(move |connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut admitted = Vec::with_capacity(intents.len());
            {
                let mut insert = tx.prepare_cached(
                    "INSERT INTO station_session_operation(operation_key,fingerprint,stage,target_id,terminal_id,updated_ms)
                     VALUES(?1,?1,'command_restore',?2,?3,unixepoch('subsec')*1000)
                     ON CONFLICT(operation_key) DO NOTHING"
                )?;
                for intent in intents {
                    admitted.push(insert.execute(intent)? == 1);
                }
            }
            tx.commit()?;
            Ok(admitted)
        })?)
    }

    pub fn save_runtime(
        &self,
        previous: &SessionRuntimeState,
        state: &SessionRuntimeState,
    ) -> anyhow::Result<()> {
        state.validate()?;
        anyhow::ensure!(
            state.sessions.len() >= previous.sessions.len()
                && previous
                    .sessions
                    .iter()
                    .zip(&state.sessions)
                    .all(|(a, b)| a.id == b.id),
            "Terminal references must be preserved"
        );
        let changed = state
            .sessions
            .iter()
            .enumerate()
            .filter(|(i, row)| previous.sessions.get(*i) != Some(*row))
            .map(|(_, row)| serde_json::to_string(row))
            .collect::<Result<Vec<_>, _>>()?;
        let verified: Vec<_> = previous.sessions.iter().zip(&state.sessions)
            .filter(|(old, new)| old.server_generation != new.server_generation
                && new.status == polar_station_workspace::SessionRecoveryStatus::Ready
                && matches!(new.launch.process, polar_station_workspace::ProcessRestoreSpec::Command { .. }))
            .map(|(old, _)| restore_key(old)).collect();
        let bytes = runtime_metadata(state);
        self.database.runtime()?.write_blocking(move |connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            {
                let mut insert =
                    tx.prepare_cached("INSERT INTO station_terminal_record(record) VALUES(?1)")?;
                for record in changed {
                    insert.execute([record])?;
                }
            }
            if !verified.is_empty() {
                let mut finish = tx.prepare_cached(
                    "UPDATE station_session_operation SET status='completed',response='{}',updated_ms=unixepoch('subsec')*1000
                     WHERE operation_key=?1 AND stage='command_restore' AND response IS NULL"
                )?;
                for key in verified { finish.execute([key])?; }
            }
            write_document(&tx, HostDocument::SessionRuntime, &bytes)?;
            tx.commit()?;
            Ok(())
        })?;
        Ok(())
    }
}


