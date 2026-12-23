//! User-visible file operations shared by both native panes.

mod management;
pub use management::{FileAction, FileClipboard, ConflictChoice, FileManagement, FileOutcome};
mod navigation;
pub use navigation::{Browse, BrowseAction, Listing, Trail};
mod order;
pub use order::{DirectoryOrder, DirectoryOrderChoice};

mod transfer;
pub use transfer::{TransferPhase, TransferRow, TransferView};
use serde::{Deserialize, Serialize};

use crate::{PathFlavor, PathForm, SourcePath};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteFileLocation {
    pub target_id: String,
    pub path: String,
}

impl RemoteFileLocation {
    pub fn validate_browser(&self) -> Result<(), &'static str> {
        if self.path.len() > 4096
            || SourcePath::new(PathFlavor::Posix, &self.path)?.form() != PathForm::Absolute
        {
            return Err("Enter an absolute path.");
        }
        if self.target_id.is_empty() || self.target_id.len() > 255 || self.target_id.chars().any(char::is_control) {
            return Err("Choose a Host.");
        }
        Ok(())
    }

    /// Downloads and uploads still require an authenticated SSH destination.
    pub fn validate(&self) -> Result<(), &'static str> {
        self.validate_browser()?;
        if self.target_id == "local" {
            return Err("Choose an SSH host.");
        }
        Ok(())
    }

    fn child_prefix(&self) -> String {
        format!("{}/", self.path.trim_end_matches('/'))
    }

    pub fn child(&self, name: &str) -> Result<Self, &'static str> {
        validate_file_name(name)?;
        let joined = Self {
            target_id: self.target_id.clone(),
            path: self.child_prefix() + name,
        };
        joined.validate()?;
        Ok(joined)
    }
}

pub fn validate_file_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.contains('/')
        || name.chars().any(char::is_control)
    {
        return Err("Enter a single file name.");
    }
    Ok(())
}

pub fn suggested_upload_name(filename: &str, digest: &[u8; 32]) -> String {
    use std::fmt::Write;
    let mut suffix = String::with_capacity(12);
    for byte in &digest[..6] {
        write!(&mut suffix, "{byte:02x}").expect("writing to a String cannot fail");
    }
    match filename.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            format!("{stem}-{suffix}.{extension}")
        }
        _ => format!("{filename}-{suffix}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserEntryKind {
    Directory,
    File,
    Symlink,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserEntry {
    pub name: String,
    pub kind: BrowserEntryKind,
    pub size: Option<u64>,
    pub modified_unix_seconds: Option<u32>,
}

/// The discriminants also break ties in the SQLite History ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum HistoryKind {
    Download = 0,
    Upload = 1,
    Received = 2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadCursor {
    pub created_unix_ms: i64,
    pub download_id: String,
    pub kind: HistoryKind,
}

impl DownloadCursor {
    pub fn into_order_key(self) -> (i64, String, u8) {
        (self.created_unix_ms, self.download_id, self.kind as u8)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecipient {
    pub key: String,
    pub kind: String,
    pub target_id: String,
    pub host_name: String,
    pub session_name: String,
    pub terminals: Vec<String>,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadHistoryEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    pub cursor: DownloadCursor,
    pub source: RemoteFileLocation,
    pub local_path: String,
    pub size_bytes: i64,
    pub codex_session_id: Option<String>,
    /// Equality hint only. The Host always re-reads the recorded identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryUpload {
    pub id: String,
    pub filename: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBrowserHost {
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    pub actions: Vec<FileAction>,
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadReview {
    pub id: String,
    pub directory: RemoteFileLocation,
    pub filename: String,
    pub codex_session_id: Option<String>,
    pub notification_text: Option<String>,
    /// Append the current filename literally while the editor follows the default.
    /// Older clients use the complete initial notification_text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification_prefix: Option<String>,
}

impl UploadReview {
    pub fn new(
        id: String,
        directory: RemoteFileLocation,
        filename: String,
        origin: Option<(String, &str)>,
    ) -> Self {
        let (codex_session_id, notification_prefix) = origin
            .map(|(session, original)| {
                let prefix = format!(
                    "I uploaded a revised copy. Please use it for the next step.\n\nOriginal file:\n{original}\nRevised copy:\n{}",
                    directory.child_prefix()
                );
                (session, prefix)
            })
            .unzip();
        let notification_text = notification_prefix
            .as_ref()
            .map(|text| format!("{text}{filename}"));
        Self {
            id,
            directory,
            filename,
            codex_session_id,
            notification_text,
            notification_prefix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadStatus {
    #[serde(skip)]
    pub session_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    pub id: String,
    pub phase: String,
    pub notification: Option<String>,
    /// Only this rejected attempt may be explicitly replaced from the history row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_intent: Option<String>,
    pub message: Option<String>,
    pub destination: RemoteFileLocation,
}


