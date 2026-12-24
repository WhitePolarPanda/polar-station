//! Bind the reviewed recipient independently of the download origin.
use super::*;
use polar_station_resources::{AgentRecipient, DownloadHistoryEntry, HistoryUpload};
use polar_station_session::SessionReference;
use polar_station_store_sqlite::FileDownloadRecord;

#[cfg(feature = "codex-control")]
type Control = crate::services::codex_control::CodexControlService;
#[cfg(not(feature = "codex-control"))]
type Control = ();

pub(in crate::services::resource_service) struct Target {
    pub(in crate::services::resource_service) view: AgentRecipient,
    codex: Option<Session>,
    terminal: Option<SessionReference>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Route {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) revision: u64,
    pub(super) terminal: Option<SessionReference>,
    pub(super) generated: bool,
    download_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mobile_scope: Option<String>,
}

const TARGET_CHANGED: &str = "The selected session or Host changed. Choose the recipient again.";
fn source_key(row: &FileDownloadRecord) -> Option<String> {
    row.codex_session.as_ref().and_then(origin_key)
}

struct AttachmentSource {
    id: String,
    local_path: String,
    remote: Option<RemoteFileLocation>,
    origin: Option<String>,
}

fn host_label(service: &ResourceService, id: &str) -> String {
    service
        .target_registry
        .as_ref()
        .and_then(|r| r.get(id))
        .map(|t| t.descriptor().display_name)
        .unwrap_or_else(|| id.into())
}

impl ResourceService {
    #[cfg(not(feature = "codex-control"))]
    pub(in crate::services::resource_service) async fn attachment_targets(
        &self,
        _: Option<&Control>,
    ) -> Result<Vec<Target>, String> {
        Err("Agent delivery is unavailable.".into())
    }

    #[cfg(feature = "codex-control")]
    pub(in crate::services::resource_service) async fn attachment_targets(
        &self,
        control: Option<&Control>,
    ) -> Result<Vec<Target>, String> {
        let control = control.ok_or("Agent catalog unavailable.")?;
        let registry = self.target_registry.as_ref().ok_or(UNAVAILABLE)?;
        let mut targets = Vec::new();
        for row in control.session_catalog(&mut []).await {
            let session = DownloadCodexSession {
                owner_host_id: row.owner_host_id,
                endpoint_id: row.endpoint_id,
                session_id: row.thread_id,
            };
            let Some(key) = origin_key(&session) else {
                continue;
            };
            let id = row.execution_target_id;
            let terminals = row
                .terminals
                .into_iter()
                .filter(|p| p.execution_target_id == id)
                .map(|p| p.tmux_session_id)
                .collect();
            targets.push(Target {
                view: AgentRecipient {
                    key,
                    kind: "codex".into(),
                    host_name: host_label(self, &id),
                    available: registry.get(&id).is_some(),
                    target_id: id,
                    session_name: row.display_name,
                    terminals,
                },
                codex: Some(session.into()),
                terminal: None,
            });
        }
        if let (Some(lifecycle), Some(ssh)) = (control.lifecycle.get(), self.candidate_ssh.as_ref())
        {
            for desc in registry.descriptors() {
                let Some(target) = registry.get(desc.id.as_str()) else {
                    continue;
                };
                let Some(rows) = lifecycle
                    .published_catalog(
                        &desc.id,
                        target.configuration_revision(),
                        ssh,
                        &control.owner,
                        &control.sessions,
                    )
                    .await
                else {
                    continue;
                };
                for row in rows {
                    if row.kind != "claude_plane" {
                        continue;
                    }
                    let Some(pane) = row.input_pane() else {
                        continue;
                    };
                    let Some(key) = polar_station_session::claude_recipient(&row) else {continue;};
                    let reference = pane.reference.clone();
                    targets.push(Target {
                        view: AgentRecipient {
                            key,
                            kind: "claude".into(),
                            host_name: desc.display_name.clone(),
                            available: true,
                            target_id: row.target_id,
                            session_name: row.name,
                            terminals: row
                                .managed_reference
                                .into_iter()
                                .chain([row.session_id])
                                .collect(),
                        },
                        codex: None,
                        terminal: Some(reference),
                    });
                }
            }
        }
        targets.sort_by(|a, b| {
            (&a.view.host_name, &a.view.session_name)
                .cmp(&(&b.view.host_name, &b.view.session_name))
        });
        Ok(targets)
    }

    pub(in crate::services::resource_service) async fn decorate_history(
        &self,
        control: Option<&Control>,
        downloads: &mut [DownloadHistoryEntry],
        uploads: &mut [UploadStatus],
    ) {
        // Use observed metadata only. History must remain readable offline.
        let mut titles = std::collections::HashMap::<String, String>::new();
        #[cfg(feature = "codex-control")]
        if let Some(control) = control {
            for state in control.states.read().await.values() {
                let b = &state.binding;
                let session = DownloadCodexSession {
                    owner_host_id: b.owner_host_id.clone(),
                    endpoint_id: b.endpoint_id.clone(),
                    session_id: b.thread_id.clone(),
                };
                if let Some(key) = origin_key(&session) {
                    titles.insert(key, crate::services::codex_session::catalog_title(state));
                }
            }
        }
        #[cfg(not(feature = "codex-control"))]
        let _ = control;
        for row in downloads {
            row.host_name = Some(host_label(self, &row.source.target_id));
            row.session_name = row
                .codex_origin
                .as_ref()
                .and_then(|k| titles.get(k))
                .cloned();
        }
        for row in uploads {
            row.host_name = Some(host_label(self, &row.destination.target_id));
            if let Some(title) = row.session_origin.take().and_then(|key| titles.get(&key)) {
                row.session_name = Some(title.clone());
            }
        }
    }

    async fn attachment_sources(
        &self,
        ids: Vec<String>,
    ) -> Result<Vec<AttachmentSource>, String> {
        let store = self.downloads.as_ref().ok_or(UNAVAILABLE)?.history.clone();
        let rows = tokio::task::spawn_blocking(move || {
            ids.into_iter()
                .map(|id| {
                    if let Some(receipt) = id.strip_prefix("received/") {
                        let row = store.received(receipt).map_err(|_| UNAVAILABLE)?
                            .ok_or("The received file is missing.")?;
                        if !super::super::file_browser::received_copy_available(&row.local_path) { return Err("The received file is missing."); }
                        return Ok(AttachmentSource { id, local_path: row.local_path, remote: None, origin: None });
                    }
                    let row = store.get(&id).map_err(|_| UNAVAILABLE)?
                        .ok_or("The original download is missing.")?;
                    Ok(AttachmentSource {
                        id, origin: source_key(&row), local_path: row.local_path,
                        remote: Some(RemoteFileLocation { target_id: row.target_id, path: row.remote_path }),
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .map_err(|_| UNAVAILABLE)??;
        Ok(rows)
    }

    async fn recipient(&self, control: Option<&Control>, key: &str) -> Result<Target, String> {
        let mut iter = self
            .attachment_targets(control)
            .await?
            .into_iter()
            .filter(|t| t.view.key == key && t.view.available);
        let selected = iter.next().ok_or(TARGET_CHANGED)?;
        if iter.next().is_some() {
            return Err(TARGET_CHANGED.into());
        }
        Ok(selected)
    }

    pub(in crate::services::resource_service) async fn file_route(
        &self,
        control: Option<&Control>,
        target_id: String,
        recipient: String,
    ) -> Result<polar_station_protocol::FileRoute, String> {
        let target = self.recipient(control, &recipient).await?;
        if target.view.target_id != target_id {
            return Err(TARGET_CHANGED.into());
        }
        Ok(polar_station_protocol::FileRoute {
            recipient,
            target_id,
            terminal: target.terminal,
            codex: target
                .codex
                .map(|s| polar_station_session::discovery::SessionSource {
                    owner: s.owner_host_id,
                    endpoint: s.endpoint_id,
                    thread: s.session_id,
                }),
        })
    }

    pub(in crate::services::resource_service) async fn quote_files(
        &self,
        control: Option<&Control>,
        target_id: String,
        recipient: String,
        host: String,
        paths: Vec<String>,
        ids: Vec<String>,
    ) -> Result<Vec<String>, String> {
        let route = self.file_route(control, target_id, recipient).await?;
        if ids.is_empty() {
            if host != route.target_id || paths.is_empty() {
                return Err(TARGET_CHANGED.into());
            }
            return Ok(paths);
        }
        self.attachment_sources(ids)
            .await?
            .into_iter()
            .map(|row| {
                if route.target_id == "local" {
                    return Ok(row.local_path);
                }
                let remote = row.remote.ok_or("Upload the received copy to the selected Host before quoting it.")?;
                if remote.target_id != route.target_id
                    || row.origin.as_ref() != Some(&route.recipient)
                {
                    return Err("Only the original Thread can quote this remote path.".into());
                }
                Ok(remote.path)
            })
            .collect()
    }

    pub(in crate::services::resource_service) async fn confirm_file_quote(
        &self,
        items: Vec<HistoryUpload>,
        codex: Option<NotificationControl>,
    ) -> Result<Vec<String>, String> {
        let store = self.upload_store()?;
        let first = items.first().ok_or(TARGET_CHANGED)?;
        let key = lookup(&store, &first.id)?
            .0
            .history
            .and_then(|m| m.route)
            .ok_or(TARGET_CHANGED)?
            .key;
        self.check_attachment_review(&items, "", codex.as_deref(), &key)
            .await?;
        let mut paths = Vec::new();
        for item in items {
            let status = self
                .publish_copy(
                    item.id,
                    item.filename.clone(),
                    None,
                    codex.clone(),
                    true,
                    true,
                )
                .await?;
            if status.phase != "published" || status.notification.is_some() {
                return Err(format!(
                    "{} — {}",
                    item.filename,
                    status
                        .message
                        .as_deref()
                        .unwrap_or("Check Transfers before retrying.")
                ));
            }
            paths.push(status.destination.path);
        }
        Ok(paths)
    }

    pub(in crate::services::resource_service) async fn prepare_agent_send(
        &self,
        control: Option<&Control>,
        expected_host: &str,
        key: String,
        paths: Vec<String>,
        ids: Vec<String>,
        directory: Option<String>,
    ) -> Result<Vec<UploadReview>, String> {
        self.prepare_scoped_send(control, expected_host, key, (paths, ids), directory, None).await
    }

    async fn prepare_scoped_send(
        &self,
        control: Option<&Control>,
        expected_host: &str,
        key: String,
        (paths, ids): (Vec<String>, Vec<String>),
        directory: Option<String>,
        mobile: Option<(
            &str,
            &polar_station_protocol::mobile_wire::MobileAuthorizationV1,
        )>,
    ) -> Result<Vec<UploadReview>, String> {
        let target = self.recipient(control, &key).await?;
        let id = &target.view.target_id;
        if id != expected_host || paths.is_empty() == ids.is_empty() {
            return Err(TARGET_CHANGED.into());
        }
        let host = self
            .target_registry
            .as_ref()
            .and_then(|r| r.get(id))
            .ok_or(TARGET_CHANGED)?;
        let revision = host.configuration_revision();
        let downloads = self.attachment_sources(ids).await?;
        if let Some((_, auth)) = mobile {
            if target.codex.is_none()
                || downloads
                    .iter()
                    .filter_map(|row| row.remote.as_ref())
                    .any(|remote| !auth.read.iter().any(|t| t.as_str() == remote.target_id))
            {
                return Err(TARGET_CHANGED.into());
            }
        }
        let generated = directory.is_none();
        let mut folder = directory;
        let (account, identity) = if id == "local" {
            if generated {
                let root = self
                    .downloads
                    .as_ref()
                    .ok_or(UNAVAILABLE)?
                    .upload_root
                    .parent()
                    .ok_or(UNAVAILABLE)?;
                folder = Some(
                    root.join("attachments")
                        .join(&key)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            ("local".to_string(), None)
        } else {
            let ssh = self.candidate_ssh.as_ref().ok_or(UNAVAILABLE)?;
            let lease = host
                .resource_ssh_lease(ssh)
                .await
                .map_err(|e| e.to_string())?
                .ok_or(TARGET_CHANGED)?;
            let identity = ssh
                .execution_identity(&lease)
                .await
                .map_err(|e| e.to_string())?;
            if generated {
                let result = ssh
                    .exec(
                        &lease,
                        "printf '%s' \"$HOME\"",
                        Duration::from_secs(10),
                        4096,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let home =
                    String::from_utf8(result.stdout).map_err(|_| "Choose an upload folder.")?;
                if !home.starts_with('/') || !matches!(result.exit, SshCommandExit::Code(0)) {
                    return Err("Choose an upload folder.".into());
                }
                folder = Some(format!(
                    "{home}/.local/share/polar-station/attachments/{key}"
                ));
            }
            (
                identity.username,
                identity
                    .system
                    .map(|(kind, digest)| format!("{kind}:{digest}")),
            )
        };
        let directory = RemoteFileLocation {
            target_id: id.clone(),
            path: folder.ok_or("Choose an upload folder.")?,
        };
        let files = downloads
            .into_iter()
            .map(|d| (d.local_path, d.id, d.origin))
            .chain(paths.into_iter().map(|p| (p, String::new(), None)))
            .collect::<Vec<_>>();
        let group = polar_identity::generation::new_uuid_v7().to_string();
        let count = files.len();
        let mut reviews: Vec<UploadReview> = Vec::new();
        for (position, (path, download_id, download_origin)) in files.into_iter().enumerate() {
            let route = Route {
                key: key.clone(),
                title: target.view.session_name.clone(),
                revision,
                terminal: target.terminal.clone(),
                generated,
                download_origin,
                mobile_scope: mobile.map(|(scope, _)| scope.to_owned()),
            };
            let member = history::Member {
                group: group.clone(),
                position,
                count,
                download_id,
                original: path.clone(),
                route: Some(route),
            };
            match self
                .prepare_upload(
                    path,
                    directory.clone(),
                    account.clone(),
                    identity.clone(),
                    target.codex.clone().map(|s| (s, String::new())),
                    Some(member),
                )
                .await
            {
                Ok(review) => reviews.push(review),
                Err(error) => {
                    for r in reviews {
                        let _ = self.cancel_upload(r.id).await;
                    }
                    return Err(error);
                }
            }
        }
        Ok(reviews)
    }
}

impl ResourceService {
    /// Only grant-scoped History selections enter the desktop attachment workflow.
    /// The phone cannot provide an arbitrary local path or a recipient key.
    #[cfg(feature = "codex-control")]
    pub async fn mobile_attachments(
        &self,
        control: Arc<Control>,
        target: &str,
        key: String,
        scope: String,
        auth: &polar_station_protocol::mobile_wire::MobileAuthorizationV1,
        action: polar_station_protocol::mobile_file_wire::MobileAttachmentActionV1,
    ) -> Result<serde_json::Value, String> {
        use polar_station_protocol::mobile_file_wire::{
            MobileAttachmentActionV1 as Action, MobileFileSourceV1 as File,
        };
        use polar_station_session::SubmissionDisposition;
        use serde_json::json;
        const INVALID: &str = "Choose saved files from History and review again.";
        if !auth.validate()
            || !auth
                .read
                .contains(&polar_station_protocol::ExecutionTarget::local())
            || !auth.write.iter().any(|t| t.as_str() == target)
        {
            return Err(TARGET_CHANGED.into());
        }
        let items = match &action {
            Action::Review { files, directory } => {
                let mut ids = Vec::new();
                for file in files {
                    let id = match file {
                        File::Received { receipt_id } => format!("received/{receipt_id}"),
                        File::Download { download_id } if !download_id.starts_with("received/") => {
                            download_id.clone()
                        }
                        _ => return Err(INVALID.into()),
                    };
                    if ids.contains(&id) {
                        return Err(INVALID.into());
                    }
                    ids.push(id);
                }
                let reviews = self
                    .prepare_scoped_send(
                        Some(&control),
                        target,
                        key,
                        (vec![], ids),
                        directory.clone(),
                        Some((&scope, auth)),
                    )
                    .await?;
                let first = reviews.first().ok_or(INVALID)?;
                let items: Vec<_> = reviews
                    .iter()
                    .map(|r| HistoryUpload {
                        id: r.id.clone(),
                        filename: r.filename.clone(),
                    })
                    .collect();
                return Ok(json!({
                    "target_id":target, "host":host_label(self, target),
                    "thread":first.codex_session_id, "directory":first.directory.path, "items":items
                }));
            }
            Action::Check { items } | Action::Cancel { items } | Action::Confirm { items, .. } => {
                items
            }
        };
        let last = items.last().ok_or(INVALID)?.id.clone();
        let store = self.upload_store()?;
        let mut group = None;
        for (index, item) in items.iter().enumerate() {
            let (source, _) = lookup(&store, &item.id)?;
            let member = source.history.ok_or(INVALID)?;
            let route = member.route.ok_or(INVALID)?;
            if route.mobile_scope.as_deref() != Some(scope.as_str())
                || route.key != key
                || source.directory.target_id != target
                || member.count != items.len()
                || member.position != index
                || group.get_or_insert_with(|| member.group.clone()) != &member.group
            {
                return Err(TARGET_CHANGED.into());
            }
        }
        let status = match action {
            Action::Confirm { items, text } => {
                if text.len() > 16 * 1024 {
                    return Err(INVALID.into());
                }
                match self.confirm_history_send(items, text, Some(control)).await {
                    Ok(status) => status,
                    Err(error) => {
                        // A validation failure leaves the last snapshot unclaimed.
                        // It has no confirmation payload to decode as an UploadStatus.
                        let (_, row) = lookup(&store, &last)?;
                        if matches!(row.phase.as_str(), "prepared" | "rejected") {
                            return Ok(json!({"disposition":"rejected","message":error}));
                        }
                        status(&row)?
                    }
                }
            }
            // A grouped History upload only queries its existing notification.
            // A replacement after rejection requires a new user decision.
            Action::Check { .. } => {
                if lookup(&store, &last)?.1.phase == "prepared" {
                    return Ok(json!({"disposition":"unconfirmed","phase":"prepared"}));
                }
                self.retry_upload_notification(last, None, Some(control))
                    .await?
            }
            Action::Cancel { items } => {
                for item in items {
                    self.cancel_upload(item.id).await?;
                }
                return Ok(json!({"cancelled":true}));
            }
            Action::Review { .. } => unreachable!(),
        };
        let disposition = match (status.phase.as_str(), status.notification.as_deref()) {
            ("published", Some("accepted")) => SubmissionDisposition::Confirmed,
            ("published", Some("rejected")) | ("rejected", _) => SubmissionDisposition::Rejected,
            _ => SubmissionDisposition::Unconfirmed,
        };
        Ok(json!({"disposition":disposition,"phase":status.phase,"message":status.message}))
    }

    pub(super) async fn check_attachment_review(
        &self,
        items: &[HistoryUpload],
        prompt: &str,
        control: Option<&Control>,
        key: &str,
    ) -> Result<String, String> {
        let target = self.recipient(control, key).await?;
        let revision = self
            .target_registry
            .as_ref()
            .and_then(|r| r.get(&target.view.target_id))
            .ok_or(TARGET_CHANGED)?
            .configuration_revision();
        let store = self.upload_store()?;
        let mut group = None;
        let mut seen = std::collections::HashSet::new();
        let mut downloads = Vec::new();
        let mut text = prompt.trim().to_owned();
        for (position, item) in items.iter().enumerate() {
            let (source, record) = lookup(&store, &item.id)?;
            let member = source.history.ok_or(TARGET_CHANGED)?;
            let route = member.route.ok_or(TARGET_CHANGED)?;
            if member.position != position
                || member.count != items.len()
                || group.get_or_insert_with(|| member.group.clone()) != &member.group
                || route.key != key
                || route.revision != revision
                || target.terminal != route.terminal
                || target.codex != source.session
                || source.directory.target_id != target.view.target_id
            {
                return Err(TARGET_CHANGED.into());
            }
            if !member.download_id.is_empty() {
                downloads.push((member.download_id, member.original, route.download_origin));
            }
            let dest = upload_child(&source.directory, &item.filename)?;
            if !seen.insert(dest.path.clone()) {
                return Err(format!("Duplicate destination — {}", dest.path));
            }
            match record.phase.as_str() {
                "prepared" | "rejected" if !source.snapshot.is_file() => {
                    return Err("Local snapshot missing.".into())
                }
                "prepared" | "rejected" => {}
                _ if confirmation(&record)?.destination != dest => {
                    return Err("Cannot rename an upload already started.".into())
                }
                _ => {}
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&dest.path);
        }
        let records = self
            .attachment_sources(downloads.iter().map(|r| r.0.clone()).collect())
            .await?;
        for (record, (_, path, origin)) in records.into_iter().zip(downloads) {
            if record.local_path != path || record.origin != origin {
                return Err("Download changed. Refresh History.".into());
            }
        }
        if text.len() > 16384 {
            return Err("The prompt and file paths exceed the notification limit.".into());
        }
        Ok(text)
    }
}

pub(super) fn upload_child(
    dir: &RemoteFileLocation,
    name: &str,
) -> Result<RemoteFileLocation, &'static str> {
    if dir.target_id != "local" {
        return dir.child(name);
    }
    polar_station_resources::validate_file_name(name)?;
    let path = format!("{}/{}", dir.path.trim_end_matches('/'), name);
    if !dir.path.starts_with('/') || path.len() > 4096 || path.chars().any(char::is_control) {
        return Err("Choose an absolute attachment directory.");
    }
    Ok(RemoteFileLocation {
        target_id: dir.target_id.clone(),
        path,
    })
}

fn publish_snapshot(snapshot: &Path, dest: &Path, generated: bool) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let folder = dest
        .parent()
        .ok_or_else(|| io::Error::other("Invalid destination"))?;
    if generated {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    io::copy(&mut std::fs::File::open(snapshot)?, &mut file)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(dest).map_err(|e| e.error)?;
    Ok(())
}

impl UploadJob {
    pub(super) async fn publish_local(
        &self,
        source: Source,
        confirmation: Confirmation,
        codex: Option<NotificationControl>,
    ) {
        let id = &self.job.row.id;
        let generated = source
            .history
            .as_ref()
            .and_then(|m| m.route.as_ref())
            .is_some_and(|r| r.generated);
        let snapshot = source.snapshot.clone();
        let result = tokio::task::spawn_blocking(move || {
            publish_snapshot(
                &snapshot,
                Path::new(&confirmation.destination.path),
                generated,
            )
        })
        .await;
        let notify = confirmation.notification.is_some();
        let (phase, message) = match result {
            Ok(Ok(())) => ("published", None),
            Ok(Err(e)) => ("rejected", Some(e.to_string())),
            Err(e) => ("unknown", Some(e.to_string())),
        };
        if let Err(e) = self
            .store
            .finish(id, phase, phase == "published" && notify, message)
        {
            tracing::error!(%e,"Local attachment outcome unavailable");
            return;
        }
        if phase != "published" {
            return;
        }
        remove_snapshot(&source.snapshot);
        #[cfg(feature = "codex-control")]
        if let Some(control) = codex.as_deref().filter(|_| notify) {
            if let Err(e) = notification::send_initial(&self.store, id, control).await {
                tracing::error!(%e,"Attachment notification pending")
            }
        }
        #[cfg(not(feature = "codex-control"))]
        let _ = codex;
    }
}






