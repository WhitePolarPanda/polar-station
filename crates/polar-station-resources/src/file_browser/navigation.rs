//! Per-Pane navigation. A desktop commits the returned trail only on success.
//! Paths and selections travel with the Pane, directory contents stay on the local Host.
use super::{validate_file_name, BrowserEntry, DirectoryOrder, RemoteFileLocation};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowseAction {
    #[default]
    Visit,
    Back,
    Forward,
    Refresh,
    Filter,
    More,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryVisit {
    pub location: RemoteFileLocation,
    pub query: String,
    pub selection: Option<String>,
    pinned: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trail {
    current: Option<DirectoryVisit>,
    back: Vec<DirectoryVisit>,
    forward: Vec<DirectoryVisit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browse {
    #[serde(default)]
    pub action: BrowseAction,
    pub location: RemoteFileLocation,
    #[serde(default)]
    pub trail: Trail,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub order: DirectoryOrder,
    pub snapshot: Option<String>,
    pub selection: Option<String>,
    pub reveal: Option<String>,
    #[serde(default)]
    pub offset: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub trail: Trail,
    pub location: RemoteFileLocation,
    pub query: String,
    pub snapshot: String,
    pub can_back: bool,
    pub can_forward: bool,
    pub entries: Vec<BrowserEntry>,
    pub more: bool,
    pub selected_path: Option<String>,
    pub notice: Option<String>,
}

impl Browse {
    pub fn validate(&self) -> Result<(), &'static str> {
        self.location.validate_browser()?;
        if self.query.len() > 4096 || self.trail.back.len() + self.trail.forward.len() > 128 {
            return Err("Invalid file browser history.");
        }
        for name in self.reveal.iter().chain(&self.selection) {
            validate_file_name(name)?;
        }
        for visit in self
            .trail
            .current
            .iter()
            .chain(&self.trail.back)
            .chain(&self.trail.forward)
        {
            visit.location.validate_browser()?;
            if visit.location.target_id.len() > 255 || visit.query.len() > 4096 {
                return Err("Invalid file browser location.");
            }
            for name in visit.selection.iter().chain(&visit.pinned) {
                validate_file_name(name)?;
            }
        }
        Ok(())
    }

    pub fn navigate(mut self) -> Result<Self, &'static str> {
        use BrowseAction::*;
        self.validate()?;
        let trail = &mut self.trail;
        if let Some(current) = &mut trail.current {
            current.selection = self.selection.take().or_else(|| current.selection.take());
        }
        if !matches!(self.action, More) {
            self.offset = 0;
        }
        if !matches!(self.action, Filter | More) {
            self.snapshot = None;
        }
        match self.action {
            Back | Forward => {
                let (from, to) = if self.action == Back {
                    (&mut trail.back, &mut trail.forward)
                } else {
                    (&mut trail.forward, &mut trail.back)
                };
                let target = from.pop().ok_or("No directory in this direction.")?;
                if let Some(current) = trail.current.take() {
                    to.push(current);
                }
                self.location = target.location;
                self.query = target.query;
                self.selection = target.selection;
                self.reveal = target.pinned;
            }
            Visit => {
                if let Some(current) = trail.current.take().filter(|v| v.location != self.location)
                {
                    trail.forward.clear();
                    trail.back.push(current);
                    if trail.back.len() > 128 {
                        trail.back.remove(0);
                    }
                    self.query.clear();
                }
                if self.reveal.is_some() {
                    self.query.clear();
                }
                self.selection.clone_from(&self.reveal);
            }
            Filter | Refresh | More => {
                if self.action == More {
                    self.reveal = trail.current.as_ref().and_then(|v| v.pinned.clone());
                }
                self.selection = trail.current.as_ref().and_then(|v| v.selection.clone());
            }
        }
        trail.current = Some(DirectoryVisit {
            location: self.location.clone(),
            query: self.query.clone(),
            selection: self.selection.clone(),
            pinned: self.reveal.clone(),
        });
        Ok(self)
    }

    /// The snapshot is already sorted. Filter before paging, including names
    /// which have never been sent to the table. Explicit reveal may show a dotfile.
    pub fn page(mut self, snapshot: String, rows: &[BrowserEntry], limit: usize) -> Listing {
        let needle = self.query.to_lowercase();
        let visible = |row: &&BrowserEntry| {
            (self.hidden || !row.name.starts_with('.') || self.reveal.as_ref() == Some(&row.name))
                && (needle.is_empty() || row.name.to_lowercase().contains(&needle))
        };
        let restored = self
            .selection
            .as_ref()
            .and_then(|name| rows.iter().filter(visible).find(|row| row.name == *name));
        let pin = if let Some(name) = &self.reveal {
            rows.iter().find(|row| row.name == *name)
        } else if matches!(self.action, BrowseAction::Back | BrowseAction::Forward) {
            if let Some(current) = &mut self.trail.current {
                current.pinned = restored.map(|row| row.name.clone());
            }
            restored
        } else {
            None
        };
        let mut entries = rows
            .iter()
            .filter(visible)
            .filter(|row| pin != Some(*row))
            .skip(self.offset.saturating_sub(usize::from(pin.is_some())))
            .take(limit + 1)
            .cloned()
            .collect::<Vec<_>>();
        if self.offset == 0 {
            if let Some(row) = pin {
                entries.insert(0, row.clone());
            }
        }
        let more = entries.len() > limit;
        entries.truncate(limit);
        let selected_path = restored
            .and_then(|row| self.location.browser_child(&row.name).ok())
            .map(|loc| loc.path);
        if restored.is_none() {
            if let Some(current) = &mut self.trail.current {
                current.selection = None;
            }
        }
        let notice = if let Some(name) = self.reveal.as_ref().filter(|_| pin.is_none()) {
            Some(format!(
                "Could not locate {}",
                self.location
                    .browser_child(name)
                    .map(|l| l.path)
                    .unwrap_or_default()
            ))
        } else if entries.is_empty() && self.offset == 0 {
            Some(
                if rows.is_empty() {
                    "Empty directory"
                } else if !needle.is_empty() {
                    "No matching files"
                } else {
                    "Only hidden files · Show hidden files to view them"
                }
                .into(),
            )
        } else {
            None
        };
        Listing {
            can_back: !self.trail.back.is_empty(),
            can_forward: !self.trail.forward.is_empty(),
            trail: self.trail,
            location: self.location,
            query: self.query,
            entries,
            more,
            snapshot,
            selected_path,
            notice,
        }
    }
}


