//! Resources v1 transport envelopes.
//!
//! The catalog and projection remain owned by `polar-station-resources`; this
//! module only freezes their request/response wire composition.

use polar_station_resources::{
    Browse, Listing, BrowserEntry, DirectoryOrder, DirectoryOrderChoice, DownloadCursor, DownloadHistoryEntry, HistoryUpload, FileBrowserHost, RemoteFileLocation, UploadReview, UploadStatus,
    ResourceCatalog, ResourcesControlProjection, RESOURCE_CATALOG_SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};

use crate::{validate_stable_identifier, ProtocolError, ProtocolValidationError, PROTOCOL_VERSION};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRoute {
    pub target_id: String,
    pub recipient: String,
    pub codex: Option<polar_station_session::discovery::SessionSource>,
    pub terminal: Option<polar_station_session::SessionReference>,
}

pub const RESOURCES_API_VERSION: u16 = 1;
pub const RESOURCE_LOG_MAX_EVENTS: usize = 200;
pub const RESOURCE_LOG_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceLogLevelV1 {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLogEventV1 {
    pub timestamp_ms: u64,
    pub level: ResourceLogLevelV1,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLogTailV1 {
    pub resource_id: String,
    pub events: Vec<ResourceLogEventV1>,
    pub truncated: bool,
}

impl ResourceLogTailV1 {
    fn validate(&self) -> Result<(), ProtocolValidationError> {
        validate_stable_identifier(&self.resource_id, "Resource ID")?;
        if self.events.len() > RESOURCE_LOG_MAX_EVENTS
            || self
                .events
                .iter()
                .map(|event| event.message.len())
                .sum::<usize>()
                > RESOURCE_LOG_MAX_BYTES
            || self.events.iter().any(|event| {
                event.message.is_empty()
                    || event.message.len() > RESOURCE_LOG_MAX_BYTES
                    || event.message.chars().any(char::is_control)
            })
        {
            return Err(ProtocolValidationError::InvalidResourcesCommand);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourcesApiV1 {
    ResourcesV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourcesRequestEnvelopeV1 {
    pub protocol_version: u32,
    pub api: ResourcesApiV1,
    pub request_id: String,
    pub expected_revision: Option<u64>,
    pub command: ResourcesCommandV1,
}

impl ResourcesRequestEnvelopeV1 {
    pub fn validate(&self) -> Result<(), ProtocolValidationError> {
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolValidationError::UnsupportedProtocolVersion(
                self.protocol_version,
            ));
        }
        validate_stable_identifier(&self.request_id, "request ID")?;
        if self.command.is_mutation() != self.expected_revision.is_some() {
            return Err(ProtocolValidationError::MissingExpectedRevision);
        }
        self.command.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FileBrowserRequestV1 {
    Hosts,
    Browse(Box<Browse>),
    Manage(Box<polar_station_resources::FileManagement>),
    Directory {
        location: RemoteFileLocation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reveal: Option<String>,
        #[serde(default)]
        order: DirectoryOrder,
    },
    ContinueDirectory { cursor: String },
    CloseDirectory { cursor: String },
    History { before: Option<DownloadCursor> },
    SetDownloadDirectory { path: String },
    ResetDownloadDirectory,
    Download {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        background: bool,
        location: RemoteFileLocation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transfer_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        save_to: Option<String>,
    },
    Transfers,
    PauseTransfer { id: String },
    ResumeTransfer { id: String },
    CheckTransfer { id: String },
    CancelTransfer { id: String },
    AgentRecipients,
    FileTarget {
        target_id: String,
        recipient: String,
    },
    QuoteFiles {
        target_id: String,
        recipient: String,
        host: String,
        paths: Vec<String>,
        download_ids: Vec<String>,
    },
    ConfirmFileQuote {
        items: Vec<HistoryUpload>,
    },
    PrepareAgentSend {
        target_id: String,
        recipient: String,
        paths: Vec<String>,
        download_ids: Vec<String>,
        directory: Option<String>,
    },
    PrepareHistorySend { download_ids: Vec<String>, origin: String },
    ConfirmHistorySend { items: Vec<HistoryUpload>, prompt: String },
    PrepareUpload { download_id: String },
    PrepareLocalUpload { path: String, directory: RemoteFileLocation },
    ConfirmUpload {
        id: String, filename: String, notification: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wait: bool,
    },
    UploadStatus { id: String },
    RetryUploadNotification {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rejected_intent: Option<String>,
    },
    CancelUpload { id: String },
}

impl FileBrowserRequestV1 {
    fn validate(&self) -> Result<(), ProtocolValidationError> {
        match self {
            Self::Manage(command) => {
                validate_stable_identifier(&command.location.target_id, "SSH target")?;
                validate_stable_identifier(&command.snapshot, "directory cursor")?;
                command.validate().map_err(|_| ProtocolValidationError::InvalidResourcesCommand)
            }
            Self::Browse(browse) => {
                validate_stable_identifier(&browse.location.target_id, "SSH target")?;
                if let Some(cursor) = &browse.snapshot {
                    validate_stable_identifier(cursor, "directory cursor")?;
                }
                browse.validate().map_err(|_| ProtocolValidationError::InvalidResourcesCommand)
            }
            Self::Directory { location, reveal, .. } => {
                if let Some(name) = reveal {
                    location.child(name).map_err(|_| ProtocolValidationError::InvalidResourcesCommand)?;
                }
                validate_stable_identifier(&location.target_id, "SSH target")?;
                location.validate().map_err(|_| ProtocolValidationError::InvalidResourcesCommand)
            }
            Self::SetDownloadDirectory { path } => {
                let folder = std::path::Path::new(path);
                if !folder.is_absolute() || path.len() > 4096 || path.contains('\0')
                    || folder.components().any(|part| part == std::path::Component::ParentDir)
                {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                Ok(())
            }
            Self::ResetDownloadDirectory => Ok(()),
            Self::Download { location, transfer_id, save_to, background } => {
                if *background && save_to.is_none() {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                if let Some(id) = transfer_id {
                    validate_stable_identifier(id, "transfer ID")?;
                }
                if let Some(path) = save_to {
                    let local = std::path::Path::new(path);
                    if !local.is_absolute() || local.file_name().is_none() || path.len() > 4096 || path.contains('\0') {
                        return Err(ProtocolValidationError::InvalidResourcesCommand);
                    }
                }
                validate_stable_identifier(&location.target_id, "SSH target")?;
                location.validate().map_err(|_| ProtocolValidationError::InvalidResourcesCommand)
            }
            Self::PauseTransfer { id } | Self::ResumeTransfer { id } | Self::CheckTransfer { id } | Self::CancelTransfer { id } => validate_stable_identifier(id, "transfer ID"),
            Self::ContinueDirectory { cursor } | Self::CloseDirectory { cursor } => {
                validate_stable_identifier(cursor, "directory cursor")
            }
            Self::History { before: Some(cursor) } => validate_stable_identifier(&cursor.download_id, "download ID"),
            Self::AgentRecipients => Ok(()),
            Self::FileTarget {
                target_id,
                recipient,
            } => {
                validate_stable_identifier(target_id, "recipient Host")?;
                validate_stable_identifier(recipient, "recipient")
            }
            Self::QuoteFiles {
                target_id,
                recipient,
                host,
                paths,
                download_ids,
            } => {
                if download_ids.is_empty() && host != target_id {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                Self::PrepareAgentSend {
                    target_id: target_id.clone(),
                    recipient: recipient.clone(),
                    paths: paths.clone(),
                    download_ids: download_ids.clone(),
                    directory: None,
                }
                .validate()
            }
            Self::ConfirmFileQuote { items }=>Self::ConfirmHistorySend{items:items.clone(),prompt:String::new()}.validate(),
            Self::PrepareAgentSend { target_id, recipient, paths, download_ids, directory } => {
                validate_stable_identifier(target_id, "attachment Host")?;
                validate_stable_identifier(recipient, "attachment recipient")?;
                let invalid = ProtocolValidationError::InvalidResourcesCommand;
                let absolute = |s: &str| s.starts_with('/') && s.len() <= 4096 && !s.chars().any(char::is_control);
                let mut seen = std::collections::HashSet::new();
                if directory.as_deref().is_some_and(|d| !absolute(d))
                    || paths.is_empty() == download_ids.is_empty()
                    || paths.iter().any(|p| !absolute(p) || !seen.insert(p)) {
                    return Err(invalid);
                }
                for id in download_ids {
                    validate_stable_identifier(id, "download ID")?;
                    if !seen.insert(id) { return Err(invalid); }
                }
                Ok(())
            }
            Self::PrepareHistorySend { download_ids, origin } => {
                validate_stable_identifier(origin, "original session")?;
                let mut seen = std::collections::HashSet::new();
                for id in download_ids {
                    validate_stable_identifier(id, "download ID")?;
                    if !seen.insert(id) { return Err(ProtocolValidationError::InvalidResourcesCommand); }
                }
                if seen.is_empty() { return Err(ProtocolValidationError::InvalidResourcesCommand); }
                Ok(())
            }
            Self::ConfirmHistorySend { items, prompt } => {
                if items.is_empty() || prompt.len() > 16_384 { return Err(ProtocolValidationError::InvalidResourcesCommand); }
                let mut seen = std::collections::HashSet::new();
                for item in items {
                    validate_stable_identifier(&item.id, "upload ID")?;
                    if !seen.insert(&item.id) { return Err(ProtocolValidationError::InvalidResourcesCommand); }
                    polar_station_resources::validate_file_name(&item.filename)
                        .map_err(|_| ProtocolValidationError::InvalidResourcesCommand)?;
                }
                Ok(())
            }
            Self::PrepareUpload { download_id } => validate_stable_identifier(download_id, "download ID"),
            Self::PrepareLocalUpload { path, directory } => {
                validate_stable_identifier(&directory.target_id, "SSH target")?;
                directory.validate().map_err(|_| ProtocolValidationError::InvalidResourcesCommand)?;
                if !std::path::Path::new(path).is_absolute() || path.len() > 4096 || path.contains('\0') {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                Ok(())
            }
            Self::ConfirmUpload { id, filename, notification, .. } => {
                validate_stable_identifier(id, "upload ID")?;
                polar_station_resources::validate_file_name(filename)
                    .map_err(|_| ProtocolValidationError::InvalidResourcesCommand)?;
                if notification.as_ref().is_some_and(|text| text.trim().is_empty() || text.len() > 16_384) {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                Ok(())
            }
            Self::RetryUploadNotification { id, rejected_intent } => {
                if let Some(intent) = rejected_intent {
                    validate_stable_identifier(intent, "rejected notification intent")?;
                }
                validate_stable_identifier(id, "upload ID")
            }
            Self::UploadStatus { id } | Self::CancelUpload { id } => {
                validate_stable_identifier(id, "upload ID")
            }
            Self::Transfers | Self::Hosts | Self::History { before: None } => Ok(()),
        }
    }
}

#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct ReceivedHistoryEntry {
    pub missing: bool,
    pub attachment_id: String,
    pub cursor: DownloadCursor,
    pub device_name: String,
    pub platform: String,
    pub local_path: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FileBrowserResultV1 {
    Listing(Box<Listing>),
    Managed(Box<polar_station_resources::FileOutcome>),
    Hosts {
        hosts: Vec<FileBrowserHost>,
        #[serde(default)]
        orders: Vec<DirectoryOrderChoice>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recent: Option<RemoteFileLocation>,
    },
    Directory {
        location: RemoteFileLocation, entries: Vec<BrowserEntry>, cursor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notice: Option<String>,
    },
    DownloadDirectory { download_directory: String, custom_directory: bool },
    History {
        download_directory: String,
        custom_directory: bool,
        downloads: Vec<DownloadHistoryEntry>,
        received: Vec<ReceivedHistoryEntry>,
        next: Option<DownloadCursor>,
        uploads: Vec<UploadStatus>,
        order: Vec<DownloadCursor>,
    },
    Transfers { rows: Vec<polar_station_resources::TransferView> },
    DownloadStarted { id: String },
    Downloaded { download: DownloadHistoryEntry },
    FileTarget { route: Box<FileRoute> },
    FilePaths { paths: Vec<String> },
    AgentRecipients { recipients: Vec<polar_station_resources::AgentRecipient> },
    HistoryReview { reviews: Vec<UploadReview> },
    UploadReview { review: UploadReview },
    UploadStatus { upload: UploadStatus },
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResourcesCommandV1 {
    GetProjection,
    FileBrowser { request: FileBrowserRequestV1 },
    ResolveFileOpen {
        origin: polar_station_resources::FileOrigin,
        input: polar_station_resources::FileReferenceInput,
    },
    PlanFileAccess {
        file: polar_station_resources::ResolvedFile,
    },
    ResolveFileCandidates {
        origin: polar_station_resources::FileOrigin,
        candidates: Vec<polar_station_resources::FileReference>,
    },
    ResolveFile {
        execution_target_id: String,
        path: String,
        cwd: Option<String>,
        /// Authoritative source session; never infer a harness cwd from the UI.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_session: Option<crate::SessionKeyV1>,
        /// Opt in to the additive LocalFile result; old clients keep v1 results.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        client_supports_local_file: bool,
    },
    GetLogTail {
        resource_id: String,
    },
    Apply {
        catalog: ResourceCatalog,
    },
    Restart {
        resource_id: String,
    },
    OpenMirror {
        resource_id: String,
    },
}

impl ResourcesCommandV1 {
    pub fn is_mutation(&self) -> bool {
        !matches!(
            self,
            Self::GetProjection | Self::FileBrowser { .. } | Self::GetLogTail { .. } | Self::ResolveFile { .. } | Self::ResolveFileCandidates { .. } | Self::ResolveFileOpen { .. } | Self::PlanFileAccess { .. }
        )
    }

    fn validate(&self) -> Result<(), ProtocolValidationError> {
        match self {
            Self::FileBrowser { request } => request.validate(),
            Self::ResolveFileOpen { origin, input } => {
                validate_stable_identifier(&origin.execution_target_id, "execution target")?;
                if origin.terminal_session_id.as_ref().is_some_and(|s| s.is_empty() || s.len() > 256 || s.chars().any(char::is_control)) {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                input.validate().map_err(|_| ProtocolValidationError::InvalidResourcesCommand)
            }
            Self::PlanFileAccess { file } => {
                validate_stable_identifier(&file.source.origin.execution_target_id, "execution target")?;
                polar_station_resources::SourcePath::new(file.source.flavor, &file.reference.path)
                    .map(|_| ()).map_err(|_| ProtocolValidationError::InvalidResourcesCommand)
            }
            Self::ResolveFileCandidates { origin, candidates } => {
                validate_stable_identifier(&origin.execution_target_id, "execution target")?;
                if candidates.is_empty() || candidates.len() > polar_station_resources::MAX_FILE_CANDIDATES
                    || candidates.iter().map(|r| r.path.len()).sum::<usize>() > polar_station_resources::MAX_FILE_CANDIDATE_BYTES
                    || origin.terminal_session_id.as_ref().is_some_and(|s| s.is_empty() || s.len() > 256 || s.chars().any(char::is_control))
                    || origin.cwd.as_ref().is_some_and(|s| s.len() > 16384 || s.chars().any(char::is_control))
                    || candidates.iter().any(|r| r.path.is_empty() || r.path.len() > 16384 || r.path.chars().any(char::is_control)) {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                Ok(())
            }
            Self::ResolveFile {
                execution_target_id,
                path,
                cwd,
                source_session,
                ..
            } => {
                if let Some(session) = source_session {
                    session.validate()?;
                } else {
                    validate_stable_identifier(execution_target_id, "execution target")?;
                }
                if path.is_empty()
                    || path.len() > 16384
                    || path.chars().any(char::is_control)
                    || cwd
                        .as_ref()
                        .is_some_and(|v| v.len() > 16384 || v.chars().any(char::is_control))
                {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                Ok(())
            }
            Self::GetProjection => Ok(()),
            Self::Apply { catalog } => {
                if catalog.schema_version != RESOURCE_CATALOG_SCHEMA_VERSION {
                    return Err(ProtocolValidationError::InvalidResourcesCommand);
                }
                Ok(())
            }
            Self::GetLogTail { resource_id }
            | Self::Restart { resource_id }
            | Self::OpenMirror { resource_id } => {
                validate_stable_identifier(resource_id, "Resource ID")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourcesResponseEnvelopeV1 {
    pub protocol_version: u32,
    pub api: ResourcesApiV1,
    pub request_id: String,
    pub revision: u64,
    pub result: ResourcesResultV1,
}

impl ResourcesResponseEnvelopeV1 {
    pub fn validate(&self) -> Result<(), ProtocolValidationError> {
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolValidationError::UnsupportedProtocolVersion(
                self.protocol_version,
            ));
        }
        validate_stable_identifier(&self.request_id, "request ID")?;
        match &self.result {
            ResourcesResultV1::Projection { projection }
            | ResourcesResultV1::CommandAccepted { projection } => {
                validate_projection(self.revision, projection)
            }
            ResourcesResultV1::LogTail { tail } => tail.validate(),
            ResourcesResultV1::FileAccess { .. } => Ok(()),
            ResourcesResultV1::FileOpen { .. } | ResourcesResultV1::FileBrowser { .. } => Ok(()),
            ResourcesResultV1::Error { error, projection } => {
                error.validate_sanitized()?;
                if let Some(projection) = projection {
                    validate_projection(self.revision, projection)?;
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResourcesResultV1 {
    FileBrowser {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        transfers_enabled: bool,
        result: FileBrowserResultV1,
    },
    FileOpen {
        resolution: polar_station_resources::FileOpenResolution,
    },
    FileAccess {
        access: polar_station_resources::FileAccess,
    },
    Projection {
        projection: ResourcesControlProjection,
    },
    CommandAccepted {
        projection: ResourcesControlProjection,
    },
    LogTail {
        tail: ResourceLogTailV1,
    },
    Error {
        error: ProtocolError,
        projection: Option<ResourcesControlProjection>,
    },
}

fn validate_projection(
    revision: u64,
    projection: &ResourcesControlProjection,
) -> Result<(), ProtocolValidationError> {
    if projection.schema_version != RESOURCE_CATALOG_SCHEMA_VERSION
        || projection.revision != revision
        || projection.catalog.revision != revision
    {
        return Err(ProtocolValidationError::InvalidResourcesCommand);
    }
    Ok(())
}






