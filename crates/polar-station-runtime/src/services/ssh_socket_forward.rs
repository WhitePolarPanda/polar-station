//! One owned streamlocal forward on the existing managed SSH master.

use crate::ssh_connection_manager::{
    platform_ssh_runtime_root, SshConnectionLease, SshConnectionManager, SshConnectionStatus,
    SshForwardAddress, SshLocalForward,
};
use crate::target_registry::TargetRegistry;
use std::{
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct CodexNetwork {
    pub targets: TargetRegistry,
    pub ssh: SshConnectionManager,
}

pub struct SshSocketForward {
    manager: SshConnectionManager,
    lease: SshConnectionLease,
    rule: SshLocalForward,
    directory: Option<tempfile::TempDir>,
    socket: PathBuf,
}

impl SshSocketForward {
    pub async fn connect(
        network: &CodexNetwork,
        target_id: &str,
        remote_socket: &str,
    ) -> Result<Self, &'static str> {
        validate_remote_socket(remote_socket)?;
        Self::connect_destination(network, target_id, SshForwardAddress::Unix(remote_socket.into())).await
    }

    pub async fn connect_host(
        network: &CodexNetwork,
        target_id: &str,
        port: u16,
    ) -> Result<Self, &'static str> {
        if port == 0 {
            return Err("invalid_forward_port");
        }
        Self::connect_destination(network, target_id, SshForwardAddress::Tcp { host: "127.0.0.1".into(), port }).await
    }

    async fn connect_destination(
        network: &CodexNetwork,
        target_id: &str,
        destination: SshForwardAddress,
    ) -> Result<Self, &'static str> {
        let target = network
            .targets
            .get(target_id)
            .ok_or("ssh_target_unavailable")?;
        let lease = target
            .resource_ssh_lease(&network.ssh)
            .await
            .map_err(|e| e.code().as_str())?
            .ok_or("ssh_target_unavailable")?;
        Self::on_lease(&network.ssh, lease, destination).await
    }

    /// Keep the gateway on the very transport that supplied its address.
    #[cfg(feature = "codex-control")]
    pub(super) async fn loopback_on_same_connection(
        &self,
        address: std::net::SocketAddr,
    ) -> Result<Self, &'static str> {
        if !address.ip().is_loopback() || address.port() == 0 {
            return Err("invalid_forward_address");
        }
        let target = SshForwardAddress::Tcp {
            host: address.ip().to_string(),
            port: address.port(),
        };
        Self::on_lease(&self.manager, self.lease.clone(), target).await
    }

    async fn on_lease(
        manager: &SshConnectionManager,
        lease: SshConnectionLease,
        destination: SshForwardAddress,
    ) -> Result<Self, &'static str> {
        let root = platform_ssh_runtime_root()
            .parent()
            .ok_or("forward_path_unavailable")?
            .join("control");
        crate::local_ipc::prepare_private_directory(&root)
            .map_err(|_| "forward_path_unavailable")?;
        let directory = tempfile::Builder::new()
            .prefix("f-")
            .tempdir_in(root)
            .map_err(|_| "forward_path_unavailable")?;
        let socket = directory.path().join("s");
        // The only callers pass either a validated absolute UDS or a typed
        // loopback port. No arbitrary host/bind/forward syntax is accepted.
        let local = socket.to_str().ok_or("invalid_forward_socket")?;
        validate_local_socket(local)?;
        let rule = SshLocalForward { bind: SshForwardAddress::Unix(socket.clone()), target: destination };
        manager
            .validate(&lease)
            .await
            .map_err(|e| e.code().as_str())?;
        // Claim ownership before the command: a lost control reply may still have
        // created the forward, so cancellation must also run on failed startup.
        let forward = Self {
            manager: manager.clone(),
            lease,
            rule,
            directory: Some(directory),
            socket,
        };
        change_forward(&forward.lease, false, &forward.rule).await?;
        Ok(forward)
    }

    pub(super) fn remote_unix_socket(&self) -> Option<&Path> {
        match &self.rule.target {
            SshForwardAddress::Unix(path) => Some(path),
            _ => None,
        }
    }

    pub(super) async fn exec_with_input(
        &self, command: &str, input: &[u8], timeout: std::time::Duration, limit: usize,
    ) -> std::io::Result<polar_ssh::SshCommandOutput> {
        self.manager.exec_with_input(&self.lease, command, input, timeout, limit).await
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub fn current(&self) -> bool {
        self.manager
            .current_status_change(self.lease.target_id())
            .is_some_and(|s| {
                s.status == SshConnectionStatus::Connected
                    && s.generation == Some(self.lease.generation())
            })
    }
}

fn validate_remote_socket(remote: &str) -> Result<(), &'static str> {
    if !remote.starts_with('/') || remote.contains(':') || remote.chars().any(char::is_control) {
        return Err("invalid_forward_socket");
    }
    Ok(())
}

fn validate_local_socket(local: &str) -> Result<(), &'static str> {
    if !local.starts_with('/')
        || local.len() > 100
        || local.contains(':')
        || local.chars().any(char::is_control)
    {
        return Err("invalid_forward_socket");
    }
    Ok(())
}

async fn change_forward(
    lease: &SshConnectionLease,
    cancel: bool,
    rule: &SshLocalForward,
) -> Result<(), &'static str> {
    lease.change_local_forward(cancel, rule).await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::TimedOut { "ssh_forward_timeout" } else { "ssh_forward_failed" }
    })
}

impl Drop for SshSocketForward {
    fn drop(&mut self) {
        let (lease, rule, directory) =
            (self.lease.clone(), self.rule.clone(), self.directory.take());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                // This private ControlPath belongs to the old generation even
                // after replacement. Never cancel against the new master.
                let _ = change_forward(&lease, true, &rule).await;
                drop(directory);
            });
        }
        // During runtime shutdown the manager owns master teardown. The owned
        // directory is still removed; no shared socket or Session is touched.
    }
}




