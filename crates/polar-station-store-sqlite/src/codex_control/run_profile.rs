use super::{SqliteCodexStore, StoreError};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

impl SqliteCodexStore {
    pub fn profile_preference(
        &self,
        target: &str,
        provider: &str,
    ) -> Result<Option<String>, StoreError> {
        let key = [target.to_owned(), provider.to_owned()];
        Ok(self.database.runtime()?.read_blocking(move|db|db.query_row(
            "SELECT name FROM station_codex_profile_preference WHERE execution_target_id=?1 AND provider_id=?2",
            key,|r|r.get(0)).optional())?)
    }
    pub fn remember_profile(
        &self,
        target: &str,
        provider: &str,
        name: Option<&str>,
    ) -> Result<(), StoreError> {
        let key = [target.to_owned(), provider.to_owned()];
        let name = name.map(str::to_owned);
        Ok(self.database.runtime()?.write_blocking(move|db|{
            if let Some(name)=name{
                db.execute("INSERT INTO station_codex_profile_preference VALUES(?1,?2,?3)
                    ON CONFLICT(execution_target_id,provider_id) DO UPDATE SET name=excluded.name",
                    params![key[0],key[1],name])?;
            }else{
                db.execute("DELETE FROM station_codex_profile_preference WHERE execution_target_id=?1 AND provider_id=?2",key)?;
            }
            Ok(())
        })?)
    }
    pub fn thread_profile(
        &self,
        owner: &str,
        endpoint: &str,
        thread: &str,
    ) -> Result<Option<String>, StoreError> {
        let key = [owner.to_owned(), endpoint.to_owned(), thread.to_owned()];
        Ok(self.database.runtime()?.read_blocking(move|db|db.query_row(
            "SELECT p.settings_json FROM station_agent_session a JOIN station_codex_thread_profile p ON a.id=p.agent_session_id
            WHERE a.kind='codex' AND a.owner_host_id=?1 AND a.endpoint_id=?2 AND a.thread_id=?3",
            key,|r|r.get(0)).optional())?)
    }
    pub fn save_thread_profile(
        &self,
        owner: &str,
        endpoint: &str,
        thread: &str,
        settings: String,
    ) -> Result<(), StoreError> {
        let key = [owner.to_owned(), endpoint.to_owned(), thread.to_owned()];
        Ok(self.database.runtime()?.write_blocking(move|db|{
            let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute("INSERT INTO station_agent_session(kind,owner_host_id,endpoint_id,thread_id)
                VALUES('codex',?1,?2,?3) ON CONFLICT DO NOTHING",key.clone())?;
            tx.execute("INSERT INTO station_codex_thread_profile(agent_session_id,settings_json)
                SELECT id,?4 FROM station_agent_session WHERE kind='codex' AND owner_host_id=?1 AND endpoint_id=?2 AND thread_id=?3
                ON CONFLICT(agent_session_id) DO UPDATE SET settings_json=excluded.settings_json",params![key[0],key[1],key[2],settings])?;
            tx.commit()
        })?)
    }
}
