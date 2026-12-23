//! Native Connections forms carry configuration; Host owns validation and persistence.
use serde::{Deserialize, Serialize};
use crate::SshRouteProfileV1;
pub use polar_ssh::{AgentSource,AgentKey,DeviceKey};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionsProjectionV1 {
    #[serde(default,skip_serializing_if="std::ops::Not::not")]
    pub ssh_address_lists: bool,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub named_hosts: Option<Vec<NamedHostV1>>,
    #[serde(default)]
    pub host_transfer_supported: bool,
    #[serde(default)]
    pub workspace_transfer_supported: bool,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<ConnectionCheckV1>,
    #[serde(default)]
    pub machine_statuses: Vec<MachineConnectionStatusV1>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_ssh_keys: Vec<PreviousSshKeyV1>,
    pub machines: Vec<MachineConnectionV1>,
    pub polar_instances: Vec<PolarConnectionV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviousSshKeyV1 {
    pub host_id: String,
    pub destination: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineConnectionV1 {
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub identity: Option<polar_ssh::DeviceKey>,
    #[serde(default, skip_serializing_if="std::ops::Not::not")]
    pub clear_identity: bool,
    /// Explicit consent from a list-aware editor to revert to OpenSSH config.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_address_list: bool,
    /// None preserves the persisted preference when an older client edits the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_connect: Option<bool>,
    pub id: String,
    pub display_name: String,
    pub destination: String,
    pub route_profile: Option<SshRouteProfileV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedHostV1 {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolarConnectionV1 {
    pub id: String,
    pub display_name: String,
    pub execution_target_id: String,
    pub socket_path: String,
    pub expected_node_id: String,
    pub expected_peer_uid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConnectionChangeV1 {
    SaveNamedHost { host: NamedHostV1 },
    SaveMachine { machine: MachineConnectionV1 },
    SavePolar { polar: PolarConnectionV1 },
    RemoveMachine { id: String },
    RemovePolar { id: String },
}

/// A correlated read result, never persisted with target configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionCheckV1 {
    pub request_id: String,
    pub target_id: String,
    pub polar: bool,
    pub ready: bool,
    pub summary: String,
}

/// Live SSH observation, separate from persisted machine configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineConnectionStatusV1 {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting_for_key: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub piv_unlocked: bool,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub active_address:Option<usize>,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    pub address_errors:Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiated_algorithms: Option<String>,
    pub id: String,
    pub connection: crate::ControlConnectionProjectionV1,
}
