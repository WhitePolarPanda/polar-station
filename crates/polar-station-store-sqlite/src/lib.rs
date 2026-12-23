//! Shared physical Host database. Domain validation stays with each caller.
use polar_sqlite_runtime::{SqliteMigration, SqliteRuntime, SqliteRuntimeConfig};
use polar_storage_migration::{MigrationDescriptor, StorageBackend, TransactionMode};
use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
mod settings;
pub use settings::{RepositoryError, SettingsRepository, UpdateError};
mod codex_control;
mod connector;
pub use connector::{ConnectorDeliveryRow, ConnectorInboundRow, ConnectorStreamRow};
mod inbox;
mod file_downloads;
mod file_received;
pub use file_received::FileReceivedRecord;
mod file_transfers;
pub use file_transfers::{FileCheckpoint, SqliteFileTransfers};
mod file_uploads;
pub use file_uploads::{FileUploadRecord, SqliteFileUploads};
pub use file_downloads::{DownloadCodexSession, FileDownloadRecord, FileDownloadStoreError, FileTransferRecord, SqliteFileDownloads};
mod learning;
mod mobile_grants;
pub mod mobile_snapshots;
pub use mobile_grants::{ActiveMobileGrant, MobileGrantRecord, SqliteMobileGrants};
pub use learning::SqliteLearningStore;
pub use codex_control::{
    advance_codex_binding_revisions, CodexBindingRow, CodexCheckpointRow,
    CodexCompletionWithNotifications, CodexNotificationRow, CodexSubmissionRow, ImessageReceiptRow,
    SqliteCodexStore, SubmissionTransition, ThreadBinding,
};
pub use inbox::{InboxStoreError, Notice, NoticePage, SqliteInboxStore};

#[derive(Clone)]
pub struct HostDatabase {
    path: PathBuf,
    runtime: Arc<Mutex<Option<SqliteRuntime>>>,
}

impl std::fmt::Debug for HostDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostDatabase")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// Closed registration of Host document owners; not caller-supplied SQL keys.
#[derive(Clone, Copy, Debug)]
pub enum HostDocument {
    ColumbusPrompt,
    Voice,
    AiServices,
    AiServiceKeyStage,
    TranscreationPreferences,
    Settings,
    SessionRuntime,
    Resources,
    FileBrowserLocation,
    FileDownloadDirectory,
    CodexControl,
    ImessageSender,
    MessageConnectors,
}

impl HostDocument {
    fn key(self) -> &'static str {
        match self {
            Self::TranscreationPreferences => "station.transcreation.preferences.v1",
            Self::ColumbusPrompt => "station.columbus.prompt.v1",
            Self::AiServices => "station.ai-services.v1",
            Self::AiServiceKeyStage => "station.ai-service-key-stage.v1",
            Self::Voice => "station.voice.v1",
            Self::Settings => "station.settings.v1",
            Self::SessionRuntime => "station.session_runtime.v1",
            Self::Resources => "station.resources.v1",
            Self::FileDownloadDirectory => "station.file_browser.download_directory.v1",
            Self::FileBrowserLocation => "station.file_browser.location.v1",
            Self::CodexControl => "station.codex_control.v1",
            Self::ImessageSender => "station.imessage_sender.v1",
            Self::MessageConnectors => "station.message_connectors.v1",
        }
    }
}

impl HostDatabase {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            runtime: Arc::new(Mutex::new(None)),
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn runtime(&self) -> Result<SqliteRuntime, StoreError> {
        let mut slot = self.runtime.lock().map_err(|_| StoreError::Poisoned)?;
        if let Some(runtime) = slot.as_ref() {
            return Ok(runtime.clone());
        }
        if self.path != Path::new("sqlite::memory:") {
            if !self.path.is_absolute() {
                return Err(StoreError::InvalidPath);
            }
            let parent = self.path.parent().ok_or(StoreError::InvalidPath)?;
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(parent)?;
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&self.path) {
                Ok(file) => file.sync_all()?,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if !fs::symlink_metadata(&self.path)?.file_type().is_file() {
                        return Err(StoreError::InvalidPath);
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        let sql = include_str!("schema.sql");
        let codex_sql = include_str!("codex_schema.sql");
        let thread_identity_sql = include_str!("codex_thread_identity.sql");
        let telegram_ack_sql = include_str!("telegram_acknowledgements.sql");
        let retention_sql = include_str!("codex_retention.sql");
        let codex_inbox_sql = include_str!("codex_inbox.sql");
        let optional_session_sql = include_str!("codex_optional_session.sql");
        let connector_sql = include_str!("connector_streams.sql");
        let direct_input_sql = include_str!("codex_direct_input.sql");
        let session_operations = include_str!("session_operations.sql");
        let mobile_grants_sql = include_str!("mobile_grants.sql");
        let mobile_snapshots_sql = include_str!("mobile_snapshots.sql");
        let received_sql = include_str!("file_received.sql");
        let file_downloads_sql = include_str!("file_downloads.sql");
        let identity_sql = include_str!("session_identity.sql");
        let disabled_thread_sql = include_str!("codex_disabled_thread.sql");
        let notice_sql = include_str!("notice_index.sql");
        let notice_scope_sql = include_str!("notice_scope.sql");
        let codex_profiles = include_str!("codex_profiles.sql");
        let transfers_sql = include_str!("file_transfers.sql");
        let file_uploads_sql = include_str!("file_uploads.sql");
        let runtime =
            SqliteRuntime::open(
                &self.path,
                SqliteRuntimeConfig {
                    reader_workers: 1,
                    ..Default::default()
                },
                vec![
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 1,
                        name: "initial".into(),
                        path: "crates/polar-station-store-sqlite/src/schema.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 2,
                        name: "codex-control-and-channels".into(),
                        path: "crates/polar-station-store-sqlite/src/codex_schema.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(codex_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql: codex_sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 3,
                        name: "codex-stable-thread-identity".into(),
                        path: "crates/polar-station-store-sqlite/src/codex_thread_identity.sql"
                            .into(),
                        sha256: format!("{:x}", Sha256::digest(thread_identity_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql: thread_identity_sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 4,
                        name: "telegram-acknowledgements".into(),
                        path: "crates/polar-station-store-sqlite/src/telegram_acknowledgements.sql"
                            .into(),
                        sha256: format!("{:x}", Sha256::digest(telegram_ack_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql: telegram_ack_sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 5,
                        name: "codex-resolved-history-retention".into(),
                        path: "crates/polar-station-store-sqlite/src/codex_retention.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(retention_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql: retention_sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 6,
                        name: "codex-inbox-origin".into(),
                        path: "crates/polar-station-store-sqlite/src/codex_inbox.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(codex_inbox_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql: codex_inbox_sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 7,
                        name: "codex-optional-tmux-association".into(),
                        path: "crates/polar-station-store-sqlite/src/codex_optional_session.sql"
                            .into(),
                        sha256: format!("{:x}", Sha256::digest(optional_session_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql: optional_session_sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(), version: 8,
                        name: "connector-streams".into(),
                        path: "crates/polar-station-store-sqlite/src/connector_streams.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(connector_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql:connector_sql, post_apply:None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 9,
                        name: "codex-immediate-input".into(),
                        path: "crates/polar-station-store-sqlite/src/codex_direct_input.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(direct_input_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql: direct_input_sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite,
                        component: "station-host".into(),
                        version: 10,
                        name: "mobile-grants".into(),
                        path: "crates/polar-station-store-sqlite/src/mobile_grants.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(mobile_grants_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    },
                    sql: mobile_grants_sql,
                    post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 11,
                        name: "session-operation-recovery".into(),
                        path: "crates/polar-station-store-sqlite/src/session_operations.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(session_operations.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: session_operations, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 12,
                        name: "mobile-snapshots".into(),
                        path: "crates/polar-station-store-sqlite/src/mobile_snapshots.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(mobile_snapshots_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: mobile_snapshots_sql, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 13,
                        name: "file-download-history".into(),
                        path: "crates/polar-station-store-sqlite/src/file_downloads.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(file_downloads_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: file_downloads_sql, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 14,
                        name: "file-upload-operations".into(),
                        path: "crates/polar-station-store-sqlite/src/file_uploads.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(file_uploads_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: file_uploads_sql, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 15,
                        name: "session-identity".into(),
                        path: "crates/polar-station-store-sqlite/src/session_identity.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(identity_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: identity_sql, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 16,
                        name: "file-transfers".into(),
                        path: "crates/polar-station-store-sqlite/src/file_transfers.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(transfers_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: transfers_sql, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 17,
                        name: "codex-disabled-thread".into(),
                        path: "crates/polar-station-store-sqlite/src/codex_disabled_thread.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(disabled_thread_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: disabled_thread_sql, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 18,
                        name: "notice-index".into(),
                        path: "crates/polar-station-store-sqlite/src/notice_index.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(notice_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: notice_sql, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 19,
                        name: "notice-scope".into(),
                        path: "crates/polar-station-store-sqlite/src/notice_scope.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(notice_scope_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: notice_scope_sql, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 20,
                        name: "codex-profiles".into(),
                        path: "crates/polar-station-store-sqlite/src/codex_profiles.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(codex_profiles.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: codex_profiles, post_apply: None,
                },
                SqliteMigration {
                    descriptor: MigrationDescriptor {
                        backend: StorageBackend::Sqlite, component: "station-host".into(), version: 21,
                        name: "file-received".into(),
                        path: "crates/polar-station-store-sqlite/src/file_received.sql".into(),
                        sha256: format!("{:x}", Sha256::digest(received_sql.as_bytes())),
                        transaction_mode: TransactionMode::Required,
                    }, sql: received_sql, post_apply: None,
                },
            ],
            )?;
        *slot = Some(runtime.clone());
        Ok(runtime)
    }
}

pub fn read_document(
    connection: &Connection,
    document: HostDocument,
) -> rusqlite::Result<Option<Vec<u8>>> {
    connection
        .query_row(
            "SELECT payload FROM station_document WHERE key=?1",
            [document.key()],
            |row| row.get(0),
        )
        .optional()
}

pub fn write_document(
    connection: &Connection,
    document: HostDocument,
    payload: &[u8],
) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO station_document(key,payload) VALUES (?1,?2)
        ON CONFLICT(key) DO UPDATE SET payload=excluded.payload",
        rusqlite::params![document.key(), payload],
    )?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Inbox(#[from] polar_station_inbox::InboxError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("Host database requires an absolute regular-file path")]
    InvalidPath,
    #[error("Host database initialization lock poisoned")]
    Poisoned,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Runtime(#[from] polar_sqlite_runtime::SqliteRuntimeError),
}
