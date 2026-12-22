//! Discover literal labels for the picker. OpenSSH itself resolves and verifies the route.
use std::{collections::BTreeSet, path::Path, process::Stdio, time::Duration};

pub async fn configured_aliases() -> Vec<String> {
    tokio::task::spawn_blocking(|| {
        let mut aliases = BTreeSet::new();
        let mut seen = BTreeSet::new();
        if let Some(home) = std::env::home_dir() {
            let root = home.join(".ssh");
            read_labels(&root, &root.join("config"), &mut seen, &mut aliases);
        }
        let root = Path::new("/etc/ssh");
        read_labels(root, &root.join("ssh_config"), &mut seen, &mut aliases);
        aliases.into_iter().take(128).collect()
    })
    .await
    .unwrap_or_default()
}

fn read_labels(
    root: &Path,
    path: &Path,
    seen: &mut BTreeSet<std::path::PathBuf>,
    aliases: &mut BTreeSet<String>,
) {
    if seen.len() >= 64 {
        return;
    }
    let Ok(path) = path.canonicalize() else { return };
    if !seen.insert(path.clone()) {
        return;
    }
    let Ok(metadata) = path.metadata() else { return };
    if !metadata.is_file() || metadata.len() > 256 * 1024 {
        return;
    }
    let Ok(contents) = std::fs::read_to_string(path) else { return };
    for line in contents.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let Some(split) = line.find(|ch: char| ch.is_ascii_whitespace() || ch == '=') else {
            continue;
        };
        let key = &line[..split];
        let args = line[split..].trim_start_matches(|ch: char| ch.is_ascii_whitespace() || ch == '=');
        if key.eq_ignore_ascii_case("host") {
            for label in args.split_ascii_whitespace().map(|word| word.trim_matches('"')) {
                if !label.contains('@') && crate::is_canonical_ssh_destination(label) {
                    aliases.insert(label.to_ascii_lowercase());
                }
            }
        } else if key.eq_ignore_ascii_case("include") {
            for pattern in args.split_ascii_whitespace().map(|word| word.trim_matches('"')) {
                let path = if let Some(relative) = pattern.strip_prefix("~/") {
                    let Some(home) = std::env::home_dir() else { continue };
                    home.join(relative)
                } else {
                    root.join(pattern)
                };
                if let Some(paths) = path.to_str().and_then(|pattern| glob::glob(pattern).ok()) {
                    for path in paths.take(64).flatten() {
                        read_labels(root, &path, seen, aliases);
                    }
                }
            }
        }
    }
}

/// Verify SSH independently of any software installed on the target.
pub async fn check_setup_destination(destination: &str) -> std::io::Result<bool> {
    probe(destination, Vec::new(), None, Duration::from_secs(10)).await.map(|outcome| outcome.is_ok())
}

pub(crate) async fn probe(
    destination: &str,
    options: Vec<std::ffi::OsString>,
    selected_fingerprint: Option<&str>,
    deadline: Duration,
) -> std::io::Result<Result<(Option<String>, crate::SshHostIdentity), crate::SetupProbeFailure>> {
    use tokio::io::AsyncReadExt;
    let spec = crate::direct_command(destination, crate::execution_identity::SCRIPT.into(), crate::RemotePty::None)?;
    let mut ssh = tokio::process::Command::new(spec.program);
    ssh.args(options);
    // The parent client's log is separate from remote banners and proxy stderr.
    let key_log = tempfile::NamedTempFile::new()?;
    ssh.arg("-E").arg(key_log.path()).arg("-v");
    ssh.args(["-S", "none", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
        "-o", "UpdateHostKeys=no", "-o", "CheckHostIP=no", "-o", "ClearAllForwardings=yes",
        "-o", "PermitLocalCommand=no", "-o", "RemoteCommand=none", "--"])
        .args(spec.args).env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped())
        .stderr(Stdio::null()).kill_on_drop(true);
    let mut child = ssh.spawn()?;
    let mut stdout = child.stdout.take().expect("piped SSH identity");
    tokio::time::timeout(deadline, async {
        let mut account = Vec::new();
        let limit = crate::execution_identity::MAX_RESPONSE_BYTES as u64 + 1;
        (&mut stdout).take(limit).read_to_end(&mut account).await?;
        if account.len() as u64 == limit {
            return Ok(Err(SetupProbeFailure::Unclassified));
        }
        let status = child.wait().await?;
        let mut log = Vec::new();
        let file = tokio::fs::File::open(key_log.path()).await?;
        file.take(65537).read_to_end(&mut log).await?;
        if log.len() > 65536 {
            return Ok(Err(SetupProbeFailure::Unclassified));
        }
        let mut transcript = ProbeTranscript::default();
        for line in String::from_utf8_lossy(&log).lines() {
            transcript.observe(line, selected_fingerprint);
            transcript.evidence.observe(line);
        }
        if !status.success() && !transcript.authenticated {
            return Ok(Err(transcript.failure(selected_fingerprint.is_some())));
        }
        if selected_fingerprint.is_some() && !(transcript.authenticated && transcript.accepted) {
            return Ok(Err(SetupProbeFailure::Unclassified));
        }
        let identity = crate::SshHostIdentity {
            address: transcript.address,
            server_fingerprint: transcript.server_fingerprint,
            server_algorithm: transcript.server_algorithm,
            account: status.success().then(|| crate::execution_identity::parse(&account).ok()).flatten(),
        };
        Ok(Ok((transcript.evidence.verified(), identity)))
    }).await?
}

use crate::SetupProbeFailure;

#[derive(Default)]
struct ProbeTranscript {
    authenticated: bool,
    offered: bool,
    accepted: bool,
    rejected: bool,
    password_login: bool,
    permission_denied: bool,
    problem: Option<SetupProbeFailure>,
    evidence: KeyEvidence,
    address: Option<String>,
    server_fingerprint: Option<String>,
    server_algorithm: Option<String>,
}

#[derive(Default)]
struct KeyEvidence {
    accepted: Option<String>,
    ambiguous: bool,
    completed: bool,
}

impl KeyEvidence {
    fn observe(&mut self, line: &str) {
        if let Some(fields) = line.strip_prefix("debug1: Server accepts key: ") {
            let mut fingerprints = fields.split_ascii_whitespace().filter(|fp| crate::DeviceKey::valid_fingerprint(fp));
            let fingerprint = fingerprints.next().filter(|_| fingerprints.next().is_none());
            match fingerprint {
                Some(fingerprint) if self.accepted.as_deref().is_none_or(|prior| prior == fingerprint) => {
                    self.accepted = Some(fingerprint.to_owned());
                }
                _ => self.ambiguous = true,
            }
        } else if (line.starts_with("debug1: Offering public key: ") && self.accepted.is_some())
            || line.contains("sign_and_send_pubkey: signing failed")
        {
            self.ambiguous = true;
        } else if line.starts_with("Authenticated to ") {
            self.ambiguous |= self.completed || !line.trim_end().ends_with("using \"publickey\".");
            self.completed = true;
        }
    }

    fn verified(self) -> Option<String> {
        self.accepted.filter(|_| self.completed && !self.ambiguous)
    }
}



impl ProbeTranscript {
    fn observe(&mut self, line: &str, fingerprint: Option<&str>) {
        if let Some(fields) = line.strip_prefix("debug1: Server host key: ")
            .or_else(|| line.strip_prefix("debug1: Server host certificate: "))
        {
            let mut fields = fields.split_ascii_whitespace();
            let algorithm = fields.next();
            let key = fields.next().filter(|key| crate::DeviceKey::valid_fingerprint(key));
            if let Some((algorithm, key)) = algorithm.zip(key) {
                self.server_algorithm = Some(algorithm.into());
                self.server_fingerprint = Some(key.into());
            }
        }
        if let Some(address) = line.strip_prefix("debug1: Authenticating to ")
            .and_then(|rest| rest.split_once(" as '"))
            .map(|(address, _)| address)
            .filter(|address| address.len() <= 512 && !address.chars().any(char::is_control))
        {
            self.address = Some(address.into());
        }
        let named_key = fingerprint.is_some_and(|key| line.split_ascii_whitespace().any(|word| word == key));
        if line.starts_with("debug1: Offering public key: ") && named_key {
            self.offered = true;
        } else if line.starts_with("debug1: Server accepts key: ") && named_key {
            self.accepted = true;
        } else if let Some(methods) = line
            .strip_prefix("debug1: Authentications that can continue: ")
            .filter(|_| self.offered && !self.accepted)
        {
            self.rejected = true;
            self.password_login = methods.split(',').any(|method| matches!(method.trim(), "password" | "keyboard-interactive"));
        }
        self.authenticated |= line.starts_with("Authenticated to ") && line.trim_end().ends_with("using \"publickey\".");
        self.permission_denied |= line.contains(": Permission denied (");
        let problem = if line.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") || line.contains("host key for") && line.contains("has changed") {
            Some(SetupProbeFailure::ChangedHostKey)
        } else if line.contains("No ") && line.contains("host key is known for") {
            Some(SetupProbeFailure::UnknownHostKey)
        } else if line.contains("sign_and_send_pubkey:") && (line.contains("signing failed") || line.contains("agent refused operation")) {
            Some(SetupProbeFailure::SigningFailed)
        } else if line.contains("Connection refused") || line.contains("No route to host") || line.contains("Could not resolve hostname") {
            Some(SetupProbeFailure::Unreachable)
        } else if line.contains("Connection timed out") {
            Some(SetupProbeFailure::Timeout)
        } else {
            None
        };
        if self.problem.is_none() { self.problem = problem; }
    }

    fn failure(&self, selected: bool) -> SetupProbeFailure {
        self.problem.unwrap_or({
            if self.permission_denied && selected && self.rejected && !self.accepted && !self.authenticated {
                if self.password_login { SetupProbeFailure::SelectedKeyRejected }
                else { SetupProbeFailure::PasswordEnrollmentUnavailable }
            } else if self.permission_denied && !selected {
                SetupProbeFailure::AuthenticationRejected
            } else {
                SetupProbeFailure::Unclassified
            }
        })
    }
}



/// OpenSSH handles normal interactive host-key and authentication prompts.
pub fn setup_login_command(destination: &str) -> std::io::Result<String> {
    login_command(destination, Vec::new())
}

pub(crate) fn login_command(destination: &str, options: Vec<std::ffi::OsString>) -> std::io::Result<String> {
    interactive_command(destination, options, "true".into())
}

pub(crate) fn trust_command(destination: &str, mut options: Vec<std::ffi::OsString>) -> std::io::Result<String> {
    options.extend(["-o", "StrictHostKeyChecking=ask", "-o", "BatchMode=no", "-o", "ForwardAgent=no", "-o", "NumberOfPasswordPrompts=0",
        "-o", "PubkeyAuthentication=no", "-o", "PreferredAuthentications=none"].into_iter().map(Into::into));
    interactive_command(destination, options, "true".into())
}

#[cfg(unix)]
pub(crate) fn pinned_enrollment_options(
    key: &russh::keys::PublicKey, pin: &str,
) -> Option<Vec<std::ffi::OsString>> {
    if key.fingerprint(russh::keys::HashAlg::Sha256).to_string() != pin { return None; }
    // No config alias, user trust file, key comment, or remote text in the command.
    let public = key.to_openssh().ok()?;
    let mut fields = public.split_ascii_whitespace();
    let (algorithm, encoded) = (fields.next()?, fields.next()?);
    if !algorithm.bytes().all(|b| b.is_ascii_alphanumeric() || b"-@._".contains(&b))
        || !encoded.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) { return None; }
    Some(["-F", "none", "-o", "HostKeyAlias=station-enrollment",
        "-o", "UserKnownHostsFile=none", "-o", "GlobalKnownHostsFile=none",
        "-o", "StrictHostKeyChecking=yes", "-o", "UpdateHostKeys=no",
        "-o", &format!("KnownHostsCommand=/bin/echo station-enrollment {algorithm} {encoded}")]
        .into_iter().map(Into::into).collect())
}

pub(crate) fn enrollment_command(destination: &str, mut options: Vec<std::ffi::OsString>, key:&crate::AgentKey) -> std::io::Result<String> {
    options.extend(["-o", "BatchMode=no", "-o", "ForwardAgent=no", "-o", "PubkeyAuthentication=no", "-o", "PreferredAuthentications=keyboard-interactive,password", "-o","StrictHostKeyChecking=yes"].into_iter().map(Into::into));
    interactive_command(destination, options, install_public_key_command(key))
}

pub(crate) fn install_public_key_command(key: &crate::AgentKey) -> String {
    format!("sh -c {} sh {} {}", crate::quote_posix(include_str!("setup/authorize-key.sh")),
        crate::quote_posix(&key.public_key), crate::quote_posix(&key.identity.fingerprint))
}

pub(crate) fn remove_public_key_command(old: &crate::DeviceKey, new: &crate::DeviceKey) -> String {
    format!("sh -c {} sh {} {}", crate::quote_posix(include_str!("setup/revoke-key.sh")),
        crate::quote_posix(&old.fingerprint), crate::quote_posix(&new.fingerprint))
}

pub(crate) async fn change_authorization(
    destination: &str,
    options: Vec<std::ffi::OsString>,
    command: String,
) -> std::io::Result<bool> {
    use tokio::io::AsyncReadExt;
    let command = authorization_receipt_command(&command);
    let spec = crate::direct_command(destination, command, crate::RemotePty::None)?;
    let mut child = tokio::process::Command::new(spec.program)
        .args(options)
        .args(["-S", "none", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
            "-o", "ClearAllForwardings=yes", "-o", "ForwardAgent=no", "-o", "PermitLocalCommand=no",
            "-o", "RemoteCommand=none", "--"])
        .args(spec.args).stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped())
        .kill_on_drop(true).spawn()?;
    let mut stdout = child.stdout.take().expect("piped acknowledgment").take(128);
    tokio::time::timeout(Duration::from_secs(40), async {
        let mut reply = Vec::new();
        stdout.read_to_end(&mut reply).await?;
        drop(stdout);
        Ok(child.wait().await?.success() && reply == AUTHORIZATION_RECEIPT)
    }).await?
}

pub(crate) const AUTHORIZATION_RECEIPT: &[u8] = b"station-ssh-authorization-updated\n";
pub(crate) fn authorization_receipt_command(command: &str) -> String {
    format!("{{ {command}; }} >&2 && printf '%s\\n' 'station-ssh-authorization-updated'")
}

fn interactive_command(destination:&str, options:Vec<std::ffi::OsString>, remote:String) -> std::io::Result<String> {
    let spec = crate::direct_command(destination, remote, crate::RemotePty::Required)?;
    let command = std::iter::once(spec.program)
        .chain(options.into_iter().map(|option| option.to_string_lossy().into_owned()))
        .chain(["-S".into(), "none".into(), "-o".into(), "ClearAllForwardings=yes".into(), "-o".into(),
                "PermitLocalCommand=no".into(), "-o".into(), "RemoteCommand=none".into()])
        .chain(spec.args)
        .map(|value| crate::quote_posix(&value))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(format!("exec {command}"))
}


