//! Read models for the native Resources sidebar.
use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
    ResourceCatalog, ResourceEntryProjection, ResourceId, ResourceKind, ResourceRuntimeState,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourcePage {
    #[default]
    Directory,
    Add,
    Detail,
    Edit,
}

#[derive(Debug, Serialize)]
pub struct ResourceGroup {
    pub host: String,
    pub items: Vec<ResourceItem>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ResourceItem {
    pub id: ResourceId,
    pub kind: ResourceKind,
    pub name: String,
    pub summary: String,
    pub fields: Vec<(&'static str, String)>,
    pub status: &'static str,
    pub runtime_state: Option<ResourceRuntimeState>,
}

pub(crate) fn directory(
    catalog: &ResourceCatalog,
    entries: &BTreeMap<ResourceId, ResourceEntryProjection>,
) -> Vec<ResourceGroup> {
    let mut groups = BTreeMap::<String, Vec<ResourceItem>>::new();
    let mut push = |host: &str, id, kind, name: &str, summary: String, fields| {
        let runtime_state = entries.get(&id).map(|entry| entry.status.state);
        let status = match runtime_state {
            None => "Pending Apply",
            Some(ResourceRuntimeState::Running) => match kind {
                ResourceKind::FileMapping => "Mounted",
                ResourceKind::PortForward => "Forwarding",
                ResourceKind::AndroidMirror => "Ready",
            },
            Some(ResourceRuntimeState::Disabled) => "Disabled",
            Some(ResourceRuntimeState::Stopped) => "Stopped",
            Some(ResourceRuntimeState::WaitingForSsh) => "Waiting for SSH",
            Some(ResourceRuntimeState::Starting) => "Starting",
            Some(ResourceRuntimeState::Recovering) => "Recovering",
            Some(ResourceRuntimeState::NeedsAttention) => "Needs attention",
            Some(ResourceRuntimeState::Stopping) => "Stopping",
        };
        groups
            .entry(host.to_owned())
            .or_default()
            .push(ResourceItem {
                id,
                kind,
                name: name.to_owned(),
                summary,
                fields,
                status,
                runtime_state,
            });
    };
    for r in &catalog.file_mappings {
        push(
            &r.execution_target_id,
            r.id,
            ResourceKind::FileMapping,
            &r.name,
            r.remote_path.clone(),
            vec![
                ("SSH host", r.execution_target_id.clone()),
                ("Remote folder", r.remote_path.clone()),
                ("Folder on this computer", r.local_path.clone()),
            ],
        );
    }
    for r in &catalog.port_forwards {
        let local = endpoint(&r.bind_address, r.local_port_start, Some(r.local_port_end));
        let end = r
            .local_port_end
            .checked_sub(r.local_port_start)
            .and_then(|width| r.remote_port_start.checked_add(width));
        let remote = endpoint(&r.remote_host, r.remote_port_start, end);
        push(
            &r.execution_target_id,
            r.id,
            ResourceKind::PortForward,
            &r.name,
            format!("{local} → {remote}"),
            vec![
                ("On this computer", local),
                ("Through SSH host", r.execution_target_id.clone()),
                ("Remote destination", remote),
            ],
        );
    }
    for r in &catalog.android_mirrors {
        let local = endpoint(&r.bind_address, r.local_adb_port, Some(r.local_adb_port));
        push(
            &r.execution_target_id,
            r.id,
            ResourceKind::AndroidMirror,
            &r.name,
            format!("ADB · {local}"),
            vec![
                ("SSH host", r.execution_target_id.clone()),
                ("Local ADB", local),
                (
                    "Remote ADB",
                    endpoint(
                        &r.remote_adb_host,
                        r.remote_adb_port,
                        Some(r.remote_adb_port),
                    ),
                ),
            ],
        );
    }
    groups
        .into_iter()
        .map(|(host, mut items)| {
            items.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
            ResourceGroup { host, items }
        })
        .collect()
}

fn endpoint(host: &str, start: u16, end: Option<u16>) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    match end {
        Some(end) if end == start => format!("{host}:{start}"),
        Some(end) => format!("{host}:{start}–{end}"),
        None => format!("{host}:{start} (invalid range)"),
    }
}
