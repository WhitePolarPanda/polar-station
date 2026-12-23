//! Immutable Station catalog reads for the mobile API. The Host owns capture
//! and retention. This projects only the rows inside the effective grant.

use crate::{
    ExecutionTarget, MobileCatalogSortV1, MobileSessionCatalogReadV1, MobileSessionCursorError, MobileSessionCursorV1,
    MobileSessionLocatorV1, MobileSessionReadScope, SessionKeyV1, SessionLifecycleV1,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Borrow,
    collections::{BTreeMap, BTreeSet},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileSessionProjectV1 {
    pub key: u64,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileStationSessionV1 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
    pub locator: MobileSessionLocatorV1,
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    pub lifecycle: SessionLifecycleV1,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<MobileSessionProjectV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileCatalogChangeV1 {
    Upsert {
        session: Box<MobileStationSessionV1>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<MobileSessionLocatorV1>,
    },
    Remove {
        locator: MobileSessionLocatorV1,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileCatalogPageV1 {
    pub changes: Vec<MobileCatalogChangeV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_page_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_cursor: Option<String>,
}

pub struct MobileCatalogSnapshotV1 {
    revision: u64,
    sessions: BTreeMap<SessionKeyV1, MobileStationSessionV1>,
}

impl MobileCatalogSnapshotV1 {
    /// Compare a capture in Session-key order without retaining a second copy.
    pub fn matches_rows(&self, rows: &[MobileStationSessionV1]) -> bool {
        self.sessions.values().eq(rows)
    }

    pub fn new(
        revision: u64,
        rows: Vec<MobileStationSessionV1>,
    ) -> Result<Self, MobileSessionCursorError> {
        use MobileSessionCursorError::InvalidRequest;
        if revision == 0 {
            return Err(InvalidRequest);
        }
        let mut sessions = BTreeMap::new();
        for row in rows {
            if row.locator.validate().is_err()
                || row.title.len() > 96
                || row.project.as_ref().is_some_and(|project| {
                    project.title.is_empty() || project.title.len() > 64
                })
                || row
                    .preview
                    .as_ref()
                    .is_some_and(|preview| preview.len() > 192)
                || sessions
                    .insert(row.locator.session_key.clone(), row)
                    .is_some()
            {
                return Err(InvalidRequest);
            }
        }
        Ok(Self { revision, sessions })
    }

    /// History contains the immutable available revisions, oldest first.
    /// An absent revision means that scope needs a fresh first page.
    pub fn read(
        history: &[impl Borrow<Self>],
        request: &MobileSessionCatalogReadV1,
        scope: &MobileSessionReadScope<'_>,
        allowed: &BTreeSet<ExecutionTarget>,
        cursor_key: &[u8; 32],
    ) -> Result<MobileCatalogPageV1, MobileSessionCursorError> {
        use MobileSessionCursorError::CursorExpired;
        let newest = history.last().ok_or(CursorExpired)?.borrow().revision;
        let oldest = history.first().ok_or(CursorExpired)?.borrow().revision;
        let cursor = request.resume(cursor_key, scope, oldest..=newest)?;

        let (base_revision, read_revision, after) = match cursor {
            Some(MobileSessionCursorV1::Page {
                base_revision,
                read_revision,
                after,
            }) => (base_revision, read_revision, Some(after)),
            Some(MobileSessionCursorV1::Since { revision }) => (Some(revision), newest, None),
            None => (None, newest, None),
        };
        let find = |revision| {
            history
                .iter()
                .map(Borrow::borrow)
                .find(|snapshot| snapshot.revision == revision)
                .ok_or(CursorExpired)
        };
        let current = find(read_revision)?;
        let before = base_revision.map(find).transpose()?;
        let view = scope.view;
        let query = view.map(|view| view.query.trim().to_lowercase()).unwrap_or_default();
        let visible = |row: &&MobileStationSessionV1| {
            allowed.contains(&row.locator.session_key.execution_target)
                && row.locator.host_node_id == scope.host_node_id
                && row
                    .locator
                    .observed
                    .as_ref()
                    .is_none_or(|observed| observed.host_epoch == scope.host_epoch)
                && scope.status_filter.is_none_or(|status| status == row.status)
                && view.is_none_or(|view| {
                    (view.kind.is_empty() || view.kind == row.kind)
                        && match view.project.as_str() {
                            "" => true,
                            ":no-project" => row.project.is_none(),
                            key => row.project.as_ref().is_some_and(|project| project.key.to_string() == key),
                        }
                        && (query.is_empty() || row.title.to_lowercase().contains(&query))
                })
        };
        let mut keys: Vec<_> = current
            .sessions
            .keys()
            .chain(
                before
                    .into_iter()
                    .flat_map(|snapshot| snapshot.sessions.keys()),
            )
            .filter(|key| allowed.contains(&key.execution_target))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        // Deltas keep one stable Session-key position per upsert or removal.
        if let Some(view) = view.filter(|_| before.is_none()) {
            match view.sort {
                MobileCatalogSortV1::Default => {}
                MobileCatalogSortV1::Completed => keys.sort_by_cached_key(|key| {
                    std::cmp::Reverse(current.sessions[*key].completed_at_ms)
                }),
                MobileCatalogSortV1::Ascending => keys.sort_by_cached_key(|key| {
                    current.sessions[*key].title.to_lowercase()
                }),
                MobileCatalogSortV1::Descending => keys.sort_by_cached_key(|key| {
                    std::cmp::Reverse(current.sessions[*key].title.to_lowercase())
                }),
            }
        }
        let skip = match after {
            Some(after) => keys.iter().position(|key| **key == after).ok_or(CursorExpired)? + 1,
            None => 0,
        };
        let mut changes = Vec::with_capacity(usize::from(request.limit));
        let mut last = None;
        for key in keys.into_iter().skip(skip) {
            let old = before
                .and_then(|snapshot| snapshot.sessions.get(key))
                .filter(visible);
            let new = current.sessions.get(key).filter(visible);
            let change = match (old, new) {
                (old, Some(new)) if old != Some(new) => MobileCatalogChangeV1::Upsert {
                    session: Box::new(new.clone()),
                    replaces: old
                        .filter(|old| old.locator != new.locator)
                        .map(|old| old.locator.clone()),
                },
                (Some(old), None) => MobileCatalogChangeV1::Remove {
                    locator: old.locator.clone(),
                },
                _ => continue,
            };
            if changes.len() == usize::from(request.limit) {
                let after = last.expect("validated page limit is positive");
                return Ok(MobileCatalogPageV1 {
                    changes,
                    next_page_cursor: Some(
                        MobileSessionCursorV1::Page {
                            base_revision,
                            read_revision,
                            after,
                        }
                        .encode(cursor_key, scope)?,
                    ),
                    sync_cursor: None,
                });
            }
            changes.push(change);
            last = Some(key.clone());
        }
        Ok(MobileCatalogPageV1 {
            changes,
            next_page_cursor: None,
            sync_cursor: Some(
                MobileSessionCursorV1::Since {
                    revision: read_revision,
                }
                .encode(cursor_key, scope)?,
            ),
        })
    }
}
