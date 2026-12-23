mod ai_services;
use polar_station_settings::ai_services::ServiceScope;
use polar_station_settings::{SettingsSectionUpdateV1, SettingsV1, ValidationError};
use crate::{read_document, write_document, HostDatabase, HostDocument};
use rusqlite::{Connection, TransactionBehavior};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct SettingsRepository {
    database: HostDatabase,
    service_scope: Option<ServiceScope>,
}

impl SettingsRepository {
    pub fn load_columbus_prompt(&self) -> Result<polar_station_settings::ColumbusPromptSettings, RepositoryError> {
        use std::io::Read;
        let mut settings: polar_station_settings::ColumbusPromptSettings = self.load_module(HostDocument::ColumbusPrompt)?;
        if settings.revision == 0 {
            let file = self.path().with_file_name("columbus").join("review-prompt.md");
            match std::fs::File::open(file) {
                Ok(file) => {
                    let mut prompt = String::new();
                    file.take(16385).read_to_string(&mut prompt)?;
                    settings.instruction = Some(prompt);
                    settings.validate()?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(settings)
    }

    pub fn update_columbus_prompt(&self, expected_revision: u64, instruction: Option<String>) -> Result<polar_station_settings::ColumbusPromptSettings, UpdateError> {
        self.update_module(HostDocument::ColumbusPrompt, expected_revision,
            polar_station_settings::ColumbusPromptSettings {revision: expected_revision, instruction})
    }

    pub fn load_voice(&self) -> Result<polar_dictate::VoiceSettings, RepositoryError> {
        let mut value: polar_dictate::VoiceSettings = self.load_module(HostDocument::Voice)?;
        value.set_output_mode(value.mode());
        Ok(value)
    }
    pub fn update_voice(
        &self,
        expected_revision: u64,
        mut value: polar_dictate::VoiceSettings,
    ) -> Result<polar_dictate::VoiceSettings, UpdateError> {
        value.set_output_mode(value.mode());
        self.update_module(HostDocument::Voice, expected_revision, value)
    }

    /// Change only the selected mode; concurrent edits retain the existing revision guard.
    pub fn update_voice_mode(
        &self,
        expected_revision: u64,
        mode: polar_dictate::TranscriptionMode,
    ) -> Result<polar_dictate::VoiceSettings, UpdateError> {
        let mut value = self.load_voice()?;
        if value.revision != expected_revision {
            return Err(UpdateError::RevisionConflict {
                current_revision: value.revision,
            });
        }
        value.transcription_mode = mode;
        self.update_voice(expected_revision, value)
    }

    pub fn load_message_connectors(
        &self,
    ) -> Result<polar_station_settings::MessageConnectorSettingsV1, RepositoryError> {
        self.load_module(HostDocument::MessageConnectors)
    }
    pub fn update_message_connectors(
        &self,
        expected_revision: u64,
        settings: polar_station_settings::MessageConnectorSettingsV1,
    ) -> Result<polar_station_settings::MessageConnectorSettingsV1, UpdateError> {
        self.update_module(HostDocument::MessageConnectors, expected_revision, settings)
    }
    pub fn load_codex_control(&self) -> Result<polar_station_settings::CodexControlSettingsV1, RepositoryError> {
        self.load_module(HostDocument::CodexControl)
    }

    pub fn update_codex_control(
        &self,
        expected_revision: u64,
        settings: polar_station_settings::CodexControlSettingsV1,
    ) -> Result<polar_station_settings::CodexControlSettingsV1, UpdateError> {
        self.update_module(HostDocument::CodexControl, expected_revision, settings)
    }

    pub fn load_imessage_sender(&self) -> Result<polar_station_settings::ImessageSenderSettingsV1, RepositoryError> {
        self.load_module(HostDocument::ImessageSender)
    }

    pub fn update_imessage_sender(
        &self,
        expected_revision: u64,
        settings: polar_station_settings::ImessageSenderSettingsV1,
    ) -> Result<polar_station_settings::ImessageSenderSettingsV1, UpdateError> {
        self.update_module(HostDocument::ImessageSender, expected_revision, settings)
    }

    fn load_module<T: ControlDocument>(
        &self,
        document: HostDocument,
    ) -> Result<T, RepositoryError> {
        self.database
            .runtime()?
            .read_blocking(move |connection| Ok(load_control_document(connection, document)))?
    }

    fn update_module<T: ControlDocument>(
        &self,
        document: HostDocument,
        expected_revision: u64,
        mut value: T,
    ) -> Result<T, UpdateError> {
        value.normalize_legacy();
        value.validate()?;
        self.database
            .runtime()
            .map_err(RepositoryError::from)?
            .write_blocking(move |connection| {
                Ok((|| {
                    let transaction = connection
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(RepositoryError::from)?;
                    let current: T = load_control_document(&transaction, document)?;
                    if current.revision() != expected_revision {
                        return Err(UpdateError::RevisionConflict {
                            current_revision: current.revision(),
                        });
                    }
                    value.validate_update(&current)?;
                    value.set_revision(
                        expected_revision
                            .checked_add(1)
                            .ok_or(RepositoryError::RevisionExhausted)?,
                    );
                    if value.invalidates_codex_bindings(&current)
                        && !crate::advance_codex_binding_revisions(
                            &transaction,
                        )
                        .map_err(RepositoryError::from)?
                    {
                        return Err(RepositoryError::RevisionExhausted.into());
                    }
                    write_document(
                        &transaction,
                        document,
                        &serde_json::to_vec(&value).map_err(RepositoryError::from)?,
                    )
                    .map_err(RepositoryError::from)?;
                    transaction.commit().map_err(RepositoryError::from)?;
                    Ok(value)
                })())
            })
            .map_err(RepositoryError::from)?
    }
    pub fn new(path: PathBuf) -> Self {
        Self::from_database(HostDatabase::new(path))
    }
    pub fn from_database(database: HostDatabase) -> Self {
        Self { database, service_scope: None }
    }
    pub fn shared_database(&self) -> HostDatabase {
        self.database.clone()
    }
    pub fn path(&self) -> &Path {
        self.database.path()
    }

    pub fn load_or_initialize(&self) -> Result<SettingsV1, RepositoryError> {
        self.database
            .runtime()?
            .write_blocking(|connection| Ok(initialize(connection)))?
    }

    pub fn load(&self) -> Result<Option<SettingsV1>, RepositoryError> {
        self.database
            .runtime()?
            .read_blocking(|connection| Ok(load(connection)))?
    }

    /// Desktop-wide scalar preference: update inside the existing transaction
    /// without replacing sections edited by another window.
    pub fn set_new_codex_yolo(&self, yolo: bool) -> Result<bool, RepositoryError> {
        self.database.runtime()?.write_blocking(move |connection| Ok((|| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut settings = load(&transaction)?.unwrap_or_default();
            if settings.session_creation.yolo != yolo {
                settings.session_creation.yolo = yolo;
                settings.revision = settings.revision.checked_add(1)
                    .ok_or(RepositoryError::RevisionExhausted)?;
                save(&transaction, &settings)?;
            }
            transaction.commit()?;
            Ok(yolo)
        })()))?
    }

    pub fn save_codex_template(&self, template: polar_station_settings::CodexSessionTemplateV1) -> Result<Option<Vec<polar_station_settings::CodexSessionTemplateV1>>, RepositoryError> {
        template.validate()?;
        self.database.runtime()?.write_blocking(move |connection| Ok((|| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut settings = load(&transaction)?.unwrap_or_default();
            if settings.session_creation.codex_templates.iter().any(|saved| {
                saved.execution_target_id == template.execution_target_id
                    && saved.endpoint_id == template.endpoint_id
                    && saved.name == template.name
            }) {
                return Ok(None);
            }
            settings.session_creation.codex_templates.push(template);
            settings.revision = settings.revision.checked_add(1).ok_or(RepositoryError::RevisionExhausted)?;
            save(&transaction, &settings)?;
            transaction.commit()?;
            Ok(Some(settings.session_creation.codex_templates))
        })()))?
    }

    pub fn update_section(
        &self,
        expected_revision: u64,
        update: SettingsSectionUpdateV1,
    ) -> Result<SettingsV1, UpdateError> {
        let scope = self.service_scope.clone();
        self.database
            .runtime()
            .map_err(RepositoryError::from)?
            .write_blocking(move |connection| {
                Ok(update_settings(connection, expected_revision, update, scope.as_ref()))
            })
            .map_err(RepositoryError::from)?
    }
}

// Closed implementation for registered module documents; no arbitrary keys.
trait ControlDocument:
    serde::Serialize + serde::de::DeserializeOwned + Default + Send + 'static
{
    fn normalize_legacy(&mut self) {}
    fn validate_update(&self, _previous: &Self) -> Result<(), ValidationError> { Ok(()) }
    fn validate(&self) -> Result<(), ValidationError>;
    fn revision(&self) -> u64;
    fn set_revision(&mut self, revision: u64);
    fn invalidates_codex_bindings(&self, _previous: &Self) -> bool {
        false
    }
}

impl ControlDocument for polar_station_settings::ColumbusPromptSettings {
    fn validate(&self) -> Result<(), ValidationError> { self.validate() }
    fn revision(&self) -> u64 { self.revision }
    fn set_revision(&mut self, revision: u64) { self.revision = revision; }
}

impl ControlDocument for polar_dictate::VoiceSettings {
    fn validate_update(&self, previous: &Self) -> Result<(), ValidationError> {
        if (self.profiles.bindings.is_some() || previous.profiles.bindings.is_some()) && self.profiles != previous.profiles {
            return Err(ValidationError::Services("Select a profile through AI services".into()));
        }
        Ok(())
    }
    fn validate(&self) -> Result<(), ValidationError> {
        self.validate()
            .map_err(|e| ValidationError::Voice(e.to_string()))
    }
    fn revision(&self) -> u64 {
        self.revision
    }
    fn set_revision(&mut self, revision: u64) {
        self.revision = revision;
    }
}
impl ControlDocument for polar_station_settings::CodexControlSettingsV1 {
    fn normalize_legacy(&mut self) {
        if !self.enabled {
            self.enabled = true;
            self.telegram.enabled = false;
            self.imessage_enabled = false;
        }
    }

    fn invalidates_codex_bindings(&self, previous: &Self) -> bool {
        self.telegram != previous.telegram
            || self.imessage_enabled != previous.imessage_enabled
            || self.imessage_sender != previous.imessage_sender
            || self.host_connections != previous.host_connections
    }
    fn validate(&self) -> Result<(), ValidationError> {
        self.validate()
    }
    fn revision(&self) -> u64 {
        self.revision
    }
    fn set_revision(&mut self, revision: u64) {
        self.revision = revision;
    }
}
impl ControlDocument for polar_station_settings::ImessageSenderSettingsV1 {
    fn validate(&self) -> Result<(), ValidationError> {
        self.validate()
    }
    fn revision(&self) -> u64 {
        self.revision
    }
    fn set_revision(&mut self, revision: u64) {
        self.revision = revision;
    }
}
impl ControlDocument for polar_station_settings::MessageConnectorSettingsV1 {
    fn validate(&self) -> Result<(), ValidationError> {
        self.validate()
    }
    fn revision(&self) -> u64 {
        self.revision
    }
    fn set_revision(&mut self, revision: u64) {
        self.revision = revision;
    }
}
fn load_control_document<T: ControlDocument>(
    connection: &Connection,
    document: HostDocument,
) -> Result<T, RepositoryError> {
    let mut value: T = read_document(connection, document)?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()?
        .unwrap_or_default();
    value.normalize_legacy();
    value.validate()?;
    Ok(value)
}

fn initialize(connection: &mut Connection) -> Result<SettingsV1, RepositoryError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let settings = match load(&transaction)? {
        Some(settings) => settings,
        None => {
            let settings = SettingsV1::default();
            save(&transaction, &settings)?;
            settings
        }
    };
    transaction.commit()?;
    Ok(settings)
}

fn update_settings(
    connection: &mut Connection,
    expected_revision: u64,
    update: SettingsSectionUpdateV1,
    scope: Option<&ServiceScope>,
) -> Result<SettingsV1, UpdateError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(RepositoryError::from)?;
    let mut settings = load(&transaction)?.unwrap_or_default();
    if settings.revision != expected_revision {
        return Err(UpdateError::RevisionConflict {
            current_revision: settings.revision,
        });
    }
    if let SettingsSectionUpdateV1::SessionSummary(next) = &update {
        if next.enabled || next.model != settings.session_summary.model {
            if let Some(model)=&next.model {
                ai_services::validate_summary(&transaction,model,scope)?;
            }
        }
    }
    update.apply(&mut settings)?;
    settings.revision = settings
        .revision
        .checked_add(1)
        .ok_or(RepositoryError::RevisionExhausted)?;
    save(&transaction, &settings)?;
    transaction.commit().map_err(RepositoryError::from)?;
    Ok(settings)
}

fn load(connection: &Connection) -> Result<Option<SettingsV1>, RepositoryError> {
    read_document(connection, HostDocument::Settings)?
        .map(|bytes| {
            let settings: SettingsV1 = serde_json::from_slice(&bytes)?;
            settings.validate()?;
            Ok(settings)
        })
        .transpose()
}

fn save(connection: &Connection, settings: &SettingsV1) -> Result<(), RepositoryError> {
    settings.validate()?;
    write_document(
        connection,
        HostDocument::Settings,
        &serde_json::to_vec(settings)?,
    )?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum RepositoryError {
    #[error(transparent)]
    PromptFile(#[from] std::io::Error),
    #[error("settings revision is exhausted")]
    RevisionExhausted,
    #[error(transparent)]
    Validation(#[from] ValidationError),
    #[error(transparent)]
    Store(#[from] crate::StoreError),
    #[error(transparent)]
    Runtime(#[from] polar_sqlite_runtime::SqliteRuntimeError),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    InvalidDocument(#[from] serde_json::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("settings changed; current revision is {current_revision}")]
    RevisionConflict { current_revision: u64 },
    #[error(transparent)]
    Repository(#[from] RepositoryError),
    #[error(transparent)]
    Validation(#[from] ValidationError),
}
