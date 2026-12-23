//! Use the existing address policy for independently verified russh candidates.

use std::net::{IpAddr, SocketAddr};

use super::*;
use russh::keys::HashAlg;
use crate::{managed::PinnedHandshake, DeviceKey, ManagedSshConnection, SetupProbeFailure};

/// A registered Station host that can provide a single-hop route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedJumpHost {
    pub id: String,
    pub destination: String,
    pub identity: DeviceKey,
    pub host_fingerprint: String,
    pub routes: SshRouteProfile,
}

impl SshConnectionManager {
    pub fn with_jump_hosts(
        &self,
        hosts: impl IntoIterator<Item = ManagedJumpHost>,
    ) -> Result<Self, SshConnectionError> {
        let mut jump_hosts = HashMap::new();
        for host in hosts {
            validate_target(&host.id, &host.destination)?;
            if host.routes.uses_jump_hosts()
                || !host.routes.validate()
                || !host.identity.validate()
                || !DeviceKey::valid_fingerprint(&host.host_fingerprint)
                || host.routes.managed_host_key().is_some_and(|pin| pin != host.host_fingerprint)
                || !host
                    .destination
                    .split_once('@')
                    .is_some_and(|(user, _)| Self::valid_managed_user(user))
                || jump_hosts.insert(host.id.clone(), host).is_some()
            {
                return Err(Self::invalid_managed_host());
            }
        }
        Ok(Self {
            jump_hosts: Arc::new(jump_hosts),
            ..self.clone()
        })
    }

    pub(super) fn jump_budget(&self, id: &str) -> Duration {
        self.jump_hosts.get(id).map(|host| STARTUP_TIMEOUT + host.identity.source.signing_allowance()).unwrap_or_default()
    }

    fn handshake_budget(&self, route: &SshRoute) -> Duration {
        match route {
            SshRoute::Jump { jump_host_id, .. } => STARTUP_TIMEOUT + self.jump_budget(jump_host_id),
            _ => STARTUP_TIMEOUT,
        }
    }

    async fn jump_connection(
        &self,
        id: &str,
    ) -> Result<Arc<ManagedSshConnection>, SshConnectionError> {
        let host = self.jump_hosts.get(id).ok_or_else(|| {
            path_failure("The jump host has no registered Station direct connection.")
        })?;
        let manager = self
            .with_identity(Some(&host.identity))
            .with_verified_host_key(&host.host_fingerprint)?;
        // Only direct candidates are registered here. Resolving a hop uses the
        // same supervisor as normal consumers of the jump Host.
        let lease = manager
            .acquire_routed(id, &host.destination, &host.routes)
            .await?;
        match manager.verified_transport(&lease).await? {
            VerifiedTransport::Managed(connection) => Ok(connection),
            VerifiedTransport::OpenSsh(_) => Err(Self::invalid_managed_host()),
        }
    }

    /// One setup probe requested by the signed desktop can verify an unbound key.
    /// The manager returned by this method must never be used for a supervisor.
    pub fn for_private_key_probe(&self) -> Self {
        #[cfg(any(target_os = "macos",target_os = "linux"))]
        return Self { private_key_probe: true, ..self.clone() };
        #[cfg(not(any(target_os = "macos",target_os = "linux")))]
        self.clone()
    }

    /// Scope an unsaved FIDO credential to an explicit setup probe only.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn for_fido_probe(&self, key: crate::FidoIdentity) -> Self {
        let mut probe = self.with_identity(Some(&key.identity())).for_private_key_probe();
        probe.fido_probe = Some(key);
        probe
    }

    /// Select the native backend for an already trusted host. The profile and
    /// explicit account are checked before adding demand to the shared supervisor.
    pub fn with_verified_host_key(&self, fingerprint: &str) -> Result<Self, SshConnectionError> {
        if !crate::DeviceKey::valid_fingerprint(fingerprint) {
            return Err(Self::invalid_managed_host());
        }
        Ok(Self {
            pinned_host_key: Some(Arc::from(fingerprint)),
            ..self.clone()
        })
    }

    pub(super) fn invalid_managed_host() -> SshConnectionError {
        SshConnectionError::new(
            SshConnectionErrorCode::InvalidTarget,
            "A valid SSH account, address list and verified server key are required.",
        )
    }

    pub(super) fn valid_managed_user(user: &str) -> bool {
        crate::profile::valid_managed_user(user)
    }

    

    

    pub(super) async fn connect_verified(
        &self, user: &str, profile: &SshRouteProfile, host_fingerprint: &str, target_id: Option<&str>,
    ) -> Result<(SshRoute, ManagedSshConnection), SshConnectionError> {
        if !profile.validate()
            || !crate::DeviceKey::valid_fingerprint(host_fingerprint)
            || !Self::valid_managed_user(user)
        {
            return Err(Self::invalid_managed_host());
        }
        self.require_key_release()?;
        let selected = &self.for_route_race();
        let (_, connected) = first_ready(&mut self.route_race(
            Some(profile),
            true,
            usize::MAX,
            |route| async move {
                let connection = selected.connect_pinned_route(user, host_fingerprint, route.clone(), target_id).await?;
                Ok((route, connection))
            },
        ))
        .await?;
        Ok(connected)
    }

    /// Discovery deliberately rejects the presented key in check_server_key.
    /// A discovery race can never yield an authenticated or reusable transport.
    pub async fn discover_server_key(
        &self, destination: &str, profile: &SshRouteProfile,
    ) -> Result<crate::SshServerKeyObservation, SshConnectionError> {
        if profile.discovery_problem(destination).is_some() {
            return Err(Self::invalid_managed_host());
        }
        let (_, observed) = first_ready(&mut self.route_race(
            Some(profile), true, usize::MAX, |route| async move {
                let (address, key) = self.read_server_key(route).await?;
                Ok(crate::SshServerKeyObservation {
                    address, algorithm: key.algorithm().to_string(),
                    fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                })
            },
        )).await?;
        Ok(observed)
    }

    pub(super) async fn read_server_key(
        &self, route: SshRoute,
    ) -> Result<(String, russh::keys::PublicKey), SshConnectionError> {
        let (address, result) = tokio::time::timeout(
            self.handshake_budget(&route), self.handshake_route(route, None),
        ).await.map_err(|_| SshConnectionError::setup_error(SetupProbeFailure::Timeout))??;
        match result {
            Err((SetupProbeFailure::ChangedHostKey, Some(key))) => Ok((address, *key)),
            Err((failure, _)) => Err(SshConnectionError::setup_error(failure)),
            Ok(_) => Err(Self::invalid_managed_host()),
        }
    }

    async fn handshake_route(
        &self, route: SshRoute, host_fingerprint: Option<&str>,
    ) -> Result<(String, crate::managed::HandshakeResult), SshConnectionError> {
        let address = match &route {
            SshRoute::Jump { host, port, jump_host_id } => format!("{host}:{port} via {jump_host_id}"),
            route => route.proxy_endpoint().map(|(ip, port)| format!("{ip}:{port}")).unwrap_or_default(),
        };
        let result = match route {
            SshRoute::Lan { address, port, .. } | SshRoute::Wan { address, port, .. } => {
                PinnedHandshake::connect(
                    SocketAddr::new(IpAddr::V4(address), port),
                    host_fingerprint,
                )
                .await
            }
            SshRoute::Jump {
                host,
                port,
                jump_host_id,
            } => {
                let jump = self.jump_connection(&jump_host_id).await.map_err(|error| {
                    if error.code()==SshConnectionErrorCode::AccessUnavailable {return error;}
                    let mut failure = path_failure("The jump host could not connect.");
                    failure.path_errors.push(format!(
                        "Jump host {jump_host_id}: {}",
                        error.sanitized_message(),
                    ));
                    failure
                })?;
                let stream = jump.open_tcp(&host, port).await.map_err(|_| {
                    path_failure("The jump host could not open a channel to the target.")
                })?;
                PinnedHandshake::connect_over(stream, host_fingerprint).await
            }
            SshRoute::Opaque => return Err(Self::invalid_managed_host()),
        };
        Ok((address, result))
    }

    pub(super) async fn connect_pinned_route(
        &self,
        user: &str,
        host_fingerprint: &str,
        route: SshRoute,
        target_id: Option<&str>,
    ) -> Result<ManagedSshConnection, SshConnectionError> {
        let identity = self
            .identity
            .as_ref()
            .filter(|identity| identity.validate() && identity.source.supports_station_ssh())
            .ok_or_else(|| SshConnectionError::setup_error(SetupProbeFailure::AgentUnavailable))?;
        self.require_key_release()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let password_grant = if self.fido_probe.is_some() {
            None
        } else {
            self.inner.password_keys.authorize(identity, target_id, user, host_fingerprint)?
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let password_grant = None::<()>;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let card = self.piv_grant(identity, target_id, user, host_fingerprint)?;
        if identity.source.requires_station_ssh() && password_grant.is_none() && identity.source != crate::AgentSource::Piv {
            #[cfg(target_os = "macos")]
            {
                let authorized = if let Some(target) = target_id {
                    use crate::hardware_key::macos_private;
                    let target = target.to_owned();
                    let binding = crate::PrivateKeyBinding {
                        user: user.to_owned(), server_fingerprint: host_fingerprint.to_owned(),
                        identity: identity.clone(),
                    };
                    let check=tokio::task::spawn_blocking(move || macos_private::approved(&target, &binding))
                        .await.map_err(|_|master_unavailable())?;
                    match check {
                        Ok(approved)=>approved,
                        Err(error) if macos_private::access_unavailable(&error)=>{
                            return Err(SshConnectionError::new(SshConnectionErrorCode::AccessUnavailable,
                                "Unlock this Mac to resume the SSH connection."));
                        }
                        Err(_)=>return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                            "Cannot read this host’s protected SSH authorization. Check Keychain access.")),
                    }
                } else {
                    self.private_key_probe
                };
                if !authorized {
                    return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                        "Confirm this SSH account and server key in the Polar SSH editor."));
                }
            }
            #[cfg(target_os = "linux")]
            if target_id.is_none() && !self.private_key_probe {
                return Err(Self::invalid_managed_host());
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                let _ = target_id;
                return Err(SshConnectionError::setup_error(SetupProbeFailure::AgentUnavailable));
            }
        }
        let deadline = Instant::now() + self.handshake_budget(&route);
        let (address, result) = tokio::time::timeout_at(deadline, self.handshake_route(route, Some(host_fingerprint)))
            .await.map_err(|_| SshConnectionError::setup_error(SetupProbeFailure::Timeout))??;
        // Reserve the interactive allowance only after a verified handshake.
        let result = tokio::time::timeout_at(deadline + identity.source.signing_allowance(), async {
            let handshake = result.map_err(|(reason, presented)| {
                let mut error = SshConnectionError::setup_error(reason);
                if reason == SetupProbeFailure::ChangedHostKey {
                    error.server_key_change = presented.map(|key| Box::new(crate::SshServerKeyChange {
                        address, expected: host_fingerprint.to_owned(), presented: key.fingerprint(HashAlg::Sha256).to_string(),
                    }));
                }
                error
            })?;
            self.claim_signature()?;
            let _signing = if identity.wait_for_unlock || identity.source.requires_station_ssh() {
                let guard = self.lock_signer(identity).await;
                self.require_key_release().map_err(|_| {
                    SshConnectionError::setup_error(SetupProbeFailure::SigningFailed)
                })?;
                Some(guard)
            } else {
                None
            };
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(grant) = card {
                return piv::authenticate(handshake, user, grant).await.map_err(SshConnectionError::setup_error);
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(grant) = password_grant {
                return handshake.authenticate_scoped_fido(user, move || {
                    password_fido::Grant::for_signature(&grant)
                }).await
                    .map_err(SshConnectionError::setup_error);
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(key) = &self.fido_probe {
                if !self.private_key_probe || target_id.is_some() || identity != &key.identity() {
                    return Err(Self::invalid_managed_host());
                }
                return handshake.authenticate_fido(user, key.clone()).await
                    .map_err(SshConnectionError::setup_error);
            }
            let result = handshake.authenticate(
                user, identity,
                #[cfg(target_os = "linux")]
                target_id,
            ).await;
            if result
                .as_ref()
                .is_err_and(|failure| *failure == SetupProbeFailure::SigningFailed)
            {
                self.inner
                    .released_keys
                    .lock()
                    .expect("SSH key admission")
                    .remove(identity);
            }
            result.map_err(SshConnectionError::setup_error)
        })
        .await
        .unwrap_or_else(|_| Err(SshConnectionError::setup_error(SetupProbeFailure::Timeout)));
        result.map_err(|mut err| {
            if identity.source.requires_station_ssh() && err.setup_failure() == Some(SetupProbeFailure::SigningFailed) {
                err.code = SshConnectionErrorCode::InvalidTarget;
            }
            err
        })
    }
}


