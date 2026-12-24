//! Upload a fixed local copy and keep the publication and notification results.

use std::{
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use polar_ssh::{CreateRemoteFileError, SshCommandExit, SshConnectionLease};
use polar_station_resources::{
    suggested_upload_name, RemoteFileLocation, UploadReview, UploadStatus,
};
use polar_station_store_sqlite::{DownloadCodexSession, FileUploadRecord, SqliteFileUploads};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    file_download,
    file_transfer::{remote_hash, Job, Progress, Stop, Transfer},
    ResourceService, SshConnectionManager, TargetRegistry,
};
use polar_station_resources::{TransferPhase as Phase, TransferRow};
use tokio::io::AsyncSeekExt;

#[cfg(feature = "codex-control")]
pub(super) type NotificationControl = Arc<crate::services::codex_control::CodexControlService>;
#[cfg(not(feature = "codex-control"))]
pub(super) type NotificationControl = Arc<()>;

const UNAVAILABLE: &str = "Upload history is unavailable.";
const MISSING: &str = "The upload no longer exists.";

mod history;
mod attachments;
pub(super) use history::origin_key;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Session {
    owner_host_id: String,
    endpoint_id: String,
    session_id: String,
}

impl From<Session> for DownloadCodexSession {
    fn from(value: Session) -> Self {
        Self {
            owner_host_id: value.owner_host_id,
            endpoint_id: value.endpoint_id,
            session_id: value.session_id,
        }
    }
}

impl From<DownloadCodexSession> for Session {
    fn from(value: DownloadCodexSession) -> Self {
        Self {
            owner_host_id: value.owner_host_id,
            endpoint_id: value.endpoint_id,
            session_id: value.session_id,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Source {
    snapshot: PathBuf,
    sha256: Option<[u8; 32]>,
    directory: RemoteFileLocation,
    account: String,
    system_identity: Option<String>,
    session: Option<Session>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history: Option<history::Member>,
}

#[derive(Serialize, Deserialize)]
struct Confirmation {
    destination: RemoteFileLocation,
    notification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notification_intent: Option<String>,
}

fn verified_history_notice(source: &Source, record: &FileUploadRecord, saved: &Confirmation) -> bool {
    source.history.is_some()
        && record.phase == "uploading"
        && record.notification.is_none()
        && saved.notification.is_some()
        && saved.notification_intent.is_none()
}

struct UploadJob {
    store: SqliteFileUploads,
    worker: ResourceService,
    transfer: Transfer,
    job: Job,
    lease: Option<SshConnectionLease>,
}

impl ResourceService {
    pub(super) async fn prepare_download_upload(
        &self,
        download_id: String,
    ) -> Result<UploadReview, String> {
        let history = self.downloads.as_ref().ok_or(UNAVAILABLE)?.history.clone();
        let record = tokio::task::spawn_blocking(move || history.get(&download_id))
            .await
            .map_err(|_| UNAVAILABLE)?
            .map_err(|_| UNAVAILABLE)?
            .ok_or("The download no longer exists.")?;
        self.prepare_record(record, None).await
    }

    async fn prepare_record(
        &self,
        record: polar_station_store_sqlite::FileDownloadRecord,
        history: Option<history::Member>,
    ) -> Result<UploadReview, String> {
        let directory = RemoteFileLocation {
            target_id: record.target_id,
            path: Path::new(&record.remote_path)
                .parent()
                .and_then(Path::to_str)
                .ok_or("The saved remote directory is invalid.")?
                .into(),
        };
        let original=history.is_none().then(|| (record.remote_path.clone(),record.sha256));
        let mut review=self.prepare_upload(
            record.local_path,
            directory,
            record.account,
            record.system_identity,
            record
                .codex_session
                .map(|session| (Session::from(session), record.remote_path)),
            history,
        ).await?;
        if let Some((path,initial))=original {
            let (source,_) = lookup(&self.upload_store()?, &review.id)?;
            if source.sha256==Some(initial) {
                self.cancel_upload(review.id).await?;
                return Err("Unchanged since download. Nothing uploaded.".into());
            }
            if let (Some(digest), Some(name)) = (
                source.sha256,
                Path::new(&path).file_name().and_then(|s| s.to_str()),
            ) {
                review = UploadReview::new(
                    review.id,
                    review.directory,
                    suggested_upload_name(name, &digest),
                    source.session.map(|s| (s.session_id, path.as_str())),
                );
            }
        }
        Ok(review)
    }

    pub(super) async fn prepare_local_upload(
        &self,
        path: String,
        directory: RemoteFileLocation,
    ) -> Result<UploadReview, String> {
        let target = self
            .target_registry
            .as_ref()
            .and_then(|registry| registry.get(&directory.target_id))
            .ok_or("The original SSH host is unavailable.")?;
        let ssh = self.candidate_ssh.as_ref().ok_or("SSH is unavailable.")?;
        let lease = target
            .resource_ssh_lease(ssh)
            .await
            .map_err(|_| "The SSH host could not connect.")?
            .ok_or("Choose an SSH host.")?;
        let identity = ssh
            .execution_identity(&lease)
            .await
            .map_err(|_| "Could not verify the SSH account.")?;
        self.prepare_upload(
            path,
            directory,
            identity.username,
            identity
                .system
                .map(|(kind, digest)| format!("{kind}:{digest}")),
            None,
            None,
        )
        .await
    }

    async fn prepare_upload(
        &self,
        local_path: String,
        directory: RemoteFileLocation,
        account: String,
        system_identity: Option<String>,
        origin: Option<(Session, String)>,
        history: Option<history::Member>,
    ) -> Result<UploadReview, String> {
        let downloads = self.downloads.as_ref().ok_or(UNAVAILABLE)?;
        let root = downloads.upload_root.clone();
        let store = downloads.uploads.clone();
        let id = polar_identity::generation::new_uuid_v7().to_string();
        tokio::task::spawn_blocking(move || {
            let basename = Path::new(&local_path)
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("The local file name is invalid.")?;
            polar_station_resources::validate_file_name(basename)?;
            let folder = file_download::directory(&root)
                .map_err(|_| "Could not create a private upload folder.")?;
            let snapshot = folder.path().join("snapshot");
            let digest = snapshot_file(Path::new(&local_path), &snapshot)
                .map_err(|_| "Could not read the local file. Choose a regular file.")?;
            let filename = suggested_upload_name(basename, &digest);
            let review = UploadReview::new(
                id.clone(),
                directory.clone(),
                filename,
                origin
                    .as_ref()
                    .map(|(session, path)| (session.session_id.clone(), path.as_str())),
            );
            let session = origin.map(|(session, _)| session);
            let source = Source {
                snapshot,
                sha256: Some(digest),
                directory,
                account,
                system_identity,
                session,
                history,
            };
            store
                .prepare(
                    &id,
                    serde_json::to_string(&source).map_err(|_| UNAVAILABLE)?,
                )
                .map_err(|_| UNAVAILABLE)?;
            let _ = folder.keep();
            Ok(review)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(str::to_owned)
    }

    pub(super) async fn cancel_upload(&self, id: String) -> Result<(), String> {
        let store = self.upload_store()?;
        tokio::task::spawn_blocking(move || {
            let (source, _) = lookup(&store, &id)?;
            if store.cancel_review(&id,source.history.is_some()).map_err(|_| UNAVAILABLE)? {
                remove_snapshot(&source.snapshot);
            }
            Ok::<_, &'static str>(())
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(str::to_owned)
    }

    pub(super) async fn confirm_upload(
        &self,
        id: String,
        filename: String,
        notification: Option<String>,
        codex: Option<NotificationControl>,
        wait: bool,
    ) -> Result<UploadStatus, String> {
        self.publish_copy(id, filename, notification, codex, wait, false).await
    }

    async fn publish_copy(
        &self,
        id: String,
        filename: String,
        notification: Option<String>,
        codex: Option<NotificationControl>,
        wait: bool,
        grouped: bool,
    ) -> Result<UploadStatus, String> {
        let store = self.upload_store()?;
        self.target_registry.as_ref().ok_or(UNAVAILABLE)?;
        self.candidate_ssh.as_ref().ok_or(UNAVAILABLE)?;
        let (source, record) = lookup(&store, &id)?;
        if source.history.is_some() != grouped {
            return Err("Confirm the original set of History files together.".into());
        }
        if record.phase != "prepared" && !(grouped && record.phase == "rejected") {
            return status(&record).map_err(str::to_owned);
        }
        if notification.is_some() && source.session.is_none()
            && source.history.as_ref().and_then(|m| m.route.as_ref()).and_then(|r| r.terminal.as_ref()).is_none() {
            return Err("This file has no original Codex session.".into());
        }
        let mut destination = attachments::upload_child(&source.directory, &filename)?;
        // Verify the entire digest before reserving any transfer or sending bytes.
        if notification.is_none() && destination.target_id != "local" {
            if let Some(digest) = source.sha256 {
                let hex = format!("{:x}", sha2::digest::Output::<Sha256>::from(digest));
                let ssh = self.candidate_ssh.as_ref().ok_or(UNAVAILABLE)?;
                let registry = self.target_registry.as_ref().ok_or(UNAVAILABLE)?;
                let lease = verified_lease(registry, ssh, &source, &destination).await?;
                if let Some(route) = source.history.as_ref().and_then(|m| m.route.as_ref()) {
                    if registry
                        .get(&destination.target_id)
                        .ok_or(UNAVAILABLE)?
                        .configuration_revision()
                        != route.revision
                    {
                        return Err("Recipient Host changed.".into());
                    }
                }
                for digits in [12, 24, 64] {
                    let check = ssh
                        .exec(
                            &lease,
                            &checksum_command(&destination.path),
                            Duration::from_secs(60),
                            512,
                        )
                        .await
                        .map_err(|_| "Could not verify the upload destination.")?;
                    ssh.validate(&lease).await.map_err(|_| UNAVAILABLE)?;
                    match check.exit {
                        SshCommandExit::Code(2) => break,
                        SshCommandExit::Code(0)
                            if check.stdout.eq_ignore_ascii_case(hex.as_bytes()) =>
                        {
                            let saved = Confirmation {
                                destination,
                                notification: None,
                                notification_intent: None,
                            };
                            if store
                                .claim_review(
                                    &id,
                                    grouped,
                                    serde_json::to_string(&saved).map_err(|_| UNAVAILABLE)?,
                                    None,
                                )
                                .map_err(|_| UNAVAILABLE)?
                            {
                                store
                                    .finish(
                                        &id,
                                        "published",
                                        false,
                                        Some(
                                            "Identical file already exists. No transfer needed."
                                                .into(),
                                        ),
                                    )
                                    .map_err(|_| UNAVAILABLE)?;
                                remove_snapshot(&source.snapshot);
                            }
                            return self.upload_status(id).await;
                        }
                        SshCommandExit::Code(0)
                            if digits < 64 && filename.contains(&format!("-{}", &hex[..12])) =>
                        {
                            let longer = if digits == 12 { 24 } else { 64 };
                            let changed = filename.replace(
                                &format!("-{}", &hex[..12]),
                                &format!("-{}", &hex[..longer]),
                            );
                            destination = attachments::upload_child(&source.directory, &changed)?;
                        }
                        SshCommandExit::Code(0) => {
                            return Err("Different file already exists. Choose another name.".into())
                        }
                        _ => {
                            return Err(
                                "Cannot verify destination. Check file type and permissions."
                                    .into(),
                            )
                        }
                    }
                }
            }
        }
        let confirmation = Confirmation {
            destination,
            notification,
            notification_intent: None,
        };
        let transfer = self.reserve(&id)?;
        let total = tokio::fs::metadata(&source.snapshot)
            .await
            .map_err(|_| UNAVAILABLE)?
            .len();
        let job = Job {
            row: TransferRow {
                id: id.clone(),
                target_id: confirmation.destination.target_id.clone(),
                path: confirmation.destination.path.clone(),
                upload: true,
                phase: Phase::Copying,
                bytes: 0,
                total: Some(total),
                message: None,
            },
            download: None,
            remote_stage: None,
            mobile: None,
        };
        if !store
            .claim_review(
                &id,
                grouped,
                serde_json::to_string(&confirmation).map_err(|_| UNAVAILABLE)?,
                Some(serde_json::to_string(&job).map_err(|_| UNAVAILABLE)?),
            )
            .map_err(|_| UNAVAILABLE)?
        {
            return self.upload_status(id).await;
        }
        let result = UploadStatus {
            host_name: None, session_name: None, session_origin: None,
            id: id.clone(),
            phase: "uploading".into(),
            notification: None,
            rejected_intent: None,
            message: None,
            destination: confirmation.destination.clone(),
        };
        transfer.notify();
        let task = tokio::spawn(
            UploadJob {
                worker: self.file_worker(),
                transfer,
                job,
                store: store.clone(),
                lease: None,
            }
            .run(source, confirmation, codex),
        );
        if wait {
            task.await.map_err(|_| UNAVAILABLE)?;
            return status(
                &store
                    .get(&result.id)
                    .map_err(|_| UNAVAILABLE)?
                    .ok_or(MISSING)?,
            )
            .map_err(str::to_owned);
        }
        Ok(result)
    }

    pub(super) async fn upload_status(&self, id: String) -> Result<UploadStatus, String> {
        let store = self.upload_store()?;
        let record = tokio::task::spawn_blocking(move || store.get(&id))
            .await
            .map_err(|_| UNAVAILABLE)?
            .map_err(|_| UNAVAILABLE)?
            .ok_or(MISSING)?;
        let mut upload = status(&record)?;
        if upload.phase == "unknown" {
            let source = serde_json::from_str(&record.source).map_err(|_| UNAVAILABLE)?;
            upload.message = Some(self.check_upload(&source, &upload.destination).await.into());
        }
        Ok(upload)
    }

    async fn check_upload(
        &self,
        source: &Source,
        destination: &RemoteFileLocation,
    ) -> &'static str {
        let Some(expected) = source.sha256 else {
            return "This older upload has no saved checksum. Check the remote folder.";
        };
        let (Some(registry), Some(ssh)) = (&self.target_registry, &self.candidate_ssh) else {
            return "The original SSH host is unavailable.";
        };
        let lease = match verified_lease(registry, ssh, source, destination).await {
            Ok(lease) => lease,
            Err(message) => return message,
        };
        let command = checksum_command(&destination.path);
        let Ok(output) = ssh
            .exec(&lease, &command, Duration::from_secs(20), 512)
            .await
        else {
            return CHECK_FAILED;
        };
        if ssh.validate(&lease).await.is_err() {
            return CHECK_FAILED;
        }
        match output.exit {
            SshCommandExit::Code(0) => compare_checksum(&expected, &output.stdout),
            SshCommandExit::Code(2) => "The remote file was not found or is inaccessible.",
            SshCommandExit::Code(3) => {
                "Choose a regular file. Links and special files cannot be checked."
            }
            _ => CHECK_FAILED,
        }
    }

    pub(super) async fn retry_upload_notification(
        &self,
        id: String,
        rejected_intent: Option<String>,
        codex: Option<NotificationControl>,
    ) -> Result<UploadStatus, String> {
        let store = self.upload_store()?;
        if let Some(control) = codex.as_deref() {
            #[cfg(feature = "codex-control")]
            notification::retry(&store, &id, rejected_intent.as_deref(), control).await?;
            #[cfg(not(feature = "codex-control"))]
            let _ = (control, store, rejected_intent);
        }
        self.upload_status(id).await
    }

    async fn inspect_upload_stage(
        &self,
        source: &Source,
        job: &Job,
    ) -> Option<(polar_ssh::SftpFiles, String, u64)> {
        job.remote_stage.as_ref()?;
        let target = self.target_registry.as_ref()?.get(&job.row.target_id)?;
        let ssh = self.candidate_ssh.as_ref()?;
        let lease = target.connected_file_lease(ssh).await?;
        verify_identity(ssh, &lease, source).await.ok()?;
        let path = stage_path(source, &job.row.id).ok()?;
        let sftp = ssh.open_sftp(&lease).await.ok()?;
        let bytes = verified_offset(ssh, &lease, &sftp, source, job, &path)
            .await
            .ok()?;
        Some((sftp, path, bytes))
    }

    pub(super) async fn discard_upload(&self, job: &Job) -> Result<(), String> {
        let store = self.upload_store()?;
        let (source, record) = lookup(&store, &job.row.id)?;
        let dest = confirmation(&record)?.destination;
        if dest.target_id != job.row.target_id || dest.path != job.row.path {
            return Err(UNAVAILABLE.into());
        }
        let mut leftover = None;
        if job.remote_stage.is_some() {
            let cleaned = match self.inspect_upload_stage(&source, job).await {
                Some((sftp, path, _)) => sftp.discard_stage(&path).await.ok(),
                None => None,
            };
            if cleaned.is_none() {
                leftover =
                    Some("Upload cancelled. Could not verify or remove the remote partial file.");
            }
        }
        store
            .finish(
                &job.row.id,
                "rejected",
                false,
                Some(leftover.unwrap_or("Upload cancelled.").into()),
            )
            .map_err(|_| UNAVAILABLE)?;
        remove_snapshot(&source.snapshot);
        Ok(())
    }

    pub(super) async fn check_publication(
        &self,
        job: &Job,
        codex: Option<NotificationControl>,
    ) -> Result<(), String> {
        let store = self.upload_store()?;
        let (source, record) = lookup(&store, &job.row.id)?;
        let saved = confirmation(&record)?;
        // CheckResult holds the exclusive transfer ticket. The final reviewed
        // copy never reached the outbox when publication lost its reply.
        let notify = verified_history_notice(&source, &record, &saved);
        let dest = saved.destination;
        let lease = verified_lease(
            self.target_registry.as_ref().ok_or(UNAVAILABLE)?,
            self.candidate_ssh.as_ref().ok_or(UNAVAILABLE)?,
            &source,
            &dest,
        )
        .await?;
        verify_snapshot(
            self.candidate_ssh.as_ref().unwrap(),
            &lease,
            &dest.path,
            &source,
        )
        .await
        .map_err(|_| "Remote contents could not be confirmed. Nothing was sent again.")?;
        store
            .finish(
                &job.row.id,
                "published",
                notify,
                (!notify).then(|| "Verified on server. No notification resent.".into()),
            )
            .map_err(|_| UNAVAILABLE)?;
        remove_snapshot(&source.snapshot);
        #[cfg(feature = "codex-control")]
        if notify {
            if let Some(control) = codex.as_deref() {
                notification::send_initial(&store, &job.row.id, control).await?;
            }
        }
        #[cfg(not(feature = "codex-control"))]
        let _ = codex;
        Ok(())
    }

    pub(super) async fn resume_upload(
        &self,
        transfer: Transfer,
        job: Job,
        lease: SshConnectionLease,
        codex: Option<NotificationControl>,
    ) -> Result<(), String> {
        let result = (|| {
            let store = self.upload_store()?;
            let (source, record) = lookup(&store, &job.row.id)?;
            let confirmation = confirmation(&record)?;
            if record.phase != "uploading"
                || confirmation.destination.path != job.row.path
                || confirmation.destination.target_id != job.row.target_id
            {
                return Err("The original upload could not be verified.");
            }
            Ok((store, source, confirmation))
        })();
        let (store, source, confirmation) = result.inspect_err(|e| {
            let _ = transfer.save(&job, Phase::Attention, Some(e));
        })?;
        let worker = UploadJob {
            store,
            worker: self.file_worker(),
            transfer,
            job,
            lease: Some(lease),
        };
        worker.run(source, confirmation, codex).await;
        Ok(())
    }

    fn upload_store(&self) -> Result<SqliteFileUploads, &'static str> {
        Ok(self.downloads.as_ref().ok_or(UNAVAILABLE)?.uploads.clone())
    }
}

const CHECK_FAILED: &str = "Could not verify the remote file. Check the connection and try again.";

// Hash stdin so unusual filenames never appear in checksum output.
pub(super) fn checksum_command(path: &str) -> String {
    checksum_range(path, None)
}
pub(super) fn checksum_range(path: &str, n: Option<u64>) -> String {
    const SCRIPT: &str = r#"
[ ! -L "$1" ] || exit 3
[ -e "$1" ] || exit 2
[ -f "$1" ] || exit 3
if command -v sha256sum >/dev/null 2>&1; then
    sum=$(sha256sum < "$1") || exit 1
else
    sum=$(shasum -a 256 < "$1") || exit 1
fi
printf '%s' "${sum%% *}"
"#;
    let prefix;
    let script = if let Some(bytes) = n {
        prefix = SCRIPT
            .replace(
                r#"sha256sum < "$1""#,
                &format!(r#"head -c {bytes} < "$1" | sha256sum"#),
            )
            .replace(
                r#"shasum -a 256 < "$1""#,
                &format!(r#"head -c {bytes} < "$1" | shasum -a 256"#),
            );
        &prefix
    } else {
        SCRIPT
    };
    format!(
        "sh -c {} sh {}",
        polar_ssh::quote_posix(script),
        polar_ssh::quote_posix(path)
    )
}

fn compare_checksum(expected: &[u8; 32], actual: &[u8]) -> &'static str {
    if actual.len() != 64 || !actual.iter().all(u8::is_ascii_hexdigit) {
        return CHECK_FAILED;
    }
    let digest = sha2::digest::Output::<Sha256>::from(*expected);
    if actual.eq_ignore_ascii_case(format!("{digest:x}").as_bytes()) {
        "Remote content matches this upload. No delivery receipt was received."
    } else {
        "Remote content differs from this upload. Nothing was overwritten."
    }
}

async fn verified_lease(
    registry: &TargetRegistry,
    ssh: &SshConnectionManager,
    source: &Source,
    destination: &RemoteFileLocation,
) -> Result<SshConnectionLease, &'static str> {
    destination.validate()?;
    if destination.target_id != source.directory.target_id {
        return Err("The upload destination changed.");
    }
    let unavailable = || "The original SSH host is unavailable.";
    let target = registry
        .get(&destination.target_id)
        .ok_or_else(unavailable)?;
    let revision = target.configuration_revision();
    let lease = target
        .resource_ssh_lease(ssh)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    verify_identity(ssh, &lease, source).await?;
    if registry
        .get(&destination.target_id)
        .map(|target| target.configuration_revision())
        != Some(revision)
    {
        return Err("The SSH host changed during verification. Open Upload again.");
    }
    Ok(lease)
}

async fn verify_identity(
    ssh: &SshConnectionManager,
    lease: &SshConnectionLease,
    source: &Source,
) -> Result<(), &'static str> {
    let unavailable = || "The original SSH host is unavailable.";
    let account = ssh
        .execution_identity(lease)
        .await
        .map_err(|_| unavailable())?;
    let system = account
        .system
        .map(|(kind, digest)| format!("{kind}:{digest}"));
    if account.username != source.account
        || source
            .system_identity
            .as_ref()
            .is_some_and(|saved| system.as_ref() != Some(saved))
    {
        return Err("The SSH host or account differs from the original download.");
    }
    Ok(())
}

fn stage_path(source: &Source, id: &str) -> Result<String, &'static str> {
    Ok(source.directory.child(&format!(".polar-upload-{id}"))?.path)
}

async fn stage_identity(
    ssh: &SshConnectionManager,
    lease: &SshConnectionLease,
    path: &str,
) -> io::Result<String> {
    let command=format!("p={}; [ ! -L \"$p\" ] && [ -f \"$p\" ] && (stat -c '%d:%i:%h' \"$p\" 2>/dev/null || stat -f '%d:%i:%l' \"$p\")",polar_ssh::quote_posix(path));
    let result = ssh
        .exec(lease, &command, Duration::from_secs(15), 256)
        .await
        .map_err(io::Error::other)?;
    let identity = String::from_utf8_lossy(&result.stdout).trim().to_string();
    if !matches!(result.exit, SshCommandExit::Code(0))
        || !identity.ends_with(":1")
        || identity.split(':').count() != 3
        || !identity.split(':').all(|n| n.parse::<u64>().is_ok())
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(identity)
}
async fn verified_offset(
    ssh: &SshConnectionManager,
    lease: &SshConnectionLease,
    sftp: &polar_ssh::SftpFiles,
    source: &Source,
    job: &Job,
    path: &str,
) -> io::Result<u64> {
    let identity = stage_identity(ssh, lease, path).await?;
    if job.remote_stage.as_ref() != Some(&identity) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let n = sftp.regular_size(path).await?;
    let mut file = tokio::fs::File::open(&source.snapshot).await?;
    if n > file.metadata().await?.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let prefix = file_download::hash_prefix(&mut file, n).await?.finalize();
    if remote_hash(ssh, lease, path).await? != format!("{prefix:x}") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(n)
}
async fn verify_snapshot(
    ssh: &SshConnectionManager,
    lease: &SshConnectionLease,
    path: &str,
    source: &Source,
) -> io::Result<()> {
    let digest =
        sha2::digest::Output::<Sha256>::from(source.sha256.ok_or(io::ErrorKind::InvalidData)?);
    if remote_hash(ssh, lease, path).await? != format!("{digest:x}") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

struct MeteredReader<'a> {
    file: &'a mut tokio::fs::File,
    progress: Progress,
}
impl tokio::io::AsyncRead for MeteredReader<'_> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = std::pin::Pin::new(&mut self.file).poll_read(cx, buf);
        self.progress.advance(buf.filled().len() - before);
        result
    }
}

impl UploadJob {
    async fn run(
        mut self,
        source: Source,
        confirmation: Confirmation,
        codex: Option<NotificationControl>,
    ) {
        let id = self.job.row.id.clone();
        let destination = &confirmation.destination;
        if destination.target_id == "local" {
            self.publish_local(source, confirmation, codex).await;
            return;
        }
        let ssh = self.worker.candidate_ssh.as_ref().unwrap();
        let registry = self.worker.target_registry.as_ref().unwrap();
        let progress = self.transfer.progress(0);
        let mut signal = self.transfer.cancel.take().expect("single upload owner");
        let stage = async {
            let lease = if let Some(lease) = self.lease.take() {
                verify_identity(ssh, &lease, &source)
                    .await
                    .map_err(io::Error::other)?;
                lease
            } else {
                verified_lease(registry, ssh, &source, destination)
                    .await
                    .map_err(io::Error::other)?
            };
            if let Some(route) = source.history.as_ref().and_then(|m| m.route.as_ref()) {
                let target = registry.get(&destination.target_id).ok_or_else(|| io::Error::other("Host removed"))?;
                if target.configuration_revision() != route.revision {
                    return Err(io::Error::other("Host configuration changed"));
                }
                if route.generated {
                    let command = format!("umask 077 && mkdir -p -- {}", polar_ssh::quote_posix(&source.directory.path));
                    let result = ssh.exec(&lease, &command, Duration::from_secs(10), 4096).await.map_err(io::Error::other)?;
                    if !matches!(result.exit, SshCommandExit::Code(0)) {
                        return Err(io::Error::other("Cannot create the attachment directory"));
                    }
                }
            }
            let path = stage_path(&source, &id).map_err(io::Error::other)?;
            let mut snapshot = tokio::fs::File::open(&source.snapshot).await?;
            let sftp = ssh.open_sftp(&lease).await?;
            if self.job.remote_stage.is_none() {
                sftp.write_stage(&path, None, &mut tokio::io::empty())
                    .await?;
                self.job.remote_stage = Some(stage_identity(ssh, &lease, &path).await?);
            }
            let offset = verified_offset(ssh, &lease, &sftp, &source, &self.job, &path).await?;
            self.job.row.bytes = offset;
            self.transfer
                .save(&self.job, Phase::Copying, None)
                .map_err(io::Error::other)?;
            snapshot.seek(io::SeekFrom::Start(offset)).await?;
            let mut reader = MeteredReader {
                file: &mut snapshot,
                progress,
            };
            reader.progress.bytes = offset;
            let n = sftp.write_stage(&path, Some(offset), &mut reader).await?;
            if Some(n) != self.job.row.total {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.job.row.bytes = n;
            self.transfer
                .save(&self.job, Phase::Verifying, None)
                .map_err(io::Error::other)?;
            verify_snapshot(ssh, &lease, &path, &source).await?;
            if stage_identity(ssh, &lease, &path).await? != *self.job.remote_stage.as_ref().unwrap()
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            ssh.validate(&lease)
                .await
                .map_err(|_| io::ErrorKind::NotConnected)?;
            Ok::<_, io::Error>((snapshot, path, sftp, n))
        };
        let result = tokio::select! {
            biased;
            stop=&mut signal=>Err(stop.unwrap_or(Stop::Pause)),
            result=stage=>{signal.close();match signal.try_recv(){Ok(stop)=>Err(stop),Err(_)=>Ok(result)}}
        };
        let (mut snapshot, path, sftp, n) = match result {
            Err(Stop::Cancel) => {
                if let Err(error) = self.worker.discard_upload(&self.job).await {
                    let _ = self
                        .transfer
                        .save(&self.job, Phase::Attention, Some(&error));
                }
                return;
            }
            Err(Stop::Pause) => {
                // Bytes read from the local file may still be buffered in the SFTP client.
                if let Some((_, _, confirmed)) =
                    self.worker.inspect_upload_stage(&source, &self.job).await
                {
                    self.job.row.bytes = confirmed;
                }
                let _ = self.transfer.save(&self.job, Phase::Paused, None);
                return;
            }
            Ok(Err(error)) => {
                let closed = super::file_transfer::disconnected(&error)
                    || match registry.get(&self.job.row.target_id) {
                        Some(target) => target.connected_file_lease(ssh).await.is_none(),
                        None => false,
                    };
                let phase = if closed {
                    Phase::Waiting
                } else {
                    Phase::Attention
                };
                let msg = if closed {
                    "Waiting for the original SSH connection."
                } else if error.kind() == io::ErrorKind::InvalidData {
                    "Cannot verify partial upload. Check the source and server tools."
                } else {
                    "Upload interrupted. Check the destination, SSH account and permissions."
                };
                tracing::warn!(%error,upload_id=id,"upload staging interrupted");
                let _ = self.transfer.save(&self.job, phase, Some(msg));
                return;
            }
            Ok(Ok(stage)) => stage,
        };
        if self
            .transfer
            .save(&self.job, Phase::Publishing, None)
            .is_err()
        {
            return;
        }
        let (phase,message)=match sftp.publish_staged(&path,&destination.path,&mut snapshot,n).await{
            Ok(_)=>("published",None),
            Err(CreateRemoteFileError::Rejected(_))=>("rejected",Some("The server refused the new file. Check permissions and whether the name already exists.".to_owned())),
            Err(CreateRemoteFileError::OutcomeUnknown(_))=>{
                let _=self.transfer.save(&self.job,Phase::CheckResult,Some("Publication not confirmed. Check the result before retrying."));
                return;
            }
        };
        let _ = sftp.close().await;
        if let Err(error) = self.store.finish(
            &id,
            phase,
            phase == "published" && confirmation.notification.is_some(),
            message,
        ) {
            tracing::error!(%error, upload_id = id, "Could not record Station upload outcome");
            return;
        }
        if phase != "rejected" || source.history.is_none() {
            remove_snapshot(&source.snapshot);
        }
        #[cfg(feature = "codex-control")]
        if phase == "published" && confirmation.notification.is_some() {
            if let Some(control) = codex.as_deref() {
                if let Err(error) = notification::send_initial(&self.store, &id, control).await {
                    tracing::error!(%error, upload_id = id, "Could not record Station upload notification");
                }
            }
        }
        #[cfg(not(feature = "codex-control"))]
        let _ = codex;
    }
}

#[cfg(feature = "codex-control")]
mod notification;

fn lookup(store: &SqliteFileUploads, id: &str) -> Result<(Source, FileUploadRecord), &'static str> {
    let record = store.get(id).map_err(|_| UNAVAILABLE)?.ok_or(MISSING)?;
    let source = serde_json::from_str(&record.source).map_err(|_| UNAVAILABLE)?;
    Ok((source, record))
}

fn confirmation(record: &FileUploadRecord) -> Result<Confirmation, &'static str> {
    serde_json::from_str(
        record
            .confirmation
            .as_deref()
            .ok_or("The upload has not been submitted.")?,
    )
    .map_err(|_| UNAVAILABLE)
}

pub(super) fn status(record: &FileUploadRecord) -> Result<UploadStatus, &'static str> {
    let saved = confirmation(record)?;
    // Old receipts may predate persisted source metadata.
    let source = serde_json::from_str::<Source>(&record.source).ok();
    Ok(UploadStatus {
        host_name: None,
        session_origin: source.as_ref().and_then(|s| s.session.clone()).and_then(|s| origin_key(&s.into())),
        session_name: source.and_then(|s| s.history).and_then(|m| m.route).map(|r| r.title),
        id: record.id.clone(),
        rejected_intent: (record.notification.as_deref() == Some("rejected")).then(|| {
            saved
                .notification_intent
                .unwrap_or_else(|| record.id.clone())
        }),
        phase: record.phase.clone(),
        notification: record.notification.clone(),
        message: record.message.clone(),
        destination: saved.destination,
    })
}

fn snapshot_file(source: &Path, target: &Path) -> io::Result<[u8; 32]> {
    let mut input = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(source)?;
    if !input.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(target)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let size = input.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        digest.update(&buffer[..size]);
        output.write_all(&buffer[..size])?;
    }
    output.sync_all()?;
    Ok(digest.finalize().into())
}

fn remove_snapshot(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(folder) = path.parent() {
        let _ = std::fs::remove_dir(folder);
    }
}


