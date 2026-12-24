//! Prepare an existing local copy or a private incoming file. Never resolve an
//! SFTP client path on the Host filesystem.
use super::{file_download, ResourceService};
use polar_station_protocol::{
    mobile_file_wire::*, mobile_wire::MobileAuthorizationV1, ExecutionTarget,
};
use polar_station_store_sqlite::{ActiveMobileGrant, FileReceivedRecord};
use sha2::Digest;
use std::{
    io,
    path::{Path, PathBuf},
};
use tokio::{
    fs::File,
    io::AsyncSeekExt,
};

pub struct PreparedFile {
    pub ready: MobileFileReadyV1,
    pub file: File,
    pub digest: sha2::Sha256,
    pub incoming: Option<Incoming>,
}

pub use super::mobile_incoming::Incoming;

impl ResourceService {
    pub async fn prepare_mobile_file(
        &self,
        grant: &ActiveMobileGrant,
        request: MobileFileRequestV1,
    ) -> io::Result<PreparedFile> {
        let auth: MobileAuthorizationV1 = serde_json::from_str(&grant.authorization)?;
        if !auth.validate() || !auth.read.contains(&ExecutionTarget::local()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let downloads = self.downloads.clone().ok_or(io::ErrorKind::Unsupported)?;
        match request {
            MobileFileRequestV1::Receive {
                name,
                platform,
                resume,
                version,
            } => {
                if !auth.write.contains(&ExecutionTarget::local()) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                polar_station_resources::validate_file_name(&name)
                    .map_err(|_| io::ErrorKind::InvalidInput)?;
                let record = FileReceivedRecord {
                    receipt_id: polar_identity::generation::new_uuid_v7().to_string(),
                    created_unix_ms: 0,
                    device_id: grant.device_node_id.clone(),
                    device_name: grant
                        .device_name
                        .clone()
                        .unwrap_or_else(|| grant.device_node_id.clone()),
                    platform: match platform {
                        MobileFilePlatformV1::Ios => "ios",
                        MobileFilePlatformV1::Android => "android",
                    }
                    .into(),
                    local_path: String::new(),
                    size_bytes: i64::try_from(version.size)
                        .map_err(|_| io::ErrorKind::InvalidInput)?,
                    sha256: version.sha256,
                };
                self.receive_mobile(grant, record, name, version, resume)
                    .await
            }
            MobileFileRequestV1::Open {
                source,
                cached,
                partial,
            } => {
                #[cfg(feature = "codex-control")]
                let prepared = source.clone();
                let (id, path) = match source {
                    MobileFileSourceV1::Browse { snapshot, name } => {
                        let file = self.checked_browser_file(&snapshot, &name, &auth).await?;
                        if file.source.origin.execution_target_id == "local" {
                            (snapshot, PathBuf::from(file.reference.path))
                        } else {
                            let row = self.mobile_download(&auth, &file).await?;
                            (row.download_id, PathBuf::from(row.local_path))
                        }
                    }
                    MobileFileSourceV1::Received { receipt_id } => {
                        tokio::task::spawn_blocking(move || -> io::Result<_> {
                            let row = downloads
                                .history
                                .received(&receipt_id)
                                .map_err(io::Error::other)?
                                .ok_or(io::ErrorKind::NotFound)?;
                            Ok((receipt_id, PathBuf::from(row.local_path)))
                        })
                        .await??
                    }
                    MobileFileSourceV1::Download { download_id } => {
                        tokio::task::spawn_blocking(move || -> io::Result<_> {
                            let row = downloads
                                .history
                                .get(&download_id)
                                .map_err(io::Error::other)?
                                .ok_or(io::ErrorKind::NotFound)?;
                            if !auth.read.iter().any(|t| t.as_str() == row.target_id) {
                                return Err(io::ErrorKind::PermissionDenied.into());
                            }
                            Ok((download_id, PathBuf::from(row.local_path)))
                        })
                        .await??
                    }
                };
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or(io::ErrorKind::InvalidData)?
                    .to_owned();
                let mut file = File::options()
                    .read(true)
                    .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                    .open(path)
                    .await?;
                let metadata = file.metadata().await?;
                if !metadata.is_file() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let size = metadata.len();
                let sha256 = file_download::hash_prefix(&mut file, size)
                    .await?
                    .finalize()
                    .into();
                file.rewind().await?;
                let version = MobileFileVersionV1 { size, sha256 };
                let mut digest = sha2::Sha256::new();
                let mut prefix = None;
                if let Some(candidate) = partial.filter(|part| {
                    let hash: sha2::digest::Output<sha2::Sha256> = version.sha256.into();
                    cached != Some(version)
                        && part.version_sha256 == format!("{hash:x}")
                        && (1..=size).contains(&part.bytes.size)
                }) {
                    let measured =
                        file_download::hash_prefix(&mut file, candidate.bytes.size).await?;
                    if <[u8; 32]>::from(measured.clone().finalize()) == candidate.bytes.sha256 {
                        digest = measured;
                        prefix = Some(candidate.bytes);
                    } else {
                        file.rewind().await?;
                    }
                }
                Ok(PreparedFile {
                    file,
                    digest,
                    incoming: None,
                    ready: MobileFileReadyV1 {
                        id,
                        name,
                        version,
                        unchanged: cached == Some(version),
                        prefix,
                        #[cfg(feature = "codex-control")]
                        preview_token: downloads.previews.lock().await.issue(grant, &prepared),
                        #[cfg(not(feature = "codex-control"))]
                        preview_token: None,
                    },
                })
            }
        }
    }
}

impl ResourceService {
    /// Only expose local copies. Uploaded rows point to a remote destination.
    pub async fn mobile_history(
        &self,
        grant: &ActiveMobileGrant,
        request: MobileFileHistoryV1,
    ) -> io::Result<MobileFilePageV1> {
        use polar_station_resources::{DownloadCursor, HistoryKind};
        use polar_station_store_sqlite::FileTransferRecord;
        let auth: MobileAuthorizationV1 = serde_json::from_str(&grant.authorization)?;
        if !auth.validate() || !auth.read.contains(&ExecutionTarget::local()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let history = self
            .downloads
            .as_ref()
            .ok_or(io::ErrorKind::Unsupported)?
            .history
            .clone();
        let device = grant.device_node_id.clone();
        tokio::task::spawn_blocking(move || {
            const PAGE: usize = 20;
            // A busy Host can move this upload off page one before the refresh.
            let receipt_name = match request.receipt_id {
                Some(id) => history
                    .received(&id)
                    .map_err(io::Error::other)?
                    .filter(|row| row.device_id == device)
                    .map(|row| history_name(&row.local_path))
                    .transpose()?,
                None => None,
            };
            let mut cursor = request.before;
            let mut entries = Vec::new();
            loop {
                let rows = history
                    .history_page(
                        cursor.take().map(DownloadCursor::into_order_key),
                        (PAGE + 1) as u16,
                    )
                    .map_err(io::Error::other)?;
                let more = rows.len() > PAGE;
                for row in rows.into_iter().take(PAGE) {
                    let (source, name, origin, size) = match row {
                        FileTransferRecord::Received(r) => {
                            cursor = Some(DownloadCursor {
                                created_unix_ms: r.created_unix_ms,
                                download_id: r.receipt_id.clone(),
                                kind: HistoryKind::Received,
                            });
                            let platform = if r.platform == "ios" {
                                "iOS"
                            } else {
                                "Android"
                            };
                            (
                                MobileFileSourceV1::Received {
                                    receipt_id: r.receipt_id,
                                },
                                r.local_path,
                                format!("Received · {platform} · {}", r.device_name),
                                r.size_bytes,
                            )
                        }
                        FileTransferRecord::Download(r) => {
                            cursor = Some(DownloadCursor {
                                created_unix_ms: r.created_unix_ms,
                                download_id: r.download_id.clone(),
                                kind: HistoryKind::Download,
                            });
                            if !auth.read.iter().any(|t| t.as_str() == r.target_id) {
                                continue;
                            }
                            (
                                MobileFileSourceV1::Download {
                                    download_id: r.download_id,
                                },
                                r.local_path,
                                r.target_id,
                                r.size_bytes,
                            )
                        }
                        FileTransferRecord::Upload(time, r) => {
                            cursor = Some(DownloadCursor {
                                created_unix_ms: time,
                                download_id: r.id,
                                kind: HistoryKind::Upload,
                            });
                            continue;
                        }
                    };
                    entries.push(MobileFileEntryV1 {
                        source,
                        name: history_name(&name)?,
                        origin,
                        size,
                    });
                }
                if !more || !entries.is_empty() {
                    let next = cursor.filter(|_| more);
                    return Ok(MobileFilePageV1 {
                        entries,
                        next,
                        receipt_name,
                    });
                }
            }
        })
        .await?
    }
}

impl ResourceService {
    async fn mobile_download(
        &self,
        auth: &MobileAuthorizationV1,
        file: &polar_station_resources::ResolvedFile,
    ) -> io::Result<polar_station_store_sqlite::FileDownloadRecord> {
        if !auth.write.contains(&ExecutionTarget::local())
            || file.source.origin.execution_target_id == "local"
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.download_file(file, None)
            .await
            .map_err(|e| io::Error::other(e.message))
    }

    pub async fn mobile_browser(
        &self,
        grant: &ActiveMobileGrant,
        request: MobileFileBrowserV1,
    ) -> io::Result<polar_station_protocol::FileBrowserResultV1> {
        use polar_station_protocol::FileBrowserResultV1;
        use polar_station_resources::RemoteFileLocation;
        let auth: MobileAuthorizationV1 = serde_json::from_str(&grant.authorization)?;
        if !auth.validate() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let allowed = |id: &str| auth.read.iter().any(|target| target.as_str() == id);
        use polar_station_resources::FileAction;
        let writable = |id: &str| auth.write.iter().any(|t| t.as_str() == id);
        let permitted = |id: &str, action: FileAction| {
            allowed(id)
                && action != FileAction::Trash
                && (writable(id)
                    || matches!(
                        action,
                        FileAction::Copy | FileAction::CalculateSize | FileAction::Properties
                    ))
        };
        match request {
            MobileFileBrowserV1::Manage { command } => {
                if !permitted(&command.location.target_id, command.action) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                command
                    .validate()
                    .map_err(|_| io::ErrorKind::InvalidInput)?;
                self.manage_files(*command).await.map_err(io::Error::other)
            }
            MobileFileBrowserV1::Transfers
            | MobileFileBrowserV1::Pause { .. }
            | MobileFileBrowserV1::Cancel { .. }
            | MobileFileBrowserV1::Continue { .. }
            | MobileFileBrowserV1::Check { .. } => {
                use super::file_transfer::Stop;
                use MobileFileBrowserV1 as Action;
                let local = allowed("local") && writable("local");
                let jobs = self.jobs().map_err(io::Error::other)?;
                // Never expose desktop upload targets or another device's
                // partial receipt. A remote download requires read access.
                let jobs = jobs
                    .iter()
                    .filter(|j| {
                        local
                            && (j.mobile.as_ref().is_some_and(|m| m.belongs(grant))
                                || (j.download.is_some() && allowed(&j.row.target_id)))
                    })
                    .map(|j| (&j.row.id, j))
                    .collect::<std::collections::HashMap<_, _>>();
                let FileBrowserResultV1::Transfers { mut rows } =
                    self.transfer_rows().map_err(io::Error::other)?
                else {
                    unreachable!()
                };
                rows.retain_mut(|row| {
                    if let Some(job) = jobs.get(&row.row.id) {
                        if job.mobile.is_some() {
                            row.resume = row.row.phase.can_resume();
                        }
                        return true;
                    }
                    row.row.id.starts_with("fm-")
                        && allowed(&row.row.target_id)
                        && writable(&row.row.target_id)
                });
                let id = match &request {
                    Action::Pause { id }
                    | Action::Cancel { id }
                    | Action::Continue { id }
                    | Action::Check { id } => id,
                    _ => return Ok(FileBrowserResultV1::Transfers { rows }),
                };
                let row = rows
                    .iter()
                    .find(|r| r.row.id == *id)
                    .ok_or(io::ErrorKind::PermissionDenied)?;
                match request {
                    Action::Pause { id } if row.pause => self.stop_transfer(id, Stop::Pause).await,
                    Action::Cancel { id } if row.cancel || row.dismiss => {
                        self.stop_transfer(id, Stop::Cancel).await
                    }
                    Action::Continue { id } if !row.row.upload && row.resume => {
                        self.continue_transfer(id, false, false, None).await
                    }
                    Action::Check { id } if row.check => {
                        self.continue_transfer(id, false, true, None).await
                    }
                    _ => return Err(io::ErrorKind::InvalidInput.into()),
                }
                .map_err(io::Error::other)
            }
            MobileFileBrowserV1::Targets => {
                let mut hosts = self.file_browser_hosts();
                hosts.retain(|host| allowed(&host.id));
                for host in &mut hosts {
                    host.actions.retain(|action| permitted(&host.id, *action));
                }
                let recent = if allowed("local") {
                    std::env::var("HOME").ok().map(|path| RemoteFileLocation {
                        target_id: "local".into(),
                        path,
                    })
                } else {
                    None
                };
                Ok(FileBrowserResultV1::Hosts {
                    hosts,
                    recent,
                    orders: polar_station_resources::DirectoryOrder::choices(),
                })
            }
            MobileFileBrowserV1::List { browse } => {
                let query = browse.navigate().map_err(|_| io::ErrorKind::InvalidInput)?;
                query
                    .location
                    .validate_browser()
                    .map_err(|_| io::ErrorKind::InvalidInput)?;
                if !allowed(&query.location.target_id) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                self.browse_query(query, 32, false)
                    .await
                    .map_err(io::Error::other)
            }
            MobileFileBrowserV1::Download { snapshot, name } => {
                let file = self.checked_browser_file(&snapshot, &name, &auth).await?;
                let row = self.mobile_download(&auth, &file).await?;
                Ok(FileBrowserResultV1::Downloaded {
                    download: super::file_browser::history_row(row),
                })
            }
        }
    }
}

fn history_name(path: &str) -> io::Result<String> {
    Ok(Path::new(path)
        .file_name()
        .ok_or(io::ErrorKind::InvalidData)?
        .to_string_lossy()
        .into_owned())
}


