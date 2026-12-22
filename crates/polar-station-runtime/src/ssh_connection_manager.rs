//! Station adapter for the shared SSH owner; no transport implementation here.
pub use polar_ssh::*;

#[cfg(unix)]
use std::sync::Arc;

#[cfg(unix)]
pub(crate) struct SshTmuxExecutor(pub SshConnectionManager, pub SshConnectionLease);

#[cfg(unix)]
impl std::fmt::Debug for SshTmuxExecutor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("SshTmuxExecutor").field(&self.1.target_id()).finish()
    }
}

#[cfg(unix)]
impl polar_tmux_core::TmuxRemoteExecutor for SshTmuxExecutor {
    fn start_control(&self, command: String) -> polar_tmux_core::TmuxControlConnection {
        let Self(manager, lease) = self;
        let manager = manager.clone();
        let lease = lease.clone();
        polar_tmux_core::TmuxControlConnection::from_bootstrapped_stream(async move {
            let terminal_size = SshTerminalSize {
                columns: 80, rows: 24, width_pixels: 0, height_pixels: 0,
            };
            let SshTerminal { io, size, mut owner } = manager.open_terminal(&lease, &command, "dumb", terminal_size).await?;
            Ok((io, async move {
                owner.stop().await;
                drop(size);
            }))
        })
    }

    fn execute(
        &self,
        command: String,
        timeout: std::time::Duration,
        max_output_bytes: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<std::process::Output>> + Send + '_>> {
        self.execute_with_input(command, Vec::new(), timeout, max_output_bytes)
    }

    fn execute_with_input(
        &self, command: String, input: Vec<u8>, timeout: std::time::Duration, max_output_bytes: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<std::process::Output>> + Send + '_>> {
        use std::os::unix::process::ExitStatusExt;
        Box::pin(async move {
            let output = self.0.exec_with_input(&self.1, &command, &input, timeout, max_output_bytes).await?;
            let status = match output.exit {
                SshCommandExit::Code(code) => std::process::ExitStatus::from_raw(((code & 255) << 8) as i32),
                SshCommandExit::Signal(signal) => {
                    let signal = signal.parse().unwrap_or(match signal.as_str() {
                        "ABRT" => libc::SIGABRT,
                        "ALRM" => libc::SIGALRM,
                        "FPE" => libc::SIGFPE,
                        "HUP" => libc::SIGHUP,
                        "ILL" => libc::SIGILL,
                        "INT" => libc::SIGINT,
                        "KILL" => libc::SIGKILL,
                        "PIPE" => libc::SIGPIPE,
                        "QUIT" => libc::SIGQUIT,
                        "SEGV" => libc::SIGSEGV,
                        "USR1" => libc::SIGUSR1,
                        _ => libc::SIGTERM,
                    });
                    std::process::ExitStatus::from_raw(signal)
                }
            };
            Ok(std::process::Output { status, stdout: output.stdout, stderr: output.stderr })
        })
    }
}

pub fn tmux_client_for_lease(
    client: polar_tmux_core::TmuxClient,
    manager: SshConnectionManager,
    lease: SshConnectionLease,
) -> Result<polar_tmux_core::TmuxClient, SshConnectionError> {
    #[cfg(unix)]
    return Ok(client.with_remote_executor(Arc::new(SshTmuxExecutor(manager, lease))));
    #[cfg(not(unix))]
    {
        let _ = (client, manager, lease);
        Err(SshConnectionError::unsupported_terminal_platform())
    }
}

/// Station wire adaptation only. Lifecycle remains exclusively in polar-ssh.
#[derive(Clone)]
pub struct SshConnectionManager(polar_ssh::SshConnectionManager);
impl std::ops::Deref for SshConnectionManager {
    type Target = polar_ssh::SshConnectionManager;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl SshConnectionManager {
    pub fn for_key(&self, key: Option<&polar_ssh::DeviceKey>) -> Self { Self(self.0.with_identity(key)) }
    #[cfg(unix)]
    pub(crate) fn for_managed_host(
        self, fingerprint: &str, jumps: &[ManagedJumpHost],
    ) -> Result<Self, SshConnectionError> {
        Ok(Self(self.0.with_verified_host_key(fingerprint)?.with_jump_hosts(jumps.iter().cloned())?))
    }
    pub fn from_shared(manager: polar_ssh::SshConnectionManager) -> Self { Self(manager) }
    pub fn system(root: std::path::PathBuf) -> Self {
        Self(polar_ssh::SshConnectionManager::system(root))
    }
    pub async fn transport_generation(
        &self,
        target: &str,
    ) -> Option<polar_station_protocol::SshTransportGenerationV1> {
        self.0.transport_generation(target).await.map(Into::into)
    }
    pub fn transport_generation_for_lease(
        &self,
        lease: &SshConnectionLease,
    ) -> polar_station_protocol::SshTransportGenerationV1 {
        self.0.transport_generation_for_lease(lease).into()
    }
    pub async fn wait_for_connected_after(
        &self,
        target: &str,
        destination: &str,
        after: Option<polar_station_protocol::SshTransportGenerationV1>,
    ) -> Result<polar_station_protocol::SshTransportGenerationV1, SshConnectionError> {
        self.0
            .wait_for_connected_after(target, destination, after.map(Into::into))
            .await
            .map(Into::into)
    }
    pub async fn wait_for_connected_after_routed(
        &self,
        target: &str,
        destination: &str,
        profile: &SshRouteProfile,
        after: Option<polar_station_protocol::SshTransportGenerationV1>,
    ) -> Result<polar_station_protocol::SshTransportGenerationV1, SshConnectionError> {
        self.0
            .wait_for_connected_after_routed(target, destination, profile, after.map(Into::into))
            .await
            .map(Into::into)
    }
}
