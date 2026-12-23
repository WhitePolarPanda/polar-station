//! Local native-layout v1/v2. This is also the input adapter for portable export.
//! Only the desktop client can publish a new version. No Host protocol uses it.
use crate::portable_workspace::Mode;
mod edit;
use crate::{
    CatalogRevision, WorkspaceRevision, MAX_MANAGED_TERMINAL_FONT_SIZE_POINTS, MAX_PANES_PER_TAB,
    MIN_MANAGED_TERMINAL_FONT_SIZE_POINTS,
};
pub use edit::DesktopCommand;
use polar_station_protocol::{PortableHostV1, StationPaneContentV1, TerminalSourceV1};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

pub const LAYOUT_LIMIT: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutFormat {
    MacOS,
    Linux,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(crate) struct SavedWorkspace {
    // Portable conversion operates on an outer document which retains its
    // own extensions. The on-disk decoder must reject unrecognized fields.
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) revision: Option<WorkspaceRevision>,
    pub(crate) selected_tab_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) selected_pane_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) structure_fingerprint: Option<String>,
    pub(crate) managed_terminal_font_size_points: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) layout_map_visible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) inbox_visible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) folded_tabs_expanded: Option<bool>,
    pub(crate) tabs: Vec<SavedTab>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) portable_hosts: Option<Vec<PortableHostV1>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) portable_source_workspace_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(crate) struct SavedTab {
    // Portable conversion operates on an outer document which retains its
    // own extensions. The on-disk decoder must reject unrecognized fields.
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) mode: Option<Mode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) display_mode: Option<Mode>,
    pub(crate) main_pane_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) canonical_pane_ids: Option<Vec<String>>,
    pub(crate) visual_pane_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) split_ratios: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) folded: Option<bool>,
    pub(crate) panes: Vec<SavedPane>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(crate) struct SavedPane {
    // Portable conversion operates on an outer document which retains its
    // own extensions. The on-disk decoder must reject unrecognized fields.
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde_json::Value>,
    pub(crate) id: String,
    pub(crate) execution_target_id: Option<String>,
    pub(crate) tmux_session_id: Option<String>,
    pub(crate) content: Option<StationPaneContentV1>,
    pub(crate) source: Option<TerminalSourceV1>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hidden: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema_version: u32,
    #[serde(default = "initial_revision")]
    catalog_revision: CatalogRevision,
    selected_workspace_id: String,
    #[serde(default)]
    open_workspace_ids: Vec<String>,
    #[serde(default)]
    archived_workspace_ids: Vec<String>,
    workspaces: Vec<Arc<SavedWorkspace>>,
}
fn initial_revision() -> CatalogRevision {
    CatalogRevision::new(1)
}

/// Fields are private. The public decoder is the only path from a file to an
/// editable catalog. Unaffected Workspaces stay shared during preparation.
#[derive(Clone, Debug, PartialEq)]
pub struct DesktopCatalog {
    data: Envelope,
    format: LayoutFormat,
}

impl DesktopCatalog {
    pub fn decode(document: &str) -> Result<Self, String> {
        Self::parse(document, false)
    }
    pub fn decode_candidate(document: &str) -> Result<Self, String> {
        Self::parse(document, true)
    }
    fn parse(document: &str, saving: bool) -> Result<Self, String> {
        if document.len() > LAYOUT_LIMIT {
            return Err("Layout exceeds 1 MiB".into());
        }
        let data: Envelope = serde_json::from_str(document).map_err(|e| e.to_string())?;
        let first = data
            .workspaces
            .first()
            .and_then(|w| w.tabs.first())
            .ok_or("No Workspace Tab")?;
        let format = if first.mode.is_some() {
            LayoutFormat::MacOS
        } else {
            LayoutFormat::Linux
        };
        let catalog = Self { data, format };
        catalog.validate(saving)?;
        Ok(catalog)
    }

    pub fn revision(&self) -> CatalogRevision {
        self.data.catalog_revision
    }
    pub fn format(&self) -> LayoutFormat {
        self.format
    }
    pub fn encode(&self) -> Result<String, String> {
        self.validate(true)?;
        let document = serde_json::to_string(&self.data).map_err(|e| e.to_string())?;
        if document.len() > LAYOUT_LIMIT {
            return Err("Layout exceeds 1 MiB".into());
        }
        Ok(document)
    }
    fn validate(&self, saving: bool) -> Result<(), String> {
        let data = &self.data;
        if !matches!(data.schema_version, 1 | 2) || data.catalog_revision.get() == 0 {
            return Err("Invalid layout version".into());
        }
        let mut ids = BTreeSet::new();
        for w in &data.workspaces {
            if !w.extra.is_empty()
                || w.id.is_empty()
                || !ids.insert(&w.id)
                || w.name.trim().is_empty()
                || w.revision.is_none_or(|r| r.get() == 0)
                || !(MIN_MANAGED_TERMINAL_FONT_SIZE_POINTS..=MAX_MANAGED_TERMINAL_FONT_SIZE_POINTS)
                    .contains(&w.managed_terminal_font_size_points)
            {
                return Err("Invalid Workspace".into());
            }
            w.validate(self.format, saving)?;
        }
        let archived = data.archived_workspace_ids.iter().collect::<BTreeSet<_>>();
        if archived.len() != data.archived_workspace_ids.len()
            || !archived.is_subset(&ids)
            || archived.len() == ids.len()
        {
            return Err("Invalid Workspace archive".into());
        }
        if saving {
            let open = data.open_workspace_ids.iter().collect::<BTreeSet<_>>();
            if open.len() != data.open_workspace_ids.len()
                || !open.is_subset(&ids)
                || !open.is_disjoint(&archived)
                || !ids.contains(&data.selected_workspace_id)
                || archived.contains(&data.selected_workspace_id)
            {
                return Err("Invalid Workspace selection".into());
            }
        }
        Ok(())
    }
}

impl SavedWorkspace {
    fn validate(&self, format: LayoutFormat, saving: bool) -> Result<(), String> {
        if format == LayoutFormat::Linux
            && (self.selected_pane_id.is_some() || self.structure_fingerprint.is_some())
        {
            return Err("Mac-only fields in Linux layout".into());
        }
        let mut tabs = BTreeSet::new();
        let mut panes = BTreeSet::new();
        for t in &self.tabs {
            if !t.extra.is_empty()
                || t.id.is_empty()
                || !tabs.insert(&t.id)
                || t.title.trim().is_empty()
                || t.panes.len() > MAX_PANES_PER_TAB
            {
                return Err("Invalid Tab".into());
            }
            let mode = match (format, t.mode, t.display_mode, &t.canonical_pane_ids) {
                (LayoutFormat::MacOS, Some(m), None, None) => m,
                (LayoutFormat::Linux, None, Some(m), Some(order))
                    if order.iter().eq(t.panes.iter().map(|p| &p.id)) =>
                {
                    m
                }
                _ => return Err("Inconsistent platform or canonical Pane order".into()),
            };
            if let Some(ratios) = &t.split_ratios {
                if ratios.len() > 8 || ratios.iter().any(|&r| !(r > 0. && r < 1.)) {
                    return Err("Invalid split ratios".into());
                }
            }
            let mut sessions = BTreeSet::new();
            for p in &t.panes {
                if !p.extra.is_empty() || p.id.is_empty() || !panes.insert(&p.id) {
                    return Err("Duplicate or empty Pane ID".into());
                }
                match (&p.execution_target_id, &p.tmux_session_id, &p.content) {
                    (Some(target), Some(session), None)
                        if !target.is_empty() && !session.is_empty() =>
                    {
                        if let Some(source) = &p.source {
                            source.validate().map_err(|e| e.to_string())?;
                        }
                        if saving && !sessions.insert((target, session)) {
                            return Err("Duplicate Session in Tab".into());
                        }
                    }
                    (None, None, Some(c)) if p.source.is_none() => {
                        c.validate().map_err(|e| e.to_string())?
                    }
                    _ => return Err("Invalid Pane binding".into()),
                }
            }
            let mut visual = t.visual_pane_ids.iter().collect::<BTreeSet<_>>();
            if t.visual_pane_ids.len() != t.panes.len()
                || t.panes.iter().any(|p| !visual.remove(&p.id))
                || (mode == Mode::Monitor && t.main_pane_id.is_some())
                || (mode == Mode::Focus
                    && match &t.main_pane_id {
                        None => !t.panes.is_empty(),
                        Some(id) => !t.visual_pane_ids.contains(id),
                    })
            {
                return Err("Invalid visual Pane order or MAIN".into());
            }
            if t.id == self.selected_tab_id
                && self
                    .selected_pane_id
                    .as_ref()
                    .is_some_and(|p| !t.visual_pane_ids.contains(p))
            {
                return Err("Missing selected Pane".into());
            }
        }
        if !tabs.contains(&self.selected_tab_id) {
            return Err("Missing selected Tab".into());
        }
        Ok(())
    }
}

impl DesktopCatalog {
    /// Only a confirmed empty profile may adopt the two IDs already assigned
    /// to its first placeholder. No contents or path come from the command.
    pub fn empty(
        format: LayoutFormat,
        workspace_id: String,
        tab_id: String,
    ) -> Result<Self, String> {
        let linux = format == LayoutFormat::Linux;
        let tab = SavedTab {
            extra: Default::default(),
            id: tab_id.clone(),
            title: "Main".into(),
            display_mode: linux.then_some(Mode::Monitor),
            mode: (!linux).then_some(Mode::Monitor),
            canonical_pane_ids: linux.then(Vec::new),
            main_pane_id: None,
            visual_pane_ids: vec![],
            split_ratios: None,
            folded: None,
            panes: vec![],
        };
        let workspace = SavedWorkspace {
            extra: Default::default(),
            id: workspace_id.clone(),
            name: "Workspace".into(),
            revision: Some(WorkspaceRevision::new(1)),
            selected_tab_id: tab_id,
            selected_pane_id: None,
            structure_fingerprint: None,
            managed_terminal_font_size_points: crate::DEFAULT_MANAGED_TERMINAL_FONT_SIZE_POINTS,
            layout_map_visible: None,
            inbox_visible: None,
            folded_tabs_expanded: None,
            tabs: vec![tab],
            portable_hosts: None,
            portable_source_workspace_id: None,
        };
        let value = Self {
            format,
            data: Envelope {
                schema_version: 2,
                catalog_revision: initial_revision(),
                selected_workspace_id: workspace_id.clone(),
                open_workspace_ids: vec![workspace_id],
                archived_workspace_ids: vec![],
                workspaces: vec![Arc::new(workspace)],
            },
        };
        value.validate(true)?;
        Ok(value)
    }

    /// Native renderers consume the changed records only. Older snapshots are
    /// not accepted as input, including on an otherwise matching revision.
    pub fn changes_since(&self, old: &Self) -> Result<String, String> {
        #[derive(Serialize)]
        struct Change<'a> {
            catalog_revision: CatalogRevision,
            selected_workspace_id: &'a str,
            open_workspace_ids: &'a [String],
            archived_workspace_ids: &'a [String],
            workspaces: Vec<&'a SavedWorkspace>,
        }
        let d = &self.data;
        let workspaces = d
            .workspaces
            .iter()
            .enumerate()
            .filter_map(|(i, w)| {
                if old
                    .data
                    .workspaces
                    .get(i)
                    .is_some_and(|prior| Arc::ptr_eq(prior, w))
                {
                    None
                } else {
                    Some(&**w)
                }
            })
            .collect();
        serde_json::to_string(&Change {
            catalog_revision: d.catalog_revision,
            selected_workspace_id: &d.selected_workspace_id,
            open_workspace_ids: &d.open_workspace_ids,
            archived_workspace_ids: &d.archived_workspace_ids,
            workspaces,
        })
        .map_err(|e| e.to_string())
    }
}
