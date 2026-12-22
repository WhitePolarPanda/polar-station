use super::{HardwareKeyRequest, HardwareKeySource, HardwareKeyType};
use crate::{identity::agent, quote_posix};
use std::{
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

mod tpm;

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "This provider requires the local TPM.",
    )
}

struct ReadyTpm {
    agent: PathBuf,
    types: Vec<HardwareKeyType>,
}

fn key_stem(request: &HardwareKeyRequest) -> io::Result<String> {
    if !request.valid_name() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            HardwareKeyRequest::NAME_GUIDANCE,
        ));
    }
    if request.kind.source() != HardwareKeySource::Tpm {
        return Err(unsupported());
    }
    Ok(format!("polar-station-device-{}", request.name.trim()))
}

pub async fn created_hardware_key(request: &HardwareKeyRequest) -> io::Result<crate::AgentKey> {
    let stem = key_stem(request)?;
    let home = std::env::home_dir()
        .ok_or_else(|| io::Error::other("Cannot locate the local home folder."))?;
    let public =
        ssh_key::PublicKey::read_openssh_file(&home.join(".ssh").join(format!("{stem}.pub")))
            .map_err(|_| io::Error::other("Cannot read the newly created public key."))?;
    let fingerprint = public.fingerprint(ssh_key::HashAlg::Sha256).to_string();
    agent::list_keys("localhost", request.kind.source().agent_source())
        .await?
        .into_iter()
        .find(|entry| entry.identity.fingerprint == fingerprint)
        .ok_or_else(|| {
            io::Error::other("The created key is saved but is unavailable in its SSH agent.")
        })
}

pub async fn supported_hardware_key_types(
    source: HardwareKeySource,
) -> io::Result<Vec<HardwareKeyType>> {
    if source != HardwareKeySource::Tpm {
        return Err(unsupported());
    }
    Ok(inspect().await?.types)
}

/// Recheck after the user makes a selection and hand interaction to the existing PTY.
pub async fn prepare_hardware_key(request: Option<&HardwareKeyRequest>) -> io::Result<String> {
    let (kind, comment, stem, reuse) =
        match request {
            Some(request) => {
                let kind = request.kind;
                let comment = request.name.trim();
                let stem = key_stem(request)?;
                let home = std::env::home_dir()
                    .ok_or_else(|| io::Error::other("Cannot locate the local home folder."))?;
                let ssh = home.join(".ssh");
                let handle = format!("{stem}.tpm");
                for file in [handle, format!("{stem}.pub")] {
                    match ssh.join(file).symlink_metadata() {
                        Ok(_) => return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "A hardware key with this name already exists. Choose another name.",
                        )),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
                (kind, comment, stem, "no")
            }
            None => (
                HardwareKeyType::EcdsaP384,
                "Polar Station",
                "polar-station-device".into(),
                "yes",
            ),
        };
    let ready = inspect().await?;
    // The legacy request has no algorithm selector. Prefer P-384 for a
    // new key, while the reuse path in the shell preserves existing files.
    let kind = if request.is_none() && !ready.types.contains(&kind) {
        *ready
            .types
            .first()
            .ok_or_else(|| io::Error::other("No supported TPM key type."))?
    } else {
        kind
    };
    if !ready.types.contains(&kind) {
        return Err(io::Error::other(
            "That key type is no longer available. Recheck the TPM.",
        ));
    }
    let (algorithm, bits) = tpm::keygen_args(kind);
    let socket = ready
        .agent
        .to_str()
        .ok_or_else(|| io::Error::other("The SSH agent socket path is not valid UTF-8."))?;
    let args = [algorithm, bits, comment, &stem, socket, reuse]
        .map(quote_posix)
        .join(" ");
    Ok(format!(
        "set -- {args}\n{}",
        include_str!("../setup/create-hardware-key.sh")
    ))
}

async fn inspect() -> io::Result<ReadyTpm> {
    require_tools(&["ssh-tpm-keygen", "ssh-tpm-add", "ssh-tpm-agent", "flock"])?;
    let device = blocking(tpm::supported_types).await?;
    let helper = command_output("ssh-tpm-keygen", &["--supported"]).await?;
    let types: Vec<_> = tpm::provider_types(&helper)
        .into_iter()
        .filter(|kind| device.contains(kind))
        .collect();
    if types.is_empty() {
        return Err(io::Error::other(
            "The TPM and SSH generator have no compatible key types in common.",
        ));
    }
    let agent_source = HardwareKeySource::Tpm.agent_source();
    let problem =
        "The TPM SSH agent is unavailable. Start the ssh-tpm-agent user socket and recheck.";
    let socket = agent::socket(agent_source, "localhost")
        .await
        .map_err(|_| io::Error::other(problem))?;
    agent::read_keys(&socket, agent_source)
        .await
        .map_err(|_| io::Error::other(problem))?;
    Ok(ReadyTpm {
        agent: socket,
        types,
    })
}

fn require_tools(tools: &[&str]) -> io::Result<()> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for &tool in tools {
        if !std::env::split_paths(&path).any(|dir| executable(&dir.join(tool))) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Required local command is missing: {tool}."),
            ));
        }
    }
    Ok(())
}

fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

async fn command_output(tool: &str, args: &[&str]) -> io::Result<String> {
    let output = timeout(
        Duration::from_secs(4),
        Command::new(tool)
            .args(args)
            .env("LC_ALL", "C")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{tool} did not respond while checking key types."),
        )
    })??;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{tool} could not read supported key types."
        )));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

async fn blocking<T: Send + 'static>(
    probe: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    timeout(Duration::from_secs(4), tokio::task::spawn_blocking(probe))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "The hardware did not respond while checking key types.",
            )
        })?
        .map_err(io::Error::other)?
}
