//! Remote command execution on an existing authenticated connection.

use std::{io, process::Stdio};

use russh::{client, ChannelMsg, Sig};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::{sftp::OpeningChannel, RemotePty, SshEndpoint};

#[derive(Debug, PartialEq, Eq)]
pub enum SshCommandExit {
    Code(u32),
    Signal(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct SshCommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: SshCommandExit,
}

pub(crate) async fn on_master(
    endpoint: SshEndpoint,
    command: String,
    limit: usize,
    input: &[u8],
) -> io::Result<SshCommandOutput> {
    use std::os::unix::process::ExitStatusExt;

    let command = endpoint.command(command, RemotePty::None);
    let mut child = tokio::process::Command::new(command.program)
        .args(command.args)
        .stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take().expect("piped SSH stdout");
    let stderr = child.stderr.take().expect("piped SSH stderr");
    let stdin = child.stdin.take();
    let write_input = async {
        if let Some(mut stdin) = stdin {
            stdin.write_all(input).await?;
            stdin.shutdown().await?;
        }
        Ok(())
    };
    let (_, stdout, stderr, status) = tokio::try_join!(
        write_input,
        read_bounded(stdout, limit),
        read_bounded(stderr, limit),
        child.wait(),
    )?;
    if stdout.len() > limit.saturating_sub(stderr.len()) {
        return Err(output_limit());
    }
    let exit = match status.code() {
        Some(code) => SshCommandExit::Code(code as u32),
        None => SshCommandExit::Signal(status.signal().map_or_else(String::new, |n| n.to_string())),
    };
    Ok(SshCommandOutput {
        stdout,
        stderr,
        exit,
    })
}

async fn read_bounded(source: impl AsyncRead + Unpin, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(output_limit());
    }
    Ok(bytes)
}

fn output_limit() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "SSH command output exceeded its limit",
    )
}

pub(crate) async fn on_connection<H: client::Handler + 'static>(
    connection: &std::sync::Arc<client::Handle<H>>,
    command: &str,
    limit: usize,
    input: &[u8],
) -> io::Result<SshCommandOutput> {
    let mut opening = OpeningChannel::session(connection).await?;
    let channel = opening.0.as_mut().expect("opened SSH command channel");
    channel
        .exec(true, command)
        .await
        .map_err(io::Error::other)?;
    let mut writer = channel.make_writer();
    let write_input = async {
        writer.write_all(input).await?;
        writer.shutdown().await
    };
    let (_, output) = tokio::try_join!(write_input, receive_output(channel, limit))?;
    Ok(output)
}

async fn receive_output(
    channel: &mut russh::Channel<client::Msg>,
    limit: usize,
) -> io::Result<SshCommandOutput> {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit = None;
    while let Some(event) = channel.wait().await {
        let received = stdout.len() + stderr.len();
        match event {
            ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }
                if data.len() > limit.saturating_sub(received) =>
            {
                return Err(output_limit())
            }
            ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
            ChannelMsg::ExtendedData { data, .. } => stderr.extend_from_slice(&data),
            ChannelMsg::ExitStatus { exit_status } => {
                exit = Some(SshCommandExit::Code(exit_status))
            }
            ChannelMsg::ExitSignal {
                signal_name: Sig::Custom(signal),
                ..
            } => exit = Some(SshCommandExit::Signal(signal)),
            ChannelMsg::ExitSignal { signal_name, .. } => {
                exit = Some(SshCommandExit::Signal(format!("{signal_name:?}")))
            }
            ChannelMsg::Failure => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SSH host rejected the command",
                ));
            }
            _ => {}
        }
    }
    let exit = exit.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "SSH command closed without an exit status",
        )
    })?;
    Ok(SshCommandOutput {
        stdout,
        stderr,
        exit,
    })
}
