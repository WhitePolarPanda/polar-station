//! Browser mutations operate on one confirmed directory, independent of the Agent recipient.
use super::{RemoteFileLocation, validate_file_name};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileAction {
    NewFolder,
    NewFile,
    Rename,
    Copy,
    Cut,
    Paste,
    Properties,
    CalculateSize,
    Trash,
}

impl FileAction {
    pub fn label(self) -> &'static str {
        use FileAction::*;
        match self {
            NewFolder => "New Folder",
            NewFile => "New File",
            Rename => "Rename",
            Copy => "Copy",
            Cut => "Cut",
            Paste => "Paste",
            Properties => "Properties",
            CalculateSize => "Calculate size",
            Trash => "Move to Trash",
        }
    }
    pub fn available(local: bool) -> Vec<Self> {
        use FileAction::*;
        let mut v = vec![
            NewFolder,
            NewFile,
            Rename,
            Copy,
            Cut,
            Paste,
            Properties,
            CalculateSize,
        ];
        if local {
            v.push(Trash);
        }
        v
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileClipboard {
    pub location: RemoteFileLocation,
    pub revision: String,
    pub names: Vec<String>,
    pub cut: bool,
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictChoice {
    #[default]
    Ask,
    Skip,
    KeepBoth,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileManagement {
    pub location: RemoteFileLocation,
    pub snapshot: String,
    pub action: FileAction,
    #[serde(default)]
    pub names: Vec<String>,
    pub name: Option<String>,
    pub clipboard: Option<FileClipboard>,
    #[serde(default)]
    pub conflict: ConflictChoice,
}

impl RemoteFileLocation {
    pub fn browser_child(&self, name: &str) -> Result<Self, &'static str> {
        self.validate_browser()?;
        validate_file_name(name)?;
        let child = Self {
            target_id: self.target_id.clone(),
            path: self.child_prefix() + name,
        };
        child.validate_browser()?;
        Ok(child)
    }
}

fn check_names(location: &RemoteFileLocation, names: &[String]) -> Result<(), &'static str> {
    let mut seen = HashSet::new();
    for name in names {
        location.browser_child(name)?;
        if !seen.insert(name) {
            return Err("Duplicate selection.");
        }
    }
    Ok(())
}
impl FileManagement {
    pub fn validate(&self) -> Result<(), &'static str> {
        use FileAction::*;
        self.location.validate_browser()?;
        if !FileAction::available(self.location.target_id == "local").contains(&self.action) {
            return Err("Action unavailable on this Host.");
        }
        check_names(&self.location, &self.names)?;
        let valid = match self.action {
            NewFolder | NewFile => self.names.is_empty(),
            Rename | Properties | CalculateSize => self.names.len() == 1,
            Copy | Cut | Trash => !self.names.is_empty(),
            Paste => self.names.is_empty(),
        };
        if !valid {
            return Err("Select the appropriate entries.");
        }
        if matches!(self.action, NewFolder | NewFile | Rename) {
            self.location
                .browser_child(self.name.as_deref().ok_or("Enter a name.")?)?;
        } else if self.name.is_some() {
            return Err("Unexpected file name.");
        }
        if self.action == Paste {
            let clip = self.clipboard.as_ref().ok_or("Copy or cut first.")?;
            if clip.location.target_id != self.location.target_id || clip.names.is_empty() {
                return Err("Paste requires the same Host. Use Upload or Download.");
            }
            check_names(&clip.location, &clip.names)?;
        } else if self.clipboard.is_some() || self.conflict != ConflictChoice::Ask {
            return Err("Only Paste accepts a clipboard.");
        }
        Ok(())
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileOutcome {
    pub notice: Option<String>,
    pub reveal: Option<String>,
    pub clipboard: Option<FileClipboard>,
    pub conflict: Option<String>,
    pub job_id: Option<String>,
    pub trash_paths: Vec<String>,
    pub directory: bool,
}


