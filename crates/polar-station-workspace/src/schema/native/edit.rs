//! Only local desktop intents enter here. A command cannot provide a replacement
//! document, a caller-selected next revision, or arbitrary Pane bindings.
use super::*;
use crate::portable_workspace::native::{dispatch, Request};
use crate::{
    control_center::native_action::{tab_group, TabGroupAction},
    pane_placement::{plan_pane_placement, PanePlacementInput, PanePlacementMember},
    workspace_settings::{self, label},
    ManagedPaneId,
};
use polar_station_protocol::{
    DisplayMode, SessionIdentityV1, WorkspaceStructurePaneV1, WorkspaceStructureSnapshotV1,
    WorkspaceStructureTabV1,
};
use polar_station_protocol::{HostExportBundleV1, HostImportAssociationV1, PolarConnectionV1};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopCommand {
    base_revision: CatalogRevision,
    workspace_id: String,
    edit: Edit,
    initial_tab_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "intent", rename_all = "snake_case", deny_unknown_fields)]
enum Edit {
    OpenWindows {
        ids: Vec<String>,
    },
    CreateWorkspace {
        id: String,
        tab_id: String,
        name: String,
        points: u8,
        replacing: Option<String>,
    },
    BindWorkspace {
        replacing: Option<String>,
    },
    ImportCopy {
        copy: Box<SavedWorkspace>,
    },
    ResolveWorkspace {
        workspace_revision: WorkspaceRevision,
        associations: Vec<HostImportAssociationV1>,
        polar_instances: Vec<PolarConnectionV1>,
    },
    OrderTabs {
        ids: Vec<String>,
    },
    CloseOtherTabs {
        tab_id: String,
    },
    CloseRightTabs {
        tab_id: String,
    },
    RenameWorkspace {
        name: String,
    },
    Font {
        points: u8,
    },
    Panel {
        panel: Panel,
        visible: bool,
    },
    SplitRatios {
        tab_id: String,
        ratios: Vec<f64>,
    },
    Settings {
        layout: workspace_settings::Layout,
    },
    AddTab {
        tab_id: String,
        title: String,
    },
    SelectTab {
        tab_id: String,
    },
    RenameTab {
        tab_id: String,
        title: String,
    },
    DeleteTab {
        tab_id: String,
        replacement_tab_id: Option<String>,
    },
    ReorderTab {
        tab_id: String,
        to_index: usize,
    },
    TabGroup {
        action: TabGroupAction,
    },
    KeepSession {
        tab_id: String,
        session: SessionIdentityV1,
        pane_id: Option<String>,
        #[serde(default)]
        reserved: usize,
    },
    ColumbusBatch {
        sessions: Vec<SessionIdentityV1>,
    },
    SplitPositions {
        tabs: std::collections::BTreeMap<String, Vec<f64>>,
    },
    Visibility {
        layout_map: bool,
        inbox: bool,
    },
    PlaceSessions {
        tab_id: String,
        sessions: Vec<SessionIdentityV1>,
    },
    AppendSessions {
        tab_id: String,
        sessions: Vec<SessionIdentityV1>,
        reserved: usize,
        #[serde(default)]
        focus_single: bool,
        #[serde(default)]
        monitor: bool,
    },
    ShowTerminal {
        tab_id: String,
        pane_id: String,
        session: SessionIdentityV1,
        reserved: usize,
        select: bool,
    },
    ToggleSession {
        tab_id: String,
        pane_id: String,
        session: SessionIdentityV1,
        focus_created: bool,
        reserved: usize,
    },
    ReplaceLostSession {
        session: SessionIdentityV1,
        replacement: SessionIdentityV1,
    },
    RestoreOrigin {
        tab_id: String,
        pane_id: String,
        session: SessionIdentityV1,
    },
    RemovePane {
        tab_id: String,
        pane_id: String,
        return_to: Option<String>,
        #[serde(default)]
        restore_monitor: bool,
    },
    ReorderPane {
        tab_id: String,
        pane_id: String,
        to_index: usize,
    },
    MovePane {
        from_tab_id: String,
        to_tab_id: String,
        pane_id: String,
        to_index: usize,
        #[serde(default)]
        stay_in_source: bool,
        active: Option<String>,
        replacement: Option<String>,
    },
    SetHidden {
        tab_id: String,
        pane_id: String,
        hidden: bool,
    },
    SelectPane {
        tab_id: String,
        pane_id: String,
        activate: bool,
    },
    ToggleMode {
        tab_id: String,
        pane_id: Option<String>,
    },
    CycleFocus {
        tab_id: String,
        previous: bool,
    },
    OpenContent {
        tab_id: String,
        pane_id: String,
        content: StationPaneContentV1,
    },
    ReplaceContent {
        tab_id: String,
        pane_id: String,
        content: StationPaneContentV1,
    },
    TransferToNew {
        tab_id: String,
        id: String,
        name: String,
        initial_tab_id: String,
        replacement_tab_id: Option<String>,
    },
    TransferTab {
        tab_id: String,
        target_workspace_id: String,
        replacement_tab_id: Option<String>,
    },
    Verify,
    ProtectCatalog {
        bundle: HostExportBundleV1,
        sources: Vec<TerminalSourceV1>,
    },
    ResolveCatalog {
        associations: Vec<HostImportAssociationV1>,
        polar_instances: Vec<PolarConnectionV1>,
    },
    Archive,
    Restore,
    Open,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Panel {
    LayoutMap,
    Inbox,
}

impl DesktopCommand {
    pub fn initial_catalog(&self, format: LayoutFormat) -> Result<DesktopCatalog, String> {
        let tab = self
            .initial_tab_id
            .clone()
            .ok_or("Missing initial Tab ID")?;
        DesktopCatalog::empty(format, self.workspace_id.clone(), tab)
    }
}

impl DesktopCatalog {
    /// An immutable proposal. Only the persistence owner can publish it after
    /// successful durable replacement. A rejected proposal cannot change self.
    pub fn plan(&self, command: DesktopCommand) -> Result<Self, String> {
        let DesktopCommand {
            base_revision,
            workspace_id,
            edit,
            ..
        } = command;
        if self.revision() != base_revision {
            return Err("Workspace changed".into());
        }
        let index = self.index(&workspace_id)?;
        let validate_session = |s: &SessionIdentityV1| {
            if s.tmux_session_id.starts_with('$') {
                Err("Cannot persist a transient tmux Session ID".to_owned())
            } else {
                Ok(())
            }
        };
        match &edit {
            Edit::AppendSessions { sessions, .. }
            | Edit::PlaceSessions { sessions, .. }
            | Edit::ColumbusBatch { sessions } => {
                for s in sessions {
                    validate_session(s)?;
                }
            }
            Edit::KeepSession { session, .. }
            | Edit::ShowTerminal { session, .. }
            | Edit::ToggleSession { session, .. }
            | Edit::RestoreOrigin { session, .. }
            | Edit::ReplaceLostSession {
                replacement: session,
                ..
            } => validate_session(session)?,
            _ => {}
        }
        let mut next = self.clone();
        let mut affected = vec![index];
        match edit {
            Edit::Verify => return Ok(self.clone()),
            Edit::OpenWindows { ids } => {
                let mut seen = BTreeSet::new();
                for id in &ids {
                    self.index(id)?;
                    if self.data.archived_workspace_ids.contains(id) || !seen.insert(id) {
                        return Err("Invalid open Workspace".into());
                    }
                }
                if let Some(first) = ids.first() {
                    if !ids.contains(&next.data.selected_workspace_id) {
                        next.data.selected_workspace_id = first.clone();
                    }
                }
                next.data.open_workspace_ids = ids;
                affected.clear();
            }
            Edit::CreateWorkspace {
                id,
                tab_id,
                name,
                points,
                replacing,
            } => {
                let mut created = Self::empty(self.format, id.clone(), tab_id)?;
                let record = created.editable(0);
                record.apply(Edit::RenameWorkspace { name })?;
                record.apply(Edit::Font { points })?;
                next.append_workspace(record.clone())?;
                next.bind(id, replacing)?;
                affected.clear();
            }
            Edit::BindWorkspace { replacing } => {
                next.bind(workspace_id, replacing)?;
                affected.clear();
            }
            Edit::ImportCopy { copy } => {
                if copy.revision != Some(WorkspaceRevision::new(1))
                    || copy.portable_source_workspace_id.is_none()
                {
                    return Err("Expected a new portable Workspace copy".into());
                }
                next.append_workspace(*copy)?;
                affected.clear();
            }
            Edit::ResolveWorkspace {
                workspace_revision,
                associations,
                polar_instances,
            } => {
                let prior = &self.data.workspaces[index];
                if prior.revision != Some(workspace_revision) {
                    return Err("Workspace changed during resolution".into());
                }
                let native = serde_json::to_value(prior).map_err(|e| e.to_string())?;
                let mut result = dispatch(Request::ResolveNative {
                    native,
                    associations,
                    polar_instances,
                })?;
                if result["changed"] == true {
                    let resolved: SavedWorkspace = serde_json::from_value(result["native"].take())
                        .map_err(|e| e.to_string())?;
                    if resolved.id != workspace_id {
                        return Err("Workspace identity changed".into());
                    }
                    next.data.workspaces[index] = Arc::new(resolved);
                }
            }
            Edit::ProtectCatalog { .. } | Edit::ResolveCatalog { .. } => {
                let catalog = serde_json::to_value(&self.data).map_err(|e| e.to_string())?;
                let request = match edit {
                    Edit::ProtectCatalog { bundle, sources } => Request::ProtectCatalog {
                        catalog,
                        bundle,
                        sources,
                    },
                    Edit::ResolveCatalog {
                        associations,
                        polar_instances,
                    } => Request::ResolveCatalog {
                        catalog,
                        associations,
                        polar_instances,
                    },
                    _ => unreachable!(),
                };
                let converted: Envelope =
                    serde_json::from_value(dispatch(request)?).map_err(|e| e.to_string())?;
                if converted.workspaces.len() != self.data.workspaces.len() {
                    return Err("Workspace count changed".into());
                }
                affected.clear();
                for (i, w) in converted.workspaces.into_iter().enumerate() {
                    let old = &self.data.workspaces[i];
                    if old.id != w.id {
                        return Err("Workspace identity changed during switch".into());
                    }
                    if old != &w {
                        next.data.workspaces[i] = w;
                        affected.push(i);
                    }
                }
            }
            Edit::Archive | Edit::Restore | Edit::Open => {
                let action = match edit {
                    Edit::Archive => "manage_archive",
                    Edit::Restore => "restore",
                    _ => "open",
                };
                let decision = crate::decide_workspace_lifecycle(crate::WorkspaceLifecycleInput {
                    action: action.into(),
                    ids: self.data.workspaces.iter().map(|w| w.id.clone()).collect(),
                    selected: self.data.selected_workspace_id.clone(),
                    open: self.data.open_workspace_ids.clone(),
                    archived: self.data.archived_workspace_ids.clone(),
                    bound: None,
                    target: Some(workspace_id.clone()),
                    tab_count: 0,
                    tab_index: None,
                });
                if let Some(err) = decision.error {
                    return Err(err);
                }
                let d = &mut next.data;
                d.selected_workspace_id = decision.selected;
                match edit {
                    Edit::Restore => d.archived_workspace_ids.retain(|id| *id != workspace_id),
                    Edit::Archive => {
                        d.open_workspace_ids.retain(|id| *id != workspace_id);
                        d.archived_workspace_ids.push(workspace_id);
                    }
                    _ => {
                        if !d.open_workspace_ids.contains(&workspace_id) {
                            d.open_workspace_ids.push(workspace_id)
                        }
                    }
                }
            }
            _ if self.data.archived_workspace_ids.contains(&workspace_id) => {
                return Err("Workspace is archived".into())
            }
            Edit::TransferToNew {
                tab_id,
                id,
                name,
                initial_tab_id,
                replacement_tab_id,
            } => {
                let mut new = Self::empty(self.format, id, initial_tab_id)?;
                let record = new.editable(0);
                record.name = name;
                record.managed_terminal_font_size_points =
                    self.data.workspaces[index].managed_terminal_font_size_points;
                record.tabs.push(
                    next.editable(index)
                        .remove_tab(&tab_id, replacement_tab_id)?,
                );
                record.select(1);
                next.append_workspace(record.clone())?;
            }
            Edit::TransferTab {
                tab_id,
                target_workspace_id,
                replacement_tab_id,
            } => {
                let target = self.index(&target_workspace_id)?;
                if target == index
                    || self
                        .data
                        .archived_workspace_ids
                        .contains(&target_workspace_id)
                {
                    return Err("Invalid transfer target".into());
                }
                let tab = next
                    .editable(index)
                    .remove_tab(&tab_id, replacement_tab_id)?;
                let dest = next.editable(target);
                dest.tabs.push(tab);
                dest.select(dest.tabs.len() - 1);
                affected.push(target);
            }
            _ => next.editable(index).apply(edit)?,
        }
        self.finish(next, affected)
    }

    /// Only the initial disk read calls this. Live setup PTYs and mixed utility
    /// tabs must never be pruned while applying an edit or reading back a save.
    pub fn cold_start(&self) -> Result<(Self, std::collections::BTreeMap<String, bool>), String> {
        let mut next = self.clone();
        let mut scopes = std::collections::BTreeMap::new();
        let mut affected = Vec::new();
        let active = |id: &String| {
            self.data.workspaces.iter().any(|w| w.id == *id)
                && !self.data.archived_workspace_ids.contains(id)
        };
        if !active(&next.data.selected_workspace_id) {
            next.data.selected_workspace_id = self
                .data
                .workspaces
                .iter()
                .find(|w| active(&w.id))
                .ok_or("Missing active Workspace")?
                .id
                .clone();
        }
        let mut seen = BTreeSet::new();
        next.data
            .open_workspace_ids
            .retain(|id| active(id) && seen.insert(id.clone()));
        for (index, w) in self.data.workspaces.iter().enumerate() {
            for tab in &w.tabs {
                let mut survivors = std::collections::BTreeMap::new();
                let mut remove = Vec::new();
                let mut legacy = 0;
                for p in &tab.panes {
                    match &p.content {
                        Some(
                            StationPaneContentV1::LocalDiagnostics {}
                            | StationPaneContentV1::RemoteHosts {},
                        ) => {
                            if tab.id == w.selected_tab_id {
                                scopes.entry(w.id.clone()).or_insert(matches!(
                                    p.content,
                                    Some(StationPaneContentV1::RemoteHosts {})
                                ));
                            }
                            legacy += 1;
                            remove.push(&p.id);
                        }
                        Some(StationPaneContentV1::ToolSetup { .. }) => remove.push(&p.id),
                        None => {
                            let key = (&p.execution_target_id, &p.tmux_session_id);
                            let retained = survivors.entry(key).or_insert(&p.id);
                            if *retained != &p.id {
                                if tab.main_pane_id.as_ref() == Some(&p.id)
                                    || (tab.main_pane_id.as_ref() != Some(*retained)
                                        && w.selected_pane_id.as_ref() == Some(&p.id))
                                {
                                    remove.push(*retained);
                                    *retained = &p.id;
                                } else {
                                    remove.push(&p.id);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if remove.is_empty() {
                    continue;
                }
                if affected.last() != Some(&index) {
                    affected.push(index);
                }
                let record = next.editable(index);
                if legacy == tab.panes.len() && record.tabs.len() > 1 {
                    record.remove_tab(&tab.id, None)?;
                } else {
                    for id in remove {
                        record.apply(Edit::RemovePane {
                            tab_id: tab.id.clone(),
                            pane_id: id.clone(),
                            return_to: None,
                            restore_monitor: false,
                        })?;
                    }
                }
            }
        }
        Ok((self.finish(next, affected)?, scopes))
    }

    fn finish(&self, mut next: Self, affected: Vec<usize>) -> Result<Self, String> {
        let mut changed = next.data.workspaces.len() != self.data.workspaces.len()
            || next.data.selected_workspace_id != self.data.selected_workspace_id
            || next.data.open_workspace_ids != self.data.open_workspace_ids
            || next.data.archived_workspace_ids != self.data.archived_workspace_ids;
        for index in affected {
            let original = &self.data.workspaces[index];
            let w = next.editable(index);
            if self.format == LayoutFormat::Linux {
                w.selected_pane_id = None;
            }
            if w == original.as_ref() {
                next.data.workspaces[index] = Arc::clone(original);
                continue;
            }
            w.revision = Some(
                original
                    .revision
                    .ok_or("Missing revision")?
                    .checked_next()
                    .map_err(|e| e.to_string())?,
            );
            if self.format == LayoutFormat::MacOS {
                w.structure_fingerprint = Some(w.structure().compute_structure_fingerprint());
            }
            w.validate(self.format, true)?;
            changed = true;
        }
        if !changed {
            return Ok(self.clone());
        }
        next.data.schema_version = 2;
        next.data.catalog_revision = self.revision().checked_next().map_err(|e| e.to_string())?;
        Ok(next)
    }
    fn append_workspace(&mut self, mut w: SavedWorkspace) -> Result<(), String> {
        if self.data.workspaces.iter().any(|old| old.id == w.id)
            || w.id.is_empty()
            || !w.extra.is_empty()
        {
            return Err("Invalid new Workspace".into());
        }
        w.name = label(&w.name)?.to_owned();
        workspace_settings::font_preference(&w.id, i64::from(w.managed_terminal_font_size_points))?;
        match self.format {
            LayoutFormat::MacOS => {
                w.structure_fingerprint = Some(w.structure().compute_structure_fingerprint())
            }
            LayoutFormat::Linux => {
                w.structure_fingerprint = None;
                w.selected_pane_id = None;
            }
        }
        w.validate(self.format, true)?;
        self.data.workspaces.push(Arc::new(w));
        Ok(())
    }

    fn bind(&mut self, id: String, replacing: Option<String>) -> Result<(), String> {
        if self.data.archived_workspace_ids.contains(&id) {
            return Err("Workspace is archived".into());
        }
        let ids = &mut self.data.open_workspace_ids;
        if let Some(from) = replacing {
            if let Some(i) = ids.iter().position(|x| *x == from) {
                if ids.contains(&id) {
                    if from != id {
                        ids.remove(i);
                    }
                } else {
                    ids[i] = id.clone();
                }
            }
        }
        if !ids.contains(&id) {
            ids.push(id.clone());
        }
        self.data.selected_workspace_id = id;
        Ok(())
    }

    fn index(&self, id: &str) -> Result<usize, String> {
        self.data
            .workspaces
            .iter()
            .position(|w| w.id == id)
            .ok_or_else(|| "Workspace no longer exists".into())
    }
    fn editable(&mut self, index: usize) -> &mut SavedWorkspace {
        Arc::make_mut(&mut self.data.workspaces[index])
    }
}

impl SavedWorkspace {
    fn structure(&self) -> WorkspaceStructureSnapshotV1 {
        WorkspaceStructureSnapshotV1 {
            schema_version: 1,
            workspace_id: self.id.clone(),
            workspace_name: self.name.clone(),
            structure_revision: self.revision.unwrap_or(WorkspaceRevision::new(1)).get(),
            structure_fingerprint: String::new(),
            selected_tab_id: self.selected_tab_id.clone(),
            selected_pane_id: self.selected_pane_id.clone(),
            tabs: self
                .tabs
                .iter()
                .map(|t| WorkspaceStructureTabV1 {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    display_mode: if t.focus() {
                        DisplayMode::Focus
                    } else {
                        DisplayMode::Monitor
                    },
                    main_pane_id: t.main_pane_id.clone(),
                    canonical_pane_ids: t.panes.iter().map(|p| p.id.clone()).collect(),
                    visual_pane_ids: t.visual_pane_ids.clone(),
                    panes: t
                        .panes
                        .iter()
                        .map(|p| WorkspaceStructurePaneV1 {
                            id: p.id.clone(),
                            execution_target_id: p.execution_target_id.clone(),
                            tmux_session_id: p.tmux_session_id.clone(),
                            content: p.content.clone(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    fn idx(&self, id: &str) -> Result<usize, String> {
        self.tabs
            .iter()
            .position(|t| t.id == id)
            .ok_or_else(|| "Tab no longer exists".into())
    }
    fn select(&mut self, i: usize) {
        let t = &self.tabs[i];
        self.selected_tab_id = t.id.clone();
        self.selected_pane_id = t.main_pane_id.clone().or_else(|| t.first_visible());
    }
    fn empty_tab(&self, id: String, title: String) -> Result<SavedTab, String> {
        if id.is_empty() || self.tabs.iter().any(|t| t.id == id) {
            return Err("Invalid new Tab ID".into());
        }
        let linux = self.tabs[0].display_mode.is_some();
        Ok(SavedTab {
            id,
            title: label(&title)?.into(),
            panes: vec![],
            main_pane_id: None,
            visual_pane_ids: vec![],
            canonical_pane_ids: linux.then(Vec::new),
            display_mode: linux.then_some(Mode::Monitor),
            mode: (!linux).then_some(Mode::Monitor),
            split_ratios: None,
            folded: None,
            extra: Default::default(),
        })
    }
    fn remove_tab(&mut self, id: &str, replacement: Option<String>) -> Result<SavedTab, String> {
        let i = self.idx(id)?;
        match (self.tabs.len(), replacement) {
            (1, Some(id)) => self.tabs.push(self.empty_tab(id, "Main".into())?),
            (1, None) | (_, Some(_)) => return Err("Invalid replacement for last Tab".into()),
            _ => {}
        }
        let old = self.tabs.remove(i);
        if self.tabs.iter().all(|t| t.folded == Some(true)) {
            self.tabs[0].folded = None;
        }
        if !self.tabs.iter().any(|t| t.folded == Some(true)) {
            self.folded_tabs_expanded = None;
        }
        if self.selected_tab_id == id {
            self.select(i.min(self.tabs.len() - 1));
        }
        Ok(old)
    }
    fn insert_terminal(
        &mut self,
        i: usize,
        id: String,
        session: SessionIdentityV1,
        reserved: usize,
    ) -> Result<(), String> {
        if id.is_empty() || self.tabs.iter().flat_map(|t| &t.panes).any(|p| p.id == id) {
            return Err("Pane identity unavailable".into());
        }
        let tab = &mut self.tabs[i];
        if tab.panes.len().saturating_add(reserved) >= MAX_PANES_PER_TAB {
            return Err("Tab full".into());
        }
        tab.panes.push(SavedPane {
            id,
            execution_target_id: Some(session.execution_target_id),
            tmux_session_id: Some(session.tmux_session_id),
            content: None,
            source: None,
            hidden: None,
            extra: Default::default(),
        });
        tab.repair();
        Ok(())
    }

    fn apply(&mut self, edit: Edit) -> Result<(), String> {
        use Edit::*;
        match edit {
            RenameWorkspace { name } => self.name = label(&name)?.into(),
            Font { points } => {
                workspace_settings::font_preference(&self.id, i64::from(points))?;
                self.managed_terminal_font_size_points = points;
            }
            Panel { panel, visible } => match panel {
                self::Panel::LayoutMap => self.layout_map_visible = Some(visible),
                self::Panel::Inbox => self.inbox_visible = Some(visible),
            },
            SplitRatios { tab_id, ratios } => {
                let i = self.idx(&tab_id)?;
                self.tabs[i].split_ratios = Some(ratios);
            }
            Settings { layout } => {
                let mut value = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
                workspace_settings::apply_layout(&mut value, layout)?;
                *self = serde_json::from_value(value).map_err(|e| e.to_string())?;
            }
            AddTab { tab_id, title } => {
                self.tabs.push(self.empty_tab(tab_id, title)?);
                self.select(self.tabs.len() - 1);
            }
            SelectTab { tab_id } => self.select(self.idx(&tab_id)?),
            RenameTab { tab_id, title } => {
                let i = self.idx(&tab_id)?;
                self.tabs[i].title = label(&title)?.into();
            }
            DeleteTab {
                tab_id,
                replacement_tab_id,
            } => {
                self.remove_tab(&tab_id, replacement_tab_id)?;
            }
            OrderTabs { ids } => {
                if self.tabs.len() != ids.len() {
                    return Err("Tab count changed".into());
                }
                let mut tabs = std::mem::take(&mut self.tabs)
                    .into_iter()
                    .map(|t| (t.id.clone(), t))
                    .collect::<std::collections::BTreeMap<_, _>>();
                for id in ids {
                    self.tabs
                        .push(tabs.remove(&id).ok_or("Unknown or repeated Tab")?);
                }
            }
            CloseOtherTabs { ref tab_id } | CloseRightTabs { ref tab_id } => {
                let anchor = self.idx(tab_id)?;
                let others = matches!(edit, CloseOtherTabs { .. });
                let ids = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| if others { *i != anchor } else { *i > anchor })
                    .map(|(_, t)| t.id.clone())
                    .collect::<Vec<_>>();
                for id in ids {
                    self.remove_tab(&id, None)?;
                }
            }
            ReorderTab { tab_id, to_index } => {
                let i = self.idx(&tab_id)?;
                if to_index >= self.tabs.len() {
                    return Err("Tab index out of range".into());
                }
                let tab = self.tabs.remove(i);
                self.tabs.insert(to_index, tab);
            }
            TabGroup { action } => {
                let selected = self.idx(&self.selected_tab_id)?;
                let index = match &action {
                    TabGroupAction::Fold { index } | TabGroupAction::Restore { index, .. } => {
                        Some(*index)
                    }
                    _ => None,
                };
                let folded = self
                    .tabs
                    .iter()
                    .map(|t| t.folded == Some(true))
                    .collect::<Vec<_>>();
                let d = tab_group(
                    &folded,
                    selected,
                    self.folded_tabs_expanded == Some(true) || folded[selected],
                    action,
                )?;
                if d.selected != selected {
                    self.select(d.selected)
                }
                self.folded_tabs_expanded = d.expanded.then_some(true);
                if let (Some(i), Some(fold)) = (index, d.folded) {
                    self.tabs[i].folded = fold.then_some(true);
                    if let Some(dest) = d.insert_index {
                        let tab = self.tabs.remove(i);
                        self.tabs.insert(dest, tab);
                    }
                }
            }
            SplitPositions { tabs } => {
                for (id, ratios) in tabs {
                    let i = self.idx(&id)?;
                    self.tabs[i].split_ratios = Some(ratios);
                }
            }
            Visibility { layout_map, inbox } => {
                self.layout_map_visible = Some(layout_map);
                self.inbox_visible = Some(inbox);
            }
            ColumbusBatch { sessions } => {
                if sessions.is_empty() {
                    return Err("No Sessions selected".into());
                }
                let first = self.tabs.len();
                for batch in sessions.chunks(MAX_PANES_PER_TAB) {
                    let id = crate::WorkspaceTabId::new().to_string();
                    self.apply(AddTab {
                        tab_id: id.clone(),
                        title: "Columbus".into(),
                    })?;
                    self.apply(PlaceSessions {
                        tab_id: id,
                        sessions: batch.to_vec(),
                    })?;
                }
                self.select(first);
            }
            KeepSession {
                tab_id,
                session,
                pane_id,
                reserved,
            } => {
                if tab_id != self.selected_tab_id {
                    return Err("Source Tab changed".into());
                }
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let plan = plan_pane_placement(PanePlacementInput {
                    panes: t
                        .panes
                        .iter()
                        .map(|p| PanePlacementMember {
                            id: p.id.clone(),
                            session: p.session(),
                        })
                        .collect(),
                    sessions: vec![session.clone()],
                    reserved,
                    unbound: 0,
                });
                if plan.full {
                    return Err("Tab full".into());
                }
                let id = if let Some(existing) = plan.existing.first() {
                    existing.clone()
                } else {
                    let id = pane_id.unwrap_or_else(|| ManagedPaneId::new().to_string());
                    t.panes.push(SavedPane {
                        id: id.clone(),
                        execution_target_id: Some(session.execution_target_id),
                        tmux_session_id: Some(session.tmux_session_id),
                        source: None,
                        content: None,
                        hidden: None,
                        extra: Default::default(),
                    });
                    t.repair();
                    id
                };
                self.apply(SelectPane {
                    tab_id,
                    pane_id: id,
                    activate: true,
                })?;
            }
            AppendSessions {
                tab_id,
                sessions,
                reserved,
                focus_single,
                monitor,
            } => {
                let i = self.idx(&tab_id)?;
                let focus = if focus_single && sessions.len() == 1 && self.selected_tab_id == tab_id
                {
                    Some(sessions[0].clone())
                } else {
                    None
                };
                self.apply(PlaceSessions {
                    tab_id: tab_id.clone(),
                    sessions,
                })?;
                let tab = &mut self.tabs[i];
                if tab.panes.len().saturating_add(reserved) > MAX_PANES_PER_TAB {
                    return Err("Reserved Pane capacity".into());
                }
                if monitor && tab.focus() {
                    tab.set_mode(Mode::Monitor, None);
                }
                if let Some(focus) = focus {
                    let pane_id = tab
                        .panes
                        .iter()
                        .find(|p| p.session().as_ref() == Some(&focus))
                        .ok_or("Session not placed")?
                        .id
                        .clone();
                    let activate = tab.focus();
                    self.apply(SelectPane {
                        tab_id,
                        pane_id,
                        activate,
                    })?;
                }
            }
            ShowTerminal {
                tab_id,
                pane_id,
                session,
                reserved,
                select,
            } => {
                let i = self.idx(&tab_id)?;
                if let Some(existing) = self.tabs[i]
                    .panes
                    .iter_mut()
                    .find(|p| p.session().as_ref() == Some(&session))
                {
                    if existing.id != pane_id {
                        return Err("Session moved".into());
                    }
                    existing.hidden = None;
                } else {
                    self.insert_terminal(i, pane_id.clone(), session, reserved)?;
                }
                if self.tabs[i].focus() {
                    self.tabs[i].set_mode(Mode::Monitor, None);
                }
                if select {
                    self.select(i);
                    self.selected_pane_id = Some(pane_id);
                }
            }
            ToggleSession {
                tab_id,
                pane_id,
                session,
                focus_created,
                reserved,
            } => {
                let i = self.idx(&tab_id)?;
                let t = &self.tabs[i];
                if let Some(pane) = t
                    .panes
                    .iter()
                    .find(|p| p.session().as_ref() == Some(&session))
                {
                    self.apply(RemovePane {
                        tab_id,
                        pane_id: pane.id.clone(),
                        return_to: None,
                        restore_monitor: false,
                    })?;
                } else {
                    self.insert_terminal(i, pane_id.clone(), session, reserved)?;
                    if self.selected_tab_id == tab_id {
                        self.selected_pane_id = Some(pane_id.clone());
                    }
                    if focus_created && self.tabs[i].focus() {
                        self.tabs[i].set_mode(Mode::Focus, Some(pane_id));
                    }
                }
            }
            RestoreOrigin {
                tab_id,
                pane_id,
                session,
            } => {
                let i = self.idx(&tab_id)?;
                if self.tabs[i]
                    .panes
                    .iter()
                    .any(|p| p.session().as_ref() == Some(&session))
                {
                    return Err("Session is already in a different Pane".into());
                }
                self.insert_terminal(i, pane_id, session, 0)?;
            }
            ReplaceLostSession {
                session,
                replacement,
            } => {
                if !self
                    .tabs
                    .iter()
                    .flat_map(|t| &t.panes)
                    .any(|p| p.session().as_ref() == Some(&session))
                {
                    return Ok(());
                }
                let existing = self
                    .tabs
                    .iter()
                    .filter_map(|t| {
                        t.panes
                            .iter()
                            .find(|p| p.session().as_ref() == Some(&replacement))
                            .map(|p| (&t.id, &p.id))
                    })
                    .min_by_key(|(id, _)| *id != &self.selected_tab_id);
                if let Some((tab_id, pane_id)) = existing {
                    return self.apply(SelectPane {
                        tab_id: tab_id.clone(),
                        pane_id: pane_id.clone(),
                        activate: true,
                    });
                }
                for p in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
                    if p.session().as_ref() == Some(&session) {
                        p.execution_target_id = Some(replacement.execution_target_id.clone());
                        p.tmux_session_id = Some(replacement.tmux_session_id.clone());
                        p.source = None;
                    }
                }
            }
            PlaceSessions { tab_id, sessions } => {
                if sessions.len() > MAX_PANES_PER_TAB {
                    return Err("Too many Sessions".into());
                }
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let plan = plan_pane_placement(PanePlacementInput {
                    panes: t
                        .panes
                        .iter()
                        .map(|p| PanePlacementMember {
                            id: p.id.clone(),
                            session: p.session(),
                        })
                        .collect(),
                    sessions,
                    reserved: 0,
                    unbound: 0,
                });
                if plan.full {
                    return Err("Tab full".into());
                }
                if plan.additions.is_empty() {
                    return Ok(());
                }
                let empty = t.panes.is_empty();
                for s in plan.additions {
                    t.panes.push(SavedPane {
                        id: ManagedPaneId::new().to_string(),
                        execution_target_id: Some(s.execution_target_id),
                        tmux_session_id: Some(s.tmux_session_id),
                        source: None,
                        content: None,
                        hidden: None,
                        extra: Default::default(),
                    });
                }
                t.repair();
                if empty && self.selected_tab_id == tab_id {
                    self.select(i);
                }
            }
            RemovePane {
                tab_id,
                pane_id,
                return_to,
                restore_monitor,
            } => {
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let index = t.idx(&pane_id)?;
                let was_main = t.main_pane_id.as_ref() == Some(&pane_id);
                let removed = t.panes.remove(index);
                let setup = matches!(
                    removed.content,
                    Some(StationPaneContentV1::ToolSetup { .. })
                );
                let file = matches!(
                    removed.content,
                    Some(StationPaneContentV1::FileBrowser { .. })
                );
                t.repair();
                if setup && was_main && (restore_monitor || t.panes.is_empty()) {
                    t.set_mode(Mode::Monitor, None);
                }
                if let Some(id) = return_to
                    .filter(|id| (file || setup) && self.selected_tab_id == tab_id && t.visible(id))
                {
                    if t.focus() {
                        t.set_mode(Mode::Focus, Some(id.clone()));
                    }
                    self.selected_pane_id = Some(id);
                } else if self.selected_pane_id.as_ref() == Some(&pane_id) {
                    self.select(i);
                }
            }
            ReorderPane {
                tab_id,
                pane_id,
                to_index,
            } => {
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let index = t.idx(&pane_id)?;
                if to_index >= t.panes.len() {
                    return Err("Pane index out of range".into());
                }
                let p = t.panes.remove(index);
                t.panes.insert(to_index, p);
                t.visual_pane_ids.retain(|id| id != &pane_id);
                t.visual_pane_ids.insert(to_index, pane_id);
                t.main_pane_id = t.visual_pane_ids.first().cloned();
                t.repair();
            }
            MovePane {
                from_tab_id,
                to_tab_id,
                pane_id,
                to_index,
                stay_in_source,
                active,
                replacement,
            } => {
                let i = self.idx(&from_tab_id)?;
                let moved_active = active.as_ref() == Some(&pane_id);
                let j = self.idx(&to_tab_id)?;
                if i == j || to_index > self.tabs[j].panes.len() {
                    return Err("Invalid Pane destination".into());
                }
                let k = self.tabs[i].idx(&pane_id)?;
                let mut p = self.tabs[i].panes.remove(k);
                self.tabs[i].repair();
                let t = &mut self.tabs[j];
                let existing = p.session().and_then(|s| {
                    t.panes
                        .iter_mut()
                        .find(|other| other.session().as_ref() == Some(&s))
                });
                let id = if let Some(other) = existing {
                    if other.source != p.source {
                        return Err("Different original sessions".into());
                    }
                    other.hidden = None;
                    other.id.clone()
                } else {
                    p.hidden = None;
                    t.panes.insert(to_index, p);
                    t.visual_pane_ids.insert(to_index, pane_id.clone());
                    pane_id
                };
                t.repair();
                if stay_in_source {
                    let source = &mut self.tabs[i];
                    let preferred = if moved_active {
                        replacement.as_ref()
                    } else {
                        active.as_ref()
                    };
                    self.selected_tab_id = from_tab_id;
                    self.selected_pane_id = preferred
                        .filter(|id| source.visible(id))
                        .cloned()
                        .or_else(|| source.first_visible());
                    if moved_active && source.focus() && self.selected_pane_id == replacement {
                        source.set_mode(Mode::Focus, self.selected_pane_id.clone());
                    }
                } else {
                    self.selected_tab_id = to_tab_id;
                    self.selected_pane_id = Some(id);
                }
            }
            SetHidden {
                tab_id,
                pane_id,
                hidden,
            } => {
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let k = t.idx(&pane_id)?;
                if (t.panes[k].hidden == Some(true)) == hidden {
                    return Ok(());
                }
                let replacement = t
                    .panes
                    .iter()
                    .enumerate()
                    .skip(k + 1)
                    .chain(t.panes.iter().enumerate().take(k).rev())
                    .find(|(_, p)| p.hidden != Some(true))
                    .map(|(_, p)| p.id.clone());
                if hidden && replacement.is_none() {
                    return Err("Keep one visible Pane".into());
                }
                t.panes[k].hidden = hidden.then_some(true);
                if hidden && t.main_pane_id.as_ref() == Some(&pane_id) {
                    t.main_pane_id = replacement.clone();
                }
                if hidden && self.selected_pane_id.as_ref() == Some(&pane_id) {
                    self.selected_pane_id = replacement;
                }
                t.repair();
            }
            SelectPane {
                tab_id,
                pane_id,
                activate,
            } => {
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let k = t.idx(&pane_id)?;
                if t.panes[k].hidden == Some(true) {
                    t.panes[k].hidden = None;
                    t.split_ratios = None;
                }
                if activate {
                    t.set_mode(Mode::Focus, Some(pane_id.clone()))
                }
                self.selected_tab_id = tab_id;
                self.selected_pane_id = Some(pane_id);
            }
            ToggleMode { tab_id, pane_id } => {
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let main = if t.focus() {
                    let prior = t.main_pane_id.clone();
                    t.set_mode(Mode::Monitor, None);
                    prior
                } else {
                    let main = pane_id
                        .or_else(|| self.selected_pane_id.clone())
                        .filter(|id| t.visible(id))
                        .or_else(|| t.first_visible());
                    t.set_mode(Mode::Focus, main.clone());
                    main
                };
                if self.selected_tab_id == tab_id {
                    self.selected_pane_id = main;
                }
            }
            CycleFocus { tab_id, previous } => {
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                if !t.focus() || self.selected_tab_id != tab_id {
                    return Ok(());
                }
                let ids = t
                    .panes
                    .iter()
                    .filter(|p| p.hidden != Some(true))
                    .map(|p| p.id.as_str())
                    .collect::<Vec<_>>();
                let Some(index) = ids
                    .iter()
                    .position(|id| Some(*id) == t.main_pane_id.as_deref())
                else {
                    return Ok(());
                };
                let id =
                    ids[(index + if previous { ids.len() - 1 } else { 1 }) % ids.len()].to_string();
                t.set_mode(Mode::Focus, Some(id.clone()));
                self.selected_pane_id = Some(id);
            }
            OpenContent {
                tab_id,
                pane_id,
                content,
            } => {
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let force = matches!(
                    content,
                    StationPaneContentV1::ToolSetup { .. } | StationPaneContentV1::SettingsPane {}
                );
                let existing = t.panes.iter_mut().find(|p| {
                    matches!(
                        (&content, &p.content),
                        (
                            StationPaneContentV1::IdeaTree { .. },
                            Some(StationPaneContentV1::IdeaTree { .. })
                        ) | (
                            StationPaneContentV1::SettingsPane {},
                            Some(StationPaneContentV1::SettingsPane {})
                        )
                    )
                });
                let id = if let Some(p) = existing {
                    p.hidden = None;
                    p.id.clone()
                } else {
                    t.panes.push(SavedPane {
                        id: pane_id.clone(),
                        content: Some(content),
                        source: None,
                        execution_target_id: None,
                        tmux_session_id: None,
                        hidden: None,
                        extra: Default::default(),
                    });
                    t.repair();
                    pane_id
                };
                if force || t.focus() {
                    t.set_mode(Mode::Focus, Some(id.clone()))
                }
                self.selected_tab_id = tab_id;
                self.selected_pane_id = Some(id);
            }
            ReplaceContent {
                tab_id,
                pane_id,
                content,
            } => {
                let i = self.idx(&tab_id)?;
                let t = &mut self.tabs[i];
                let k = t.idx(&pane_id)?;
                if t.panes[k].content.is_none() || self.selected_tab_id != tab_id {
                    return Err("Missing content Pane".into());
                }
                t.panes[k].content = Some(content);
                self.selected_pane_id = Some(pane_id);
            }
            Verify
            | OpenWindows { .. }
            | CreateWorkspace { .. }
            | BindWorkspace { .. }
            | ImportCopy { .. }
            | ResolveWorkspace { .. }
            | ProtectCatalog { .. }
            | ResolveCatalog { .. }
            | Open
            | Archive
            | Restore
            | TransferToNew { .. }
            | TransferTab { .. } => return Err("Expected Workspace edit".into()),
        }
        Ok(())
    }
}

impl SavedPane {
    fn session(&self) -> Option<SessionIdentityV1> {
        Some(SessionIdentityV1 {
            execution_target_id: self.execution_target_id.clone()?,
            tmux_session_id: self.tmux_session_id.clone()?,
        })
    }
}
impl SavedTab {
    fn focus(&self) -> bool {
        self.mode.or(self.display_mode) == Some(Mode::Focus)
    }
    fn first_visible(&self) -> Option<String> {
        self.panes
            .iter()
            .find(|p| p.hidden != Some(true))
            .map(|p| p.id.clone())
    }
    fn visible(&self, id: &str) -> bool {
        self.panes
            .iter()
            .any(|p| p.id == id && p.hidden != Some(true))
    }
    fn idx(&self, id: &str) -> Result<usize, String> {
        self.panes
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| "Pane no longer exists".into())
    }
    fn set_mode(&mut self, mode: Mode, main: Option<String>) {
        if self.mode.or(self.display_mode) != Some(mode) {
            self.split_ratios = None;
        }
        if self.mode.is_some() {
            self.mode = Some(mode)
        } else {
            self.display_mode = Some(mode)
        }
        self.main_pane_id = main;
        self.promote();
    }
    fn promote(&mut self) {
        if self.focus() {
            if let Some(index) = self
                .visual_pane_ids
                .iter()
                .position(|id| Some(id) == self.main_pane_id.as_ref())
            {
                self.visual_pane_ids.swap(0, index);
            }
        } else {
            self.main_pane_id = None;
            self.visual_pane_ids = self.panes.iter().map(|p| p.id.clone()).collect();
        }
    }
    fn repair(&mut self) {
        self.split_ratios = None;
        let ids = self.panes.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        if self.canonical_pane_ids.is_some() {
            self.canonical_pane_ids = Some(ids.clone())
        }
        self.visual_pane_ids.retain(|id| ids.contains(id));
        for id in ids {
            if !self.visual_pane_ids.contains(&id) {
                self.visual_pane_ids.push(id)
            }
        }
        if !self.panes.is_empty() && self.first_visible().is_none() {
            self.panes[0].hidden = None
        }
        if self.focus()
            && self
                .main_pane_id
                .as_deref()
                .is_none_or(|id| !self.visible(id))
        {
            self.main_pane_id = self
                .visual_pane_ids
                .iter()
                .find(|id| self.visible(id))
                .cloned();
        }
        self.promote();
    }
}
