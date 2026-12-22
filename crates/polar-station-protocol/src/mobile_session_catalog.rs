//! Mobile navigation uses the original Station Session inventory and never
//! treats a client-supplied locator as authorization.

use crate::{validate_stable_identifier, ExecutionTarget, SessionKeyV1};
use polar_station_session::{Catalog, SessionReference, SessionView};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt};

pub(crate) const MANAGED_PREFIX: &str = "station-session-";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileSessionLocatorV1 {
    pub host_node_id: String,
    pub session_key: SessionKeyV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<MobileObservedSessionV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileObservedSessionV1 {
    pub host_epoch: String,
    pub target_revision: u64,
    pub server_generation: String,
    pub session_created: i64,
}

/// Populated from the authenticated Host and current device grant.
pub struct MobileSessionAccessScope<'a> {
    pub host_node_id: &'a str,
    pub station_host_id: &'a str,
    pub allowed_targets: &'a BTreeSet<ExecutionTarget>,
}

impl MobileSessionAccessScope<'_> {
    fn permits(&self, catalog: &Catalog, target: &ExecutionTarget) -> bool {
        self.station_host_id == catalog.source_host_id && self.allowed_targets.contains(target)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileSessionResolveError {
    InvalidLocator,
    PermissionDenied,
    TargetChanged,
}

impl fmt::Display for MobileSessionResolveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidLocator => "invalid Station Session locator",
            Self::PermissionDenied => "Station Session access is outside the authorized scope",
            Self::TargetChanged => "the original Station Session changed or could not be resolved",
        })
    }
}

impl std::error::Error for MobileSessionResolveError {}

impl MobileSessionLocatorV1 {
    /// Projects a live entry from the existing Station Session catalog. The
    /// separate Host Node ID comes from pairing, not the catalog's process ID.
    pub fn from_catalog_entry(
        scope: &MobileSessionAccessScope<'_>,
        catalog: &Catalog,
        entry: &SessionView,
    ) -> Result<Self, MobileSessionResolveError> {
        let execution_target = ExecutionTarget::new(&entry.target_id)
            .map_err(|_| MobileSessionResolveError::TargetChanged)?;
        if !scope.permits(catalog, &execution_target) {
            return Err(MobileSessionResolveError::PermissionDenied);
        }
        let (tmux_session_id, observed) = match &entry.managed_reference {
            Some(reference) => (reference.clone(), None),
            None => (
                entry.session_id.clone(),
                Some(MobileObservedSessionV1::from_catalog_entry(catalog, entry)?),
            ),
        };
        let locator = Self {
            host_node_id: scope.host_node_id.to_owned(),
            session_key: SessionKeyV1 {
                execution_target,
                tmux_session_id,
            },
            observed,
        };
        locator.validate()?;
        Ok(locator)
    }

    pub fn validate(&self) -> Result<(), MobileSessionResolveError> {
        let invalid = MobileSessionResolveError::InvalidLocator;
        self.session_key.validate().map_err(|_| invalid)?;
        if !canonical_hex(&self.host_node_id) {
            return Err(invalid);
        }
        match &self.observed {
            Some(observed)
                if tmux_session_id(&self.session_key.tmux_session_id)
                    && canonical_hex(&observed.server_generation)
                    && observed.target_revision > 0
                    && observed.session_created >= 0 =>
            {
                validate_stable_identifier(&observed.host_epoch, "Host epoch").map_err(|_| invalid)
            }
            None if managed_reference(&self.session_key.tmux_session_id) => Ok(()),
            _ => Err(invalid),
        }
    }

    pub fn resolve<'a>(
        &self,
        scope: &MobileSessionAccessScope<'_>,
        catalog: &'a Catalog,
    ) -> Result<&'a SessionView, MobileSessionResolveError> {
        self.validate()?;
        let target = &self.session_key.execution_target;
        if self.host_node_id != scope.host_node_id || !scope.permits(catalog, target) {
            return Err(MobileSessionResolveError::PermissionDenied);
        }
        let mut matching = catalog.sessions.iter().filter(|entry| {
            entry.target_id == target.as_str()
                && match &self.observed {
                    Some(observed) => {
                        entry.session_id == self.session_key.tmux_session_id
                            && MobileObservedSessionV1::from_catalog_entry(catalog, entry)
                                .is_ok_and(|current| &current == observed)
                    }
                    None => {
                        entry.managed_reference.as_deref()
                            == Some(self.session_key.tmux_session_id.as_str())
                    }
                }
        });
        let entry = matching
            .next()
            .ok_or(MobileSessionResolveError::TargetChanged)?;
        if matching.next().is_some() {
            return Err(MobileSessionResolveError::TargetChanged);
        }
        Ok(entry)
    }
}

impl MobileObservedSessionV1 {
    fn from_catalog_entry(
        catalog: &Catalog,
        entry: &SessionView,
    ) -> Result<Self, MobileSessionResolveError> {
        let mut references = entry.panes.iter().map(|pane| &pane.reference);
        let first = references
            .next()
            .ok_or(MobileSessionResolveError::TargetChanged)?;
        let observed = Self::from(first);
        if std::iter::once(first).chain(references).any(|reference| {
            reference.validate().is_err()
                || reference.source_host_id != catalog.source_host_id
                || reference.host_epoch != catalog.host_epoch
                || reference.target_id != entry.target_id
                || reference.session_id != entry.session_id
                || reference.target_revision != observed.target_revision
                || reference.server_generation != observed.server_generation
                || reference.session_created != observed.session_created
        }) {
            return Err(MobileSessionResolveError::TargetChanged);
        }
        Ok(observed)
    }
}

impl From<&SessionReference> for MobileObservedSessionV1 {
    fn from(reference: &SessionReference) -> Self {
        Self {
            host_epoch: reference.host_epoch.clone(),
            target_revision: reference.target_revision,
            server_generation: reference.server_generation.clone(),
            session_created: reference.session_created,
        }
    }
}

fn canonical_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn tmux_session_id(value: &str) -> bool {
    value
        .strip_prefix('$')
        .is_some_and(|id| id.bytes().all(|byte| byte.is_ascii_digit()) && id.parse::<u64>().is_ok())
}

fn managed_reference(value: &str) -> bool {
    value.strip_prefix(MANAGED_PREFIX).is_some_and(|id| {
        uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id)
    })
}
