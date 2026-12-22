//! Redeem a prepared remote installer in the existing native setup Pane.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result};
use polar_station_protocol::{TerminalBridgeFrameV1 as Frame, TerminalSizeV1, ToolSetupLaunchV1};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::Instant,
};

use crate::{
    local_ipc,
    ssh_connection_manager::{
        SshCommandExit, SshConnectionLease, SshConnectionManager, SshTerminalSize,
    },
    target_registry::RegisteredTarget,
};

const PREPARED_LIFETIME: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(in crate::services) struct RemoteSetupTerminals {
    socket: OnceLock<PathBuf>,
    pending: Mutex<HashMap<String, Prepared>>,
}

struct Prepared {
    lease: SshConnectionLease,
    configuration_revision: u64,
    command: String,
    expires: Instant,
}

impl RemoteSetupTerminals {
    pub(in crate::services) fn configure(&self, path: &Path) {
        assert!(self.socket.set(path.to_owned()).is_ok());
    }

    pub(in crate::services) fn prepare(
        &self,
        target: &RegisteredTarget,
        lease: SshConnectionLease,
        script: &str,
    ) -> Result<ToolSetupLaunchV1> {
        let socket = self
            .socket
            .get()
            .context("Setup terminal is unavailable on this Host")?;
        let executable = std::env::current_exe().context("Setup terminal helper is unavailable")?;
        let quote_path = |path: &Path| -> Result<_> {
            Ok(polar_ssh::quote_posix(
                path.to_str().context("Setup helper path is not UTF-8")?,
            ))
        };
        let id = crate::host_identity::random_uuid_v4();
        let setup = ToolSetupLaunchV1 {
            command: format!(
                "{} tool-setup-terminal --host-socket {} --setup-id {id}",
                quote_path(&executable)?,
                quote_path(socket)?
            ),
            id: id.clone(),
            execution_target_id: target.id().into(),
            title: format!("Setup · {}", target.descriptor().display_name),
        };
        setup.validate()?;
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| anyhow::anyhow!("Setup terminal is unavailable"))?;
        let now = Instant::now();
        pending.retain(|_, setup| setup.expires > now);
        pending.insert(
            id,
            Prepared {
                lease,
                configuration_revision: target.configuration_revision(),
                command: format!("/bin/sh -c {}", polar_ssh::quote_posix(script)),
                expires: now + PREPARED_LIFETIME,
            },
        );
        Ok(setup)
    }

    pub(in crate::services) async fn serve(
        &self,
        mut socket: UnixStream,
        id: &str,
        size: TerminalSizeV1,
        term: &str,
        targets: &crate::target_registry::TargetRegistry,
        manager: &SshConnectionManager,
    ) -> Result<()> {
        let result = self.open(id, size, term, targets, manager).await;
        let mut terminal = match result {
            Ok(terminal) => terminal,
            Err(error) => {
                let message = format!("{}\r\n", error);
                local_ipc::write_terminal_bridge_frame(
                    &mut socket,
                    &Frame::Output(message.into_bytes()),
                )
                .await?;
                return local_ipc::write_terminal_bridge_frame(
                    &mut socket,
                    &Frame::ToolSetupExit { code: 1 },
                )
                .await;
            }
        };

        let (mut socket_in, mut socket_out) = socket.split();
        let (mut remote_in, mut remote_out) = tokio::io::split(terminal.io);
        let send = async {
            let mut bytes = vec![0; 16 * 1024];
            loop {
                let count = remote_in.read(&mut bytes).await?;
                if count == 0 {
                    break;
                }
                local_ipc::write_terminal_bridge_frame(
                    &mut socket_out,
                    &Frame::Output(bytes[..count].to_vec()),
                )
                .await?;
            }
            let code = match terminal.owner.wait().await {
                Ok(SshCommandExit::Code(code)) if code < 255 => code as u8,
                Ok(SshCommandExit::Signal(_)) | Ok(SshCommandExit::Code(_)) | Err(_) => {
                    let output =
                        b"\r\nSetup was interrupted. Check the machine before trying again.\r\n";
                    local_ipc::write_terminal_bridge_frame(
                        &mut socket_out,
                        &Frame::Output(output.to_vec()),
                    )
                    .await?;
                    1
                }
            };
            local_ipc::write_terminal_bridge_frame(&mut socket_out, &Frame::ToolSetupExit { code })
                .await
        };
        let receive = async {
            while let Some(frame) = local_ipc::read_terminal_bridge_frame(&mut socket_in).await? {
                match frame {
                    Frame::Input(bytes) => remote_out.write_all(&bytes).await?,
                    Frame::Resize(size) => {
                        terminal.size.send_replace(ssh_size(size));
                    }
                    Frame::Retire => break,
                    _ => anyhow::bail!("Invalid setup terminal input"),
                }
            }
            Ok(())
        };
        tokio::select! { result = send => result, result = receive => result }
    }

    async fn open(
        &self,
        id: &str,
        size: TerminalSizeV1,
        term: &str,
        targets: &crate::target_registry::TargetRegistry,
        manager: &SshConnectionManager,
    ) -> Result<polar_ssh::SshTerminal> {
        let setup = self
            .pending
            .lock()
            .map_err(|_| anyhow::anyhow!("Setup terminal is unavailable"))?
            .remove(id)
            .filter(|setup| setup.expires > Instant::now())
            .context("This setup request expired. Open Setup again.")?;
        let target = targets
            .get(setup.lease.target_id())
            .context("The original machine is unavailable.")?;
        let gate = target.operation_gate();
        let _guard = gate.read().await;
        anyhow::ensure!(
            targets.get(target.id()).is_some_and(
                |current| current.configuration_revision() == setup.configuration_revision
            ),
            "The original machine changed. Open Setup again."
        );
        manager
            .validate(&setup.lease)
            .await
            .map_err(|_| anyhow::anyhow!("The SSH connection changed. Open Setup again."))?;
        let term = super::super::terminal_runtime::terminfo::negotiate(
            Some((manager, &setup.lease)),
            term,
        )
        .await;
        manager.open_terminal(&setup.lease, &setup.command, term, ssh_size(size)).await
            .map_err(|_| anyhow::anyhow!("Could not open a terminal on the original SSH connection. Check the machine and try again."))
    }
}

fn ssh_size(size: TerminalSizeV1) -> SshTerminalSize {
    SshTerminalSize {
        columns: size.columns.into(),
        rows: size.rows.into(),
        width_pixels: size.pixel_width.into(),
        height_pixels: size.pixel_height.into(),
    }
}
