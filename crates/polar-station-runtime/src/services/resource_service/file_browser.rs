//! Desktop directory cursors and the existing local download history.

mod management;

use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::Arc,
    time::Duration,
};

use polar_ssh::{
    SshConnectionLease, {RemoteDirectory, RemoteDirectoryEntry, RemoteEntryKind},
};
use polar_station_protocol::{
    FileBrowserRequestV1, FileBrowserResultV1, ResourcesRequestEnvelopeV1,
    ResourcesResponseEnvelopeV1, ResourcesResultV1, PROTOCOL_VERSION,
};
use polar_station_resources::{
    Browse, BrowserEntry, BrowserEntryKind, DirectoryOrder, DownloadCursor, DownloadHistoryEntry, HistoryKind, FileBrowserHost,
    FileOrigin, FileReference, PathFlavor, RemoteFileLocation, ResolvedFile, ResolvedFileSource,
};
use polar_station_store_sqlite::{
    read_document, write_document, FileDownloadRecord, FileTransferRecord, HostDocument,
};
use tokio::{sync::Mutex, time::Instant};

use super::{
    file_transfer::Stop,
    file_upload::{self, NotificationControl},
    ResourceService,
};

const PAGE_SIZE: usize = 128;
const DIRECTORY_IDLE: Duration = Duration::from_secs(90);

#[derive(Default,Clone)]
pub(super) struct DirectoryCursors(Arc<Mutex<HashMap<String, Arc<Mutex<DirectoryCursor>>>>>);

struct DirectoryCursor {
    location: RemoteFileLocation,
    revision: u64,
    lease: Option<SshConnectionLease>,
    directory: Option<RemoteDirectory>,
    local_loaded: bool,
    order: DirectoryOrder,
    pending: VecDeque<BrowserEntry>,
    pinned: Option<String>,
    accessed: Instant,
}

fn browser_error_message(message: String) -> String {
    let mut text = message.replace(char::is_control, " ");
    if text.trim().is_empty() {
        return "File operation failed.".into();
    }
    if text.len() > 512 {
        text.truncate(text.floor_char_boundary(509));
        text.push('…');
    }
    text
}



impl ResourceService {
    pub(super) async fn dispatch_file_browser(
        &self,
        request: ResourcesRequestEnvelopeV1,
        action: FileBrowserRequestV1,
        codex: Option<NotificationControl>,
    ) -> ResourcesResponseEnvelopeV1 {
        let result = match action {
            FileBrowserRequestV1::Hosts => {
                let hosts = self.file_browser_hosts();
                let recent = self
                    .recent_directory()
                    .await
                    .filter(|location| hosts.iter().any(|host| host.id == location.target_id))
                    .or_else(|| Some(RemoteFileLocation { target_id:"local".into(), path:std::env::var("HOME").ok()? }));
                Ok(FileBrowserResultV1::Hosts { hosts, recent, orders: DirectoryOrder::choices() })
            }
            FileBrowserRequestV1::Manage(command) => self.manage_files(*command).await,
            FileBrowserRequestV1::Browse(browse) => self.browse_directory(*browse).await,
            FileBrowserRequestV1::Directory { location, reveal, order } => {
                self.open_file_directory(location, reveal, order).await
            }
            FileBrowserRequestV1::Transfers => self.transfer_rows(),
            FileBrowserRequestV1::CancelTransfer {id} => self.stop_transfer(id,Stop::Cancel).await,
            FileBrowserRequestV1::PauseTransfer {id} => self.stop_transfer(id,Stop::Pause).await,
            FileBrowserRequestV1::ResumeTransfer {id} => self.continue_transfer(id,false,false,codex).await,
            FileBrowserRequestV1::CheckTransfer {id} => self.continue_transfer(id,false,true,codex).await,
            FileBrowserRequestV1::ContinueDirectory { cursor } => {
                self.read_file_directory(cursor).await
            }
            FileBrowserRequestV1::CloseDirectory { cursor } => {
                self.directories.0.lock().await.remove(&cursor);
                Ok(FileBrowserResultV1::Closed)
            }
            FileBrowserRequestV1::SetDownloadDirectory { path } => self.set_download_directory(Some(path)).await,
            FileBrowserRequestV1::ResetDownloadDirectory => self.set_download_directory(None).await,
            FileBrowserRequestV1::FileTarget {target_id,recipient}=>self.file_route(codex.as_deref(),target_id,recipient).await
                .map(|route|FileBrowserResultV1::FileTarget{route:Box::new(route)}),
            FileBrowserRequestV1::QuoteFiles {target_id,recipient,host,paths,download_ids}=>self
                .quote_files(codex.as_deref(),target_id,recipient,host,paths,download_ids).await
                .map(|paths| FileBrowserResultV1::FilePaths{paths}),
            FileBrowserRequestV1::ConfirmFileQuote {items}=>self.confirm_file_quote(items,codex).await
                .map(|paths|FileBrowserResultV1::FilePaths{paths}),
            FileBrowserRequestV1::AgentRecipients => self.attachment_targets(codex.as_deref()).await
                .map(|entries| FileBrowserResultV1::AgentRecipients { recipients: entries.into_iter().map(|entry| entry.view).collect() }),
            FileBrowserRequestV1::PrepareAgentSend { target_id, recipient, paths, download_ids, directory } => self
                .prepare_agent_send(codex.as_deref(), &target_id, recipient, paths, download_ids, directory).await
                .map(|reviews| FileBrowserResultV1::HistoryReview { reviews }),
            FileBrowserRequestV1::History { before } => {
                let mut page = self.download_history(before).await;
                if let Ok(FileBrowserResultV1::History { downloads, uploads, .. }) = &mut page {
                    self.decorate_history(codex.as_deref(), downloads, uploads).await;
                }
                page
            },
            FileBrowserRequestV1::PrepareHistorySend { download_ids, origin } => self
                .prepare_history_send(download_ids, origin)
                .await
                .map(|reviews| FileBrowserResultV1::HistoryReview { reviews }),
            FileBrowserRequestV1::ConfirmHistorySend { items, prompt } => self
                .confirm_history_send(items, prompt, codex)
                .await
                .map(|upload| FileBrowserResultV1::UploadStatus { upload }),
            FileBrowserRequestV1::PrepareUpload { download_id } => self
                .prepare_download_upload(download_id)
                .await
                .map(|review| FileBrowserResultV1::UploadReview { review }),
            FileBrowserRequestV1::PrepareLocalUpload { path, directory } => self
                .prepare_local_upload(path, directory)
                .await
                .map(|review| FileBrowserResultV1::UploadReview { review }),
            FileBrowserRequestV1::ConfirmUpload {
                id,
                filename,
                notification,
                wait,
            } => self
                .confirm_upload(id, filename, notification, codex, wait)
                .await
                .map(|upload| FileBrowserResultV1::UploadStatus { upload }),
            FileBrowserRequestV1::UploadStatus { id } => self
                .upload_status(id)
                .await
                .map(|upload| FileBrowserResultV1::UploadStatus { upload }),
            FileBrowserRequestV1::RetryUploadNotification {
                id,
                rejected_intent,
            } => self
                .retry_upload_notification(id, rejected_intent, codex)
                .await
                .map(|upload| FileBrowserResultV1::UploadStatus { upload }),
            FileBrowserRequestV1::CancelUpload { id } => self
                .cancel_upload(id)
                .await
                .map(|()| FileBrowserResultV1::Closed),
            FileBrowserRequestV1::Download {
                background,
                location,
                transfer_id,
                save_to,
            } => {
                let file = self.browser_file(location);
                if background {
                    self.start_download(&file, None, transfer_id, save_to)
                        .await
                        .map(|(id, _worker)| FileBrowserResultV1::DownloadStarted { id })
                        .map_err(|failure| failure.message)
                } else {
                    self.download_copy(&file, None, transfer_id, save_to)
                        .await
                        .map(|record| FileBrowserResultV1::Downloaded {
                            download: history_row(record),
                        })
                        .map_err(|failure| failure.message)
                }
            }
        };
        match result {
            Ok(result) => ResourcesResponseEnvelopeV1 {
                protocol_version: PROTOCOL_VERSION,
                api: request.api,
                request_id: request.request_id,
                revision: self.current_revision().await,
                result: ResourcesResultV1::FileBrowser {
                    transfers_enabled: self.downloads.is_some(),
                    result,
                },
            },
            Err(message) => {
                // ProtocolError rejects control characters and limits the UTF-8 byte length.
                // Keep the reason first so a long directory does not hide the failure.
                let message = browser_error_message(message);
                self.error_response(request.request_id, "file_browser_failed", message)
                    .await
            }
        }
    }

    async fn download_history(
        &self,
        before: Option<DownloadCursor>,
    ) -> Result<FileBrowserResultV1, String> {
        let downloads = self
            .downloads
            .as_ref()
            .ok_or("Local download history is unavailable.")?;
        let history = downloads.history.clone();
        let before = before.map(DownloadCursor::into_order_key);
        let database = downloads.database.clone();
        let (rows, (download_directory, custom_directory)) =
            tokio::task::spawn_blocking(move || {
                let rows = history.history_page(before, PAGE_SIZE as u16 + 1).ok()?;
                let rows = rows.into_iter().map(|row| {
                    let missing = matches!(&row, FileTransferRecord::Received(item) if !received_copy_available(&item.local_path));
                    (row, missing)
                }).collect::<Vec<_>>();
                Some((rows, super::file_download::download_directory(&database).ok()?))
            })
                .await
                .ok()
                .flatten()
                .ok_or("Could not read transfer history.")?;
        let more = rows.len() > PAGE_SIZE;
        let mut order = Vec::with_capacity(rows.len());
        let mut downloads = Vec::new();
        let mut uploads = Vec::new();
        let mut received = Vec::new();
        for (row, missing) in rows.into_iter().take(PAGE_SIZE) {
            match row {
                FileTransferRecord::Download(record) => {
                    let entry = history_row(record);
                    order.push(entry.cursor.clone());
                    downloads.push(entry);
                }
                FileTransferRecord::Received(record) => {
                    let cursor = DownloadCursor {
                        created_unix_ms: record.created_unix_ms,
                        download_id: record.receipt_id,
                        kind: HistoryKind::Received,
                    };
                    order.push(cursor.clone());
                    received.push(polar_station_protocol::ReceivedHistoryEntry {
                        missing,
                        attachment_id: format!("received/{}", cursor.download_id),
                        cursor,
                        device_name: record.device_name,
                        platform: record.platform,
                        local_path: record.local_path,
                        size_bytes: record.size_bytes,
                    });
                }
                FileTransferRecord::Upload(created_unix_ms, record) => {
                    order.push(DownloadCursor {
                        created_unix_ms,
                        download_id: record.id.clone(),
                        kind: HistoryKind::Upload,
                    });
                    uploads.push(file_upload::status(&record)?);
                }
            }
        }
        Ok(FileBrowserResultV1::History {
            download_directory, custom_directory,
            next: order.last().filter(|_| more).cloned(),
            order,
            downloads,
            uploads,
            received,
        })
    }

    async fn recent_directory(&self) -> Option<RemoteFileLocation> {
        let db = self.downloads.as_ref()?.database.clone();
        tokio::task::spawn_blocking(move || {
            let bytes = db
                .runtime()
                .ok()?
                .read_blocking(|db| read_document(db, HostDocument::FileBrowserLocation))
                .ok()??;
            let location: RemoteFileLocation = serde_json::from_slice(&bytes).ok()?;
            location.validate_browser().ok()?;
            Some(location)
        })
        .await
        .ok()
        .flatten()
    }

    async fn remember_directory(&self, location: &RemoteFileLocation) {
        let Some(downloads) = self.downloads.as_ref() else {
            return;
        };
        let db = downloads.database.clone();
        let Ok(bytes) = serde_json::to_vec(location) else {
            return;
        };
        let result = tokio::task::spawn_blocking(move || {
            db.runtime()
                .ok()?
                .write_blocking(move |db| {
                    write_document(db, HostDocument::FileBrowserLocation, &bytes)
                })
                .ok()
        })
        .await;
        if !matches!(result, Ok(Some(()))) {
            tracing::warn!("Could not remember the File Browser directory");
        }
    }

    async fn open_file_directory(
        &self,
        location: RemoteFileLocation,
        reveal: Option<String>,
        order: DirectoryOrder,
    ) -> Result<FileBrowserResultV1, String> {
        let (cursor, selected, notice) = self.create_directory(location, reveal, order).await?;
        let mut result = self.read_file_directory(cursor).await?;
        if let FileBrowserResultV1::Directory {
            location,
            entries,
            selected_path,
            notice: message,
            ..
        } = &mut result
        {
            if let Some((path, entry)) = selected {
                *selected_path = Some(path);
                entries.insert(0, browser_entry(entry));
            }
            *message = notice;
            self.remember_directory(location).await;
        }
        Ok(result)
    }

    pub(super) fn file_browser_hosts(&self) -> Vec<FileBrowserHost> {
        let mut hosts: Vec<_> = self
            .target_registry
            .as_ref()
            .map(|registry| {
                registry
                    .connections()
                    .machines
                    .into_iter()
                    .map(|host| FileBrowserHost {
                        actions: polar_station_resources::FileAction::available(false),
                        id: host.id,
                        name: host.display_name,
                    })
                    .collect()
            })
            .unwrap_or_default();
        hosts.retain(|host| host.id != "local");
        hosts.insert(0, FileBrowserHost { actions: polar_station_resources::FileAction::available(true), id: "local".into(), name: "Local".into() });
        hosts
    }

    pub(super) fn browser_file(&self, location: RemoteFileLocation) -> ResolvedFile {
        ResolvedFile {
            source: ResolvedFileSource {
                target_configuration_revision: self
                    .file_source_revision(&location.target_id),
                origin: FileOrigin {
                    execution_target_id: location.target_id,
                    cwd: None,
                    terminal_session_id: None,
                },
                flavor: PathFlavor::Posix,
                home: None,
            },
            reference: FileReference {
                path: location.path,
                location: None,
                anchor: None,
            },
        }
    }

    pub(super) async fn checked_browser_file(
        &self,
        snapshot: &str,
        name: &str,
        auth: &polar_station_protocol::mobile_wire::MobileAuthorizationV1,
    ) -> io::Result<ResolvedFile> {
        polar_station_resources::validate_file_name(name).map_err(|_| io::ErrorKind::InvalidInput)?;
        let entry = self.directories.0.lock().await.get(snapshot).cloned().ok_or(io::ErrorKind::NotFound)?;
        let entry = entry.lock().await;
        let target = &entry.location.target_id;
        if !auth.read.iter().any(|t| t.as_str() == target)
            || (target != "local" && self.file_source_revision(target) != Some(entry.revision)) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if entry.accessed.elapsed() >= DIRECTORY_IDLE ||
            !entry.pending.iter().any(|row| row.kind == BrowserEntryKind::File && row.name == name) {
            return Err(io::ErrorKind::NotFound.into());
        }
        let location = entry.location.browser_child(name).map_err(|_| io::ErrorKind::InvalidInput)?;
        Ok(self.browser_file(location))
    }

    async fn browse_directory(&self, browse: Browse) -> Result<FileBrowserResultV1, String> {
        self.browse_query(browse.navigate()?, PAGE_SIZE, true).await
    }

    pub(super) async fn browse_query(&self, query: Browse, limit: usize, remember: bool) -> Result<FileBrowserResultV1, String> {
        let existing = if let Some(id) = &query.snapshot {
            self.directories.0.lock().await.get(id).cloned().map(|entry| (id.clone(), entry))
        } else { None };
        let fresh = existing.is_none();
        let (id, entry) = if let Some(existing) = existing {
            existing
        } else {
            let (id, _, _) = self.create_directory(query.location.clone(), None, query.order).await?;
            let entry = self.directories.0.lock().await.get(&id).cloned()
                .ok_or("Directory expired. Refresh to try again.")?;
            (id, entry)
        };
        let mut entry = entry.lock().await;
        if entry.location != query.location { return Err("Directory changed. Refresh to try again.".into()); }
        entry.accessed = Instant::now();
        let read = tokio::time::timeout(Duration::from_secs(15), self.load_listing(&mut entry)).await
            .unwrap_or_else(|_| Err("The directory listing timed out. Try Refresh.".into()));
        if let Err(error) = read {
            drop(entry);
            self.directories.0.lock().await.remove(&id);
            return Err(error);
        }
        if query.order != entry.order {
            query.order.sort(entry.pending.make_contiguous());
            entry.order = query.order;
        }
        let page = query.page(id, entry.pending.make_contiguous(), limit);
        drop(entry);
        if fresh && remember { self.remember_directory(&page.location).await; }
        Ok(FileBrowserResultV1::Listing(Box::new(page)))
    }

    async fn create_directory(
        &self,
        location: RemoteFileLocation,
        reveal: Option<String>,
        order: DirectoryOrder,
    ) -> Result<(String, Option<(String, RemoteDirectoryEntry)>, Option<String>), String> {
        location.validate_browser()?;
        let mut notice = None;
        let mut selected = None;
        let (lease, directory, revision) = if location.target_id == "local" {
            if reveal.is_some() { return Err("Local reveal requires a browser visit.".into()); }
            (None, None, 0)
        } else {
            let manager = self.candidate_ssh.as_ref().ok_or("SSH is unavailable.")?;
            let target = self
                .target_registry
                .as_ref()
                .and_then(|registry| registry.get(&location.target_id))
                .ok_or("The SSH host is unavailable.")?;
            let lease = target
                .resource_ssh_lease(manager)
                .await
                .map_err(|_| "SSH host could not connect.")?
                .ok_or("Choose an SSH host.")?;
            let directory = manager
                .open_sftp_directory(&lease, &location.path)
                .await
                .map_err(directory_error)?;
            if let Some(name) = reveal {
                let path = location.child(&name)?.path;
                match directory.entry(&path).await {
                    Ok(item) => selected = Some((path, item)),
                    Err(_) => notice = Some(format!("Could not locate {path}")),
                }
            }
            (Some(lease), Some(directory), target.configuration_revision())
        };
        let cursor = polar_identity::generation::new_uuid_v4().to_string();
        let directory = Arc::new(Mutex::new(DirectoryCursor {
            location,
            revision,
            lease,
            directory,
            local_loaded: false,
            order,
            pending: VecDeque::new(),
            pinned: selected.as_ref().map(|(_, item)| item.name.clone()),
            accessed: Instant::now(),
        }));
        {
            let mut cursors = self.directories.0.lock().await;
            if cursors.len() >= 32 {
                return Err(
                    "Close an inactive file browser before opening another directory.".into(),
                );
            }
            cursors.insert(cursor.clone(), directory);
        }
        let cursors = Arc::downgrade(&self.directories.0);
        let expiry_key = cursor.clone();
        tokio::spawn(async move {
            let mut wait = DIRECTORY_IDLE;
            loop {
                tokio::time::sleep(wait).await;
                let Some(cursors) = cursors.upgrade() else {
                    break;
                };
                let entry = cursors.lock().await.get(&expiry_key).cloned();
                let Some(entry) = entry else { break };
                let elapsed = entry.lock().await.accessed.elapsed();
                if elapsed >= DIRECTORY_IDLE {
                    cursors.lock().await.remove(&expiry_key);
                    break;
                }
                wait = DIRECTORY_IDLE - elapsed;
            }
        });
        Ok((cursor, selected, notice))
    }

    async fn read_file_directory(&self, cursor: String) -> Result<FileBrowserResultV1, String> {
        let entry = self
            .directories
            .0
            .lock()
            .await
            .get(&cursor)
            .cloned()
            .ok_or("The directory listing closed. Refresh to list it again.")?;
        let mut entry = entry.lock().await;
        entry.accessed = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            self.load_listing(&mut entry),
        )
        .await
        .unwrap_or_else(|_| Err("The directory listing timed out. Try Refresh.".into()));
        let count = entry.pending.len().min(PAGE_SIZE);
        let more = entry.pending.len() > count;
        if result.is_err() || !more {
            self.directories.0.lock().await.remove(&cursor);
        }
        result?;
        let entries = entry.pending.drain(..count).collect();
        Ok(FileBrowserResultV1::Directory {
            location: entry.location.clone(),
            entries,
            cursor: more.then_some(cursor),
            selected_path: None,
            notice: None,
        })
    }

    async fn load_listing(
        &self,
        entry: &mut DirectoryCursor,
    ) -> Result<(), String> {
        let Some(lease) = &entry.lease else {
            if !entry.local_loaded {
                let path = entry.location.path.clone();
                entry.pending = tokio::task::spawn_blocking(move || local_listing(&path))
                    .await.map_err(|e| e.to_string())?.map_err(|e| format!("{}: {e}", entry.location.path))?;
                entry.order.sort(entry.pending.make_contiguous());
                entry.local_loaded = true;
            }
            return Ok(());
        };
        let manager = self.candidate_ssh.as_ref().ok_or("SSH is unavailable.")?;
        let changed = || "The SSH route changed. Refresh to list the directory again.";
        if self.file_source_revision(&entry.location.target_id) != Some(entry.revision) {
            return Err(changed().into());
        }
        manager
            .validate(lease)
            .await
            .map_err(|_| changed())?;
        if let Some(mut directory) = entry.directory.take() {
            // SFTP readdir batches have no guaranteed ordering. Only this directory's
            // metadata is required. Release the SFTP handle before paging the result.
            while let Some(batch) = directory.next_batch().await.map_err(directory_error)? {
                entry.pending.extend(batch.into_iter().filter(|row| {
                    entry.pinned.as_ref() != Some(&row.name)
                        && polar_station_resources::validate_file_name(&row.name).is_ok()
                }).map(browser_entry));
            }
            drop(directory);
            entry.order.sort(entry.pending.make_contiguous());
        }
        manager
            .validate(lease)
            .await
            .map_err(|_| changed())?;
        if self.file_source_revision(&entry.location.target_id) != Some(entry.revision) {
            return Err(changed().into());
        }
        Ok(())
    }
}

fn local_listing(path: &str) -> io::Result<VecDeque<BrowserEntry>> {
    let mut entries = VecDeque::new();
    for child in std::fs::read_dir(path)? {
        let child = child?;
        let Ok(name) = child.file_name().into_string() else { continue };
        if polar_station_resources::validate_file_name(&name).is_err() { continue; }
        let meta = match child.metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let kind = if meta.is_dir() { BrowserEntryKind::Directory }
            else if meta.is_file() { BrowserEntryKind::File }
            else if meta.is_symlink() { BrowserEntryKind::Symlink }
            else { BrowserEntryKind::Other };
        entries.push_back(BrowserEntry {
            name, kind, size: meta.is_file().then_some(meta.len()),
            modified_unix_seconds: meta.modified().ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| d.as_secs().try_into().ok()),
        });
    }
    Ok(entries)
}

fn directory_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "The SSH account cannot read this directory.",
        io::ErrorKind::NotFound => "The remote directory no longer exists.",
        _ => "Could not read the remote directory. Check SSH and try Refresh.",
    }
}

fn browser_entry(row: RemoteDirectoryEntry) -> BrowserEntry {
    let kind = match row.kind {
        RemoteEntryKind::Directory => BrowserEntryKind::Directory,
        RemoteEntryKind::File => BrowserEntryKind::File,
        RemoteEntryKind::Symlink => BrowserEntryKind::Symlink,
        RemoteEntryKind::Other => BrowserEntryKind::Other,
    };
    BrowserEntry {
        name: row.name,
        kind,
        size: row.size,
        modified_unix_seconds: row.modified_unix_seconds,
    }
}

pub(super) fn received_copy_available(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

pub(super) fn history_row(record: FileDownloadRecord) -> DownloadHistoryEntry {
    DownloadHistoryEntry {
        host_name: None, session_name: None,
        cursor: DownloadCursor {
            kind: HistoryKind::Download,
            created_unix_ms: record.created_unix_ms,
            download_id: record.download_id,
        },
        source: RemoteFileLocation {
            target_id: record.target_id,
            path: record.remote_path,
        },
        local_path: record.local_path,
        size_bytes: record.size_bytes,
        codex_origin: record.codex_session.as_ref().and_then(file_upload::origin_key),
        codex_session_id: record.codex_session.map(|session| session.session_id),
    }
}


