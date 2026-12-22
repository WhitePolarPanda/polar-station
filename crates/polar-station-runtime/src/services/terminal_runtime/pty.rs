//! PTY process mechanics. No SSH, tmux, session or Pane decisions.
use crate::terminal_io::AsyncTerminalFd;
use anyhow::{Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};

pub(super) enum Reader {
    Local(Arc<AsyncTerminalFd>),
    Remote(ReadHalf<DuplexStream>),
}

impl Reader {
    pub(super) async fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Local(io) => io.read(bytes).await,
            Self::Remote(io) => io.read(bytes).await,
        }
    }
}

pub(super) enum Writer {
    Local(Arc<AsyncTerminalFd>),
    Remote(WriteHalf<DuplexStream>),
}

impl Writer {
    pub(super) async fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Local(io) => io.write_all(bytes).await,
            Self::Remote(io) => io.write_all(bytes).await,
        }
    }
}

pub(super) struct SpawnedPty {
    pub master: Box<dyn MasterPty + Send>,
    pub child: Box<dyn Child + Send + Sync>,
    pub io: Arc<AsyncTerminalFd>,
}

pub(super) fn spawn(command: CommandBuilder, size: PtySize) -> Result<SpawnedPty> {
    let pair = native_pty_system()
        .openpty(size)
        .context("failed to open Host terminal PTY")?;
    // Finish fallible descriptor preparation before creating an owned child.
    let io = Arc::new(AsyncTerminalFd::duplicate(
        pair.master
            .as_raw_fd()
            .context("Host PTY descriptor is missing")?,
    )?);
    let child = pair
        .slave
        .spawn_command(command)
        .context("failed to start Host terminal child")?;
    drop(pair.slave);
    Ok(SpawnedPty {
        master: pair.master,
        child,
        io,
    })
}
