//! Non-resident SSH identity. Keep the handle inside the credential owner.
use super::{ManagedSshConnection, PinnedHandshake};
use crate::{AgentSource, DeviceKey, SetupProbeFailure};
use polar_fido_client::{Algorithm as Cose, Assertion, Device};
use russh::{
    keys::{
        agent::AgentIdentity, signature::Verifier, ssh_encoding::Encode, ssh_key::Signature,
        Algorithm, Error, HashAlg, PublicKey,
    },
    AgentAuthError, Signer,
};
use sha2::{Digest, Sha256};
use std::{io, sync::Arc};

pub(crate) mod catalog;
mod password;
pub(crate) mod pin;
pub(crate) mod record;
pub(crate) mod selection;
pub use password::FidoPassword;
const APPLICATION: &std::ffi::CStr = c"ssh:polar";

#[derive(Clone)]
pub struct FidoIdentity(Arc<Enrolled>, AgentSource);
struct Enrolled {
    device: Option<Device>,
    handle: zeroize::Zeroizing<Vec<u8>>,
    public: PublicKey,
    verify: bool,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid FIDO2 SSH key or signature",
    )
}

fn public_key(alg: Cose, bytes: &[u8]) -> io::Result<PublicKey> {
    let mut blob = Vec::new();
    match alg {
        Cose::Es256 | Cose::Es384 => {
            let point = [&[4][..], bytes].concat();
            let (algorithm, curve) = match alg {
                Cose::Es256 if bytes.len() == 64 => {
                    p256::PublicKey::from_sec1_bytes(&point).map_err(|_| invalid())?;
                    (Algorithm::SkEcdsaSha2NistP256, "nistp256")
                }
                Cose::Es384 if bytes.len() == 96 => {
                    p384_sk::PublicKey::from_sec1_bytes(&point).map_err(|_| invalid())?;
                    (Algorithm::SkEcdsaSha2NistP384, "nistp384")
                }
                _ => return Err(invalid()),
            };
            algorithm.encode(&mut blob).map_err(|_| invalid())?;
            curve.encode(&mut blob).map_err(|_| invalid())?;
            point.encode(&mut blob).map_err(|_| invalid())?;
        }
        Cose::Ed25519 if bytes.len() == 32 => {
            Algorithm::SkEd25519
                .encode(&mut blob)
                .map_err(|_| invalid())?;
            bytes.encode(&mut blob).map_err(|_| invalid())?;
        }
        _ => return Err(invalid()),
    }
    APPLICATION
        .to_bytes()
        .encode(&mut blob)
        .map_err(|_| invalid())?;
    PublicKey::from_bytes(&blob).map_err(|_| invalid())
}

fn verified_signature(key: &PublicKey, request: &[u8], response: Assertion) -> io::Result<Vec<u8>> {
    let mut data = match key.algorithm() {
        Algorithm::SkEcdsaSha2NistP256 => {
            let sig =
                p256::ecdsa::Signature::from_der(&response.signature).map_err(|_| invalid())?;
            Signature::try_from(sig)
                .map_err(|_| invalid())?
                .as_bytes()
                .to_vec()
        }
        Algorithm::SkEcdsaSha2NistP384 => {
            let sig =
                p384_sk::ecdsa::Signature::from_der(&response.signature).map_err(|_| invalid())?;
            Signature::try_from(sig)
                .map_err(|_| invalid())?
                .as_bytes()
                .to_vec()
        }
        Algorithm::SkEd25519 => response.signature,
        _ => return Err(invalid()),
    };
    data.push(response.flags);
    data.extend(response.counter.to_be_bytes());
    let sig = Signature::new(key.algorithm(), data).map_err(|_| invalid())?;
    Verifier::verify(key, request, &sig).map_err(|_| invalid())?;
    Vec::try_from(sig).map_err(|_| invalid())
}

impl FidoIdentity {
    /// Explicitly select one algorithm. Never fall back to a weaker one.
    pub async fn enroll(device: Device, algorithm: Cose, verify: bool) -> io::Result<Self> {
        Self::enroll_with_input(device, algorithm, verify, None).await
    }
    async fn enroll_with_input(
        device: Device,
        algorithm: Cose,
        verify: bool,
        channel: Option<&mut tokio::net::UnixStream>,
    ) -> io::Result<Self> {
        if !device.supports(algorithm) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let verify = verify || device.uv_configured || device.pin_configured;
        let pin = pin::obtain(&device, verify, channel).await?;
        tokio::task::spawn_blocking(move || {
            let credential = polar_fido_client::enroll(
                &device,
                APPLICATION,
                algorithm,
                verify,
                pin.as_ref().map(pin::Pin::value),
            )?;
            let public = public_key(algorithm, &credential.public_key)?;
            Ok(Self(
                Arc::new(Enrolled {
                    device: Some(device),
                    handle: credential.handle,
                    public,
                    verify,
                }),
                AgentSource::StationPrivate,
            ))
        })
        .await
        .map_err(io::Error::other)?
    }
    pub fn identity(&self) -> DeviceKey {
        DeviceKey {
            source: self.1,
            fingerprint: self.0.public.fingerprint(HashAlg::Sha256).to_string(),
            wait_for_unlock: false,
        }
    }
    pub fn public_key(&self) -> io::Result<String> {
        self.0.public.to_openssh().map_err(|_| invalid())
    }
}

// Enumeration and enrollment must agree on the COSE algorithm for each source.
fn private_algorithms(password: bool) -> [(crate::HardwareKeyType, Cose); 3] {
    use crate::HardwareKeyType as Kind;
    if password {
        [
            (Kind::PasswordFidoP384, Cose::Es384),
            (Kind::PasswordFidoP256, Cose::Es256),
            (Kind::PasswordFidoEd25519, Cose::Ed25519),
        ]
    } else {
        [
            (Kind::PrivateFidoP384, Cose::Es384),
            (Kind::PrivateFidoP256, Cose::Es256),
            (Kind::PrivateFidoEd25519, Cose::Ed25519),
        ]
    }
}

fn enrollment_algorithm(kind: crate::HardwareKeyType, password: bool) -> Option<Cose> {
    private_algorithms(password)
        .into_iter()
        .find_map(|(candidate, alg)| (kind == candidate).then_some(alg))
}

pub(crate) async fn supported_private_types(
    password: bool,
) -> io::Result<Vec<crate::HardwareKeyType>> {
    let devices = selection::devices().await?;
    Ok(private_algorithms(password)
        .into_iter()
        .filter_map(|(kind, alg)| {
            devices
                .iter()
                .any(|device| device.supports(alg))
                .then_some(kind)
        })
        .collect())
}

impl Enrolled {
    async fn authorize(
        &self,
        mut channel: Option<&mut tokio::net::UnixStream>,
    ) -> io::Result<(Device, Option<pin::Pin>)> {
        let device = match &self.device {
            Some(device) => device.clone(),
            None => {
                let alg = match self.public.algorithm() {
                    Algorithm::SkEcdsaSha2NistP384 => Cose::Es384,
                    Algorithm::SkEcdsaSha2NistP256 => Cose::Es256,
                    Algorithm::SkEd25519 => Cose::Ed25519,
                    _ => return Err(invalid()),
                };
                selection::choose(alg, self.verify, channel.as_deref_mut()).await?
            }
        };
        let pin = pin::obtain(&device, self.verify, channel).await?;
        Ok((device, pin))
    }
    fn sign(
        &self,
        request: &[u8],
        (device, pin): (Device, Option<pin::Pin>),
    ) -> io::Result<Vec<u8>> {
        let response = polar_fido_client::assertion(
            &device,
            APPLICATION,
            &self.handle,
            &Sha256::digest(request).into(),
            self.verify,
            pin.as_ref().map(pin::Pin::value),
        )?;
        verified_signature(&self.public, request, response)
    }
}

// The signer cannot escape the pinned handshake or be used as a public signing API.
struct BoundSigner(Arc<dyn Fn() -> Option<FidoIdentity> + Send + Sync>);
impl Signer for BoundSigner {
    type Error = AgentAuthError;
    async fn auth_sign(
        &mut self,
        _: &AgentIdentity,
        _: Option<HashAlg>,
        mut request: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        let resolve = self.0.clone();
        let auth = resolve()
            .ok_or(Error::AgentFailure)?
            .0
            .authorize(None)
            .await
            .map_err(Error::from)?;
        tokio::task::spawn_blocking(move || {
            let key = resolve().ok_or(io::ErrorKind::PermissionDenied)?;
            key.0
                .sign(&request, auth)?
                .encode(&mut request)
                .map_err(|_| invalid())?;
            Ok::<_, io::Error>(request)
        })
        .await
        .map_err(io::Error::other)
        .and_then(|r| r)
        .map_err(|e| Error::from(e).into())
    }
}
impl PinnedHandshake {
    pub(crate) async fn authenticate_fido(
        self,
        user: &str,
        key: FidoIdentity,
    ) -> Result<ManagedSshConnection, SetupProbeFailure> {
        self.authenticate_scoped_fido(user, move || Some(key.clone()))
            .await
    }

    pub(crate) async fn authenticate_scoped_fido(
        self,
        user: &str,
        resolve: impl Fn() -> Option<FidoIdentity> + Send + Sync + 'static,
    ) -> Result<ManagedSshConnection, SetupProbeFailure> {
        let public = resolve()
            .ok_or(SetupProbeFailure::SigningFailed)?
            .0
            .public
            .clone();
        self.authenticate_signer(user, public, BoundSigner(Arc::new(resolve)))
            .await
    }
}


