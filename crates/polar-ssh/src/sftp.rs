//! Open a file channel over an authenticated SSH connection.

use std::{io, time::Duration};

use russh::{client, Channel, ChannelMsg};
use russh_sftp::{
    client::{error::Error as SftpError, SftpSession},
    protocol::{OpenFlags, StatusCode},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWrite};

mod management;
pub use management::EntryInfo;
mod activity;

/// Shared file operations for both SSH backends.
pub struct SftpFiles {
    session: SftpSession,
    activity: activity::Activity,
}

/// The caller must reconcile an uncertain outcome before attempting another upload.
#[derive(Debug)]
pub enum CreateRemoteFileError {
    Rejected(io::Error),
    OutcomeUnknown(io::Error),
}

impl SftpFiles {
    async fn connect(
        stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    ) -> io::Result<Self> {
        let (activity, stream) = activity::Activity::observe(stream);
        let session = SftpSession::new(stream).await.map_err(sftp_io_error)?;
        Ok(Self { session, activity })
    }

    async fn write_and_close(
        &self,
        source: &mut (impl AsyncRead + Unpin),
        mut file: russh_sftp::client::fs::File,
    ) -> io::Result<u64> {
        self.activity
            .run(async {
                let count = tokio::io::copy(source, &mut file).await?;
                file.close().await?;
                Ok(count)
            })
            .await
    }

    // Cleanup is best effort on the same authenticated channel only.
    // It must not hold cancellation or a published receipt for another request timeout.
    async fn remove_stage(&self, path: &str) {
        let _ = tokio::time::timeout(Duration::from_secs(1), self.session.remove_file(path)).await;
    }

    /// The caller owns the local destination and publishes it after this succeeds.
    pub async fn download(
        &self,
        path: &str,
        destination: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<u64> {
        self.download_from(path, 0, destination).await
    }

    pub async fn download_from(
        &self,
        path: &str,
        offset: u64,
        destination: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<u64> {
        self.activity
            .run(self.read_file(path, offset, destination))
            .await
    }

    pub async fn regular_size(&self, path: &str) -> io::Result<u64> {
        let attr = self
            .session
            .symlink_metadata(path)
            .await
            .map_err(sftp_io_error)?;
        // In russh-sftp 2.4 is_regular() also matches the REG bit in LNK.
        attr.size
            .filter(|_| attr.file_type().is_file())
            .ok_or(io::ErrorKind::InvalidData.into())
    }

    async fn read_file(
        &self,
        path: &str,
        offset: u64,
        destination: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<u64> {
        if !self
            .session
            .metadata(path)
            .await
            .map_err(sftp_io_error)?
            .file_type()
            .is_file()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The remote path is not a regular file",
            ));
        }
        let mut file = self.session.open(path).await.map_err(sftp_io_error)?;
        let metadata = file.metadata().await.map_err(sftp_io_error)?;
        if !metadata.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The open remote file is not a regular file",
            ));
        }
        if offset > 0 {
            if metadata.size.is_none_or(|n| offset > n) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            file.seek(io::SeekFrom::Start(offset)).await?;
        }
        let transferred = if let Some(expected) = metadata.size.map(|n| n - offset) {
            let actual = tokio::io::copy(
                &mut (&mut file).take(expected.saturating_add(1)),
                destination,
            )
            .await?;
            if actual != expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "The remote file size changed during download",
                ));
            }
            actual
        } else {
            tokio::io::copy(&mut file, destination).await?
        };
        file.close().await?;
        Ok(transferred + offset)
    }

    /// Portable SFTP v3 upload. The remote path is created exclusively; a
    /// server may expose the partial new file while the transfer is running.
    pub async fn create_from(
        &self,
        path: &str,
        source: &mut (impl AsyncRead + Unpin),
    ) -> Result<u64, CreateRemoteFileError> {
        let file = self
            .session
            .open_with_flags(
                path,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
            )
            .await
            .map_err(create_error)?;
        self.write_and_close(source, file)
            .await
            .map_err(CreateRemoteFileError::OutcomeUnknown)
    }

    /// Publish a finished snapshot without replacing an existing file.
    /// The staging path must be freshly generated in the destination directory.
    pub async fn publish_exclusive(
        &self,
        staging: &str,
        destination: &str,
        snapshot: &mut (impl AsyncRead + AsyncSeek + Unpin),
    ) -> Result<u64, CreateRemoteFileError> {
        let (_keep, mut cancel) = tokio::sync::oneshot::channel();
        self.publish_cancellable(staging, destination, snapshot, &mut cancel)
            .await
    }

    /// Cancel only while copying to the exclusive staging file. Close the
    /// receiver before the first operation that can expose the final path.
    pub async fn publish_cancellable(
        &self,
        staging: &str,
        destination: &str,
        snapshot: &mut (impl AsyncRead + AsyncSeek + Unpin),
        cancel: &mut tokio::sync::oneshot::Receiver<()>,
    ) -> Result<u64, CreateRemoteFileError> {
        // Until the final operation is attempted the destination is untouched,
        // even if we never received a handle for the exclusive staging name.
        let interrupted = || io::Error::from(io::ErrorKind::Interrupted);
        let open = self.activity.run(async {
            self.session
                .open_with_flags(
                    staging,
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                )
                .await
                .map_err(sftp_io_error)
        });
        let file = tokio::select! {
            biased;
            _ = &mut *cancel => return Err(CreateRemoteFileError::Rejected(interrupted())),
            result = open => result.map_err(CreateRemoteFileError::Rejected)?,
        };
        let copied = tokio::select! {
            biased;
            _ = &mut *cancel => Err(interrupted()),
            result = self.write_and_close(snapshot, file) => result,
        };
        cancel.close();
        let length = match copied {
            Ok(len) if cancel.try_recv().is_err() => len,
            other => {
                self.remove_stage(staging).await;
                return Err(CreateRemoteFileError::Rejected(
                    other.err().unwrap_or_else(interrupted),
                ));
            }
        };
        self.publish_staged(staging, destination, snapshot, length)
            .await
    }

    /// None requests exclusive creation. A resumed stage must already exist
    /// and match the verified offset. Never use append or truncate flags.
    pub async fn write_stage(
        &self,
        path: &str,
        offset: Option<u64>,
        source: &mut (impl AsyncRead + Unpin),
    ) -> io::Result<u64> {
        let flags = if offset.is_some() {
            OpenFlags::WRITE
        } else {
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE
        };
        if let Some(n) = offset {
            if self.regular_size(path).await? != n {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        let mut file = self
            .session
            .open_with_flags(path, flags)
            .await
            .map_err(sftp_io_error)?;
        if let Some(n) = offset {
            let attr = file.metadata().await.map_err(sftp_io_error)?;
            if !attr.file_type().is_file() || attr.size != Some(n) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            file.seek(io::SeekFrom::Start(n)).await?;
        }
        Ok(offset.unwrap_or(0) + self.write_and_close(source, file).await?)
    }

    pub async fn discard_stage(&self, path: &str) -> io::Result<()> {
        self.session.remove_file(path).await.map_err(sftp_io_error)
    }

    pub async fn publish_staged(
        &self,
        staging: &str,
        destination: &str,
        snapshot: &mut (impl AsyncRead + AsyncSeek + Unpin),
        length: u64,
    ) -> Result<u64, CreateRemoteFileError> {
        let result = match self.session.hardlink(staging, destination).await {
            Ok(true) => Ok(length),
            Ok(false) => match snapshot.rewind().await {
                Ok(_) => self.create_from(destination, snapshot).await,
                Err(error) => Err(CreateRemoteFileError::Rejected(error)),
            },
            Err(error) => Err(create_error(error)),
        };
        if !matches!(result, Err(CreateRemoteFileError::OutcomeUnknown(_))) {
            // An acknowledged transfer is not made uncertain by later cleanup.
            self.remove_stage(staging).await;
        }
        result
    }

    pub async fn close(self) -> io::Result<()> {
        self.session.close().await.map_err(sftp_io_error)
    }
}

fn create_error(error: SftpError) -> CreateRemoteFileError {
    if matches!(&error, SftpError::Status(status)
        if !matches!(status.status_code, StatusCode::NoConnection | StatusCode::ConnectionLost))
    {
        CreateRemoteFileError::Rejected(sftp_io_error(error))
    } else {
        CreateRemoteFileError::OutcomeUnknown(sftp_io_error(error))
    }
}

fn sftp_io_error(error: SftpError) -> io::Error {
    let kind = match &error {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => io::ErrorKind::NotFound,
            StatusCode::PermissionDenied => io::ErrorKind::PermissionDenied,
            StatusCode::NoConnection => io::ErrorKind::NotConnected,
            StatusCode::ConnectionLost => io::ErrorKind::ConnectionAborted,
            StatusCode::OpUnsupported => io::ErrorKind::Unsupported,
            _ => io::ErrorKind::Other,
        },
        SftpError::Timeout => io::ErrorKind::TimedOut,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, error)
}

mod directory;
pub use directory::{RemoteDirectory, RemoteDirectoryEntry, RemoteEntryKind};

const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

async fn open_with_timeout<T>(
    operation: impl std::future::Future<Output = io::Result<T>>,
) -> io::Result<T> {
    tokio::time::timeout(OPEN_TIMEOUT, operation)
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "Opening the SFTP channel timed out",
            )
        })?
}

/// Opens a dedicated file channel without disturbing existing channels.
pub async fn open_on_connection<H: client::Handler + 'static>(
    connection: &std::sync::Arc<client::Handle<H>>,
) -> io::Result<SftpFiles> {
    open_with_timeout(async { SftpFiles::connect(managed_stream(connection).await?).await }).await
}

pub async fn open_directory_on_connection<H: client::Handler + 'static>(
    connection: &std::sync::Arc<client::Handle<H>>,
    path: &str,
) -> io::Result<RemoteDirectory> {
    open_with_timeout(async {
        RemoteDirectory::open(managed_stream(connection).await?, path).await
    })
    .await
}

pub(crate) async fn managed_stream<H: client::Handler + 'static>(
    connection: &std::sync::Arc<client::Handle<H>>,
) -> io::Result<russh::ChannelStream<client::Msg>> {
    let mut opening = OpeningChannel::session(connection).await?;
    let channel = opening.0.as_mut().expect("opening channel");
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(io::Error::other)?;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => break,
            Some(ChannelMsg::WindowAdjusted { .. }) => {}
            Some(ChannelMsg::Failure) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "SSH host rejected the SFTP subsystem",
                ));
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "SSH channel closed before confirming the SFTP subsystem",
                ));
            }
        }
    }
    Ok(opening.into_stream())
}

#[cfg(all(unix, feature = "runtime"))]
pub(crate) async fn open_on_master(endpoint: &crate::SshEndpoint) -> io::Result<SftpFiles> {
    let stream = master_stream(endpoint)?;
    open_with_timeout(SftpFiles::connect(stream)).await
}

#[cfg(all(unix, feature = "runtime"))]
pub(crate) async fn open_directory_on_master(
    endpoint: &crate::SshEndpoint,
    path: &str,
) -> io::Result<RemoteDirectory> {
    open_with_timeout(RemoteDirectory::open(master_stream(endpoint)?, path)).await
}

#[cfg(all(unix, feature = "runtime"))]
fn master_stream(
    endpoint: &crate::SshEndpoint,
) -> io::Result<impl AsyncRead + AsyncWrite + Unpin + Send + 'static> {
    use std::{
        pin::Pin,
        process::Stdio,
        task::{Context, Poll},
    };
    use tokio::{
        io::{AsyncRead, AsyncWrite, Join, ReadBuf},
        process::{Child, ChildStdin, ChildStdout, Command},
    };

    struct MasterStream {
        pipes: Join<ChildStdout, ChildStdin>,
        _channel: Child,
    }

    impl AsyncRead for MasterStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.pipes).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for MasterStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.pipes).poll_write(cx, buf)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.pipes).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.pipes).poll_shutdown(cx)
        }
    }

    let command = endpoint.sftp_command();
    let mut child = Command::new(command.program)
        .args(command.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    Ok(MasterStream {
        pipes: tokio::io::join(
            child.stdout.take().expect("piped SFTP stdout"),
            child.stdin.take().expect("piped SFTP stdin"),
        ),
        _channel: child,
    })
}

// ChannelStream closes the SSH channel on drop. Use the same cleanup if
// rejection, cancellation, or timeout occurs before handing off the channel.
pub(crate) struct OpeningChannel(pub(crate) Option<Channel<client::Msg>>);

impl OpeningChannel {
    pub(crate) async fn session<H: client::Handler + 'static>(
        handle: &std::sync::Arc<client::Handle<H>>,
    ) -> io::Result<Self> {
        let handle = handle.clone();
        Self::open(async move { handle.channel_open_session().await }).await
    }

    // russh enqueues OPEN before waiting for confirmation. Dropping that
    // wait loses the channel ID. Detach only the handshake on cancellation:
    // Tokio drops its guarded result, closing even a late confirmation.
    // All commands, PTY requests and subsystem starts stay with the caller.
    pub(crate) async fn open(
        request: impl std::future::Future<Output = Result<Channel<client::Msg>, russh::Error>>
            + Send
            + 'static,
    ) -> io::Result<Self> {
        tokio::spawn(async move { request.await.map(|channel| Self(Some(channel))) })
            .await
            .map_err(io::Error::other)?
            .map_err(|error| {
                let kind = match error {
                    russh::Error::ChannelOpenFailure(_) => io::ErrorKind::ConnectionRefused,
                    russh::Error::Disconnect => io::ErrorKind::ConnectionAborted,
                    _ => io::ErrorKind::Other,
                };
                io::Error::new(kind, error)
            })
    }

    pub(crate) fn into_stream(mut self) -> russh::ChannelStream<client::Msg> {
        self.0.take().expect("confirmed channel").into_stream()
    }
}

impl Drop for OpeningChannel {
    fn drop(&mut self) {
        if let Some(channel) = self.0.take() {
            drop(channel.into_stream());
        }
    }
}


