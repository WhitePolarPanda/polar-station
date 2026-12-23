//! Prepare an existing local copy or a private incoming file. Never resolve an
//! SFTP client path on the Host filesystem.
use super::{file_download, ResourceService};
use polar_station_protocol::{
    mobile_file_wire::*, mobile_wire::MobileAuthorizationV1, ExecutionTarget,
};
use polar_station_store_sqlite::{ActiveMobileGrant, FileReceivedRecord, SqliteFileDownloads};
use sha2::Digest;
use std::{
    io,
    path::{Path, PathBuf},
};
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
};

pub struct PreparedFile {
    pub ready: MobileFileReadyV1,
    pub file: File,
    pub incoming: Option<Incoming>,
}

pub struct Incoming {
    staged: tempfile::NamedTempFile,
    destination: PathBuf,
    history: SqliteFileDownloads,
    record: FileReceivedRecord,
}

impl Incoming {
    /// A successful SFTP CLOSE acknowledges publication and durable History.
    pub async fn commit(mut self, mut file: File) -> io::Result<()> {
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        tokio::task::spawn_blocking(move || {
            let path = file_download::publish(self.staged, self.destination, true, |_| Ok(()))?;
            self.record.local_path = path
                .into_os_string()
                .into_string()
                .map_err(|_| io::ErrorKind::InvalidData)?;
            self.record.created_unix_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis() as i64;
            self.history
                .record_received(self.record)
                .map_err(io::Error::other)
        })
        .await?
    }
}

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
                tokio::task::spawn_blocking(move || {
                    let destination =
                        file_download::default_destination(&downloads.database, Path::new(&name))?;
                    let staged = tempfile::Builder::new()
                        .suffix(".part")
                        .tempfile_in(destination.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                    Ok(PreparedFile {
                        file: File::from_std(staged.reopen()?),
                        ready: MobileFileReadyV1 {
                            id: record.receipt_id.clone(),
                            name,
                            version,
                            unchanged: false,
                            preview_token: None,
                        },
                        incoming: Some(Incoming {
                            staged,
                            destination,
                            history: downloads.history,
                            record,
                        }),
                    })
                })
                .await?
            }
            MobileFileRequestV1::Open { source, cached } => {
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
                Ok(PreparedFile {
                    file,
                    incoming: None,
                    ready: MobileFileReadyV1 {
                        id,
                        name,
                        version,
                        unchanged: cached == Some(version),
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
        match request {
            MobileFileBrowserV1::Targets => {
                let mut hosts = self.file_browser_hosts();
                hosts.retain(|host| allowed(&host.id));
                for host in &mut hosts {
                    host.actions.clear();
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
                    orders: Vec::new(),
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


