//! Materialize remote files through the existing verified host connection.

use std::{
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context, Poll},
};

use polar_station_resources::{FileOpenFailure, FileOpenStage, ResolvedFile};
use polar_station_store_sqlite::{
    read_document, write_document, DownloadCodexSession, FileDownloadRecord, HostDocument,
    SqliteFileDownloads, SqliteFileUploads,
};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWrite;

use super::{
    file_transfer::{remote_hash, Job, Progress, Stop, Transfer},
    file_upload::Session,
    HostDatabase, ResourceService,
};
use polar_ssh::SshConnectionLease;
use polar_station_resources::{TransferPhase as Phase, TransferRow};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::OpenOptionsExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone)]
pub(super) struct Downloads {
    #[cfg(feature = "codex-control")]
    pub(super) previews: std::sync::Arc<tokio::sync::Mutex<super::mobile_previews::Previews>>,
    pub(super) upload_root: PathBuf,
    pub(super) uploads: SqliteFileUploads,
    pub(super) history: SqliteFileDownloads,
    pub(super) transfers: super::file_transfer::Transfers,
    pub(super) database: HostDatabase,
}

impl Downloads {
    pub(super) fn new(database: HostDatabase) -> Option<Self> {
        let root = database.path().parent()?.join("uploads");
        root.is_absolute().then(|| Self {
            #[cfg(feature = "codex-control")]
            previews: Default::default(),
            upload_root: root,
            uploads: SqliteFileUploads::new(database.clone()),
            transfers: Default::default(),
            database: database.clone(),
            history: SqliteFileDownloads::new(database),
        })
    }
}

fn resolve_directory(custom: Option<String>) -> io::Result<(String, bool)> {
    if let Some(path) = custom {
        if !Path::new(&path).is_absolute() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        return Ok((path, true));
    }
    let base = dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .filter(|dir| dir.is_absolute())
        .ok_or(io::ErrorKind::NotFound)?;
    let path = base
        .join("Polar Station")
        .into_os_string()
        .into_string()
        .map_err(|_| io::ErrorKind::InvalidData)?;
    Ok((path, false))
}

pub(super) fn download_directory(database: &HostDatabase) -> io::Result<(String, bool)> {
    let bytes = database
        .runtime()
        .map_err(io::Error::other)?
        .read_blocking(|db| read_document(db, HostDocument::FileDownloadDirectory))
        .map_err(io::Error::other)?;
    resolve_directory(serde_json::from_slice(bytes.as_deref().unwrap_or(b"null"))?)
}

pub(super) fn default_destination(database: &HostDatabase, filename: &Path) -> io::Result<PathBuf> {
    let (folder, custom) = download_directory(database)?;
    if !custom {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)?;
    }
    Ok(Path::new(&folder).join(filename))
}

// Let the filesystem decide collisions, including simultaneous transfers and symlinks.
pub(super) fn publish(
    mut staged: tempfile::NamedTempFile,
    path: PathBuf,
    automatic: bool,
    mut checkpoint: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let mut candidate = path.clone();
    for number in 2usize.. {
        match staged.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if automatic && error.error.kind() == io::ErrorKind::AlreadyExists => {
                staged = error.file;
                let mut name = path
                    .file_stem()
                    .ok_or(io::ErrorKind::InvalidInput)?
                    .to_os_string();
                name.push(format!(" ({number})"));
                if let Some(extension) = path.extension() {
                    name.push(".");
                    name.push(extension);
                }
                candidate = path.with_file_name(name);
                // A crash after persist must check the actual numbered copy.
                checkpoint(&candidate)?;
            }
            Err(error) => return Err(error.error),
        }
    }
    unreachable!()
}

pub(super) fn directory(root: &Path) -> io::Result<tempfile::TempDir> {
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    match builder.create(root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = std::fs::symlink_metadata(root)?;
    // SAFETY: geteuid has no preconditions.
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The download directory is not private",
        ));
    }
    tempfile::tempdir_in(root)
}

impl ResourceService {
    pub(super) async fn set_download_directory(
        &self,
        path: Option<String>,
    ) -> Result<polar_station_protocol::FileBrowserResultV1, String> {
        let db = self
            .downloads
            .as_ref()
            .ok_or("Download settings unavailable.")?
            .database
            .clone();
        tokio::task::spawn_blocking(move || {
            if let Some(folder) = &path {
                tempfile::NamedTempFile::new_in(folder).map_err(|_| {
                    "Cannot write to this folder. Choose a different download folder."
                })?;
            }
            let payload = serde_json::to_vec(&path).map_err(|_| "Invalid folder.")?;
            let (download_directory, custom_directory) =
                resolve_directory(path).map_err(|_| "Cannot find the download folder.")?;
            db.runtime()
                .map_err(|_| "Download settings unavailable.")?
                .write_blocking(move |db| {
                    write_document(db, HostDocument::FileDownloadDirectory, &payload)
                })
                .map_err(|_| "Could not save the download folder.")?;
            Ok::<_, String>(
                polar_station_protocol::FileBrowserResultV1::DownloadDirectory {
                    download_directory,
                    custom_directory,
                },
            )
        })
        .await
        .map_err(|_| "Could not save the download folder.")?
    }

    pub(super) async fn download_file(
        &self,
        resolved: &ResolvedFile,
        codex_session: Option<DownloadCodexSession>,
    ) -> Result<FileDownloadRecord, FileOpenFailure> {
        self.download_copy(resolved, codex_session, None, None)
            .await
    }

    pub(super) async fn download_copy(
        &self,
        resolved: &ResolvedFile,
        codex_session: Option<DownloadCodexSession>,
        transfer_id: Option<String>,
        save_to: Option<String>,
    ) -> Result<FileDownloadRecord, FileOpenFailure> {
        let (_, worker) = self
            .start_download(resolved, codex_session, transfer_id, save_to)
            .await?;
        worker.await.map_err(|_| {
            FileOpenFailure::new(
                FileOpenStage::Access,
                "download_interrupted",
                "Download interrupted. Check Transfers.",
            )
        })?
    }

    pub(super) async fn start_download(
        &self,
        resolved: &ResolvedFile,
        codex_session: Option<DownloadCodexSession>,
        transfer_id: Option<String>,
        save_to: Option<String>,
    ) -> Result<
        (
            String,
            tokio::task::JoinHandle<Result<FileDownloadRecord, FileOpenFailure>>,
        ),
        FileOpenFailure,
    > {
        let failure = |code, message| FileOpenFailure::new(FileOpenStage::Access, code, message);
        let unavailable = || {
            failure(
                "download_source_unavailable",
                "The original SSH host is unavailable.",
            )
        };
        let local_failure = || {
            failure(
                "download_local_write_failed",
                "Polar Station could not save the local copy.",
            )
        };
        let transfer_failure = |error: io::Error| match error.kind() {
            io::ErrorKind::ConnectionRefused => failure(
                "download_channel_refused",
                "The server declined the SSH channel request. The download did not start.",
            ),
            io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::NotConnected => failure(
                "download_disconnected",
                "The source connection closed before the download completed.",
            ),
            io::ErrorKind::NotFound => failure(
                "download_remote_file_missing",
                "The remote file is no longer available.",
            ),
            io::ErrorKind::PermissionDenied => failure(
                "download_remote_file_denied",
                "The remote account cannot read this file.",
            ),
            io::ErrorKind::TimedOut => failure("download_timed_out", "File download timed out."),
            _ => failure(
                "download_failed",
                "The remote file could not be downloaded. Check the connection and try again.",
            ),
        };

        let downloads = self.downloads.as_ref().ok_or_else(local_failure)?;
        let id =
            transfer_id.unwrap_or_else(|| polar_identity::generation::new_uuid_v7().to_string());
        let ticket = self
            .reserve(&id)
            .map_err(|msg| FileOpenFailure::new(FileOpenStage::Access, "download_busy", msg))?;
        let target_id = &resolved.source.origin.execution_target_id;
        let target = self
            .target_registry
            .as_ref()
            .and_then(|registry| registry.get(target_id))
            .ok_or_else(unavailable)?;
        let manager = self.candidate_ssh.as_ref().ok_or_else(unavailable)?;
        let gate = target.operation_gate();
        let guard = gate.read().await;
        self.check_resolved_file(resolved)?;
        let lease = target
            .resource_ssh_lease(manager)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        drop(guard);
        let account = manager
            .execution_identity(&lease)
            .await
            .map_err(transfer_failure)?;
        let filename = Path::new(&resolved.reference.path)
            .file_name()
            .map(PathBuf::from)
            .ok_or_else(local_failure)?;
        let database = downloads.database.clone();
        let automatic = save_to.is_none();
        let (path,temp)=tokio::task::spawn_blocking(move||{
            let path=match save_to{Some(path)=>PathBuf::from(path),None=>default_destination(&database,&filename)?};
            let temp=tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            Ok::<_,io::Error>((path,temp))
        }).await.map_err(|_|local_failure())?.map_err(|_|if automatic{
            failure("download_folder_unavailable","Cannot save to the download folder. Choose a writable folder in File Browser → Download History.")
        }else{local_failure()})?;
        let metadata = temp.as_file().metadata().map_err(|_| local_failure())?;
        let stage = DownloadStage {
            resolved: resolved.clone(),
            path,
            automatic,
            staging: temp.path().into(),
            dev: metadata.dev(),
            ino: metadata.ino(),
            account: account.username,
            system: account
                .system
                .map(|(kind, digest)| format!("{kind}:{digest}")),
            session: codex_session.map(Into::into),
            digest: None,
            source: None,
        };
        let job = Job {
            row: TransferRow {
                id: id.clone(),
                target_id: target_id.clone(),
                path: resolved.reference.path.clone(),
                upload: false,
                bytes: 0,
                total: None,
                phase: Phase::Copying,
                message: None,
            },
            download: Some(Box::new(stage)),
            remote_stage: None,
            mobile: None,
        };
        ticket
            .store
            .create(
                &id,
                serde_json::to_string(&job).map_err(|_| local_failure())?,
            )
            .map_err(|_| local_failure())?;
        temp.keep().map_err(|_| local_failure())?;
        ticket.notify();
        let worker = self.file_worker();
        Ok((
            id,
            tokio::spawn(async move { worker.copy_stage(ticket, job, lease).await }),
        ))
    }

    pub(super) async fn copy_stage(
        &self,
        mut ticket: Transfer,
        mut job: Job,
        lease: SshConnectionLease,
    ) -> Result<FileDownloadRecord, FileOpenFailure> {
        let failure =
            |msg: &str| FileOpenFailure::new(FileOpenStage::Access, "download_failed", msg);
        let manager = self.candidate_ssh.as_ref().expect("download manager");
        let history = self.downloads.as_ref().expect("history").history.clone();
        let progress = ticket.progress(0);
        let mut writer = None;
        let mut signal = ticket.cancel.take().expect("single download owner");
        let copy = async {
            let stage = job.download.as_mut().expect("download checkpoint");
            self.check_resolved_file(&stage.resolved)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            if job.row.phase != Phase::Copying {
                let account = manager.execution_identity(&lease).await?;
                if account.username != stage.account
                    || stage.system
                        != account
                            .system
                            .map(|(kind, digest)| format!("{kind}:{digest}"))
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            let file = stage.open_owned()?;
            let n = file.metadata()?.len();
            let path = &job.row.path;
            let hash = remote_hash(manager, &lease, path).await;
            if stage.source.is_some() && stage.source.as_ref() != hash.as_ref().ok()
                || n > 0 && stage.source.is_none()
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if let Ok(hash) = hash {
                stage.source = Some(hash);
            }
            let sftp = manager.open_sftp(&lease).await?;
            job.row.total = Some(sftp.regular_size(path).await?);
            let mut file = tokio::fs::File::from_std(file);
            let digest = hash_prefix(&mut file, n).await?;
            if n > 0 {
                let local = format!("{:x}", digest.clone().finalize());
                let remote = super::file_transfer::prefix_hash(manager, &lease, path, n).await?;
                if remote != local {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            job.row.bytes = n;
            let stage = job.download.as_ref().unwrap();
            ticket
                .save(&job, Phase::Copying, None)
                .map_err(io::Error::other)?;
            let mut sink = DownloadWriter {
                file,
                digest,
                progress,
            };
            sink.progress.bytes = n;
            writer = Some(sink);
            let sink = writer.as_mut().unwrap();
            let size = sftp.download_from(path, n, sink).await?;
            sink.file.sync_all().await?;
            let _ = sftp.close().await;
            let sha256 = sink.digest.clone().finalize();
            if stage
                .source
                .as_ref()
                .is_some_and(|hash| *hash != format!("{sha256:x}"))
                || Some(size) != job.row.total
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.check_resolved_file(&stage.resolved)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            job.download.as_mut().unwrap().digest = Some(sha256.into());
            Ok::<_, io::Error>(())
        };
        let result = tokio::select! {
            biased;
            stop=&mut signal=>Err(stop.unwrap_or(Stop::Pause)),
            result=copy=>{signal.close();match signal.try_recv(){Ok(stop)=>Err(stop),Err(_)=>Ok(result)}}
        };
        if let Some(mut sink) = writer {
            if sink.file.flush().await.is_ok() && sink.file.sync_all().await.is_ok() {
                job.row.bytes = sink.progress.bytes;
            }
        }
        let stage = job.download.as_ref().unwrap();
        let db_error = |_: String| failure("Could not save the transfer checkpoint.");
        match result {
            Err(Stop::Cancel) => {
                stage.discard().map_err(|e| failure(&e))?;
                ticket
                    .store
                    .discard(&job.row.id)
                    .map_err(|_| failure("Could not clear the cancelled download."))?;
                return Err(FileOpenFailure::new(
                    FileOpenStage::Access,
                    "download_cancelled",
                    "Download cancelled.",
                ));
            }
            Err(Stop::Pause) => {
                ticket.save(&job, Phase::Paused, None).map_err(db_error)?;
                return Err(failure("Download paused. Resume in Transfers."));
            }
            Ok(Err(error)) => {
                let closed = super::file_transfer::disconnected(&error)
                    || manager.validate(&lease).await.is_err();
                let (phase, msg) = if closed {
                    (Phase::Waiting, "Waiting for the original SSH connection.")
                } else {
                    (Phase::Attention,match error.kind(){
                        io::ErrorKind::InvalidData=>"Source or partial file changed, or its checksum cannot be verified. Cancel and download again.",
                        io::ErrorKind::NotFound=>"The remote or partial file is missing.",
                        io::ErrorKind::PermissionDenied=>"Cannot read the source or write the download.",
                        io::ErrorKind::TimedOut=>"Download stalled. Resume in Transfers.",
                        _=>"Could not download this file. Check the connection and destination."
                    })
                };
                ticket.save(&job, phase, Some(msg)).map_err(db_error)?;
                return Err(failure(msg));
            }
            Ok(Ok(())) => {}
        }
        let mut record = stage.record(&job)?;
        let file = stage
            .open_owned()
            .map_err(|_| failure("The download file changed."))?;
        ticket
            .save(&job, Phase::Publishing, None)
            .map_err(db_error)?;
        let staging = stage.staging.clone();
        let path = stage.path.clone();
        let automatic = stage.automatic;
        let (ticket, job, saved) = tokio::task::spawn_blocking(move || {
            let saved = (|| {
                let temp = tempfile::NamedTempFile::from_parts(
                    file,
                    tempfile::TempPath::try_from_path(staging)?,
                );
                let path = publish(temp, path, automatic, |candidate| {
                    job.download.as_mut().expect("download stage").path = candidate.to_owned();
                    ticket
                        .save(&job, Phase::Publishing, None)
                        .map_err(io::Error::other)
                })?;
                record.local_path = path.to_str().ok_or(io::ErrorKind::InvalidData)?.to_owned();
                std::fs::File::open(path.parent().unwrap())?.sync_all()?;
                history.record(record.clone()).map_err(io::Error::other)?;
                Ok::<_, io::Error>(record)
            })();
            (ticket, job, saved)
        })
        .await
        .map_err(|_| failure("Could not confirm publication. Check the local file."))?;
        match saved {
            Ok(record) => Ok(record),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                ticket
                    .store
                    .discard(&job.row.id)
                    .map_err(|_| failure("Could not clear the failed download."))?;
                Err(FileOpenFailure::new(
                    FileOpenStage::Access,
                    "download_exists",
                    "A file already exists there. Choose a different name.",
                ))
            }
            _ => {
                let msg = "Could not confirm publication. Check the local file.";
                ticket
                    .save(&job, Phase::CheckResult, Some(msg))
                    .map_err(db_error)?;
                Err(failure(msg))
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct DownloadStage {
    resolved: ResolvedFile,
    path: PathBuf,
    automatic: bool,
    staging: PathBuf,
    dev: u64,
    ino: u64,
    account: String,
    system: Option<String>,
    session: Option<Session>,
    source: Option<String>,
    digest: Option<[u8; 32]>,
}

pub(super) fn open_staging(staging: &Path, dev: u64, ino: u64) -> io::Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(staging)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.dev() != dev
        || meta.ino() != ino
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

impl DownloadStage {
    fn open_owned(&self) -> io::Result<std::fs::File> {
        open_staging(&self.staging, self.dev, self.ino)
    }
    pub fn discard(&self) -> Result<(), String> {
        match self.open_owned() {
            Ok(_) => std::fs::remove_file(&self.staging)
                .map_err(|_| "Cannot remove download staging file.".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("The partial file changed. It was left untouched.".into()),
        }
    }
    fn record(&self, job: &Job) -> Result<FileDownloadRecord, FileOpenFailure> {
        let invalid = || {
            FileOpenFailure::new(
                FileOpenStage::Access,
                "invalid_stage",
                "Invalid download record.",
            )
        };
        Ok(FileDownloadRecord {
            download_id: job.row.id.clone(),
            created_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .try_into()
                .unwrap_or(i64::MAX),
            target_id: job.row.target_id.clone(),
            account: self.account.clone(),
            system_identity: self.system.clone(),
            remote_path: job.row.path.clone(),
            local_path: self.path.to_str().ok_or_else(invalid)?.into(),
            size_bytes: job.row.bytes.try_into().map_err(|_| invalid())?,
            sha256: self.digest.ok_or_else(invalid)?,
            codex_session: self.session.clone().map(Into::into),
        })
    }
    pub async fn check_result(&self, job: &Job, service: &ResourceService) -> Result<(), String> {
        let record = self.record(job).map_err(|e| e.message)?;
        let path = self.path.clone();
        let (self_ino, self_dev) = (self.ino, self.dev);
        let history = service.downloads.as_ref().unwrap().history.clone();
        tokio::task::spawn_blocking(move || {
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)?;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.ino() != self_ino || meta.dev() != self_dev {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut digest = Sha256::new();
            std::io::copy(&mut file, &mut digest)?;
            if digest.finalize()[..] != record.sha256 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            history.record(record).map_err(io::Error::other)
        })
        .await
        .map_err(|_| "Could not check the result.")?
        .map_err(|_| "Unconfirmed file. Check the local directory. Nothing was overwritten.".into())
    }
}

pub(super) async fn hash_prefix(file: &mut tokio::fs::File, n: u64) -> io::Result<Sha256> {
    let mut digest = Sha256::new();
    let mut remain = n;
    let mut buf = vec![0; 65536];
    while remain > 0 {
        let count = file.read(&mut buf[..remain.min(65536) as usize]).await?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        digest.update(&buf[..count]);
        remain -= count as u64;
    }
    Ok(digest)
}

struct DownloadWriter {
    file: tokio::fs::File,
    digest: Sha256,
    progress: Progress,
}

impl AsyncWrite for DownloadWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.file).poll_write(cx, bytes) {
            Poll::Ready(Ok(count)) => {
                self.digest.update(&bytes[..count]);
                self.progress.advance(count);
                Poll::Ready(Ok(count))
            }
            result => result,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.file).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.file).poll_shutdown(cx)
    }
}


