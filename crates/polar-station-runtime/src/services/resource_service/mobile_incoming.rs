//! The existing transfer reservation owns each staged mobile receipt. There
//! is no SSH account, and only its original paired sender can supply bytes.
use super::file_transfer::{Job, Progress, Stop, Transfer};
use super::mobile_files::PreparedFile;
use super::{file_download, ResourceService};
use polar_station_protocol::mobile_file_wire::*;
use polar_station_resources::{TransferPhase as Phase, TransferRow};
use polar_station_store_sqlite::{ActiveMobileGrant, FileReceivedRecord, SqliteFileDownloads};
use sha2::Digest;
use std::{
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
};

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct MobileStage {
    grant: String,
    revision: u64,
    staged: PathBuf,
    dev: u64,
    ino: u64,
    destination: PathBuf,
    record: FileReceivedRecord,
}

impl MobileStage {
    pub(super) fn belongs(&self, grant: &ActiveMobileGrant) -> bool {
        self.grant == grant.grant_id
            && self.revision == grant.revision
            && self.record.device_id == grant.device_node_id
    }

    pub(super) fn discard(&self) -> Result<(), String> {
        match self.open() {
            Ok(_) => std::fs::remove_file(&self.staged)
                .map_err(|_| "Cannot remove the partial upload.".to_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("The partial upload changed. It was left untouched.".to_owned()),
        }
    }
    fn open(&self) -> io::Result<std::fs::File> {
        file_download::open_staging(&self.staged, self.dev, self.ino)
    }

    fn finish(&self, history: &SqliteFileDownloads) -> io::Result<()> {
        let mut record = self.record.clone();
        record.local_path = self
            .destination
            .to_str()
            .ok_or(io::ErrorKind::InvalidData)?
            .to_owned();
        record.created_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis() as i64;
        std::fs::File::open(
            self.destination
                .parent()
                .ok_or(io::ErrorKind::InvalidInput)?,
        )?
        .sync_all()?;
        history.record_received(record).map_err(io::Error::other)
    }

    pub(super) async fn check(&self, service: &ResourceService) -> Result<(), String> {
        let failed = "Unconfirmed upload. Check the History directory.";
        let mut file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.destination)
            .await
            .map_err(|_| failed)?;
        let meta = file.metadata().await.map_err(|_| failed)?;
        if !meta.is_file()
            || meta.dev() != self.dev
            || meta.ino() != self.ino
            || meta.len() != self.record.size_bytes as u64
            || <[u8; 32]>::from(
                file_download::hash_prefix(&mut file, meta.len())
                    .await
                    .map_err(|_| failed)?
                    .finalize(),
            ) != self.record.sha256
        {
            return Err(failed.into());
        }
        self.finish(&service.downloads.as_ref().ok_or(failed)?.history)
            .map_err(|_| failed.into())
    }
}

pub struct Incoming {
    ticket: Transfer,
    job: Job,
    progress: Progress,
    history: SqliteFileDownloads,
    closed: bool,
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        self.job.row.bytes = self.progress.bytes;
        if self.stop() == Some(Stop::Cancel) && self.discard().is_ok() {
            return;
        }
        let _ = self.ticket.save(
            &self.job,
            Phase::Paused,
            Some("Resume on the original paired device."),
        );
    }
}

impl Incoming {
    fn stage(&self) -> &MobileStage {
        self.job.mobile.as_ref().expect("mobile transfer")
    }
    fn stop(&mut self) -> Option<Stop> {
        self.ticket
            .cancel
            .as_mut()
            .and_then(|rx| rx.try_recv().ok())
    }
    fn discard(&mut self) -> io::Result<()> {
        self.stage().discard().map_err(io::Error::other)?;
        self.ticket
            .store
            .discard(&self.job.row.id)
            .map_err(io::Error::other)?;
        self.closed = true;
        Ok(())
    }
    pub fn reject(mut self) {
        let _ = self.discard();
    }
    pub fn wrote(&mut self, n: usize) -> io::Result<()> {
        self.progress.advance(n);
        self.check_stop()
    }
    fn check_stop(&mut self) -> io::Result<()> {
        match self.stop() {
            None => Ok(()),
            Some(stop) => {
                if stop == Stop::Cancel {
                    self.discard()?;
                }
                Err(io::ErrorKind::Interrupted.into())
            }
        }
    }

    pub async fn commit(mut self, mut file: File) -> io::Result<()> {
        file.flush().await?;
        file.sync_all().await?;
        let size = self.stage().record.size_bytes as u64;
        file.rewind().await?;
        if file.metadata().await?.len() != size
            || <[u8; 32]>::from(
                file_download::hash_prefix(&mut file, size)
                    .await?
                    .finalize(),
            ) != self.stage().record.sha256
        {
            self.discard()?;
            return Err(io::ErrorKind::InvalidData.into());
        }
        drop(file);
        if let Some(rx) = self.ticket.cancel.as_mut() {
            rx.close();
        }
        self.check_stop()?;
        tokio::task::spawn_blocking(move || {
            let file = self.stage().open()?;
            let destination = self.stage().destination.clone();
            self.job.row.bytes = size;
            self.ticket
                .save(&self.job, Phase::Publishing, None)
                .map_err(io::Error::other)?;
            self.closed = true;
            let result = (|| {
                let staged = tempfile::NamedTempFile::from_parts(
                    file,
                    tempfile::TempPath::try_from_path(self.stage().staged.clone())?,
                );
                file_download::publish(staged, destination, true, |candidate| {
                    self.job.mobile.as_mut().unwrap().destination = candidate.to_owned();
                    self.ticket
                        .save(&self.job, Phase::Publishing, None)
                        .map_err(io::Error::other)
                })?;
                self.stage().finish(&self.history)
            })();
            if result.is_err() {
                let _ = self.ticket.save(
                    &self.job,
                    Phase::CheckResult,
                    Some("Check the original History copy."),
                );
            }
            result
        })
        .await?
    }
}

impl ResourceService {
    pub(super) async fn receive_mobile(
        &self,
        grant: &ActiveMobileGrant,
        mut record: FileReceivedRecord,
        name: String,
        version: MobileFileVersionV1,
        resume: Option<String>,
    ) -> io::Result<PreparedFile> {
        let downloads = self.downloads.clone().ok_or(io::ErrorKind::Unsupported)?;
        if let Some(id) = resume.as_ref() {
            record.receipt_id = id.clone();
        }
        let id = record.receipt_id.clone();
        let ticket = self.reserve(&id).map_err(io::Error::other)?;
        let (job, file) = if resume.is_some() {
            let job = self
                .jobs()
                .map_err(io::Error::other)?
                .into_iter()
                .find(|j| j.row.id == id)
                .ok_or(io::ErrorKind::NotFound)?;
            let stage = job.mobile.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
            if !stage.belongs(grant)
                || !job.row.phase.can_resume()
                || job.row.path != name
                || stage.record.sha256 != version.sha256
                || stage.record.size_bytes != record.size_bytes
                || stage.record.platform != record.platform
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let file = stage.open()?;
            (job, file)
        } else {
            let destination =
                file_download::default_destination(&downloads.database, Path::new(&name))?;
            let temp = tempfile::Builder::new()
                .suffix(".part")
                .tempfile_in(destination.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            let m = temp.as_file().metadata()?;
            let job = Job {
                row: TransferRow {
                    id: id.clone(),
                    target_id: "local".into(),
                    path: name.clone(),
                    upload: true,
                    phase: Phase::Copying,
                    bytes: 0,
                    total: Some(version.size),
                    message: None,
                },
                download: None,
                remote_stage: None,
                mobile: Some(Box::new(MobileStage {
                    grant: grant.grant_id.clone(),
                    revision: grant.revision,
                    staged: temp.path().into(),
                    dev: m.dev(),
                    ino: m.ino(),
                    destination,
                    record,
                })),
            };
            ticket
                .store
                .create(&id, serde_json::to_string(&job)?)
                .map_err(io::Error::other)?;
            (job, temp.keep()?.0)
        };
        let mut file = File::from_std(file);
        let offset = file.metadata().await?.len();
        let mut incoming = Incoming {
            progress: ticket.progress(offset),
            ticket,
            job,
            history: downloads.history,
            closed: false,
        };
        if offset > version.size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let digest = file_download::hash_prefix(&mut file, offset).await?;
        let prefix = resume.map(|_| MobileFileVersionV1 {
            size: offset,
            sha256: digest.clone().finalize().into(),
        });
        incoming.job.row.bytes = offset;
        incoming
            .ticket
            .save(&incoming.job, Phase::Copying, None)
            .map_err(io::Error::other)?;
        Ok(PreparedFile {
            file,
            digest,
            ready: MobileFileReadyV1 {
                id,
                name,
                version,
                unchanged: false,
                prefix,
                preview_token: None,
            },
            incoming: Some(incoming),
        })
    }
}
