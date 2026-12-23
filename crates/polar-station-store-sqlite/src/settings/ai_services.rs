use super::*;
use polar_dictate::{TranscriptionMode, VoiceSettings};
use polar_station_settings::ai_services::{summary_binding, Catalog, Services};

fn invalid(message: impl Into<String>) -> RepositoryError {
    ValidationError::Services(message.into()).into()
}

// Never store the secret. A backup opened at a different path must not
// invalidate a credential in the original database's platform keyring.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyStage {
    scope: ServiceScope,
    database: PathBuf,
    account: String,
}

fn clear_stage(db: &Connection, marker: &[u8]) -> Result<(), RepositoryError> {
    let removed = db.execute(
        "DELETE FROM station_document WHERE key=?1 AND payload=?2",
        rusqlite::params![HostDocument::AiServiceKeyStage.key(), marker],
    )?;
    if removed != 1 {
        return Err(invalid("The staged API key changed"));
    }
    Ok(())
}

fn catalog(
    db: &Connection,
    voice: &VoiceSettings,
    scope: Option<&ServiceScope>,
) -> Result<Catalog, RepositoryError> {
    let scope = scope
        .filter(|s| !s.owner.trim().is_empty() && !s.host_id.trim().is_empty())
        .ok_or_else(|| invalid("AI services require an authenticated Host owner"))?;
    match (
        read_document(db, HostDocument::AiServices)?,
        &voice.profiles.bindings,
    ) {
        (None, None) => Catalog::legacy(&voice.profiles, scope).map_err(invalid),
        (Some(bytes), Some(_)) => {
            let catalog: Catalog = serde_json::from_slice(&bytes)?;
            if catalog.scope != *scope {
                return Err(invalid(
                    "AI services belong to a different backend or owner",
                ));
            }
            catalog.validate().map_err(invalid)?;
            Ok(catalog)
        }
        _ => Err(invalid(
            "Incomplete AI services migration. Restore the matching configuration.",
        )),
    }
}

fn read(
    db: &Connection,
    scope: Option<&ServiceScope>,
) -> Result<(Services, VoiceSettings), RepositoryError> {
    let voice: VoiceSettings = load_control_document(db, HostDocument::Voice)?;
    let settings = load(db)?.unwrap_or_default();
    Ok((
        Services {
            catalog: catalog(db, &voice, scope)?,
            selection: voice
                .profiles
                .selection()
                .map_err(|e| invalid(e.to_string()))?,
            voice_revision: voice.revision,
            summary: settings.session_summary,
            settings_revision: settings.revision,
        },
        voice,
    ))
}

pub(super) fn validate_summary(
    db: &Connection,
    value: &str,
    scope: Option<&ServiceScope>,
) -> Result<(), RepositoryError> {
    if value.starts_with("adam:") {
        let binding =
            summary_binding(value).ok_or_else(|| invalid("Invalid summary profile version"))?;
        let voice = load_control_document(db, HostDocument::Voice)?;
        catalog(db, &voice, scope)?
            .resolve(&binding, false)
            .map_err(invalid)?;
    }
    Ok(())
}

impl SettingsRepository {
    pub fn with_service_scope(mut self, scope: ServiceScope) -> Self {
        self.service_scope = Some(scope);
        self
    }

    pub fn service_owner(&self) -> Option<&str> {
        self.service_scope.as_ref().map(|s| s.owner.as_str())
    }

    /// A read never upgrades a legacy database.
    pub fn services(&self) -> Result<Services, RepositoryError> {
        let scope = self.service_scope.clone();
        self.database.runtime()?.read_blocking(move |db| {
            let tx = db.unchecked_transaction()?;
            let result = read(&tx, scope.as_ref()).map(|(state, _)| state);
            tx.commit()?;
            Ok(result)
        })?
    }

    fn key_marker(&self, account: &str) -> Result<Vec<u8>, RepositoryError> {
        Ok(serde_json::to_vec(&KeyStage {
            scope: self
                .service_scope
                .clone()
                .ok_or_else(|| invalid("No service owner"))?,
            database: self.path().canonicalize()?,
            account: account.to_owned(),
        })?)
    }

    /// The Host serializes recovery and keyring writes for this database.
    /// Never overwrite a marker, even when the previous owner differs.
    pub fn stage_service_key(&self, account: &str) -> Result<(), RepositoryError> {
        let marker = self.key_marker(account)?;
        self.database.runtime()?.write_blocking(move |db| {
            db.execute(
                "INSERT INTO station_document(key,payload) VALUES (?1,?2)",
                rusqlite::params![HostDocument::AiServiceKeyStage.key(), marker],
            )
        })?;
        Ok(())
    }

    pub fn staged_service_key(&self) -> Result<Option<String>, RepositoryError> {
        let bytes = self
            .database
            .runtime()?
            .read_blocking(|db| read_document(db, HostDocument::AiServiceKeyStage))?;
        let Some(bytes) = bytes else { return Ok(None) };
        let stage: KeyStage = serde_json::from_slice(&bytes)?;
        if self.key_marker(&stage.account)? != bytes {
            return Err(invalid(
                "Staged API key belongs to another Host or database",
            ));
        }
        Ok(Some(stage.account))
    }

    pub fn clear_staged_service_key(&self, account: &str) -> Result<(), RepositoryError> {
        let marker = self.key_marker(account)?;
        self.database
            .runtime()?
            .write_blocking(move |db| Ok(clear_stage(db, &marker)))?
    }

    /// The summary selection is changed only by SettingsSectionUpdateV1. The
    /// version guard includes it because the user may be reviewing affected uses.
    pub fn save_services(&self, next: Services) -> Result<Services, UpdateError> {
        self.commit_services(next, None)
    }

    pub fn save_services_with_key(
        &self,
        next: Services,
        account: &str,
    ) -> Result<Services, UpdateError> {
        if !next
            .catalog
            .connections
            .iter()
            .any(|c| c.credential_ref.as_deref() == Some(account))
        {
            return Err(invalid("The new connection does not reference its staged key").into());
        }
        self.commit_services(next, Some(self.key_marker(account)?))
    }

    fn commit_services(
        &self,
        next: Services,
        marker: Option<Vec<u8>>,
    ) -> Result<Services, UpdateError> {
        let scope = self.service_scope.clone();
        self.database
            .runtime()
            .map_err(RepositoryError::from)?
            .write_blocking(move |db| Ok(commit(db, next, scope.as_ref(), marker.as_deref())))
            .map_err(RepositoryError::from)?
    }
}

fn commit(
    db: &mut Connection,
    mut next: Services,
    scope: Option<&ServiceScope>,
    marker: Option<&[u8]>,
) -> Result<Services, UpdateError> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(RepositoryError::from)?;
    let (current, mut voice) = read(&tx, scope)?;
    for (expected, current_revision) in [
        (next.catalog.revision, current.catalog.revision),
        (next.voice_revision, current.voice_revision),
        (next.settings_revision, current.settings_revision),
    ] {
        if expected != current_revision {
            return Err(UpdateError::RevisionConflict { current_revision });
        }
    }
    if next.summary != current.summary {
        return Err(invalid("Use the summary settings to change summaries").into());
    }
    current
        .catalog
        .validate_successor(&next.catalog)
        .map_err(invalid)?;
    for (selected, previous, asr) in [
        (&next.selection.asr, &current.selection.asr, true),
        (&next.selection.editing, &current.selection.editing, false),
    ] {
        if let Some(binding) = selected {
            if selected != previous {
                next.catalog.resolve(binding, asr).map_err(invalid)?;
            }
        }
    }
    if next.selection.asr.is_some() {
        voice.transcription_mode = TranscriptionMode::Segmented;
    }
    // This marker is rejected by older readers instead of defaulting to account APIs.
    *voice.profiles = Default::default();
    voice.profiles.bindings = Some(next.selection.clone());
    voice.revision = voice
        .revision
        .checked_add(1)
        .ok_or(RepositoryError::RevisionExhausted)?;
    voice.validate().map_err(|e| invalid(e.to_string()))?;
    next.voice_revision = voice.revision;
    next.catalog.revision = next
        .catalog
        .revision
        .checked_add(1)
        .ok_or(RepositoryError::RevisionExhausted)?;
    let write = |doc, bytes: Result<Vec<u8>, serde_json::Error>| -> Result<(), RepositoryError> {
        write_document(&tx, doc, &bytes?)?;
        Ok(())
    };
    write(HostDocument::AiServices, serde_json::to_vec(&next.catalog))?;
    write(HostDocument::Voice, serde_json::to_vec(&voice))?;
    if let Some(marker) = marker {
        clear_stage(&tx, marker)?;
    }
    tx.commit().map_err(RepositoryError::from)?;
    Ok(next)
}
