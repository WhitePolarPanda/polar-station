//! A local PTY for a channel on the existing OpenSSH master.
use super::{SshCommandExit, SshTerminal, SshTerminalOwner, SshTerminalSize};
use crate::{RemotePty, SshEndpoint};
use polar_local_access_runtime::terminal_io::AsyncTerminalFd;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::watch,
};

pub(crate) async fn open_on_master(
    endpoint: SshEndpoint,
    command: &str,
    term: &str,
    size: SshTerminalSize,
) -> io::Result<SshTerminal> {
    let spec = endpoint.command(command.into(), RemotePty::Required);
    let mut command = CommandBuilder::new(spec.program);
    command.args(spec.args);
    command.env("TERM", term);
    let process = tokio::task::spawn_blocking(move || {
        let pair = native_pty_system()
            .openpty(dimensions(size))
            .map_err(io_other)?;
        let io = AsyncTerminalFd::duplicate(
            pair.master
                .as_raw_fd()
                .ok_or_else(|| io::Error::other("SSH terminal has no local descriptor"))?,
        )
        .map_err(io_other)?;
        let child = pair.slave.spawn_command(command).map_err(io_other)?;
        Ok::<_, io::Error>(OpenSshPty {
            master: pair.master,
            child,
            io,
        })
    })
    .await
    .map_err(io_other)??;
    let (io, remote) = tokio::io::duplex(64 * 1024);
    let (size, resize) = watch::channel(size);
    let owner = SshTerminalOwner(tokio::spawn(process.run(remote, resize)));
    Ok(SshTerminal { io, size, owner })
}

struct OpenSshPty {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    io: AsyncTerminalFd,
}

impl OpenSshPty {
    async fn run(
        mut self,
        mut stream: DuplexStream,
        mut resize: watch::Receiver<SshTerminalSize>,
    ) -> io::Result<SshCommandExit> {
        let mut input = [0; 8192];
        let mut output = [0; 8192];
        loop {
            tokio::select! {
                count = self.io.read(&mut output) => match count {
                    Ok(0) => break,
                    Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                    Ok(count) => stream.write_all(&output[..count]).await?,
                    Err(error) => return Err(error),
                },
                count = stream.read(&mut input) => {
                    let count = count?;
                    if count == 0 { return Err(io::ErrorKind::Interrupted.into()); }
                    self.io.write_all(&input[..count]).await?;
                },
                changed = resize.changed() => {
                    changed.map_err(|_| io::Error::from(io::ErrorKind::Interrupted))?;
                    self.master.resize(dimensions(*resize.borrow_and_update())).map_err(io_other)?;
                },
            }
        }
        // The PTY can close just before waitpid observes the final result.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(status) = self.child.try_wait()? {
                    return Ok(match status.signal() {
                        Some(signal) => SshCommandExit::Signal(signal.to_owned()),
                        None => SshCommandExit::Code(status.exit_code()),
                    });
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
    }
}

impl Drop for OpenSshPty {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn dimensions(size: SshTerminalSize) -> PtySize {
    PtySize {
        rows: size.rows.min(u16::MAX.into()) as u16,
        cols: size.columns.min(u16::MAX.into()) as u16,
        pixel_width: size.width_pixels.min(u16::MAX.into()) as u16,
        pixel_height: size.height_pixels.min(u16::MAX.into()) as u16,
    }
}

fn io_other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}
