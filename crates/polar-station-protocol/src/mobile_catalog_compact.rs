//! Compact wire representation of the existing authorized mobile catalog page.

use crate::{
    mobile_session_catalog::MANAGED_PREFIX, mobile_session_cursor::PAGE_LIMIT,
    mobile_wire::MOBILE_MAX_MESSAGE_BYTES, ExecutionTarget, MobileCatalogChangeV1,
    MobileCatalogPageV1, MobileObservedSessionV1, MobileSessionLocatorV1, MobileStationSessionV1,
    MobileSessionProjectV1, SessionKeyV1, SessionLifecycleV1,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

// Nonzero subscription IDs distinguish terminal frames on the same socket.
const CATALOG_FRAME_PREFIX: [u8; 8] = [0; 8];
const MAX_TABLE_ENTRIES: usize = PAGE_LIMIT as usize * 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MobileCatalogResultV1 {
    pub host_node_id: String,
    pub host_label: String,
    pub page: MobileCatalogPageV1,
}

// Packed CBOR uses declaration order for field and variant numbers. These
// private v1 wire declarations must keep their order and meaning.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactPage {
    request_id: String,
    host_label: String,
    targets: Vec<ExecutionTarget>,
    observation_groups: Vec<ObservationGroup>,
    changes: Vec<CompactChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_page_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sync_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    projects: Vec<MobileSessionProjectV1>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    target_labels: BTreeMap<u8, String>,
}

#[derive(Serialize, Deserialize)]
enum CompactChange {
    Upsert(Box<CompactSession>, Option<CompactLocator>),
    Remove(CompactLocator),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactSession {
    locator: CompactLocator,
    kind: CompactLabel,
    title: String,
    lifecycle: u8,
    status: CompactLabel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    completed_at_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactLocator {
    target: u8,
    session: CompactSessionId,
}

#[derive(Serialize, Deserialize)]
enum CompactSessionId {
    Managed(Uuid),
    Observed(String, u8, i64),
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ObservationGroup {
    host_epoch: String,
    target_revision: u64,
    server_generation: String,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum CompactLabel {
    Code(u8),
    Text(String),
}

const KINDS: &[&str] = &["terminal", "command", "codex_plane", "claude_plane"];
const STATUSES: &[&str] = &[
    "ready",
    "unavailable",
    "Idle",
    "Working",
    "Needs approval",
    "Needs input",
    "Completed",
    "Failed",
    "Interrupted",
    "Unavailable",
    "running",
    "in_progress",
    "completed",
    "waiting",
];
const LIFECYCLES: &[SessionLifecycleV1] = &[
    SessionLifecycleV1::Connecting,
    SessionLifecycleV1::Ready,
    SessionLifecycleV1::Recovering,
    SessionLifecycleV1::Unavailable,
    SessionLifecycleV1::Ending,
    SessionLifecycleV1::Ended,
];

impl CompactLabel {
    fn encode(value: String, vocabulary: &[&str]) -> Self {
        match vocabulary.iter().position(|item| *item == value) {
            Some(index) => Self::Code(index as u8),
            None => Self::Text(value),
        }
    }

    fn decode(self, vocabulary: &[&str]) -> Option<String> {
        match self {
            Self::Code(code) => Some(vocabulary.get(usize::from(code))?.to_string()),
            Self::Text(value) => Some(value),
        }
    }
}

fn table_index<T: Eq>(table: &mut Vec<T>, value: T) -> u8 {
    if let Some(index) = table.iter().position(|entry| *entry == value) {
        return index as u8;
    }
    let index = table.len() as u8;
    table.push(value);
    index
}

impl CompactLocator {
    fn encode(
        locator: MobileSessionLocatorV1,
        host_node_id: &str,
        targets: &mut Vec<ExecutionTarget>,
        groups: &mut Vec<ObservationGroup>,
    ) -> Option<Self> {
        if locator.host_node_id != host_node_id || locator.validate().is_err() {
            return None;
        }
        let SessionKeyV1 {
            execution_target,
            tmux_session_id,
        } = locator.session_key;
        let session = match locator.observed {
            Some(observed) => {
                let group = table_index(
                    groups,
                    ObservationGroup {
                        host_epoch: observed.host_epoch,
                        target_revision: observed.target_revision,
                        server_generation: observed.server_generation,
                    },
                );
                CompactSessionId::Observed(tmux_session_id, group, observed.session_created)
            }
            None => CompactSessionId::Managed(
                Uuid::parse_str(tmux_session_id.strip_prefix(MANAGED_PREFIX)?).ok()?,
            ),
        };
        Some(Self {
            target: table_index(targets, execution_target),
            session,
        })
    }

    fn decode(
        self,
        host_node_id: &str,
        targets: &[ExecutionTarget],
        groups: &[ObservationGroup],
    ) -> Option<MobileSessionLocatorV1> {
        let (tmux_session_id, observed) = match self.session {
            CompactSessionId::Managed(id) => (format!("{MANAGED_PREFIX}{id}"), None),
            CompactSessionId::Observed(id, group, session_created) => {
                let group = groups.get(usize::from(group))?;
                (
                    id,
                    Some(MobileObservedSessionV1 {
                        host_epoch: group.host_epoch.clone(),
                        target_revision: group.target_revision,
                        server_generation: group.server_generation.clone(),
                        session_created,
                    }),
                )
            }
        };
        let locator = MobileSessionLocatorV1 {
            host_node_id: host_node_id.into(),
            session_key: SessionKeyV1 {
                execution_target: targets.get(usize::from(self.target))?.clone(),
                tmux_session_id,
            },
            observed,
        };
        locator.validate().ok()?;
        Some(locator)
    }
}

pub fn is_mobile_catalog_frame(wire: &[u8]) -> bool {
    wire.starts_with(&CATALOG_FRAME_PREFIX)
}

impl MobileCatalogResultV1 {
    pub fn encode_binary(self, request_id: &str) -> Option<Vec<u8>> {
        if self.page.changes.len() > usize::from(PAGE_LIMIT) {
            return None;
        }
        let mut targets = Vec::new();
        let mut groups = Vec::new();
        let mut locator = |locator| {
            CompactLocator::encode(locator, &self.host_node_id, &mut targets, &mut groups)
        };
        let mut changes = Vec::with_capacity(self.page.changes.len());
        let mut projects = Vec::new();
        let mut target_labels = BTreeMap::new();
        for change in self.page.changes {
            changes.push(match change {
                MobileCatalogChangeV1::Remove { locator: removed } => {
                    CompactChange::Remove(locator(removed)?)
                }
                MobileCatalogChangeV1::Upsert { session, replaces } => {
                    if session.preview.is_some() || session.title.len() > 96 {
                        return None;
                    }
                    if session.project.as_ref().is_some_and(|project| {
                        project.title.is_empty() || project.title.len() > 64
                    }) {
                        return None;
                    }
                    let replaces = match replaces {
                        Some(previous) => Some(locator(previous)?),
                        None => None,
                    };
                    let encoded = locator(session.locator)?;
                    if let Some(label) = session.target_label {
                        if target_labels.entry(encoded.target).or_insert_with(|| label.clone()) != &label {
                            return None;
                        }
                    }
                    CompactChange::Upsert(
                        Box::new(CompactSession {
                            locator: encoded,
                            kind: CompactLabel::encode(session.kind, KINDS),
                            title: session.title,
                            lifecycle: LIFECYCLES
                                .iter()
                                .position(|state| *state == session.lifecycle)?
                                as u8,
                            status: CompactLabel::encode(session.status, STATUSES),
                            updated_at_ms: session.updated_at_ms,
                            completed_at_ms: session.completed_at_ms,
                            project: session.project.map(|project| table_index(&mut projects, project)),
                        }),
                        replaces,
                    )
                }
            });
        }
        let page = CompactPage {
            request_id: request_id.into(),
            host_label: self.host_label,
            targets,
            observation_groups: groups,
            changes,
            next_page_cursor: self.page.next_page_cursor,
            sync_cursor: self.page.sync_cursor,
            projects,
            target_labels,
        };
        let mut wire = CATALOG_FRAME_PREFIX.to_vec();
        page.serialize(
            &mut serde_cbor::Serializer::new(&mut wire)
                .packed_format()
                .legacy_enums(),
        )
        .ok()?;
        (wire.len() <= MOBILE_MAX_MESSAGE_BYTES).then_some(wire)
    }

    /// Use the Host Node ID from the authenticated profile for this connection.
    pub fn decode_binary(wire: &[u8], request_id: &str, host_node_id: &str) -> Option<Self> {
        if wire.len() > MOBILE_MAX_MESSAGE_BYTES {
            return None;
        }
        let page: CompactPage =
            serde_cbor::from_slice(wire.strip_prefix(&CATALOG_FRAME_PREFIX)?).ok()?;
        if page.request_id != request_id
            || page.changes.len() > usize::from(PAGE_LIMIT)
            || page.targets.len() > MAX_TABLE_ENTRIES
            || page.observation_groups.len() > MAX_TABLE_ENTRIES
            || page.target_labels.iter().any(|(&index, label)| {
                usize::from(index) >= page.targets.len()
                    || label.trim().is_empty()
                    || label.chars().any(char::is_control)
            })
            || page.projects.len() > usize::from(PAGE_LIMIT)
            || page.projects.iter().any(|project| {
                project.title.is_empty() || project.title.len() > 64
            })
        {
            return None;
        }
        let locator = |locator: CompactLocator| {
            locator.decode(host_node_id, &page.targets, &page.observation_groups)
        };
        let mut changes = Vec::with_capacity(page.changes.len());
        for change in page.changes {
            changes.push(match change {
                CompactChange::Remove(removed) => MobileCatalogChangeV1::Remove {
                    locator: locator(removed)?,
                },
                CompactChange::Upsert(session, replaces) => {
                    if session.title.len() > 96 {
                        return None;
                    }
                    let replaces = match replaces {
                        Some(previous) => Some(locator(previous)?),
                        None => None,
                    };
                    MobileCatalogChangeV1::Upsert {
                        session: Box::new(MobileStationSessionV1 {
                            target_label: page.target_labels.get(&session.locator.target).cloned(),
                            locator: locator(session.locator)?,
                            kind: session.kind.decode(KINDS)?,
                            title: session.title,
                            preview: None,
                            lifecycle: *LIFECYCLES.get(usize::from(session.lifecycle))?,
                            status: session.status.decode(STATUSES)?,
                            updated_at_ms: session.updated_at_ms,
                            completed_at_ms: session.completed_at_ms,
                            project: match session.project {
                                Some(index) => Some(page.projects.get(usize::from(index))?.clone()),
                                None => None,
                            },
                        }),
                        replaces,
                    }
                }
            });
        }
        Some(Self {
            host_node_id: host_node_id.into(),
            host_label: page.host_label,
            page: MobileCatalogPageV1 {
                changes,
                next_page_cursor: page.next_page_cursor,
                sync_cursor: page.sync_cursor,
            },
        })
    }
}
