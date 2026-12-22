//! Verified master identity and exit notification; independent of tmux.
use crate::{SshConnectionError, SshRouteKind, SshTransportGeneration};

use std::{ffi::OsString, path::PathBuf};
use tokio::sync::watch;

/// Algorithms installed by the destination handshake.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NegotiatedSshAlgorithms {
    pub key_exchange: Option<String>,
    pub client_to_server_cipher: Option<String>,
    pub server_to_client_cipher: Option<String>,
}

#[derive(Clone)]
pub struct SshConnectionLease {
    pub(crate) target_id: String,
    pub(crate) generation: u64,
    pub(crate) supervisor_instance_id: u64,
    pub(crate) manager_instance_id: u64,
    pub(crate) connection_id: u64,
    pub(crate) destination: String,
    pub(crate) destination_fingerprint: String,
    pub(crate) open_ssh: Option<OpenSshLease>,
    #[cfg(unix)]
    pub(crate) managed: Option<std::sync::Weak<crate::ManagedSshConnection>>,
    pub(crate) route: SshRouteKind,
    pub(crate) network_endpoint: Option<String>,
    pub(crate) operation_id: u64,
    pub(crate) exited: watch::Receiver<bool>,
    pub(crate) negotiated_algorithms: watch::Receiver<NegotiatedSshAlgorithms>,
}

impl std::fmt::Debug for SshConnectionLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SshConnectionLease")
            .field("target_id", &self.target_id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenSshLease {
    pub(crate) master_pid: u32,
    pub(crate) control_socket: PathBuf,
}

impl PartialEq for SshConnectionLease {
    fn eq(&self, other: &Self) -> bool {
        self.target_id == other.target_id
            && self.generation == other.generation
            && self.supervisor_instance_id == other.supervisor_instance_id
            && self.manager_instance_id == other.manager_instance_id
            && self.connection_id == other.connection_id
            && self.destination == other.destination
            && self.destination_fingerprint == other.destination_fingerprint
            && self.open_ssh == other.open_ssh
            && self.route == other.route
            && self.operation_id == other.operation_id
    }
}
impl Eq for SshConnectionLease {}

impl SshConnectionLease {
    

    pub fn master_exited(&self) -> bool {
        *self.exited.borrow()
    }

    pub async fn wait_for_exit(&self) -> bool {
        let mut exited = self.exited.clone();
        loop {
            if *exited.borrow_and_update() {
                return true;
            }
            if exited.changed().await.is_err() {
                return false;
            }
        }
    }

    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn transport_generation(&self) -> SshTransportGeneration {
        SshTransportGeneration {
            supervisor_instance_id: self.supervisor_instance_id,
            generation: self.generation,
        }
    }

    pub fn route(&self) -> SshRouteKind {
        self.route
    }

    

    

    

    pub async fn change_local_forward(
        &self,
        cancel: bool,
        rule: &crate::SshLocalForward,
    ) -> std::io::Result<()> {
        let argument = rule.argument()?;
        #[cfg(unix)]
        if let Some(owner) = &self.managed {
            if let Some(connection) = owner.upgrade() {
                return connection.change_local_forward(cancel, rule).await;
            }
            if cancel {
                return Ok(());
            }
            return Err(std::io::ErrorKind::NotConnected.into());
        }
        self.change_forward(cancel, &argument).await
    }

    pub(crate) fn forward_control_args(
        &self,
        cancel: bool,
        rule: &str,
    ) -> Result<Vec<OsString>, SshConnectionError> {
        let open_ssh = self
            .open_ssh
            .as_ref()
            .ok_or_else(SshConnectionError::requires_open_ssh)?;
        Ok(vec![
            "-S".into(),
            open_ssh.control_socket.as_os_str().to_owned(),
            "-o".into(),
            "ControlMaster=no".into(),
            "-o".into(),
            "ProxyCommand=/usr/bin/false".into(),
            "-O".into(),
            if cancel { "cancel" } else { "forward" }.into(),
            "-L".into(),
            rule.into(),
            self.destination.clone().into(),
        ])
    }
}
