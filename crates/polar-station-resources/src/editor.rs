//! Revision-bound Resource draft shared by native Settings surfaces.
//! Persistence, validation and lifecycle remain in the existing catalog service.
use crate::{
    ResourceEntryProjection, ResourceGroup, ResourcePage, ResourceSpec, ResourceTargetKind,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{
    AndroidMirrorSpec, FileMappingSpec, PortForwardSpec, ResourceCatalog, ResourceId, ResourceKind,
};

const DEFAULT_FILE_MAPPING_ROOT: &str = if cfg!(target_os = "macos") {
    "~/Polar/Volumes.noindex"
} else {
    "~/Polar/remote"
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileMappingPrefill {
    pub request_id: String,
    pub execution_target_id: String,
    pub remote_directory: String,
    pub source_path: String,
}

#[derive(Debug, Deserialize)]
pub struct ResourceEditorSnapshot {
    catalog: ResourceCatalog,
    entries: Vec<ResourceEntryProjection>,
    available_target_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResourceEditorInput {
    Snapshot {
        catalog: ResourceCatalog,
    },
    Observe {
        projection: Box<ResourceEditorSnapshot>,
    },
    Filter {
        kind: Option<ResourceKind>,
    },
    ChooseType,
    RefreshView,
    ChangeEntry {
        entry: ResourceSpec,
    },
    Open {
        id: ResourceId,
    },
    Edit,
    Back,
    RequestRemove,
    Change {
        catalog: ResourceCatalog,
    },
    Add {
        kind: ResourceKind,
        execution_target_id: String,
    },
    Remove {
        id: ResourceId,
    },
    Prefill {
        prefill: FileMappingPrefill,
    },
    Apply,
    Reload,
    Close,
    Discard,
    KeepEditing,
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceEditorConfirmation {
    Reload,
    Close,
    Remove,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResourceEditorEffect {
    Apply { catalog: ResourceCatalog },
    Reload,
    Close,
}

#[derive(Debug, Serialize)]
pub struct ResourceEditorView {
    pub page: ResourcePage,
    pub filter: Option<ResourceKind>,
    pub groups: Vec<ResourceGroup>,
    pub detail: Option<crate::ResourceItem>,
    pub source_path: Option<String>,
    pub validation: Option<String>,
    pub path_problem: Option<(&'static str, String)>,
    pub catalog: ResourceCatalog,
    pub loaded: bool,
    pub dirty: bool,
    pub can_apply: bool,
    pub selected: Option<ResourceId>,
    pub confirmation: Option<ResourceEditorConfirmation>,
    pub confirmation_title: &'static str,
    pub discard_label: &'static str,
    pub keep_label: &'static str,
    pub message: Option<String>,
}

#[derive(Default)]
pub struct ResourceEditor {
    page: ResourcePage,
    filter: Option<ResourceKind>,
    entries: BTreeMap<ResourceId, ResourceEntryProjection>,
    targets: Option<BTreeMap<String, ResourceTargetKind>>,
    baseline: Option<ResourceCatalog>,
    latest: Option<ResourceCatalog>,
    draft: ResourceCatalog,
    selected: Option<ResourceId>,
    confirmation: Option<ResourceEditorConfirmation>,
    prefill: Option<FileMappingPrefill>,
    consumed_prefill: Option<FileMappingPrefill>,
    submitted: Option<ResourceCatalog>,
    message: Option<String>,
}

fn same_configuration(a: &ResourceCatalog, b: &ResourceCatalog) -> bool {
    a.schema_version == b.schema_version
        && a.file_mappings == b.file_mappings
        && a.port_forwards == b.port_forwards
        && a.android_mirrors == b.android_mirrors
}

impl ResourceEditor {
    fn dirty(&self) -> bool {
        self.baseline
            .as_ref()
            .is_some_and(|base| !same_configuration(base, &self.draft))
    }
    pub fn view(&self) -> ResourceEditorView {
        let mut groups = crate::directory::directory(&self.draft, &self.entries);
        let detail = groups
            .iter()
            .flat_map(|g| &g.items)
            .find(|i| Some(i.id) == self.selected)
            .cloned();
        if let Some(kind) = self.filter {
            for group in &mut groups {
                group.items.retain(|item| item.kind == kind);
            }
            groups.retain(|g| !g.items.is_empty());
        }
        let validation = self
            .targets
            .as_ref()
            .filter(|_| self.dirty())
            .and_then(|targets| crate::validate_catalog(&self.draft, targets).err())
            .map(|e| e.message);
        ResourceEditorView {
            page: self.page,
            filter: self.filter,
            groups,
            detail,
            source_path: self
                .consumed_prefill
                .as_ref()
                .filter(|p| {
                    self.draft.file_mappings.iter().any(|m| {
                        Some(m.id) == self.selected
                            && m.remote_path == p.remote_directory
                            && m.execution_target_id == p.execution_target_id
                    })
                })
                .map(|p| p.source_path.clone()),
            catalog: self.draft.clone(),
            loaded: self.baseline.is_some(),
            dirty: self.dirty(),
            can_apply: validation.is_none()
                && self.submitted.is_none()
                && self.dirty()
                && self
                    .latest
                    .as_ref()
                    .is_some_and(|latest| latest.revision == self.draft.revision),
            path_problem: self
                .draft
                .file_mappings
                .iter()
                .find(|mapping| Some(mapping.id) == self.selected)
                .and_then(crate::validation::mapping_path_problem)
                .map(|(field, error)| (field, error.message)),
            validation,
            selected: self.selected,
            confirmation: self.confirmation,
            message: self.message.clone(),
            confirmation_title: if self.confirmation == Some(ResourceEditorConfirmation::Remove) {
                "Remove this resource when you apply changes?"
            } else {
                "Discard unapplied Resource changes?"
            },
            discard_label: match self.confirmation {
                Some(ResourceEditorConfirmation::Remove) => "Remove resource",
                Some(ResourceEditorConfirmation::Close) => "Discard and Close",
                _ => "Discard and Reload",
            },
            keep_label: "Keep Editing",
        }
    }
    fn snapshot(&mut self, catalog: ResourceCatalog) {
        if self
            .latest
            .as_ref()
            .is_some_and(|latest| latest.revision > catalog.revision)
        {
            return;
        }
        if self
            .submitted
            .as_ref()
            .is_some_and(|sent| same_configuration(sent, &catalog))
        {
            if self.page == ResourcePage::Edit && same_configuration(&self.draft, &catalog) {
                self.page = ResourcePage::Detail;
            }
            self.draft.revision = catalog.revision;
            self.baseline = Some(catalog.clone());
            self.submitted = None;
            self.message = None;
        } else if self.baseline.is_none()
            || !self.dirty()
            || same_configuration(&self.draft, &catalog)
        {
            self.draft = catalog.clone();
            self.baseline = Some(catalog.clone());
            self.message = None;
        } else if self.draft.revision != catalog.revision {
            self.message = Some(
                "The Host catalog changed. This draft is preserved; Reload discards it.".into(),
            );
        }
        self.latest = Some(catalog);
        if self.selected.is_some_and(|id| !self.contains(id)) {
            self.selected = None;
            self.page = ResourcePage::Directory;
        }
        if let Some(prefill) = self.prefill.take() {
            self.prefill(prefill);
        }
    }
    fn prefill(&mut self, prefill: FileMappingPrefill) {
        if self.baseline.is_none() {
            self.prefill = Some(prefill);
            return;
        }
        if self.consumed_prefill.as_ref() == Some(&prefill) {
            return;
        }
        if let Some(mapping) = self.draft.file_mappings.iter().find(|mapping| {
            mapping.execution_target_id == prefill.execution_target_id
                && mapping.remote_path == prefill.remote_directory
        }) {
            self.selected = Some(mapping.id);
        } else if self.consumed_prefill.as_ref() != Some(&prefill) {
            let id = ResourceId::new();
            self.draft.file_mappings.push(FileMappingSpec {
                id,
                name: "File Mapping".into(),
                enabled: true,
                execution_target_id: prefill.execution_target_id.clone(),
                remote_path: prefill.remote_directory.clone(),
                local_path: format!("{DEFAULT_FILE_MAPPING_ROOT}/{id}"),
            });
            self.selected = Some(id);
        }
        if self.selected.is_some() {
            self.page = ResourcePage::Edit;
        }
        self.consumed_prefill = Some(prefill);
    }
    fn add(&mut self, kind: ResourceKind, target: String) {
        if self.baseline.is_none() {
            return;
        }
        let id = ResourceId::new();
        match kind {
            ResourceKind::FileMapping => self.draft.file_mappings.push(FileMappingSpec {
                id,
                name: "File Mapping".into(),
                enabled: false,
                execution_target_id: target,
                remote_path: "/home/operator".into(),
                local_path: format!("{DEFAULT_FILE_MAPPING_ROOT}/{id}"),
            }),
            ResourceKind::PortForward => self.draft.port_forwards.push(PortForwardSpec {
                id,
                name: "Port Forward".into(),
                enabled: false,
                execution_target_id: target,
                bind_address: "127.0.0.1".into(),
                allow_non_loopback: false,
                local_port_start: 8080,
                local_port_end: 8080,
                remote_host: "127.0.0.1".into(),
                remote_port_start: 8080,
            }),
            ResourceKind::AndroidMirror => self.draft.android_mirrors.push(AndroidMirrorSpec {
                id,
                name: "Android Mirror".into(),
                enabled: false,
                execution_target_id: target,
                bind_address: "127.0.0.1".into(),
                allow_non_loopback: false,
                local_adb_port: 5555,
                remote_adb_host: "127.0.0.1".into(),
                remote_adb_port: 5555,
                scrcpy_arguments: vec![],
            }),
        }
        self.selected = Some(id);
        self.page = ResourcePage::Edit;
    }
    fn contains(&self, id: ResourceId) -> bool {
        self.draft.file_mappings.iter().any(|r| r.id == id)
            || self.draft.port_forwards.iter().any(|r| r.id == id)
            || self.draft.android_mirrors.iter().any(|r| r.id == id)
    }
    fn remove(&mut self, id: ResourceId) {
        self.draft.file_mappings.retain(|v| v.id != id);
        self.draft.port_forwards.retain(|v| v.id != id);
        self.draft.android_mirrors.retain(|v| v.id != id);
        if self.selected == Some(id) {
            self.selected = None;
            self.page = ResourcePage::Directory;
        }
    }
    pub fn dispatch(
        &mut self,
        input: ResourceEditorInput,
    ) -> (ResourceEditorView, Vec<ResourceEditorEffect>) {
        let mut effects = vec![];
        match input {
            ResourceEditorInput::Snapshot { catalog } => self.snapshot(catalog),
            ResourceEditorInput::Change { mut catalog } => {
                if let Some(base) = &self.baseline {
                    catalog.revision = base.revision;
                    catalog.schema_version = base.schema_version;
                    self.draft = catalog;
                }
            }
            ResourceEditorInput::Add {
                kind,
                execution_target_id,
            } => self.add(kind, execution_target_id),
            ResourceEditorInput::Observe { projection } => {
                if self
                    .latest
                    .as_ref()
                    .is_none_or(|c| projection.catalog.revision >= c.revision)
                {
                    self.entries = projection.entries.into_iter().map(|e| (e.id, e)).collect();
                    self.targets = Some(
                        projection
                            .available_target_ids
                            .into_iter()
                            .map(|id| (id, ResourceTargetKind::Ssh))
                            .collect(),
                    );
                    self.snapshot(projection.catalog);
                }
            }
            ResourceEditorInput::Filter { kind } => self.filter = kind,
            ResourceEditorInput::ChangeEntry { entry } => {
                if self.page == ResourcePage::Edit && self.selected == Some(entry.id()) {
                    match entry {
                        ResourceSpec::FileMapping(value) => {
                            if let Some(row) = self
                                .draft
                                .file_mappings
                                .iter_mut()
                                .find(|r| r.id == value.id)
                            {
                                *row = value;
                            }
                        }
                        ResourceSpec::PortForward(value) => {
                            if let Some(row) = self
                                .draft
                                .port_forwards
                                .iter_mut()
                                .find(|r| r.id == value.id)
                            {
                                *row = value;
                            }
                        }
                        ResourceSpec::AndroidMirror(value) => {
                            if let Some(row) = self
                                .draft
                                .android_mirrors
                                .iter_mut()
                                .find(|r| r.id == value.id)
                            {
                                *row = value;
                            }
                        }
                    }
                }
            }
            ResourceEditorInput::RefreshView => {}
            ResourceEditorInput::ChooseType => self.page = ResourcePage::Add,
            ResourceEditorInput::Open { id } => {
                if self.contains(id) {
                    self.page = ResourcePage::Detail;
                    self.selected = Some(id);
                }
            }
            ResourceEditorInput::Edit => {
                if self.selected.is_some() {
                    self.page = ResourcePage::Edit;
                }
            }
            ResourceEditorInput::Back => match self.page {
                ResourcePage::Edit => self.page = ResourcePage::Detail,
                ResourcePage::Directory => {}
                _ => {
                    self.page = ResourcePage::Directory;
                    self.selected = None;
                }
            },
            ResourceEditorInput::RequestRemove => {
                if self.selected.is_some() {
                    self.confirmation = Some(ResourceEditorConfirmation::Remove);
                }
            }
            ResourceEditorInput::Remove { id } => self.remove(id),
            ResourceEditorInput::Prefill { prefill } => self.prefill(prefill),
            ResourceEditorInput::Apply => {
                if self.view().can_apply {
                    self.submitted = Some(self.draft.clone());
                    effects.push(ResourceEditorEffect::Apply {
                        catalog: self.draft.clone(),
                    });
                }
            }
            ResourceEditorInput::Reload | ResourceEditorInput::Close => {
                let reload = matches!(input, ResourceEditorInput::Reload);
                if self.dirty() {
                    self.confirmation = Some(if reload {
                        ResourceEditorConfirmation::Reload
                    } else {
                        ResourceEditorConfirmation::Close
                    });
                } else {
                    effects.push(if reload {
                        ResourceEditorEffect::Reload
                    } else {
                        ResourceEditorEffect::Close
                    });
                }
            }
            ResourceEditorInput::Discard => {
                if let Some(action) = self.confirmation.take() {
                    if action == ResourceEditorConfirmation::Remove {
                        if let Some(id) = self.selected {
                            self.remove(id);
                        }
                    } else {
                        self.submitted = None;
                        if let Some(latest) = self.latest.clone() {
                            self.draft = latest.clone();
                            self.baseline = Some(latest);
                        }
                        self.message = None;
                        self.page = ResourcePage::Directory;
                        self.selected = None;
                        effects.push(if action == ResourceEditorConfirmation::Reload {
                            ResourceEditorEffect::Reload
                        } else {
                            ResourceEditorEffect::Close
                        });
                    }
                }
            }
            ResourceEditorInput::KeepEditing => self.confirmation = None,
            ResourceEditorInput::Failed { message } => {
                self.submitted = None;
                self.message = Some(message);
            }
        }
        (self.view(), effects)
    }
}


