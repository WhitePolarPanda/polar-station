//! Incremental directory reads over one SFTP subsystem instance.

use std::io;

use russh_sftp::{
    client::{error::Error as SftpError, rawsession::RawSftpSession},
    protocol::{FileAttributes, StatusCode},
};
use tokio::io::{AsyncRead, AsyncWrite};

use super::sftp_io_error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteEntryKind {
    Directory,
    File,
    Symlink,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDirectoryEntry {
    pub name: String,
    pub kind: RemoteEntryKind,
    pub size: Option<u64>,
    pub modified_unix_seconds: Option<u32>,
}

impl RemoteDirectoryEntry {
    fn new(name: String, attributes: FileAttributes) -> io::Result<Option<Self>> {
        if matches!(name.as_str(), "." | "..") {
            return Ok(None);
        }
        if name.is_empty() || name.contains(['/', '\0']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid SFTP directory entry name",
            ));
        }
        let kind = match attributes.file_type() {
            russh_sftp::protocol::FileType::Dir => RemoteEntryKind::Directory,
            russh_sftp::protocol::FileType::File => RemoteEntryKind::File,
            russh_sftp::protocol::FileType::Symlink => RemoteEntryKind::Symlink,
            russh_sftp::protocol::FileType::Other => RemoteEntryKind::Other,
        };
        Ok(Some(Self {
            name,
            kind,
            size: attributes.size,
            modified_unix_seconds: attributes.mtime,
        }))
    }
}

/// Owns a dedicated file channel. Dropping the cursor releases that channel.
pub struct RemoteDirectory {
    session: RawSftpSession,
    handle: Option<String>,
}

impl RemoteDirectory {
    pub(super) async fn open(
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        path: &str,
    ) -> io::Result<Self> {
        let session = RawSftpSession::new(stream);
        let version = session.init().await.map_err(sftp_io_error)?;
        if version.version != 3 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The server does not support SFTP version 3",
            ));
        }
        let handle = session.opendir(path).await.map_err(sftp_io_error)?;
        Ok(Self {
            session,
            handle: Some(handle.handle),
        })
    }

    /// Look up one visible row without draining the directory or following a symlink.
    pub async fn entry(&self, path: &str) -> io::Result<RemoteDirectoryEntry> {
        let name = path.rsplit('/').next().unwrap_or_default();
        let attributes = self.session.lstat(path).await.map_err(sftp_io_error)?;
        RemoteDirectoryEntry::new(name.to_owned(), attributes.attrs)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))
    }

    /// An empty batch may contain only dot entries. None marks confirmed EOF.
    pub async fn next_batch(&mut self) -> io::Result<Option<Vec<RemoteDirectoryEntry>>> {
        let Some(handle) = &self.handle else {
            return Ok(None);
        };
        match self.session.readdir(handle.as_str()).await {
            Ok(batch) => batch
                .files
                .into_iter()
                .filter_map(|file| RemoteDirectoryEntry::new(file.filename, file.attrs).transpose())
                .collect::<io::Result<Vec<_>>>()
                .map(Some),
            Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => {
                self.close_handle().await?;
                Ok(None)
            }
            Err(error) => Err(sftp_io_error(error)),
        }
    }

    pub async fn close(mut self) -> io::Result<()> {
        self.close_handle().await
    }

    async fn close_handle(&mut self) -> io::Result<()> {
        if let Some(handle) = self.handle.take() {
            self.session.close(handle).await.map_err(sftp_io_error)?;
        }
        Ok(())
    }
}
