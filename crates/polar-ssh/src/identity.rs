//! A portable public key reference plus a device-local agent selector.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    OpenSsh,
    DefaultAgent,
    Secretive,
    SecureEnclave,
    StationPrivate,
    PasswordFido2,
    Piv,
    Fido2,
    Tpm,
}

impl AgentSource {
    /// Includes device choice, PIN, hardware response and local IPC.
    pub const PRIVATE_SIGN_SECS: u64 = 95;
    pub const HANDSHAKE_SECS: u64 = 35;

    pub fn signing_allowance(self) -> std::time::Duration {
        std::time::Duration::from_secs(if self.requires_station_ssh() { Self::PRIVATE_SIGN_SECS } else { 0 })
    }

    pub fn requires_station_ssh(self) -> bool {
        matches!(self, Self::StationPrivate | Self::PasswordFido2 | Self::Piv)
    }

    pub fn supports_station_ssh(self) -> bool {
        match self {
            Self::DefaultAgent | Self::Tpm | Self::Secretive => true,
            Self::SecureEnclave => cfg!(target_os = "macos"),
            Self::StationPrivate | Self::PasswordFido2 | Self::Piv => cfg!(any(target_os = "linux", target_os = "macos")),
            Self::OpenSsh | Self::Fido2 => false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceKey {
    pub source: AgentSource,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait_for_unlock: bool,
}

/// An in-process authorization scope. Connection scheduling is not key identity.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct DeviceKeyId(AgentSource, String);

impl DeviceKey {
    pub fn key_id(&self) -> DeviceKeyId {
        DeviceKeyId(self.source, self.fingerprint.clone())
    }

    /// Automatic prompts are opt-in on the key. An agent's legacy startup
    /// flag controls connection scheduling, never permission to show a PIN UI.
    pub fn prompts_at_startup(&self) -> bool {
        matches!(self.source, AgentSource::StationPrivate | AgentSource::Piv) && self.wait_for_unlock
    }

    pub fn same_key(&self, other: &Self) -> bool {
        self.source == other.source && self.fingerprint == other.fingerprint
    }

    pub fn validate(&self) -> bool {
        Self::valid_fingerprint(&self.fingerprint) && (self.source != AgentSource::Piv || self.wait_for_unlock)
    }

    pub fn valid_fingerprint(fingerprint: &str) -> bool {
        fingerprint
            .strip_prefix("SHA256:")
            .is_some_and(|hash| {
                hash.len() == 43
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
            })
    }
}

/// The verified account and server a private device key is permitted to authenticate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateKeyBinding {
    pub user: String,
    pub server_fingerprint: String,
    pub identity: DeviceKey,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentKey {
    pub identity: DeviceKey,
    pub public_key: String,
    pub comment: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SshPublicKey {
    pub name: String,
    pub algorithm: String,
    pub fingerprint: String,
}

impl SshPublicKey {
    pub fn from_agent(key: &AgentKey) -> Self {
        Self::new(
            &key.comment,
            key.public_key.split_ascii_whitespace().next().unwrap_or_default(),
            key.identity.fingerprint.clone(),
        )
    }

    fn new(name: &str, algorithm: &str, fingerprint: String) -> Self {
        let name = name.trim();
        let name = if name.starts_with('/') || name.starts_with("~/") {
            name.rsplit('/').next().unwrap_or_default()
        } else {
            name
        };
        let algorithm = match algorithm {
            "ssh-ed25519" => "Ed25519",
            "ssh-rsa" => "RSA",
            "ecdsa-sha2-nistp256" => "ECDSA P-256",
            "ecdsa-sha2-nistp384" => "ECDSA P-384",
            "ecdsa-sha2-nistp521" => "ECDSA P-521",
            "sk-ssh-ed25519@openssh.com" => "Ed25519 · FIDO2",
            "sk-ecdsa-sha2-nistp384@openssh.com" => "ECDSA P-384 · FIDO2",
            "sk-ecdsa-sha2-nistp256@openssh.com" => "ECDSA P-256 · FIDO2",
            "" => "SSH public key",
            other => other,
        };
        Self {
            name: name.chars().filter(|ch| !ch.is_control()).take(320).collect(),
            algorithm: algorithm.chars().filter(|ch| !ch.is_control()).take(80).collect(),
            fingerprint,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SshConfigurationSummary {
    #[serde(default)]
    pub keys: Vec<SshPublicKey>,
}

#[cfg(feature = "runtime")]
pub(crate) mod agent {
    use super::*;
    use ssh_agent_lib::{agent::Session, client::Client, proto::PublicCredential};
    use ssh_key::{Certificate, HashAlg, PublicKey};
    use std::{
        ffi::OsString,
        io::{self, Write},
        path::{Path, PathBuf},
        process::Stdio,
        time::Duration,
    };
    use tokio::{net::UnixStream, process::Command, time::timeout};

    #[derive(Debug)]
    struct SetupReason(&'static str);
    impl std::fmt::Display for SetupReason {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for SetupReason {}
    pub(crate) fn reason(error: &io::Error) -> &'static str {
        error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<SetupReason>())
            .map_or("SSH agent is unavailable on this device.", |reason| {
                reason.0
            })
    }

    fn invalid(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, SetupReason(message))
    }

    pub(crate) async fn effective(destination: &str, options: &[OsString]) -> io::Result<String> {
        if !crate::is_canonical_ssh_destination(destination) {
            return Err(invalid("Invalid SSH destination"));
        }
        let output = timeout(
            Duration::from_secs(4),
            Command::new("ssh")
                .arg("-G")
                .args(options)
                .args(["--", destination])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        if !output.status.success() {
            return Err(invalid("OpenSSH could not resolve this configuration"));
        }
        String::from_utf8(output.stdout).map_err(|_| invalid("Invalid OpenSSH configuration text"))
    }

    /// Report real public keys OpenSSH may use, without exporting its search paths.
    pub async fn configuration_summary(destination: &str) -> io::Result<SshConfigurationSummary> {
        let config = effective(destination, &[]).await?;
        let agent = if values(&config, "identitiesonly").next() == Some("yes") {
            None
        } else {
            configured_agent_socket(&config).ok().flatten()
        };
        let mut keys = tokio::task::spawn_blocking(move || configured_public_keys(&config)).await?;
        if let Some(path) = agent.filter(|path| path.is_absolute()) {
            if let Ok(agent_keys) = read_keys(&path, AgentSource::OpenSsh).await {
                keys.extend(agent_keys.iter().map(SshPublicKey::from_agent));
            }
        }
        let mut seen = std::collections::HashSet::new();
        keys.retain(|key| seen.insert(key.fingerprint.clone()));
        keys.truncate(128);
        Ok(SshConfigurationSummary { keys })
    }

    fn configured_public_keys(config: &str) -> Vec<SshPublicKey> {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;

        let public_file = |value: &str| {
            let value = value.strip_prefix("~/").map_or_else(
                || Some(PathBuf::from(value)),
                |relative| std::env::home_dir().map(|home| home.join(relative)),
            )?;
            if !value.is_absolute() {
                return None;
            }
            let path = if value.extension().is_some_and(|suffix| suffix == "pub") {
                value
            } else {
                let mut path = value.into_os_string();
                path.push(".pub");
                PathBuf::from(path)
            };
            let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
            if !file.metadata().ok()?.is_file() {
                return None;
            }
            let mut text = String::new();
            if file.take(16385).read_to_string(&mut text).ok()? > 16384 {
                return None;
            }
            let text = text.trim();
            if let Ok(key) = PublicKey::from_openssh(text) {
                return Some(SshPublicKey::new(key.comment(), key.algorithm().as_str(),
                    key.fingerprint(HashAlg::Sha256).to_string()));
            }
            let cert = Certificate::from_openssh(text).ok()?;
            Some(SshPublicKey::new(cert.comment(), cert.public_key().algorithm().as_str(),
                cert.public_key().fingerprint(HashAlg::Sha256).to_string()))
        };
        values(config, "identityfile").take(32).chain(values(config, "certificatefile").take(16))
            .filter_map(public_file).collect()
    }

    

    fn values<'a>(config: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
        config.lines().filter_map(move |line| {
            let (key, value) = line.split_once(' ')?;
            (key == name).then_some(value.trim())
        })
    }

    fn configured_agent_socket(config: &str) -> io::Result<Option<PathBuf>> {
        Ok(match values(config, "identityagent").next() {
            Some("none") => None,
            None | Some("SSH_AUTH_SOCK" | "$SSH_AUTH_SOCK" | "${SSH_AUTH_SOCK}") => {
                std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from)
            }
            Some(path) if path.starts_with('$') => {
                let name = path.trim_start_matches('$').trim_start_matches('{').trim_end_matches('}');
                if name.is_empty() || !name.bytes().all(|byte| byte == b'_' || byte.is_ascii_alphanumeric()) {
                    return Err(invalid("Unsupported IdentityAgent variable"));
                }
                std::env::var_os(name).map(PathBuf::from)
            }
            Some(path) if path.starts_with("~/") => std::env::home_dir().map(|home| home.join(&path[2..])),
            Some(path) => Some(PathBuf::from(path)),
        })
    }

    async fn tpm_socket() -> io::Result<Option<PathBuf>> {
        let mut command = Command::new("ssh-tpm-agent");
        command.arg("--print-socket").kill_on_drop(true);
        match timeout(Duration::from_secs(2), command.output()).await {
            Ok(Ok(output)) if output.status.success() => {
                let path = std::str::from_utf8(&output.stdout)
                    .map_err(|_| invalid("Invalid TPM agent socket path"))?;
                Ok(Some(PathBuf::from(path.trim())))
            }
            Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => Ok(std::env::var_os("XDG_RUNTIME_DIR")
                .map(|root| PathBuf::from(root).join("ssh-tpm-agent.sock"))),
            _ => Err(invalid("Could not determine the TPM agent socket")),
        }
    }

    pub(crate) async fn socket(source: AgentSource, destination: &str) -> io::Result<PathBuf> {
        let default = || std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from);
        let home = std::env::home_dir();
        let path = match source {
            AgentSource::OpenSsh => {
                let config = effective(destination, &[]).await?;
                configured_agent_socket(&config)?
            }
            AgentSource::StationPrivate | AgentSource::PasswordFido2 | AgentSource::Piv => return Err(invalid("This key is available only through Polar SSH")),
            AgentSource::Fido2 => return Err(invalid("FIDO2 uses a device-bound OpenSSH key handle")),
            AgentSource::SecureEnclave => return Err(invalid("Secure Enclave uses a connection-specific SSH agent")),
            AgentSource::DefaultAgent => default(),
            AgentSource::Tpm => tpm_socket().await?,
            AgentSource::Secretive => home.map(|p| {
                p.join("Library/Containers/com.maxgoedjen.Secretive.SecretAgent/Data/socket.ssh")
            }),
        };
        path.filter(|p| p.is_absolute())
            .ok_or_else(|| invalid("SSH agent socket is unavailable on this device"))
    }

    pub(crate) async fn read_keys(path: &Path, source: AgentSource) -> io::Result<Vec<AgentKey>> {
        timeout(Duration::from_secs(3), async {
            let mut agent = Client::new(UnixStream::connect(path).await?);
            let keys = agent
                .request_identities()
                .await
                .map_err(|_| invalid("SSH agent could not list public keys"))?;
            keys.into_iter()
                .filter_map(|item| {
                    let PublicCredential::Key(data) = item.credential else {
                        return None;
                    };
                    let key = PublicKey::new(data, "");
                    Some(
                        key.to_openssh()
                            .map(|public_key| AgentKey {
                                identity: DeviceKey {
                                    source,
                                    // Startup admission is a host preference. The agent
                                    // enforces its own signing policy independently.
                                    wait_for_unlock: false,
                                    fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                                },
                                public_key,
                                comment: item
                                    .comment
                                    .chars()
                                    .filter(|c| !c.is_control())
                                    .take(80)
                                    .collect(),
                            })
                            .map_err(|_| invalid("Invalid public key from SSH agent")),
                    )
                })
                .take(128)
                .collect()
        })
        .await?
    }

    pub async fn list_keys(destination: &str, source: AgentSource) -> io::Result<Vec<AgentKey>> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if source == AgentSource::Piv {
            return crate::manager::piv::list_available().await;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if source == AgentSource::PasswordFido2 {
            return tokio::task::spawn_blocking(crate::managed::fido::catalog::list).await?;
        }
        #[cfg(target_os = "linux")]
        if source == AgentSource::StationPrivate {
            return crate::private_tpm::list().await;
        }
        #[cfg(target_os = "macos")]
        if source == AgentSource::StationPrivate {
            return crate::hardware_key::macos_private::list().await;
        }
        #[cfg(target_os = "macos")]
        if source == AgentSource::SecureEnclave {
            return crate::hardware_key::macos::list().await;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if source == AgentSource::Fido2 {
            return Ok(crate::hardware_key::fido::handles().await?.into_iter().map(|(_, key)| key).collect());
        }
        read_keys(&socket(source, destination).await?, source).await
    }

    pub(crate) async fn resolve(
        destination: &str,
        identity: &DeviceKey,
    ) -> io::Result<(PathBuf, AgentKey)> {
        if !identity.validate() {
            return Err(invalid("Invalid SSH public key fingerprint"));
        }
        let path = socket(identity.source, destination).await?;
        let key = read_keys(&path, identity.source)
            .await?
            .into_iter()
            .find(|k| k.identity.same_key(identity))
            .ok_or_else(|| invalid("The selected public key is unavailable on this device"))?;
        Ok((path, key))
    }

    // Keep the public file alive through authentication. No private key or PIN enters Station.
    pub(crate) struct IdentityOptions {
        pub args: Vec<OsString>,
        _public: Option<tempfile::NamedTempFile>,
        #[cfg(target_os = "macos")]
        _device_agent: Option<crate::hardware_key::macos::DeviceAgent>,
    }
    fn path_option(name: &str, path: &Path) -> io::Result<OsString> {
        let value = path
            .to_str()
            .ok_or_else(|| invalid("Unsupported SSH identity path"))?;
        if value
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\' | '%' | '$'))
        {
            return Err(invalid("Unsupported SSH identity path"));
        }
        Ok(format!("{name}=\"{value}\"").into())
    }

    pub(crate) async fn options(
        destination: &str,
        route: &[OsString],
        identity: &DeviceKey,
    ) -> io::Result<IdentityOptions> {
        #[cfg(target_os = "macos")]
        let device_agent = if identity.source == AgentSource::SecureEnclave {
            Some(crate::hardware_key::macos::DeviceAgent::open(destination, route, identity).await?)
        } else { None };
        let mut args: Vec<OsString> = ["-o", "IdentitiesOnly=yes", "-o", "PreferredAuthentications=publickey",
            "-o", "CertificateFile=none"].into_iter().map(Into::into).collect();
        let public;
        let identity_path;
        if identity.source == AgentSource::Fido2 {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                let (handle, _) = crate::hardware_key::fido::handles().await?.into_iter()
                    .find(|(_, key)| key.identity.same_key(identity)).ok_or_else(|| invalid("The selected FIDO2 handle is unavailable."))?;
                args.extend(["-o", "IdentityAgent=none", "-o", "ForwardAgent=no", "-o"].map(OsString::from));
                args.push(path_option("SecurityKeyProvider", Path::new(crate::hardware_key::fido::provider()?))?);
                public = None;
                identity_path = handle;
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            return Err(invalid("FIDO2 is unavailable on this platform."));
        } else {
            #[cfg(target_os = "macos")]
            let (socket, key) = match &device_agent {
                Some(agent) => (agent.path(), agent.key.clone()),
                None => resolve(destination, identity).await?,
            };
            #[cfg(not(target_os = "macos"))]
            let (socket, key) = resolve(destination, identity).await?;
            let mut file = tempfile::Builder::new().suffix(".pub").tempfile()?;
            writeln!(file, "{}", key.public_key)?;
            if identity.source == AgentSource::SecureEnclave { args.extend(["-o", "ForwardAgent=no"].map(OsString::from)); }
            args.push("-o".into());
            args.push(path_option("IdentityAgent", &socket)?);
            identity_path = file.path().to_owned();
            public = Some(file);
        }
        args.push("-o".into());
        args.push(path_option("IdentityFile", &identity_path)?);
        let mut effective_args = args.clone();
        effective_args.extend_from_slice(route);
        let config = effective(destination, &effective_args).await?;
        let path = identity_path
            .to_str()
            .ok_or_else(|| invalid("Unsupported SSH identity path"))?;
        if !values(&config, "identityfile").eq([path])
            || values(&config, "certificatefile").any(|v| v != "none")
        {
            return Err(invalid("This SSH alias adds another IdentityFile or certificate. Choose an alias dedicated to this key."));
        }
        Ok(IdentityOptions {
            args,
            _public: public,
            #[cfg(target_os = "macos")]
            _device_agent: device_agent,
        })
    }
}




