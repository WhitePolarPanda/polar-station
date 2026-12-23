//! Interactive SSH terminal transport and its channel lifetime.
use std::{io, time::Duration};

use russh::{client, ChannelMsg, Sig};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::watch,
    task::JoinHandle,
};

use crate::{sftp::OpeningChannel, SshCommandExit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SshTerminalSize {
    pub columns: u32,
    pub rows: u32,
    pub width_pixels: u32,
    pub height_pixels: u32,
}

pub struct SshTerminal {
    pub io: DuplexStream,
    pub size: watch::Sender<SshTerminalSize>,
    pub owner: SshTerminalOwner,
}

pub struct SshTerminalOwner(JoinHandle<io::Result<SshCommandExit>>);

impl SshTerminalOwner {
    pub async fn wait(&mut self) -> io::Result<SshCommandExit> {
        (&mut self.0).await.map_err(io::Error::other)?
    }

    pub async fn stop(&mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for SshTerminalOwner {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) async fn open<H: client::Handler + 'static>(
    handle: &std::sync::Arc<client::Handle<H>>,
    command: &str,
    term: &str,
    size: SshTerminalSize,
) -> io::Result<SshTerminal> {
    let opening = tokio::time::timeout(Duration::from_secs(10), async {
        let mut opening = OpeningChannel::session(handle).await?;
        let channel = opening.0.as_mut().expect("opened terminal channel");
        channel
            .request_pty(
                true,
                term,
                size.columns,
                size.rows,
                size.width_pixels,
                size.height_pixels,
                &[],
            )
            .await
            .map_err(io::Error::other)?;
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Success) => break,
                Some(ChannelMsg::WindowAdjusted { .. }) => {}
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "SSH host did not grant a PTY",
                    ))
                }
            }
        }
        // Advertise the terminal encoding without forwarding arbitrary local
        // environment values. AcceptEnv is optional, so request no replies.
        for name in ["LANG", "LC_CTYPE"] {
            channel
                .set_env(false, name, "C.UTF-8")
                .await
                .map_err(io::Error::other)?;
        }
        // The worker also treats a rejected exec request as a terminal error.
        // It handles output that arrives immediately after the acknowledgement.
        channel
            .exec(true, command)
            .await
            .map_err(io::Error::other)?;
        Ok(opening)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Opening the SSH PTY timed out"))??;
    let (io, remote) = tokio::io::duplex(64 * 1024);
    let (size, resize) = watch::channel(size);
    let owner = SshTerminalOwner(tokio::spawn(pump(opening, remote, resize)));
    Ok(SshTerminal { io, size, owner })
}

async fn pump(
    mut owned: OpeningChannel,
    mut io: DuplexStream,
    mut resize: watch::Receiver<SshTerminalSize>,
) -> io::Result<SshCommandExit> {
    let channel = owned
        .0
        .as_mut()
        .expect("opening handed off the terminal channel");
    let mut buffer = [0u8; 8192];
    let mut local_eof = false;
    let mut remote_eof = false;
    let mut exit = None;
    loop {
        tokio::select! {
            event = channel.wait() => match event {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => io.write_all(&data).await?,
                Some(ChannelMsg::ExitStatus { exit_status }) => exit = Some(SshCommandExit::Code(exit_status)),
                Some(ChannelMsg::ExitSignal { signal_name: Sig::Custom(signal), .. }) =>
                    exit = Some(SshCommandExit::Signal(signal)),
                Some(ChannelMsg::ExitSignal { signal_name, .. }) =>
                    exit = Some(SshCommandExit::Signal(format!("{signal_name:?}"))),
                Some(ChannelMsg::Failure) => return Err(io::Error::new(io::ErrorKind::PermissionDenied, "SSH host rejected the terminal command")),
                Some(ChannelMsg::Eof) => remote_eof = true,
                Some(ChannelMsg::Close) | None => break,
                _ => {}
            },
            read = io.read(&mut buffer), if !local_eof => {
                let length = read?;
                if length == 0 {
                    local_eof = true;
                    channel.eof().await.map_err(io::Error::other)?;
                } else {
                    channel.data_bytes(buffer[..length].to_vec()).await.map_err(io::Error::other)?;
                }
            },
            changed = resize.changed() => {
                if changed.is_err() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let size = *resize.borrow_and_update();
                channel.window_change(size.columns, size.rows, size.width_pixels, size.height_pixels)
                    .await.map_err(io::Error::other)?;
            }
        }
        // Status and EOF may arrive in either order. Drain all final bytes,
        // but do not hold the terminal open for the peer's close handshake.
        if remote_eof && exit.is_some() {
            break;
        }
    }
    exit.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "SSH terminal closed without an exit status",
        )
    })
}

mod openssh;

pub(crate) use openssh::open_on_master;


