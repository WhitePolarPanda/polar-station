//! Single-channel SFTP v3 operations. No shell or recursive server commands.
use super::{sftp_io_error, RemoteEntryKind, SftpFiles};
use russh_sftp::protocol::{FileType, OpenFlags};
use std::io;
use tokio::io::{AsyncRead, AsyncWrite};

pub struct EntryInfo {
    pub kind: RemoteEntryKind,
    pub size: Option<u64>,
    pub mode: Option<u32>,
    pub modified: Option<i64>,
}

impl SftpFiles {
    pub async fn entry_info(&self, path: &str) -> io::Result<EntryInfo> {
        let meta = self
            .session
            .symlink_metadata(path)
            .await
            .map_err(sftp_io_error)?;
        Ok(EntryInfo {
            kind: match meta.file_type() {
                FileType::File => RemoteEntryKind::File,
                FileType::Dir => RemoteEntryKind::Directory,
                FileType::Symlink => RemoteEntryKind::Symlink,
                FileType::Other => RemoteEntryKind::Other,
            },
            size: meta.size,
            mode: meta.permissions,
            modified: meta.mtime.map(i64::from),
        })
    }
    pub async fn canonical_path(&self, path: &str) -> io::Result<String> {
        self.session.canonicalize(path).await.map_err(sftp_io_error)
    }
    pub async fn create_directory(&self, path: &str) -> io::Result<()> {
        self.session.create_dir(path).await.map_err(sftp_io_error)
    }
    pub async fn children(&self, path: &str) -> io::Result<Vec<String>> {
        Ok(self
            .session
            .read_dir(path)
            .await
            .map_err(sftp_io_error)?
            .map(|e| e.file_name())
            .collect())
    }
    /// Standard v3 RENAME rejects existing targets. Never request posix-rename.
    pub async fn rename_exclusive(&self, from: &str, to: &str) -> io::Result<()> {
        self.session.rename(from, to).await.map_err(sftp_io_error)
    }
    pub async fn read_link(&self, path: &str) -> io::Result<String> {
        self.session.read_link(path).await.map_err(sftp_io_error)
    }
    pub async fn link_to(&self, target: &str, link: &str) -> io::Result<()> {
        // OpenSSH v3 sends the target as the first wire argument.
        self.session
            .symlink(target, link)
            .await
            .map_err(sftp_io_error)
    }
    pub async fn read_regular(
        &self,
        path: &str,
    ) -> io::Result<impl AsyncRead + Unpin + Send + use<>> {
        self.regular_size(path).await?;
        self.session.open(path).await.map_err(sftp_io_error)
    }
    pub async fn write_new(
        &self,
        path: &str,
    ) -> io::Result<impl AsyncWrite + Unpin + Send + use<>> {
        self.session
            .open_with_flags(
                path,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
            )
            .await
            .map_err(sftp_io_error)
    }
}

// Exercise actual OpenSSH packet ordering and publication semantics without a network service.

