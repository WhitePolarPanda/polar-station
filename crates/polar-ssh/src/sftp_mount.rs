//! One local SFTP helper interface for mount providers on both backends.
use std::{io, path::Path};

use polar_local_access_runtime::terminal_io::AsyncTerminalFd;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::manager::{connect_sftp_bridge, run_sftp_channel_before_exec};

pub(crate) fn helper_command(
    helper: &Path,
    target_id: &str,
    generation: u64,
    bridge: Option<&str>,
) -> String {
    let mut command = format!(
        "{} sftp-channel --target-id {} --generation {}",
        helper.display(),
        target_id,
        generation
    );
    if let Some(token) = bridge {
        command.push_str(" --managed-bridge ");
        command.push_str(token);
    }
    command
}

/// Serve the SFTP channel authorized by the original Host generation.
pub async fn serve_mount_sftp(
    target_id: &str,
    generation: u64,
    token: Option<&str>,
    args: &[String],
) -> io::Result<()> {
    let Some(token) = token else {
        return run_sftp_channel_before_exec(target_id, generation, args, || {
            polar_local_access_runtime::operation_trace::finish_process_trace()
        });
    };
    let (mut remote_read, mut remote_write) =
        connect_sftp_bridge(target_id, generation, token, args)
            .await?
            .into_split();
    let input = AsyncTerminalFd::duplicate(libc::STDIN_FILENO).map_err(io::Error::other)?;
    let output = AsyncTerminalFd::duplicate(libc::STDOUT_FILENO).map_err(io::Error::other)?;
    let upload = async {
        let mut buffer = [0u8; 8192];
        loop {
            let read = input.read(&mut buffer).await?;
            if read == 0 {
                return remote_write.shutdown().await;
            }
            remote_write.write_all(&buffer[..read]).await?;
        }
    };
    let download = async {
        let mut buffer = [0u8; 8192];
        loop {
            let read = remote_read.read(&mut buffer).await?;
            if read == 0 {
                return Ok::<_, std::io::Error>(());
            }
            output.write_all(&buffer[..read]).await?;
        }
    };
    tokio::pin!(download);
    tokio::select! {
        result = &mut download => result?,
        result = upload => { result?; download.await?; }
    }
    Ok(())
}
