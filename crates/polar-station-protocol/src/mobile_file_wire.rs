//! Control exchange before a dedicated paired socket switches to SFTP.
pub use polar_station_resources::HistoryUpload;
use serde::{Deserialize, Serialize};

pub const MOBILE_FILE_METHOD: &str = "station.mobile.files.transfer";
pub const MOBILE_FILE_OBJECT: &str = "content";
pub const MOBILE_FILE_FRAME: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileFilePlatformV1 {
    Ios,
    Android,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFileVersionV1 {
    pub size: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileFileSourceV1 {
    Browse { snapshot: String, name: String },
    Download { download_id: String },
    Received { receipt_id: String },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileFileRequestV1 {
    Open {
        source: MobileFileSourceV1,
        cached: Option<MobileFileVersionV1>,
        /// Version directory and measured bytes of an unpublished device copy.
        partial: Option<MobileFilePrefixV1>,
    },
    Receive {
        name: String,
        platform: MobileFilePlatformV1,
        resume: Option<String>,
        version: MobileFileVersionV1,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFilePrefixV1 {
    pub version_sha256: String,
    pub bytes: MobileFileVersionV1,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFileReadyV1 {
    pub id: String,
    pub name: String,
    pub version: MobileFileVersionV1,
    pub unchanged: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<MobileFileVersionV1>,
    /// Present only when this exact copy can confirm an edited reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_token: Option<uuid::Uuid>,
}

pub const MOBILE_FILE_ATTACHMENTS_METHOD: &str = "station.mobile.files.attachments";

#[derive(Debug, Serialize, Deserialize)]
pub struct MobileAttachmentRequestV1 {
    pub source: MobileChatSourceV1,
    #[serde(flatten)]
    pub action: MobileAttachmentActionV1,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileAttachmentActionV1 {
    Review {
        files: Vec<MobileFileSourceV1>,
        directory: Option<String>,
    },
    Confirm {
        items: Vec<HistoryUpload>,
        text: String,
    },
    Check { items: Vec<HistoryUpload> },
    Cancel { items: Vec<HistoryUpload> },
}

pub const MOBILE_FILE_HISTORY_METHOD: &str = "station.mobile.files.history";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFileHistoryV1 {
    pub before: Option<polar_station_resources::DownloadCursor>,
    /// Resolve a completed upload independently of the current page.
    pub receipt_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MobileFileEntryV1 {
    pub source: MobileFileSourceV1,
    pub name: String,
    pub origin: String,
    pub size: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MobileFilePageV1 {
    pub entries: Vec<MobileFileEntryV1>,
    pub next: Option<polar_station_resources::DownloadCursor>,
    pub receipt_name: Option<String>,
}

pub const MOBILE_FILE_BROWSER_METHOD: &str = "station.mobile.files.browse";

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileFileBrowserV1 {
    Manage {
        command: Box<polar_station_resources::FileManagement>,
    },
    Transfers,
    Pause {
        id: String,
    },
    Cancel {
        id: String,
    },
    Continue {
        id: String,
    },
    Check {
        id: String,
    },
    Targets,
    List {
        browse: Box<polar_station_resources::Browse>,
    },
    Download {
        snapshot: String,
        name: String,
    },
}

pub const MOBILE_FILE_REFERENCE_METHOD: &str = "station.mobile.files.reference";

/// Reference exactly one Host-owned source. A notification need not have a terminal.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileChatSourceV1 {
    Session(crate::MobileSessionLocatorV1),
    Notice(String),
}

/// A displayed fragment is evidence, never a target or working directory.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileFileReferenceV1 {
    pub source: MobileChatSourceV1,
    pub revision: String,
    pub turn_id: String,
    pub message_id: String,
    pub offset: u32,
    pub text: String,
    pub hit: usize,
    pub edit: Option<String>,
    pub choice: Option<String>,
    /// Echo after the viewer accepts the validated cache item.
    pub accepted: Option<uuid::Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MobileFileResolutionV1 {
    Remembered,
    Ready {
        source: MobileFileSourceV1,
        folder: polar_station_resources::RemoteFileLocation,
    },
    Directory {
        folder: polar_station_resources::RemoteFileLocation,
    },
    Choices {
        paths: Vec<String>,
    },
    Failure {
        failure: Box<polar_station_resources::FileOpenFailure>,
    },
}

pub const MOBILE_FILE_LIVE_METHOD: &str = "station.mobile.files.live";

/// Physical rows of one displayed logical line. Only the active Host lease
/// identifies the Pane. The phone cannot supply a target or a working directory.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileLiveFileHitV1 {
    pub live_id: uuid::Uuid,
    pub offset: u64,
    pub row: u16,
    pub text: String,
    pub hit: usize,
    pub revision: Option<String>,
    pub edit: Option<String>,
    pub choice: Option<String>,
    /// Echo after the viewer accepts the validated cache item.
    pub accepted: Option<uuid::Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MobileLiveFileResultV1 {
    pub original: String,
    pub revision: String,
    pub resolution: MobileFileResolutionV1,
}
