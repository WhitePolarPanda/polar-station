//! Local forwarding on an authenticated SSH connection generation.

use std::{io, net::IpAddr, path::PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SshForwardAddress {
    Tcp { host: String, port: u16 },
    Unix(PathBuf),
}

impl SshForwardAddress {
    fn argument(&self) -> io::Result<String> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid SSH forwarding endpoint",
            )
        };
        match self {
            Self::Unix(path) => {
                let value = path.to_str().ok_or_else(invalid)?;
                if !path.is_absolute()
                    || value.len() > 100
                    || value.chars().any(|c| c == ':' || c.is_control())
                {
                    return Err(invalid());
                }
                Ok(value.to_owned())
            }
            Self::Tcp { host, port } => {
                if *port == 0 {
                    return Err(invalid());
                }
                if let Ok(IpAddr::V6(ip)) = host.parse::<IpAddr>() {
                    return Ok(format!("[{ip}]:{port}"));
                }
                if host.is_empty()
                    || host.len() > 253
                    || host.starts_with('-')
                    || !host
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
                {
                    return Err(invalid());
                }
                Ok(format!("{host}:{port}"))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SshLocalForward {
    pub bind: SshForwardAddress,
    pub target: SshForwardAddress,
}

impl SshLocalForward {
    pub(crate) fn argument(&self) -> io::Result<String> {
        Ok(format!(
            "{}:{}",
            self.bind.argument()?,
            self.target.argument()?
        ))
    }
}

#[cfg(unix)]
mod native {
    use super::*;
    use crate::managed::PinnedHost;
    use russh::{client, ChannelStream};
    use std::{collections::HashMap, sync::Arc, time::Duration};
    use tokio::{
        io::{AsyncRead, AsyncWrite},
        net::{TcpListener, UnixListener},
        sync::{watch, Mutex},
        task::{JoinHandle, JoinSet},
    };

    #[derive(Default)]
    pub(crate) struct ManagedForwards(Mutex<HashMap<SshLocalForward, ForwardTask>>);
    struct ForwardTask {
        task: JoinHandle<()>,
        socket: Option<OwnedSocket>,
    }

    struct OwnedSocket(PathBuf, u64, u64);
    impl Drop for OwnedSocket {
        fn drop(&mut self) {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};

            if std::fs::symlink_metadata(&self.0).is_ok_and(|meta| {
                meta.file_type().is_socket() && meta.dev() == self.1 && meta.ino() == self.2
            }) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }

    impl Drop for ForwardTask {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl ManagedForwards {
        pub(crate) async fn change(
            &self,
            connection: Arc<client::Handle<PinnedHost>>,
            exited: watch::Receiver<bool>,
            cancel: bool,
            rule: &SshLocalForward,
        ) -> io::Result<()> {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};

            let mut tasks = self.0.lock().await;
            if cancel {
                if let Some(mut forward) = tasks.remove(rule) {
                    forward.task.abort();
                    let _ = (&mut forward.task).await;
                    drop(forward.socket.take());
                }
                return Ok(());
            }
            if tasks
                .get(rule)
                .is_some_and(|forward| !forward.task.is_finished())
            {
                return Ok(());
            }
            tasks.remove(rule);
            let target = rule.target.clone();
            let (task, socket) = match &rule.bind {
                SshForwardAddress::Tcp { host, port } => {
                    let listener = TcpListener::bind((host.as_str(), *port)).await?;
                    let task = tokio::spawn(serve(listener, connection, exited, target));
                    (task, None)
                }
                SshForwardAddress::Unix(path) => {
                    let listener = UnixListener::bind(path)?;
                    let metadata = std::fs::symlink_metadata(path)?;
                    let socket = OwnedSocket(path.clone(), metadata.dev(), metadata.ino());
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
                    let task = tokio::spawn(serve(listener, connection, exited, target));
                    (task, Some(socket))
                }
            };
            tasks.insert(rule.clone(), ForwardTask { task, socket });
            Ok(())
        }
    }

    trait Listener {
        type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
        fn next(&self) -> impl std::future::Future<Output = io::Result<Self::Stream>> + Send;
    }
    impl Listener for TcpListener {
        type Stream = tokio::net::TcpStream;
        async fn next(&self) -> io::Result<Self::Stream> {
            self.accept().await.map(|(stream, _)| stream)
        }
    }
    impl Listener for UnixListener {
        type Stream = tokio::net::UnixStream;
        async fn next(&self) -> io::Result<Self::Stream> {
            loop {
                let (stream, _) = self.accept().await?;
                // SAFETY: geteuid takes no pointers and has no preconditions.
                let uid = unsafe { libc::geteuid() };
                if stream
                    .peer_cred()
                    .is_ok_and(|credential| credential.uid() == uid)
                {
                    return Ok(stream);
                }
            }
        }
    }

    async fn serve(
        listener: impl Listener + Send,
        connection: Arc<client::Handle<PinnedHost>>,
        mut exited: watch::Receiver<bool>,
        target: SshForwardAddress,
    ) {
        let mut channels = JoinSet::new();
        loop {
            tokio::select! {
                _ = exited.wait_for(|exited| *exited) => break,
                _ = channels.join_next(), if !channels.is_empty() => {},
                accepted = listener.next(), if channels.len() < 64 => {
                    let Ok(mut local) = accepted else { break; };
                    let connection = connection.clone();
                    let target = target.clone();
                    channels.spawn(async move {
                        let opening = tokio::time::timeout(Duration::from_secs(5), connect(connection, target));
                        if let Ok(Ok(mut remote)) = opening.await {
                            let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                        }
                    });
                }
            }
        }
    }

    async fn connect(
        connection: Arc<client::Handle<PinnedHost>>,
        target: SshForwardAddress,
    ) -> std::io::Result<ChannelStream<client::Msg>> {
        crate::sftp::OpeningChannel::open(async move {
            match target {
                SshForwardAddress::Tcp { host, port } => {
                    connection
                        .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
                        .await
                }
                SshForwardAddress::Unix(path) => {
                    connection
                        .channel_open_direct_streamlocal(path.to_string_lossy().into_owned())
                        .await
                }
            }
        })
        .await
        .map(crate::sftp::OpeningChannel::into_stream)
    }
}

#[cfg(unix)]
pub(crate) use native::ManagedForwards;
