//! A single reservation covers replay, cancellation and the publication fence.
use super::{ResourceService, file_download::DownloadStage, file_upload::NotificationControl};
use crate::services::application_state::ApplicationStatePublisher;
use polar_station_protocol::{ApplicationStateApiV1, FileBrowserResultV1};
use polar_station_resources::{TransferPhase as Phase, TransferRow};
use polar_station_store_sqlite::SqliteFileTransfers;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

const UNAVAILABLE: &str = "Transfer history is unavailable.";
const FINISHED: &str = "This transfer finished or is being published. Check History.";

#[derive(Serialize, Deserialize)]
pub(super) struct Job {
    pub row: TransferRow,
    pub download: Option<Box<DownloadStage>>,
    #[serde(default)]
    pub remote_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobile: Option<Box<super::mobile_incoming::MobileStage>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    Pause,
    Cancel,
}

struct Active {
    browser: Option<polar_station_resources::TransferView>,
    finished: Option<Instant>,
    signal: Option<oneshot::Sender<Stop>>,
    bytes: u64,
}
#[derive(Default, Clone)]
pub(super) struct Transfers(Arc<Mutex<HashMap<String, Active>>>);

pub(super) struct Transfer {
    registry: Transfers,
    id: String,
    pub cancel: Option<oneshot::Receiver<Stop>>,
    pub store: SqliteFileTransfers,
    pub events: ApplicationStatePublisher,
}

impl Transfers {
    fn reserve(&self, id: &str) -> Result<oneshot::Receiver<Stop>, String> {
        let mut active = self.0.lock().expect("transfer registry");
        let std::collections::hash_map::Entry::Vacant(slot) = active.entry(id.into()) else {
            return Err("This transfer is already running.".into());
        };
        let (signal, rx) = oneshot::channel();
        slot.insert(Active {
            browser: None,
            finished: None,
            signal: Some(signal),
            bytes: 0,
        });
        Ok(rx)
    }
    fn stop(&self, id: &str, stop: Stop) -> Result<bool, String> {
        let mut active = self.0.lock().expect("transfer registry");
        let Some(job) = active.get_mut(id) else {
            return Ok(false);
        };
        if job.finished.is_some() && stop == Stop::Cancel {
            active.remove(id);
            return Ok(true);
        }
        if job.browser.is_some() && stop != Stop::Cancel {
            return Err(FINISHED.into());
        }
        if job.signal.take().is_some_and(|s| s.send(stop).is_ok()) {
            Ok(true)
        } else {
            Err(FINISHED.into())
        }
    }
}

pub(super) struct Progress {
    registry: Transfers,
    id: String,
    events: ApplicationStatePublisher,
    last: Instant,
    pub bytes: u64,
}
impl Progress {
    pub fn advance(&mut self, n: usize) {
        self.bytes += n as u64;
        if self.last.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last = Instant::now();
        if let Some(active) = self
            .registry
            .0
            .lock()
            .expect("transfer registry")
            .get_mut(&self.id)
        {
            active.bytes = self.bytes;
        }
        self.events.publish(ApplicationStateApiV1::ResourcesV1);
    }
}

pub(super) enum BrowserProgress {
    Running,
    Finished,
    Moved,
}

impl Transfer {
    // Browser jobs never own a resumable upload or download record. Keep a bounded
    // set of receipts until dismissed, including after the initiating Pane closes.
    pub(super) fn browser_update(
        &self,
        path: &str,
        host: &str,
        note: String,
        state: BrowserProgress,
    ) {
        let done = !matches!(state, BrowserProgress::Running);
        let mut active = self.registry.0.lock().expect("transfer registry");
        if let Some(item) = active.get_mut(&self.id) {
            let mut view = polar_station_resources::TransferView::from(TransferRow {
                id: self.id.clone(),
                target_id: host.into(),
                path: path.into(),
                upload: false,
                phase: if done {
                    Phase::Attention
                } else {
                    Phase::Copying
                },
                bytes: item.bytes,
                total: None,
                message: Some(note),
            });
            view.pause = false;
            view.resume = false;
            view.cancel = !done;
            view.dismiss = done;
            view.clear_cut = matches!(state, BrowserProgress::Moved);
            item.browser = Some(view);
            if done {
                item.signal = None;
                item.finished = Some(Instant::now());
            }
        }
        if done {
            let mut old: Vec<_> = active
                .iter()
                .filter_map(|(id, a)| a.finished.map(|t| (t, id.clone())))
                .collect();
            old.sort_unstable();
            for (_, id) in old.into_iter().rev().skip(16) {
                active.remove(&id);
            }
        }
        drop(active);
        self.notify();
    }
    pub fn progress(&self, bytes: u64) -> Progress {
        Progress {
            registry: self.registry.clone(),
            id: self.id.clone(),
            events: self.events.clone(),
            last: Instant::now(),
            bytes,
        }
    }
    pub fn save(&self, job: &Job, phase: Phase, message: Option<&str>) -> Result<(), String> {
        let phase = serde_json::to_value(phase).map_err(|_| UNAVAILABLE)?;
        self.store
            .update(
                &self.id,
                serde_json::to_string(job).map_err(|_| UNAVAILABLE)?,
                phase.as_str().ok_or(UNAVAILABLE)?.into(),
                message.map(str::to_owned),
            )
            .map_err(|_| UNAVAILABLE)?;
        self.notify();
        Ok(())
    }
    pub fn notify(&self) {
        self.events.publish(ApplicationStateApiV1::ResourcesV1);
    }
}
impl Drop for Transfer {
    fn drop(&mut self) {
        let mut active = self.registry.0.lock().expect("transfer registry");
        if !active
            .get(&self.id)
            .is_some_and(|item| item.finished.is_some())
        {
            active.remove(&self.id);
        }
        drop(active);
        self.notify();
    }
}

pub(super) async fn prefix_hash(
    manager: &polar_ssh::SshConnectionManager,
    lease: &polar_ssh::SshConnectionLease,
    path: &str,
    n: u64,
) -> io::Result<String> {
    let script = super::file_upload::checksum_range(path, Some(n));
    run_checksum(manager, lease, &script).await
}

pub(super) async fn remote_hash(
    manager: &polar_ssh::SshConnectionManager,
    lease: &polar_ssh::SshConnectionLease,
    path: &str,
) -> io::Result<String> {
    run_checksum(manager, lease, &super::file_upload::checksum_command(path)).await
}
async fn run_checksum(
    manager: &polar_ssh::SshConnectionManager,
    lease: &polar_ssh::SshConnectionLease,
    command: &str,
) -> io::Result<String> {
    let output = manager
        .exec(lease, command, Duration::from_secs(60), 512)
        .await
        .map_err(io::Error::other)?;
    if !matches!(output.exit, polar_ssh::SshCommandExit::Code(0))
        || output.stdout.len() != 64
        || !output.stdout.iter().all(u8::is_ascii_hexdigit)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_ascii_lowercase())
}

pub(super) fn disconnected(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::NotConnected
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
    )
}

impl ResourceService {
    pub(super) fn reserve(&self, id: &str) -> Result<Transfer, String> {
        let d = self.downloads.as_ref().ok_or(UNAVAILABLE)?;
        Ok(Transfer {
            cancel: Some(d.transfers.reserve(id)?),
            registry: d.transfers.clone(),
            id: id.into(),
            store: SqliteFileTransfers(d.database.clone()),
            events: self.state_events.clone(),
        })
    }

    pub(super) fn jobs(&self) -> Result<Vec<Job>, String> {
        let d = self.downloads.as_ref().ok_or(UNAVAILABLE)?;
        let saved = SqliteFileTransfers(d.database.clone())
            .list()
            .map_err(|_| UNAVAILABLE)?;
        saved
            .into_iter()
            .map(|item| {
                let mut job: Job = serde_json::from_str(&item.payload).map_err(|_| UNAVAILABLE)?;
                job.row.phase =
                    serde_json::from_value(item.phase.into()).map_err(|_| UNAVAILABLE)?;
                job.row.message = item.message;
                Ok(job)
            })
            .collect()
    }

    pub(super) fn transfer_rows(&self) -> Result<FileBrowserResultV1, String> {
        let jobs = self.jobs()?;
        let active = self
            .downloads
            .as_ref()
            .ok_or(UNAVAILABLE)?
            .transfers
            .0
            .lock()
            .expect("transfer registry");
        let rows = jobs
            .into_iter()
            .map(|mut job| {
                if let Some(live) = active.get(&job.row.id) {
                    job.row.bytes = job.row.bytes.max(live.bytes);
                }
                let mobile = job.mobile.is_some();
                let mut view = polar_station_resources::TransferView::from(job.row);
                if mobile && view.resume {
                    view.resume = false;
                    view.row.message = Some("Resume on the original paired device.".into());
                }
                view
            })
            .chain(active.values().filter_map(|v| {
                v.browser.clone().map(|mut row| {
                    row.row.bytes = v.bytes;
                    row
                })
            }))
            .collect();
        Ok(FileBrowserResultV1::Transfers { rows })
    }

    pub(super) async fn stop_transfer(
        &self,
        id: String,
        stop: Stop,
    ) -> Result<FileBrowserResultV1, String> {
        if self
            .downloads
            .as_ref()
            .ok_or(UNAVAILABLE)?
            .transfers
            .stop(&id, stop)?
        {
            self.state_events
                .publish(ApplicationStateApiV1::ResourcesV1);
            return Ok(FileBrowserResultV1::Closed);
        }
        let ticket = self.reserve(&id)?;
        let job = self
            .jobs()?
            .into_iter()
            .find(|j| j.row.id == id)
            .ok_or(FINISHED)?;
        if !job.row.phase.can_resume() {
            return Err(FINISHED.into());
        }
        if stop == Stop::Pause {
            ticket.save(&job, Phase::Paused, None)?;
        } else if let Some(mobile) = &job.mobile {
            mobile.discard()?;
            ticket.store.discard(&id).map_err(|_| UNAVAILABLE)?;
        } else if let Some(download) = &job.download {
            download.discard()?;
            ticket.store.discard(&id).map_err(|_| UNAVAILABLE)?;
        } else {
            self.discard_upload(&job).await?;
        }
        Ok(FileBrowserResultV1::Closed)
    }

    pub(super) async fn continue_transfer(
        &self,
        id: String,
        automatic: bool,
        check: bool,
        codex: Option<NotificationControl>,
    ) -> Result<FileBrowserResultV1, String> {
        let ticket = self.reserve(&id)?;
        let job = self
            .jobs()?
            .into_iter()
            .find(|j| j.row.id == id)
            .ok_or(FINISHED)?;
        if check {
            if job.row.phase != Phase::CheckResult {
                return Err(FINISHED.into());
            }
            if let Some(mobile) = &job.mobile {
                mobile.check(self).await?;
            } else if let Some(stage) = &job.download {
                stage.check_result(&job, self).await?;
            } else {
                self.check_publication(&job, codex).await?;
            }
        } else {
            if !job.row.phase.can_resume() || (automatic && job.row.phase != Phase::Waiting) {
                return Err(FINISHED.into());
            }
            if job.mobile.is_some() {
                return Err("Resume on the original paired device.".into());
            }
            let Some(manager) = &self.candidate_ssh else {
                return Err("SSH is unavailable.".into());
            };
            let Some(target) = self
                .target_registry
                .as_ref()
                .and_then(|r| r.get(&job.row.target_id))
            else {
                return Err("Host unavailable.".into());
            };
            let Some(lease) = target.connected_file_lease(manager).await else {
                return Err("Reconnect to the original host first.".into());
            };
            ticket.save(&job, Phase::Verifying, None)?;
            let worker = self.file_worker();
            tokio::spawn(async move {
                if job.download.is_some() {
                    let _ = worker.copy_stage(ticket, job, lease).await;
                } else if let Err(error) = worker.resume_upload(ticket, job, lease, codex).await {
                    tracing::warn!(%error,"Could not resume upload");
                }
            });
        }
        Ok(FileBrowserResultV1::Closed)
    }

    pub fn start_transfer_recovery(
        &self,
        codex: Option<NotificationControl>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let mut changes = self.candidate_ssh.as_ref()?.subscribe_status_changes();
        let worker = self.file_worker();
        Some(tokio::spawn(async move {
            let mut target = None;
            loop {
                if let Ok(jobs) = worker.jobs() {
                    for job in jobs.into_iter().filter(|j| {
                        j.mobile.is_none()
                            && j.row.phase == Phase::Waiting
                            && target.as_ref().is_none_or(|id| id == &j.row.target_id)
                    }) {
                        let _ = worker
                            .continue_transfer(job.row.id, true, false, codex.clone())
                            .await;
                    }
                }
                target = loop {
                    use tokio::sync::broadcast::error::RecvError;
                    match changes.recv().await {
                        Ok(change)
                            if change.status == polar_ssh::SshConnectionStatus::Connected =>
                        {
                            break Some(change.target_id);
                        }
                        Ok(_) => continue,
                        Err(RecvError::Lagged(_)) => break None,
                        Err(RecvError::Closed) => return,
                    }
                };
            }
        }))
    }
}


