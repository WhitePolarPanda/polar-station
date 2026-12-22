//! Cross-Host admission for a dedicated Agent terminal. No commands, tokens,
//! chat history or local target aliases in a target-side registration.
use super::{ManagedSessionId, ManagedSessionRecord, ProcessRestoreSpec};
use crate::target_registry::recovery_files::{encode, exchange};
use anyhow::{ensure, Context, Result};
use polar_tmux_core::TmuxClient;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[path = "shared_batch.rs"]
mod batch;

const ZERO: &str = "00000000000000000000000000000000";
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Work {
    Codex { socket: String, thread: String },
    Claude { uuid: String },
}

impl Work {
    pub(crate) fn from_process(p: &ProcessRestoreSpec) -> Option<Self> {
        match p {
            ProcessRestoreSpec::Claude { session_id } => Some(Self::Claude {
                uuid: session_id.clone(),
            }),
            ProcessRestoreSpec::CodexAppServer {
                socket_path,
                thread_id,
                ..
            } => Some(Self::Codex {
                socket: socket_path.clone(),
                thread: thread_id.clone(),
            }),
            _ => None,
        }
    }
    fn key(&self) -> Result<String> {
        let parts = match self {
            Self::Codex { socket, thread } => {
                ensure!(
                    !socket.is_empty()
                        && !thread.is_empty()
                        && thread.len() <= 1024
                        && !thread.chars().any(char::is_control)
                        && !std::path::Path::new(socket)
                            .components()
                            .any(|c| matches!(c, std::path::Component::ParentDir)),
                    "Unresolved original Codex endpoint"
                );
                vec!["codex", socket.as_str(), thread.as_str()]
            }
            Self::Claude { uuid } => {
                ensure!(
                    uuid::Uuid::parse_str(uuid)?.to_string() == *uuid,
                    "Invalid original Claude identity"
                );
                vec!["claude", uuid.as_str()]
            }
        };
        let mut hash = Sha256::new();
        for value in std::iter::once("polar-station/work/v1").chain(parts) {
            hash.update((value.len() as u64).to_be_bytes());
            hash.update(value.as_bytes());
        }
        Ok(format!("{:x}", hash.finalize()))
    }
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Registration {
    version: u8,
    pub(crate) work: Work,
    pub(crate) terminal: ManagedSessionId,
    pub(crate) title: String,
    pub(crate) cwd: Option<String>,
    pub(crate) observed_ms: u64,
    pub(crate) generation: Option<String>,
    pub(crate) ended: bool,
}
impl Registration {
    fn encoded(&self) -> Result<String> {
        let data = serde_json::to_vec(self)?;
        ensure!(
            data.len() <= 8192,
            "Recovery record exceeds the target limit"
        );
        Ok(encode(&data))
    }
    fn decode(key: &str, data: &str) -> Result<Self> {
        ensure!(
            data.len() <= 16384 && data.is_ascii() && data.len().is_multiple_of(2),
            "Invalid recovery record"
        );
        let bytes = (0..data.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&data[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?;
        let r: Self = serde_json::from_slice(&bytes)?;
        ensure!(
            r.version == 1
                && r.work.key()? == key
                && r.title.len() <= 768
                && !r.title.chars().any(char::is_control)
                && r.cwd.as_deref().is_none_or(|dir| dir.starts_with('/')
                    && dir.len() <= 4096
                    && !dir.chars().any(char::is_control)),
            "Recovery identity conflict"
        );
        Ok(r)
    }
}

pub(crate) struct Candidate {
    pub(crate) registration: Registration,
    pub(crate) key: String,
    pub(crate) revision: String,
    pub(crate) phase: String,
}

fn candidate(line: &str) -> Result<Candidate> {
    let mut parts = line.split_ascii_whitespace();
    let key = parts.next().context("Missing work identity")?;
    let phase = parts.next().context("Missing recovery state")?;
    let revision = parts.next().context("Missing recovery revision")?;
    ensure!(
        revision.len() == 32
            && revision.bytes().all(|c| c.is_ascii_hexdigit())
            && matches!(phase, "ready" | "claimed" | "unknown"),
        "Invalid recovery state"
    );
    let registration = Registration::decode(key, parts.next().context("Missing registration")?)?;
    ensure!(parts.next().is_none(), "Malformed recovery record");
    Ok(Candidate {
        registration,
        key: key.into(),
        revision: revision.into(),
        phase: phase.into(),
    })
}

async fn list(
    client: &TmuxClient,
    after: Option<&str>,
) -> Result<(Vec<Candidate>, Option<String>)> {
    let after = after.unwrap_or("0000000000000000000000000000000000000000000000000000000000000000");
    ensure!(
        after.len() == 64 && after.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid recovery position"
    );
    let output = exchange(client, &format!("list {after} {ZERO} {ZERO} 00\n")).await?;
    ensure!(output.lines().count() <= 30, "Recovery page too large");
    let mut items = Vec::new();
    let mut next = None;
    for (index, line) in output.lines().enumerate() {
        let key = line
            .split_ascii_whitespace()
            .next()
            .context("Missing recovery key")?;
        ensure!(
            key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) && key > after,
            "Invalid recovery key"
        );
        // Invalid entries still consume a page position so a damaged entry
        // cannot suppress the next page or create unbounded work.
        if index == 29 {
            next = Some(key.to_owned());
        }
        match candidate(line) {
            Ok(item) => items.push(item),
            Err(_) => tracing::warn!("Ignoring invalid shared recovery registration"),
        }
    }
    Ok((items, next))
}

pub(crate) struct ClaimedRecovery {
    key: String,
    revision: String,
    token: String,
    registration: Registration,
}

async fn write(
    client: &TmuxClient,
    op: &str,
    key: &str,
    revision: &str,
    token: &str,
    data: &str,
    expected: &str,
) -> Result<()> {
    let reply = exchange(client, &format!("{op} {key} {revision} {token} {data}\n")).await?;
    ensure!(
        reply == format!("{key} {expected}\n"),
        "Recovery is already claimed or changed on the target. Refresh before acting."
    );
    Ok(())
}
fn revision() -> String {
    polar_identity::generation::new_uuid_v4()
        .simple()
        .to_string()
}

impl ClaimedRecovery {
    pub(crate) fn id(&self) -> ManagedSessionId {
        self.registration.terminal
    }

    pub(crate) async fn for_record(
        client: &TmuxClient,
        record: &ManagedSessionRecord,
    ) -> Result<Option<Self>> {
        let Some(work) = Work::from_process(&record.launch.process) else {
            return Ok(None);
        };
        Ok(Some(
            Self::acquire(
                client,
                work,
                Some(record.id),
                &record.launch.session_name,
                record.launch.working_directory.clone(),
                None,
            )
            .await?,
        ))
    }

    pub(crate) async fn acquire(
        client: &TmuxClient,
        work: Work,
        saved: Option<ManagedSessionId>,
        title: &str,
        cwd: Option<String>,
        expected: Option<&str>,
    ) -> Result<Self> {
        let key = work.key()?;
        let read = exchange(client, &format!("read {key} {ZERO} {ZERO} 00\n")).await?;
        let (registration, rev) = if read == format!("{key} missing\n") {
            ensure!(expected.is_none(), "Stale recovery selection");
            let registration = Registration {
                version: 1,
                work,
                terminal: saved.unwrap_or_default(),
                title: title
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(192)
                    .collect(),
                cwd,
                observed_ms: 0,
                generation: None,
                ended: false,
            };
            let rev = revision();
            write(
                client,
                "create",
                &key,
                ZERO,
                &rev,
                &registration.encoded()?,
                "created",
            )
            .await?;
            (registration, rev)
        } else {
            let existing = candidate(&read)?;
            ensure!(
                existing.key == key
                    && existing.registration.work == work
                    && saved.is_none_or(|id| existing.registration.terminal == id),
                "The saved terminal identity differs from the target registration"
            );
            ensure!(
                existing.phase == "ready" && expected.is_none_or(|r| r == existing.revision),
                "Recovery is in progress or needs verification"
            );
            if saved.is_none() {
                let snapshot = super::TargetObservation::read(client).await?;
                ensure!(
                    !snapshot
                        .by_marker
                        .contains_key(&existing.registration.terminal.to_string()),
                    "The original terminal already exists. Reconnect to that terminal instead."
                );
            }
            (existing.registration, existing.revision)
        };
        let token = revision();
        write(client, "take", &key, &rev, &token, "00", "execute").await?;
        Ok(Self {
            key,
            registration,
            token,
            revision: rev,
        })
    }

    pub(crate) async fn finish(
        self,
        client: &TmuxClient,
        record: &ManagedSessionRecord,
    ) -> Result<()> {
        let (key, line) = self.commit(record)?;
        ensure!(
            exchange(client, &line).await? == format!("{key} finished\n"),
            "Recovery publication failed"
        );
        Ok(())
    }

    fn commit(mut self, record: &ManagedSessionRecord) -> Result<(String, String)> {
        ensure!(
            self.registration.terminal == record.id
                && Work::from_process(&record.launch.process).as_ref()
                    == Some(&self.registration.work),
            "Recovered terminal identity mismatch"
        );
        self.registration.observed_ms = super::super::inbox_service::now_ms();
        self.registration.generation = Some(record.server_generation.clone());
        self.registration
            .cwd
            .clone_from(&record.launch.working_directory);
        self.registration.ended =
            record.process_completed || record.status == super::SessionRecoveryStatus::Ended;
        let line = format!(
            "finish {} {} {} {}\n",
            self.key,
            self.revision,
            self.token,
            self.registration.encoded()?
        );
        Ok((self.key, line))
    }
}
