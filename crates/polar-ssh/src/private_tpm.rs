//! Private Linux signing service. Only the pinned russh handshake supplies an exchange.
//! No request accepts caller-provided plaintext or a digest to sign.
use crate::{AgentKey, DeviceKey, HardwareKeyRequest, PrivateKeyBinding};
use polar_local_access_runtime::codec::{read_json_frame, write_json_frame};
use russh::keys::{
    agent::{AgentIdentity, AgentSessionBinding},
    signature::Verifier,
    ssh_encoding::Encode,
    ssh_key::Signature,
    HashAlg, PublicKey,
};
use serde::{Deserialize, Serialize};
use std::{io, time::Duration};
use tokio::{net::UnixStream, time::timeout};

pub use crate::hardware_key::linux_peer::trusted_private_host;
pub use crate::managed::fido::record::Record as FidoRecord;

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Check,
    FidoTypes,
    List,
    Create {
        key: HardwareKeyRequest,
    },
    CreateFido {
        key: HardwareKeyRequest,
        verify: bool,
    },
    Replace {
        host: String,
        binding: Option<PrivateKeyBinding>,
    },
    Authenticate {
        exchange: Exchange,
    },
}

#[derive(Serialize, Deserialize)]
pub enum Response {
    ChooseDevice(Vec<String>),
    DevicePinRequired,
    Ready,
    FidoTypes(Vec<crate::HardwareKeyType>),
    Keys(Vec<AgentKey>),
    Created(AgentKey),
    Replaced(Option<PrivateKeyBinding>),
    Signature(Vec<u8>),
    Refused,
}

/// None is restricted to the explicitly admitted one-shot editor probe.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    target: Option<String>,
    binding: PrivateKeyBinding,
    host_key: Vec<u8>,
    session: Vec<u8>,
    host_signature: Vec<u8>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Station TPM authorization refused",
    )
}

pub fn valid_binding(binding: &PrivateKeyBinding) -> bool {
    binding.identity.source.requires_station_ssh()
        && binding.identity.validate()
        && !binding.identity.wait_for_unlock
        && crate::profile::valid_managed_user(&binding.user)
        && DeviceKey::valid_fingerprint(&binding.server_fingerprint)
}

impl Exchange {
    pub fn device(&self) -> &DeviceKey {
        &self.binding.identity
    }

    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// Reconstruct the single SSH authentication packet authorized by this exchange.
    pub fn verified_request(
        &self,
        entry: &AgentKey,
        saved: Option<&PrivateKeyBinding>,
    ) -> io::Result<Vec<u8>> {
        if !valid_binding(&self.binding)
            || entry.identity != self.binding.identity
            || (self.target.is_some() && saved != Some(&self.binding))
            || !matches!(self.session.len(), 32 | 48 | 64)
        {
            return Err(invalid());
        }
        let host = PublicKey::from_bytes(&self.host_key).map_err(|_| invalid())?;
        if host.fingerprint(HashAlg::Sha256).to_string() != self.binding.server_fingerprint {
            return Err(invalid());
        }
        let signature =
            Signature::try_from(self.host_signature.as_slice()).map_err(|_| invalid())?;
        Verifier::verify(&host, &self.session, &signature).map_err(|_| invalid())?;
        let key = public_key(entry)?;
        crate::managed::auth::user_auth_request(&self.session, &self.binding.user, &key, None)
            .map_err(io::Error::other)
    }
}

fn public_key(entry: &AgentKey) -> io::Result<PublicKey> {
    let key = PublicKey::from_openssh(&entry.public_key).map_err(io::Error::other)?;
    if key.fingerprint(HashAlg::Sha256).to_string() != entry.identity.fingerprint {
        return Err(invalid());
    }
    Ok(key)
}

async fn call(request: Request) -> io::Result<Response> {
    call_timed(request, 8).await
}

// Selection, PIN challenge and one 30 s device operation. A plain TPM
// signature still uses the existing eight-second deadline.
const FIDO_DEADLINE_SECS: u64 = crate::AgentSource::PRIVATE_SIGN_SECS;

async fn call_timed(request: Request, deadline: u64) -> io::Result<Response> {
    timeout(Duration::from_secs(deadline), async {
        let socket = format!(
            "/run/polar-station-tpm-{}.sock",
            polar_local_access_runtime::effective_uid()
        );
        let mut stream = UnixStream::connect(socket).await.map_err(|_| {
            io::Error::other(
                "The Station private TPM service is unavailable. Check the system installation.",
            )
        })?;
        write_json_frame(&mut stream, &request)
            .await
            .map_err(io::Error::other)?;
        let interactive = deadline == FIDO_DEADLINE_SECS
            && matches!(
                request,
                Request::CreateFido { .. } | Request::Authenticate { .. }
            );
        let mut chosen = false;
        let mut verified = false;
        loop {
            let reply = read_json_frame(&mut stream)
                .await
                .map_err(io::Error::other)?
                .ok_or_else(invalid)?;
            match reply {
                Response::ChooseDevice(labels) if interactive && !chosen && !verified => {
                    use tokio::io::AsyncWriteExt;
                    chosen = true;
                    let row = crate::managed::fido::selection::prompt(&labels).await?;
                    stream.write_u8(row).await?;
                }
                Response::DevicePinRequired if interactive && !verified => {
                    verified = true;
                    crate::managed::fido::pin::Pin::prompt()
                        .await?
                        .send(&mut stream)
                        .await?;
                }
                Response::ChooseDevice(_) | Response::DevicePinRequired => return Err(invalid()),
                response => return Ok(response),
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Station TPM service timed out"))?
}

pub(crate) async fn check() -> io::Result<()> {
    match call(Request::Check).await? {
        Response::Ready => Ok(()),
        _ => Err(invalid()),
    }
}

pub(crate) async fn list() -> io::Result<Vec<AgentKey>> {
    match call(Request::List).await? {
        Response::Keys(keys) => Ok(keys),
        _ => Err(invalid()),
    }
}

pub async fn probe_fido_types() -> io::Result<Vec<crate::HardwareKeyType>> {
    crate::managed::fido::supported_private_types(false).await
}

pub(crate) async fn fido_types() -> io::Result<Vec<crate::HardwareKeyType>> {
    match call(Request::FidoTypes).await? {
        Response::FidoTypes(kinds) => Ok(kinds),
        _ => Err(io::Error::other(
            "Connect one FIDO2 security key and recheck, or select password protection.",
        )),
    }
}

pub async fn create_private_fido_key(
    key: HardwareKeyRequest,
    verify: bool,
) -> io::Result<AgentKey> {
    match call_timed(Request::CreateFido { key, verify }, FIDO_DEADLINE_SECS).await? {
        Response::Created(key) => Ok(key),
        _ => Err(invalid()),
    }
}

pub async fn create_station_private_key(key: HardwareKeyRequest) -> io::Result<AgentKey> {
    match call(Request::Create { key }).await? {
        Response::Created(key) => Ok(key),
        _ => Err(invalid()),
    }
}

/// Runs in the registry's blocking commit section, serialized with other host edits.
pub fn with_private_key_binding<E: From<io::Error> + std::fmt::Display>(
    host_id: &str,
    binding: Option<&PrivateKeyBinding>,
    persist: impl FnOnce() -> Result<(), E>,
) -> Result<(), E> {
    let replace = |binding| {
        let request = Request::Replace {
            host: host_id.to_owned(),
            binding,
        };
        match tokio::runtime::Handle::current().block_on(call(request))? {
            Response::Replaced(previous) => Ok(previous),
            _ => Err(invalid()),
        }
    };
    let prior = replace(binding.cloned())?;
    if let Err(error) = persist() {
        replace(prior).map_err(|_| {
            io::Error::other(format!(
                "{error}. Could not restore the previous SSH approval."
            ))
        })?;
        return Err(error);
    }
    Ok(())
}

pub(crate) struct Signer {
    exchange: Option<Exchange>,
    deadline: u64,
}

pub(crate) async fn signer(
    identity: &DeviceKey,
    user: &str,
    target: Option<&str>,
    proof: &AgentSessionBinding,
) -> io::Result<(PublicKey, Signer)> {
    let entry = list()
        .await?
        .into_iter()
        .find(|entry| &entry.identity == identity)
        .ok_or_else(invalid)?;
    let host = PublicKey::from_bytes(proof.host_key()).map_err(io::Error::other)?;
    let exchange = Exchange {
        binding: PrivateKeyBinding {
            user: user.to_owned(),
            server_fingerprint: host.fingerprint(HashAlg::Sha256).to_string(),
            identity: identity.clone(),
        },
        target: target.map(str::to_owned),
        session: proof.session_id().to_vec(),
        host_key: proof.host_key().to_vec(),
        host_signature: proof.signature().to_vec(),
    };
    let public = public_key(&entry)?;
    let deadline = match public.algorithm() {
        russh::keys::Algorithm::SkEcdsaSha2NistP384 | russh::keys::Algorithm::SkEcdsaSha2NistP256 | russh::keys::Algorithm::SkEd25519 => {
            FIDO_DEADLINE_SECS
        }
        _ => 8,
    };
    Ok((
        public,
        Signer {
            exchange: Some(exchange),
            deadline,
        },
    ))
}

impl russh::Signer for Signer {
    type Error = russh::AgentAuthError;

    async fn auth_sign(
        &mut self,
        _: &AgentIdentity,
        _: Option<HashAlg>,
        mut data: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        let exchange = self
            .exchange
            .take()
            .ok_or(russh::keys::Error::AgentFailure)?;
        let reply = call_timed(Request::Authenticate { exchange }, self.deadline)
            .await
            .map_err(russh::keys::Error::from)?;
        let Response::Signature(signature) = reply else {
            return Err(russh::keys::Error::AgentFailure.into());
        };
        signature
            .encode(&mut data)
            .map_err(russh::keys::Error::from)?;
        Ok(data)
    }
}


