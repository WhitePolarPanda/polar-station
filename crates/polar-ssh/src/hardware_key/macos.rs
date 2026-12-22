//! Local CryptoTokenKit identities. System sc_auth owns key creation and access policy.
use super::{HardwareKeyRequest, HardwareKeySource, HardwareKeyType};
use crate::{AgentKey, AgentSource, DeviceKey};
use security_framework::{
    identity::SecIdentity,
    item::{ItemClass, ItemSearchOptions, Limit, Reference, SearchResult},
    key::Algorithm,
};
use sha2::{Digest, Sha256};
use ssh_agent_lib::{
    agent::Session,
    error::AgentError,
    proto::{Identity, SignRequest},
};
use ssh_key::{
    public::{EcdsaPublicKey, KeyData},
    HashAlg, PublicKey, Signature,
};
use std::{ffi::OsString, io, path::PathBuf, process::Stdio, time::Duration};
use tokio::{process::Command, task::JoinHandle, time::timeout};

const SC_AUTH: &str = "/usr/sbin/sc_auth";
const PREFIX: &str = "PS-SSH-";

fn label(request: &HardwareKeyRequest) -> io::Result<String> {
    if !request.valid_name() || request.kind != HardwareKeyType::SecureEnclaveP384 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Secure Enclave key request",
        ));
    }
    Ok(format!(
        "{PREFIX}{:.24}",
        format!("{:x}", Sha256::digest(request.name.trim().as_bytes()))
    ))
}

async fn inventory() -> io::Result<String> {
    let output = timeout(
        Duration::from_secs(5),
        Command::new(SC_AUTH)
            .args(["list-ctk-identities", "-t", "sha256", "-e", "hex"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    if !output.status.success() {
        return Err(io::Error::other(
            "macOS could not list CryptoTokenKit identities.",
        ));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

pub async fn supported_hardware_key_types(
    source: HardwareKeySource,
) -> io::Result<Vec<HardwareKeyType>> {
    if source != HardwareKeySource::SecureEnclave {
        return Err(io::Error::other("Choose Secure Enclave on this Mac."));
    }
    inventory().await?;
    Ok(vec![HardwareKeyType::SecureEnclaveP384])
}

pub async fn prepare_hardware_key(request: Option<&HardwareKeyRequest>) -> io::Result<String> {
    let request =
        request.ok_or_else(|| io::Error::other("Choose a name for the Secure Enclave key."))?;
    let tag = label(request)?;
    supported_hardware_key_types(request.kind.source()).await?;
    Ok(format!(
        r#"set -eu
umask 077
mkdir -p "$HOME/.ssh"
lock="$HOME/.ssh/.polar-station-ctk.lock"
/usr/bin/shlock -p "$$" -f "$lock" || {{ echo 'Another device key is being created.' >&2; exit 1; }}
trap '/bin/rm -f "$lock"' EXIT
keys=$(/usr/sbin/sc_auth list-ctk-identities -t sha256 -e hex)
if printf '%s\n' "$keys" | /usr/bin/awk -v tag={tag} '$4 == tag {{ found=1 }} END {{exit !found}}'; then
    echo 'A device key with this name already exists. Choose it in the SSH editor.' >&2
    exit 1
fi
/usr/sbin/sc_auth create-ctk-identity -l {tag} -N {name} -k p-384-ne -t {policy}"#,
        name = crate::quote_posix(request.name.trim()),
        policy = if request.require_biometry {
            "bio"
        } else {
            "none"
        }
    ))
}

struct LocalKey {
    identity: SecIdentity,
    public: PublicKey,
    entry: AgentKey,
    label: String,
    biometric: bool,
}

async fn keys() -> io::Result<Vec<LocalKey>> {
    let table = inventory().await?;
    tokio::task::spawn_blocking(move || {
        let mut allowed = std::collections::HashMap::new();
        for line in table.lines() {
            let mut fields = line.split_whitespace();
            if let (Some("p-384-ne"), Some(hash), Some(policy @ ("none" | "bio")), Some(tag)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            {
                if tag.starts_with(PREFIX) {
                    allowed.insert(hash.to_ascii_lowercase(), (tag, policy));
                }
            }
        }
        if allowed.is_empty() {
            return Ok(Vec::new());
        }
        let items = ItemSearchOptions::new()
            .class(ItemClass::identity())
            .load_refs(true)
            .limit(Limit::All)
            .search()
            .map_err(io::Error::other)?;
        let mut keys = Vec::new();
        for item in items {
            let SearchResult::Ref(Reference::Identity(identity)) = item else {
                continue;
            };
            let Ok(cert) = identity.certificate() else {
                continue;
            };
            let Some(raw) = cert
                .public_key()
                .ok()
                .and_then(|k| k.external_representation())
            else {
                continue;
            };
            let hash = format!("{:x}", Sha256::digest(raw.bytes()));
            let Some(&(tag, policy)) = allowed.get(&hash) else {
                continue;
            };
            let point = p384::ecdsa::VerifyingKey::from_sec1_bytes(raw.bytes())
                .map_err(io::Error::other)?;
            let public = PublicKey::new(KeyData::Ecdsa(EcdsaPublicKey::from(point)), "");
            let entry = AgentKey {
                identity: DeviceKey {
                    source: AgentSource::SecureEnclave,
                    fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
                    wait_for_unlock: false,
                },
                comment: cert.subject_summary(),
                public_key: public.to_openssh().map_err(io::Error::other)?,
            };
            keys.push(LocalKey {
                identity,
                public,
                entry,
                label: tag.to_owned(),
                biometric: policy == "bio",
            });
        }
        Ok(keys)
    })
    .await
    .map_err(io::Error::other)?
}

pub async fn list() -> io::Result<Vec<AgentKey>> {
    Ok(keys().await?.into_iter().map(|key| key.entry).collect())
}

async fn selected_key(identity: &DeviceKey) -> io::Result<LocalKey> {
    keys()
        .await?
        .into_iter()
        .find(|key| key.entry.identity.same_key(identity))
        .ok_or_else(|| io::Error::other("Secure Enclave key unavailable"))
}

pub async fn created_hardware_key(request: &HardwareKeyRequest) -> io::Result<AgentKey> {
    let label = label(request)?;
    let mut matches = keys()
        .await?
        .into_iter()
        .filter(|key| key.label == label && key.biometric == request.require_biometry);
    let key = matches
        .next()
        .ok_or_else(|| io::Error::other("macOS did not return the created identity."))?;
    if matches.next().is_some() {
        return Err(io::Error::other(
            "Multiple device identities match this name.",
        ));
    }
    Ok(key.entry)
}

async fn sign_with_identity(
    identity: SecIdentity,
    data: Vec<u8>,
) -> io::Result<(Vec<u8>, Signature)> {
    tokio::task::spawn_blocking(move || {
        let key = identity.private_key().map_err(io::Error::other)?;
        let der = key
            .create_signature(Algorithm::ECDSASignatureMessageX962SHA384, &data)
            .map_err(|_| io::Error::other("Secure Enclave could not sign the SSH request"))?;
        let signature = p384::ecdsa::Signature::from_der(&der).map_err(io::Error::other)?;
        Ok((
            data,
            Signature::try_from(signature).map_err(io::Error::other)?,
        ))
    })
    .await
    .map_err(io::Error::other)?
}

struct ManagedSigner(SecIdentity);

pub(crate) async fn managed_signer(
    identity: &DeviceKey,
) -> io::Result<(
    russh::keys::PublicKey,
    impl russh::Signer<Error = russh::AgentAuthError> + Send,
)> {
    let local = selected_key(identity).await?;
    let key =
        russh::keys::PublicKey::from_openssh(&local.entry.public_key).map_err(io::Error::other)?;
    Ok((key, ManagedSigner(local.identity)))
}

impl russh::Signer for ManagedSigner {
    type Error = russh::AgentAuthError;

    async fn auth_sign(
        &mut self,
        _key: &russh::keys::agent::AgentIdentity,
        _hash: Option<russh::keys::HashAlg>,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        use russh::keys::ssh_encoding::Encode;

        let (mut data, signature) = sign_with_identity(self.0.clone(), data)
            .await
            .map_err(russh::keys::Error::from)?;
        let signature = Vec::<u8>::try_from(signature)
            .map_err(io::Error::other)
            .map_err(russh::keys::Error::from)?;
        signature
            .encode(&mut data)
            .map_err(russh::keys::Error::from)?;
        Ok(data)
    }
}

#[derive(Clone)]
struct Signer {
    identity: SecIdentity,
    public: PublicKey,
    user: String,
}
fn field<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = u32::from_be_bytes(input.get(..4)?.try_into().ok()?) as usize;
    let (field, rest) = input[4..].split_at_checked(n)?;
    *input = rest;
    Some(field)
}
fn is_auth(mut bytes: &[u8], user: &str, key: &[u8]) -> bool {
    if !field(&mut bytes).is_some_and(|id| matches!(id.len(), 32 | 48 | 64)) {
        return false;
    }
    let Some(mut data) = bytes.strip_prefix(&[50]) else {
        return false;
    };
    if field(&mut data) != Some(user.as_bytes()) || field(&mut data) != Some(b"ssh-connection") {
        return false;
    }
    let method = field(&mut data);
    let Some(mut data) = data.strip_prefix(&[1]) else {
        return false;
    };
    if field(&mut data) != Some(b"ecdsa-sha2-nistp384") || field(&mut data) != Some(key) {
        return false;
    }
    match method {
        Some(b"publickey") => data.is_empty(),
        Some(b"publickey-hostbound-v00@openssh.com") => {
            field(&mut data).is_some_and(|s| !s.is_empty()) && data.is_empty()
        }
        _ => false,
    }
}
#[ssh_agent_lib::async_trait]
impl Session for Signer {
    async fn request_identities(&mut self) -> Result<Vec<Identity>, AgentError> {
        Ok(vec![Identity {
            credential: self.public.key_data().clone().into(),
            comment: self.public.comment().into(),
        }])
    }
    async fn sign(&mut self, req: SignRequest) -> Result<Signature, AgentError> {
        if req.flags != 0
            || req.credential != self.public.key_data().clone().into()
            || !is_auth(
                &req.data,
                &self.user,
                &self.public.to_bytes().map_err(AgentError::other)?,
            )
        {
            return Err(AgentError::Failure);
        }
        let (_, signature) = sign_with_identity(self.identity.clone(), req.data)
            .await
            .map_err(|_| AgentError::Failure)?;
        Ok(signature)
    }
}

pub(crate) struct DeviceAgent {
    dir: tempfile::TempDir,
    task: JoinHandle<io::Result<()>>,
    pub key: AgentKey,
}
impl DeviceAgent {
    pub fn path(&self) -> PathBuf {
        self.dir.path().join("agent")
    }
    pub async fn open(
        destination: &str,
        route: &[OsString],
        identity: &DeviceKey,
    ) -> io::Result<Self> {
        let local = selected_key(identity).await?;
        let config = crate::identity::agent::effective(destination, route).await?;
        let user = config
            .lines()
            .find_map(|l| l.strip_prefix("user "))
            .ok_or_else(|| io::Error::other("SSH user unavailable"))?
            .to_owned();
        use std::os::unix::fs::PermissionsExt;
        // Darwin Unix sockets have a short path limit. TempDir creates mode 0700.
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .prefix("ps-ssh-")
            .tempdir_in("/tmp")?;
        let listener = polar_ssh_agent_wire::bind_private(&dir.path().join("agent"))
            .map_err(io::Error::other)?;
        let signer = Signer {
            identity: local.identity,
            public: local.public,
            user,
        };
        let task = tokio::spawn(async move {
            polar_ssh_agent_wire::serve_until(listener, signer, std::future::pending())
                .await
                .map_err(io::Error::other)
        });
        Ok(Self {
            dir,
            task,
            key: local.entry,
        })
    }
}
impl Drop for DeviceAgent {
    fn drop(&mut self) {
        self.task.abort();
    }
}


