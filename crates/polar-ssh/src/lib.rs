//! Verified SSH connections with backend-independent execution and channel capabilities.
#[cfg(feature = "runtime")]
pub mod execution_identity;
#[cfg(any(test, feature = "runtime"))]
mod sftp;
#[cfg(any(test, feature = "runtime"))]
pub use sftp::{EntryInfo as SftpEntryInfo, CreateRemoteFileError, RemoteDirectory, RemoteDirectoryEntry, RemoteEntryKind, SftpFiles};
#[cfg(feature = "runtime")]
mod lease;
#[cfg(feature = "runtime")]
mod manager;
#[cfg(all(unix, feature = "runtime"))]
mod managed;
#[cfg(all(feature = "runtime", any(target_os = "linux", target_os = "macos")))]
pub use managed::fido::{catalog::{create_password_fido_key,transfer_password_fido_key}, FidoIdentity, FidoPassword};
#[cfg(all(unix, feature = "runtime"))]
mod sftp_bridge;
#[cfg(all(unix, feature = "runtime"))]
mod sftp_mount;
#[cfg(all(unix, feature = "runtime"))]
pub use sftp_mount::serve_mount_sftp;
#[cfg(all(unix, feature = "runtime"))]
mod exec;
#[cfg(all(unix, feature = "runtime"))]
pub use exec::{SshCommandExit, SshCommandOutput};
#[cfg(feature = "runtime")]
mod forward;
#[cfg(feature = "runtime")]
pub use forward::{SshForwardAddress, SshLocalForward};
#[cfg(all(unix, feature = "runtime"))]
mod pty;
#[cfg(all(unix, feature = "runtime"))]
pub use pty::{SshTerminal, SshTerminalOwner, SshTerminalSize};
#[cfg(all(unix, feature = "runtime"))]
use managed::ManagedSshConnection;
#[cfg(feature = "runtime")]
pub use lease::*;
mod identity;
pub use identity::{AgentKey, AgentSource, DeviceKey, DeviceKeyId, PrivateKeyBinding, SshConfigurationSummary, SshPublicKey};
#[cfg(feature = "runtime")]
pub use identity::agent::{configuration_summary, list_keys};
mod profile;
pub use profile::{RouteSelection, SshAddress, SshRouteProfile};
mod command;
pub use command::{prepared_terminal_script, quote_posix, shell_arguments};
#[cfg(feature = "runtime")]
use command::{direct_command, RemotePty, SshEndpoint};
#[cfg(feature = "runtime")]
pub use manager::*;
#[cfg(all(feature = "runtime", any(target_os = "linux", target_os = "macos")))]
pub use manager::piv::enroll::create_piv_key;
#[cfg(feature = "runtime")]
mod setup;
#[cfg(feature = "runtime")]
pub use setup::{check_setup_destination, configured_aliases, setup_login_command};
mod hardware_key;
#[cfg(all(feature = "runtime", target_os = "linux"))]
pub mod private_tpm;
#[cfg(all(feature = "runtime", target_os = "linux"))]
pub use private_tpm::{create_private_fido_key, create_station_private_key, with_private_key_binding};
#[cfg(all(feature = "runtime", target_os = "macos"))]
pub use hardware_key::macos_private::fido::create_private_fido_key;
#[cfg(all(feature = "runtime", unix))]
pub use hardware_key::trusted_private_key_client;
#[cfg(all(feature = "runtime", target_os = "macos"))]
pub use hardware_key::{create_station_private_key, macos_private::with_private_key_binding};
pub use hardware_key::{HardwareKeyRequest, HardwareKeySource, HardwareKeyType};
#[cfg(all(feature = "runtime", any(target_os = "linux", target_os = "macos")))]
pub use hardware_key::{created_hardware_key, prepare_hardware_key, supported_hardware_key_types};
use serde::{Deserialize, Serialize};

/// Identity of one verified transport generation, independent of any consumer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTransportGeneration {
    pub supervisor_instance_id: u64,
    pub generation: u64,
}
impl SshTransportGeneration {
    pub fn supervisor_instance_id(&self) -> u64 {
        self.supervisor_instance_id
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

pub const SSH_AUTH_REJECTED: &str = "The remote account rejected SSH authentication.";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SshServerKeyObservation {
    pub address: String,
    pub algorithm: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SshServerKeyChange {
    pub address: String,
    pub expected: String,
    pub presented: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SshHostIdentity {
    pub address: Option<String>,
    pub server_fingerprint: Option<String>,
    pub server_algorithm: Option<String>,
    pub account: Option<ExecutionIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionIdentity {
    pub system: Option<(String, String)>,
    pub username: String,
    pub uid: u32,
    pub hostname: Option<String>,
    pub platform: String,
}

/// A setup probe's outcome is independent of the SSH supervisor's retry policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupProbeFailure {
    UnknownHostKey,
    ChangedHostKey,
    AgentUnavailable,
    SigningFailed,
    SelectedKeyRejected,
    PasswordEnrollmentUnavailable,
    AuthenticationRejected,
    Unreachable,
    Timeout,
    Unclassified,
}

impl SetupProbeFailure {
    pub const fn code(self) -> &'static str {
        match self {
            Self::UnknownHostKey => "ssh_unknown_host_key",
            Self::ChangedHostKey => "ssh_changed_host_key",
            Self::AgentUnavailable => "ssh_agent_unavailable",
            Self::SigningFailed => "ssh_signing_failed",
            Self::SelectedKeyRejected => "ssh_selected_key_rejected",
            Self::PasswordEnrollmentUnavailable => "ssh_password_enrollment_unavailable",
            Self::AuthenticationRejected => "ssh_authentication_rejected",
            Self::Unreachable => "ssh_unreachable",
            Self::Timeout => "ssh_timeout",
            Self::Unclassified => "ssh_unavailable",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::UnknownHostKey => "The SSH host key is new. Confirm its fingerprint in the setup Pane.",
            Self::ChangedHostKey => "The SSH host key changed. Verify the new fingerprint with the host administrator.",
            Self::AgentUnavailable => "The selected SSH key is unavailable on this device.",
            Self::SigningFailed => "The selected SSH key could not sign. Unlock the key and retry.",
            Self::SelectedKeyRejected | Self::AuthenticationRejected => SSH_AUTH_REJECTED,
            Self::PasswordEnrollmentUnavailable => "The server rejected the selected key and offers no password sign-in. Ask the host administrator to install the public key, then retry.",
            Self::Unreachable => "The SSH address is unreachable or refused the connection.",
            Self::Timeout => "The SSH connection timed out.",
            Self::Unclassified => "SSH could not authenticate or verify the server.",
        }
    }
}

/// Split an OpenSSH destination without resolving the host or reading device configuration.
pub fn destination_parts(value: &str) -> (&str, &str, Option<u16>) {
    let (authority, port) = value.strip_prefix("ssh://").and_then(|uri| {
        let (authority, port) = uri.rsplit_once(':')?;
        Some((authority, port.parse::<u16>().ok().filter(|p| *p != 0)?))
    }).map_or((value, None), |(authority, port)| (authority, Some(port)));
    let (user, host) = authority.rsplit_once('@').unwrap_or(("", authority));
    (user, host, port)
}

pub fn is_canonical_ssh_destination(value: &str) -> bool {
    if let Some(uri) = value.strip_prefix("ssh://") {
        let (user, host, port) = destination_parts(value);
        let label = |b: u8| b.is_ascii_alphanumeric() || b"._-+".contains(&b);
        let valid_host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'))
            .map_or_else(|| !host.is_empty() && !host.starts_with('-') && host.bytes().all(label),
                         |ip| ip.parse::<std::net::Ipv6Addr>().is_ok());
        return value.len() <= 255 && port.is_some() && valid_host
            && !uri.starts_with('@') && user.bytes().all(label)
            && uri.rsplit_once(':').is_some_and(|(_, p)| p.bytes().all(|b| b.is_ascii_digit()));
    }

    let bytes = value.as_bytes();
    (1..=255).contains(&bytes.len())
        && bytes[0] != b'-'
        && bytes.iter().any(u8::is_ascii_alphanumeric)
        && bytes.iter().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'.' | b'_' | b'-' | b'@' | b':' | b'%' | b'+' | b'[' | b']'
                )
        })
}



/// Validate the Unix-domain socket identity used by a Host-owned OpenSSH
/// ControlMaster. The bounded absolute grammar keeps the path representable in
/// `sockaddr_un` and prevents a frontend from substituting a relative path.
pub fn is_canonical_ssh_control_socket(value: &str) -> bool {
    let bytes = value.as_bytes();
    (2..=103).contains(&bytes.len())
        && bytes[0] == b'/'
        && !value.ends_with('/')
        && !value.contains("//")
        && !value
            .split('/')
            .any(|component| matches!(component, "." | ".."))
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-'))
}
