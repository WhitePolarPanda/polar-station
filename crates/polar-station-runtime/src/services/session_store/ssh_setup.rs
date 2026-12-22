//! Non-secret enrollment receipts in the existing Host operation database.
use super::SessionStore;
use polar_station_protocol::{DeviceKey, MachineConnectionV1, SshRouteProfileV1};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy)]
pub(crate) enum Verification {
    Verified,
    Rejected,
    Unknown,
}

pub(crate) struct SshSetup {
    key: String,
    draft: String,
}

impl SshSetup {
    pub fn new(destination: &str, route: Option<&SshRouteProfileV1>, key: &DeviceKey) -> Self {
        let draft = serde_json::to_string(&MachineConnectionV1 {
            id: String::new(),
            display_name: destination.into(),
            destination: destination.into(),
            route_profile: route.cloned(),
            identity: Some(key.clone()),
            clear_identity: false,
            clear_address_list: false, auto_connect: None,
        })
        .expect("SSH draft serializes");
        Self {
            key: format!("ssh-setup/{:x}", Sha256::digest(draft.as_bytes())),
            draft,
        }
    }

    pub fn pending(&self, store: &SessionStore) -> anyhow::Result<Option<String>> {
        let key = self.key.clone();
        Ok(store.database.runtime()?.read_blocking(move |db| {
            db.query_row("SELECT terminal_id FROM station_session_operation WHERE operation_key=?1 AND response IS NULL", [key], |r| r.get(0)).optional()
        })?)
    }

    pub fn prepare(&self, store: &SessionStore, pane: &str) -> anyhow::Result<bool> {
        let (key, draft, pane) = (self.key.clone(), self.draft.clone(), pane.to_owned());
        Ok(store.database.runtime()?.write_blocking(move |db| Ok(db.execute(
            "INSERT INTO station_session_operation(operation_key,fingerprint,stage,updated_ms,terminal_id)
             VALUES(?1,?2,'verify_before_install',unixepoch('subsec')*1000,?3)
             ON CONFLICT(operation_key) DO UPDATE SET stage=excluded.stage,updated_ms=excluded.updated_ms,
             terminal_id=excluded.terminal_id,response=NULL,status='running'
             WHERE station_session_operation.stage='verification_failed' OR station_session_operation.response IS NOT NULL",
            (key, draft, pane))? == 1))?)
    }

    pub fn checked(
        &self,
        store: &SessionStore,
        pane: String,
        result: Verification,
    ) -> anyhow::Result<()> {
        let (stage, status, response) = match result {
            Verification::Verified => ("verified", "completed", Some("verified")),
            Verification::Rejected => ("verification_failed", "interrupted", None),
            Verification::Unknown => return Ok(()),
        };
        let key = self.key.clone();
        store.database.runtime()?.write_blocking(move |db| {
            db.execute("UPDATE station_session_operation SET stage=?3,status=?4,response=?5,updated_ms=unixepoch('subsec')*1000
                WHERE operation_key=?1 AND terminal_id=?2 AND response IS NULL",
                rusqlite::params![key, pane, stage, status, response])?;
            Ok(())
        })?;
        Ok(())
    }
}

/// The pending cleanup is visible only while this exact replacement remains saved.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SshKeyRotation {
    host_id: String,
    destination: String,
    route_profile: Option<SshRouteProfileV1>,
    pub previous: DeviceKey,
    pub replacement: DeviceKey,
}

impl SshKeyRotation {
    pub fn between(old: &MachineConnectionV1, new: &MachineConnectionV1) -> Option<Self> {
        let (previous, replacement) = (old.identity.as_ref()?, new.identity.as_ref()?);
        (old.id == new.id && old.destination == new.destination
            && old.route_profile == new.route_profile && previous.fingerprint != replacement.fingerprint)
            .then(|| Self {
                host_id: old.id.clone(), destination: old.destination.clone(),
                route_profile: old.route_profile.clone(), previous: previous.clone(),
                replacement: replacement.clone(),
            })
    }

    fn matches(&self, saved: &MachineConnectionV1) -> bool {
        self.host_id == saved.id && self.destination == saved.destination
            && self.route_profile == saved.route_profile
            && saved.identity.as_ref().is_some_and(|key| key.same_key(&self.replacement))
    }

    fn encoded(&self) -> anyhow::Result<(String, String)> {
        let receipt = serde_json::to_string(self)?;
        let key = format!("ssh-rotation/{}/{:x}", self.host_id, Sha256::digest(receipt.as_bytes()));
        Ok((key, receipt))
    }

    pub fn record(&self, store: &SessionStore) -> anyhow::Result<()> {
        let (key, receipt) = self.encoded()?;
        store.database.runtime()?.write_blocking(move |db| {
            db.execute(
                "INSERT INTO station_session_operation(operation_key,fingerprint,stage,status,updated_ms)
                 VALUES(?1,?2,'retained','running',unixepoch('subsec')*1000)
                 ON CONFLICT(operation_key) DO UPDATE SET stage='retained', status='running',
                    response=NULL, updated_ms=excluded.updated_ms",
                (key, receipt),
            )?;
            Ok(())
        })?;
        Ok(())
    }

    pub fn removed(&self, store: &SessionStore) -> anyhow::Result<()> {
        let (key, _) = self.encoded()?;
        store.database.runtime()?.write_blocking(move |db| {
            db.execute("UPDATE station_session_operation SET stage='removed',status='completed',
                response='removed',updated_ms=unixepoch('subsec')*1000 WHERE operation_key=?1", [key])?;
            Ok(())
        })?;
        Ok(())
    }

    pub fn current(store: &SessionStore, machines: &[MachineConnectionV1]) -> anyhow::Result<Vec<Self>> {
        let rows = store.database.runtime()?.read_blocking(|db| {
            let mut stmt = db.prepare("SELECT fingerprint FROM station_session_operation
                WHERE operation_key GLOB 'ssh-rotation/*' AND response IS NULL ORDER BY updated_ms DESC")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })?;
        let mut found = std::collections::HashSet::new();
        let mut result = Vec::new();
        for row in rows {
            let pending: Self = serde_json::from_str(&row)?;
            if machines.iter().any(|saved| pending.matches(saved)) && found.insert(pending.host_id.clone()) {
                result.push(pending);
            }
        }
        Ok(result)
    }

    pub fn summary(&self) -> polar_station_protocol::PreviousSshKeyV1 {
        polar_station_protocol::PreviousSshKeyV1 {
            host_id: self.host_id.clone(), destination: self.destination.clone(),
            fingerprint: self.previous.fingerprint.clone(),
        }
    }
}

impl SessionStore {
    pub(crate) fn note_ssh_setup(
        &self,
        pane: String,
        phase: polar_station_protocol::SshSetupPhaseV1,
    ) -> anyhow::Result<()> {
        use polar_station_protocol::SshSetupPhaseV1::*;
        let (next, status) = match phase {
            Running => ("terminal_running", "running"),
            Exited => ("verify_after_exit", "running"),
            Interrupted => ("verify_after_interruption", "interrupted"),
        };
        self.database.runtime()?.write_blocking(move |db| {
            db.execute("UPDATE station_session_operation SET stage=?2,status=?3,updated_ms=unixepoch('subsec')*1000
              WHERE operation_key GLOB 'ssh-setup/*' AND terminal_id=?1 AND response IS NULL
              AND (stage='verify_before_install' OR (stage='terminal_running' AND ?2!='terminal_running'))",
              (pane,next,status))?;
            Ok(())
        })?;
        Ok(())
    }

    pub(crate) fn unfinished_ssh_setups(&self) -> anyhow::Result<Vec<MachineConnectionV1>> {
        let rows = self.database.runtime()?.read_blocking(|db| {
            let mut statement = db.prepare("SELECT fingerprint FROM station_session_operation WHERE operation_key GLOB 'ssh-setup/*' AND response IS NULL ORDER BY updated_ms DESC")?;
            let rows = statement.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })?;
        Ok(rows
            .iter()
            .map(|row| serde_json::from_str(row))
            .collect::<Result<_, _>>()?)
    }
}


