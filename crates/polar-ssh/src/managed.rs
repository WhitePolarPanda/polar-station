//! A PSH-owned connection to a pinned SSH server.

pub(crate) mod auth;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod fido;

use std::{io, net::SocketAddr, sync::{Arc, OnceLock}, time::Duration};

use russh::{
    client,
    keys::{agent::client::AgentClient, Algorithm, HashAlg, PublicKey, PublicKeyOrCertificate},
    AgentAuthError, Signer,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::watch,
};

use crate::{AgentSource, DeviceKey, NegotiatedSshAlgorithms, SetupProbeFailure};

pub(crate) struct PinnedHost {
    fingerprint: Option<String>,
    rejected: Arc<OnceLock<PublicKey>>,
    exited: watch::Sender<bool>,
    negotiated_algorithms: watch::Sender<NegotiatedSshAlgorithms>,
}

impl Drop for PinnedHost {
    fn drop(&mut self) {
        self.exited.send_replace(true);
    }
}

impl client::Handler for PinnedHost {
    type Error = russh::Error;

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.negotiated_algorithms.send_replace(NegotiatedSshAlgorithms {
            key_exchange: Some(names.kex.as_ref().to_owned()),
            client_to_server_cipher: Some(names.client_cipher.as_ref().to_owned()),
            server_to_client_cipher: Some(names.server_cipher.as_ref().to_owned()),
        });
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = presented else {
            return Ok(false);
        };
        let presented = key.fingerprint(HashAlg::Sha256).to_string();
        if self.fingerprint.as_ref() == Some(&presented) {
            return Ok(true);
        }
        let _ = self.rejected.set(key.clone());
        Ok(false)
    }
}

pub(crate) type HandshakeResult = Result<PinnedHandshake, (SetupProbeFailure, Option<Box<PublicKey>>)>;

pub(crate) struct PinnedHandshake {
    handle: client::Handle<PinnedHost>,
    exited: watch::Receiver<bool>,
    negotiated_algorithms: watch::Receiver<NegotiatedSshAlgorithms>,
}

impl PinnedHandshake {
    pub(crate) async fn connect(
        address: SocketAddr,
        host_fingerprint: Option<&str>,
    ) -> HandshakeResult {
        let stream = TcpStream::connect(address).await.map_err(|error| (
            if error.kind() == io::ErrorKind::TimedOut {
                SetupProbeFailure::Timeout
            } else {
                SetupProbeFailure::Unreachable
            }, None
        ))?;
        Self::connect_over(stream, host_fingerprint).await
    }

    pub(crate) async fn connect_over(
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        host_fingerprint: Option<&str>,
    ) -> HandshakeResult {
        let config = client::Config {
            keepalive_interval: Some(Duration::from_secs(5)),
            keepalive_max: 2,
            ..client::Config::default()
        };
        let (exit, exited) = watch::channel(false);
        let (algorithms, negotiated_algorithms) = watch::channel(NegotiatedSshAlgorithms::default());
        let rejected = Arc::new(OnceLock::new());
        client::connect_stream(
            Arc::new(config),
            stream,
            PinnedHost {
                fingerprint: host_fingerprint.map(str::to_owned),
                rejected: rejected.clone(),
                exited: exit,
                negotiated_algorithms: algorithms,
            },
        )
        .await
        .map(|handle| Self { handle, exited, negotiated_algorithms })
        .map_err(|error| (match error {
            russh::Error::UnknownKey => SetupProbeFailure::ChangedHostKey,
            russh::Error::IO(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                SetupProbeFailure::Timeout
            }
            russh::Error::IO(_) => SetupProbeFailure::Unreachable,
            _ => SetupProbeFailure::Unclassified,
        }, rejected.get().cloned().map(Box::new)))
    }

    pub(crate) async fn authenticate(
        self,
        user: &str,
        identity: &DeviceKey,
        #[cfg(target_os = "linux")] target_id: Option<&str>,
    ) -> Result<ManagedSshConnection, SetupProbeFailure> {
        match identity.source {
            #[cfg(target_os = "linux")]
            AgentSource::StationPrivate => {
                let exchange = self.handle.agent_session_binding()
                    .ok_or(SetupProbeFailure::Unclassified)?;
                let (key, signer) = crate::private_tpm::signer(identity, user, target_id, exchange)
                    .await.map_err(|_| SetupProbeFailure::AgentUnavailable)?;
                self.authenticate_signer(user, key, signer).await
            }
            #[cfg(target_os = "macos")]
            AgentSource::StationPrivate => {
                if let Some(fido) = crate::hardware_key::macos_private::fido::lookup(identity)
                    .await.map_err(|_| SetupProbeFailure::AgentUnavailable)? {
                    return self.authenticate_fido(user, fido).await;
                }
                let (key, signer) = crate::hardware_key::macos_private::signer(identity)
                    .await
                    .map_err(|_| SetupProbeFailure::AgentUnavailable)?;
                self.authenticate_signer(user, key, signer).await
            }
            #[cfg(target_os = "macos")]
            AgentSource::SecureEnclave => {
                let (key, signer) = crate::hardware_key::macos::managed_signer(identity)
                    .await
                    .map_err(|_| SetupProbeFailure::AgentUnavailable)?;
                self.authenticate_signer(user, key, signer).await
            }
            AgentSource::DefaultAgent | AgentSource::Tpm | AgentSource::Secretive => {
                self.authenticate_agent(user, identity).await
            }
            _ => Err(SetupProbeFailure::AgentUnavailable),
        }
    }

    async fn authenticate_agent(
        self,
        user: &str,
        identity: &DeviceKey,
    ) -> Result<ManagedSshConnection, SetupProbeFailure> {
        let socket = crate::identity::agent::socket(identity.source, "")
            .await
            .map_err(|_| SetupProbeFailure::AgentUnavailable)?;
        let mut agent = AgentClient::connect_uds(socket)
            .await
            .map_err(|_| SetupProbeFailure::AgentUnavailable)?;
        let binding = self
            .handle
            .agent_session_binding()
            .ok_or(SetupProbeFailure::Unclassified)?;
        // Older agents that do not implement the extension still enforce their own policy.
        match agent.bind_session(binding, false).await {
            Ok(()) | Err(russh::keys::Error::AgentFailure) => {}
            Err(_) => return Err(SetupProbeFailure::AgentUnavailable),
        }
        let key = agent
            .request_identities()
            .await
            .map_err(|_| SetupProbeFailure::AgentUnavailable)?
            .into_iter()
            .find_map(|entry| match entry {
                russh::keys::agent::AgentIdentity::PublicKey { key, .. }
                    if key.fingerprint(HashAlg::Sha256).to_string() == identity.fingerprint =>
                {
                    Some(key)
                }
                _ => None,
            })
            .ok_or(SetupProbeFailure::AgentUnavailable)?;
        self.authenticate_signer(user, key, agent).await
    }

    pub(crate) async fn authenticate_signer(
        mut self,
        user: &str,
        key: PublicKey,
        signer: impl Signer<Error = AgentAuthError> + Send,
    ) -> Result<ManagedSshConnection, SetupProbeFailure> {
        let hash = match key.algorithm() {
            Algorithm::Rsa { .. } => Some(
                self.handle
                    .best_supported_rsa_hash()
                    .await
                    .map_err(|_| SetupProbeFailure::Unclassified)?
                    .flatten()
                    .ok_or(SetupProbeFailure::SelectedKeyRejected)?,
            ),
            _ => None,
        };
        let binding = self
            .handle
            .agent_session_binding()
            .ok_or(SetupProbeFailure::Unclassified)?;
        let mut signer = auth::UserAuthSigner::new(binding.session_id(), user, &key, hash, signer)
            .map_err(|_| SetupProbeFailure::SigningFailed)?;
        let result = self
            .handle
            .authenticate_publickey_with(user, key.clone(), hash, &mut signer)
            .await
            .map_err(|_| SetupProbeFailure::SigningFailed)?;
        if !result.success() {
            return Err(SetupProbeFailure::SelectedKeyRejected);
        }
        Ok(ManagedSshConnection {
            handle: Arc::new(self.handle),
            exited: self.exited,
            negotiated_algorithms: self.negotiated_algorithms,
            forwards: crate::forward::ManagedForwards::default(),
            sftp_bridge: tokio::sync::Mutex::new(None),
        })
    }
}

/// An authenticated transport. Its handle stays inside polar-ssh.
pub(crate) struct ManagedSshConnection {
    handle: Arc<client::Handle<PinnedHost>>,
    exited: watch::Receiver<bool>,
    pub(crate) negotiated_algorithms: watch::Receiver<NegotiatedSshAlgorithms>,
    forwards: crate::forward::ManagedForwards,
    sftp_bridge: tokio::sync::Mutex<Option<crate::sftp_bridge::SftpBridge>>,
}

impl ManagedSshConnection {
    pub(crate) async fn prepare_sftp_bridge(
        &self,
        directory: &std::path::Path,
        generation: u64,
    ) -> io::Result<String> {
        let mut bridge = self.sftp_bridge.lock().await;
        if bridge.is_none() {
            *bridge = Some(crate::sftp_bridge::SftpBridge::start(
                directory, generation, self.handle.clone(), self.exited.clone(),
            )?);
        }
        Ok(bridge.as_ref().expect("SFTP bridge prepared").token().to_owned())
    }
    pub(crate) async fn open_terminal(
        &self,
        command: &str,
        term: &str,
        size: crate::SshTerminalSize,
    ) -> io::Result<crate::SshTerminal> {
        crate::pty::open(&self.handle, command, term, size).await
    }
    pub(crate) async fn change_local_forward(
        &self,
        cancel: bool,
        rule: &crate::SshLocalForward,
    ) -> io::Result<()> {
        self.forwards
            .change(self.handle.clone(), self.exited.clone(), cancel, rule)
            .await
    }

    pub(crate) async fn exec(
        &self,
        command: &str,
        limit: usize,
        input: &[u8],
    ) -> io::Result<crate::SshCommandOutput> {
        crate::exec::on_connection(&self.handle, command, limit, input).await
    }

    pub(crate) async fn open_tcp(
        &self,
        host: &str,
        port: u16,
    ) -> io::Result<russh::ChannelStream<client::Msg>> {
        let handle = self.handle.clone();
        let host = host.to_owned();
        crate::sftp::OpeningChannel::open(async move {
            handle
                .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
                .await
        })
        .await
        .map(crate::sftp::OpeningChannel::into_stream)
    }

    pub async fn open_sftp(&self) -> std::io::Result<crate::sftp::SftpFiles> {
        crate::sftp::open_on_connection(&self.handle).await
    }

    pub async fn open_directory(
        &self,
        path: &str,
    ) -> std::io::Result<crate::sftp::RemoteDirectory> {
        crate::sftp::open_directory_on_connection(&self.handle, path).await
    }

    pub async fn execution_identity(
        &self,
    ) -> io::Result<crate::execution_identity::ExecutionIdentity> {
        use crate::execution_identity::{parse, MAX_RESPONSE_BYTES, SCRIPT};
        let output = tokio::time::timeout(
            Duration::from_secs(3),
            self.exec(SCRIPT, MAX_RESPONSE_BYTES, &[]),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH identity query timed out"))??;
        if output.exit != crate::SshCommandExit::Code(0) {
            return Err(io::Error::other("SSH identity query failed"));
        }
        parse(&output.stdout)
    }

    pub(crate) async fn ping(&self) -> bool {
        self.handle.send_ping().await.is_ok()
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub(crate) fn exit_notification(&self) -> watch::Receiver<bool> {
        self.exited.clone()
    }

    pub async fn disconnect(&self) -> std::io::Result<()> {
        self.handle
            .disconnect(russh::Disconnect::ByApplication, "Disconnect", "")
            .await
            .map_err(std::io::Error::other)
    }
}
