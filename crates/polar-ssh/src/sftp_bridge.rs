//! File mounts run a child process. Its private socket opens only SFTP on
//! the exact authenticated managed connection that issued the capability.

use std::{
    fs::Permissions,
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    sync::Arc,
    time::Duration,
};

use russh::client;
use tokio::{
    net::{UnixListener, UnixStream},
    sync::watch,
    task::{JoinHandle, JoinSet},
};

use crate::{managed::PinnedHost, sftp::managed_stream};

const SOCKET_NAME: &str = "sftp";
const RANDOM_LENGTH: usize = 10;

pub(crate) struct SftpBridge {
    task: JoinHandle<()>,
    directory: tempfile::TempDir,
    token: String,
}

impl SftpBridge {
    pub(crate) fn start(
        parent: &Path,
        generation: u64,
        connection: Arc<client::Handle<PinnedHost>>,
        mut exited: watch::Receiver<bool>,
    ) -> io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix(&format!("s{generation:x}-"))
            .rand_bytes(RANDOM_LENGTH)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(parent)?;
        let token = directory
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(ownership_error)?
            .to_owned();
        let listener = UnixListener::bind(directory.path().join(SOCKET_NAME))?;
        let task = tokio::spawn(async move {
            let mut channels = JoinSet::new();
            loop {
                tokio::select! {
                    _ = exited.wait_for(|exited| *exited) => break,
                    _ = channels.join_next(), if !channels.is_empty() => {},
                    accepted = listener.accept(), if channels.len() < 8 => {
                        let Ok((mut local, _)) = accepted else { break; };
                        if !same_user(&local) {
                            continue;
                        }
                        let connection = connection.clone();
                        channels.spawn(async move {
                            if let Ok(Ok(mut remote)) = tokio::time::timeout(
                                Duration::from_secs(5), managed_stream(&connection)
                            ).await {
                                let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                            }
                        });
                    }
                }
            }
        });
        Ok(Self {
            task,
            directory,
            token,
        })
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }
}

impl Drop for SftpBridge {
    fn drop(&mut self) {
        self.task.abort();
        // The random private directory owns this exact socket.
        let _ = std::fs::remove_file(self.directory.path().join(SOCKET_NAME));
    }
}

pub(crate) async fn connect(
    root: &Path,
    target_path: &Path,
    generation: u64,
    token: &str,
) -> io::Result<UnixStream> {
    let prefix = format!("s{generation:x}-");
    let suffix = token.strip_prefix(&prefix).ok_or_else(ownership_error)?;
    if suffix.len() != RANDOM_LENGTH || !suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(ownership_error());
    }
    let directory = target_path.join(token);
    for directory in [root, target_path, &directory] {
        let metadata = std::fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || metadata.uid() != effective_uid() || metadata.mode() & 0o077 != 0 {
            return Err(ownership_error());
        }
    }
    let socket = directory.join(SOCKET_NAME);
    super::manager::verify_control_socket(&socket)?;
    let stream = UnixStream::connect(socket).await?;
    if !same_user(&stream) {
        return Err(ownership_error());
    }
    Ok(stream)
}

fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no pointers and has no preconditions.
    unsafe { libc::geteuid() }
}

fn same_user(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|cred| cred.uid() == effective_uid())
}

fn ownership_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "SFTP bridge ownership is invalid",
    )
}
