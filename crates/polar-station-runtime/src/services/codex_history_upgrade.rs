//! Explicit upgrade of one native Codex history. No writes on the preview path.
use super::{
    codex_control::{CodexControlService, ControlResult},
    codex_endpoint::CodexEndpoint,
    codex_session::{history_detail, history_thread},
    target_directory::quote,
};
use polar_station_protocol::{
    CodexHistoryDetailV1, CodexHistoryThreadV1, CodexResultV1, HistoryUpgradeV1 as State,
};
use polar_station_settings::{CodexControlModeV1 as Mode, CodexEndpointSettingsV1 as Settings};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc};

fn native_home(settings: &Settings, thread: &CodexHistoryThreadV1) -> Option<String> {
    use polar_inhouse_backend_codex::client::app_server_control_socket_path;
    let socket = Path::new(&settings.socket_path);
    let home = socket.parent()?.parent()?;
    if !home.is_absolute()
        || app_server_control_socket_path(home).ok()?.as_path() != socket
        || uuid::Uuid::parse_str(&thread.thread_id).ok()?.to_string() != thread.thread_id
    {
        return None;
    }
    let source = Path::new(thread.source_path.as_deref()?);
    if !source.starts_with(home.join("sessions"))
        && !source.starts_with(home.join("archived_sessions"))
    {
        return None;
    }
    if source
        .components()
        .any(|v| matches!(v, std::path::Component::ParentDir))
        || !source
            .file_name()?
            .to_str()?
            .ends_with(&format!("-{}.jsonl", thread.thread_id))
    {
        return None;
    }
    match settings.control_mode {
        Mode::Local
            if settings.execution_target_id == crate::target_registry::LOCAL_TARGET_ID
                && polar_inhouse_backend_codex::native_codex_home().ok()? == home => {}
        Mode::SshDirect
            if settings.execution_target_id != crate::target_registry::LOCAL_TARGET_ID => {}
        _ => return None,
    }
    Some(home.to_str()?.to_owned())
}

impl CodexControlService {
    async fn history_settings(
        &self,
        id: &str,
        client: &Arc<CodexEndpoint>,
    ) -> ControlResult<Settings> {
        let settings = self
            .endpoints
            .lock()
            .await
            .get(id)
            .filter(|e| Arc::ptr_eq(&e.client, client) && client.connected())
            .map(|e| e.settings.clone())
            .ok_or("endpoint_changed")?;
        if settings.owner_host_id != self.owner
            || !self.config.read().await.endpoints.contains(&settings)
        {
            return Err("endpoint_changed");
        }
        Ok(settings)
    }

    pub(super) async fn legacy_detail(
        &self,
        id: &str,
        client: &Arc<CodexEndpoint>,
        thread: CodexHistoryThreadV1,
    ) -> ControlResult<CodexHistoryDetailV1> {
        let settings = self.history_settings(id, client).await?;
        let mut detail = history_detail(thread, &Value::Null);
        detail.upgrade = Some(if native_home(&settings, &detail.thread).is_none() {
            State::Unsupported
        } else if !matches!(detail.thread.status.as_str(), "notLoaded" | "idle") {
            State::Busy
        } else {
            let identity = (
                &settings,
                &detail.thread.thread_id,
                &detail.thread.source_path,
            );
            let bytes = serde_json::to_vec(&identity).map_err(|_| "invalid_thread_response")?;
            detail.upgrade_revision = Some(format!("{:x}", Sha256::digest(bytes)));
            State::Ready
        });
        Ok(detail)
    }

    pub(super) async fn upgrade_history(
        &self,
        id: &str,
        thread: &str,
        revision: &str,
    ) -> ControlResult<CodexResultV1> {
        let _guard = self
            .thread_operation(id, thread)
            .await
            .map_err(|_| "history_upgrade_busy")?;
        let client = self.endpoint(id).await?;
        let metadata = client
            .thread_metadata(thread)
            .await
            .map_err(super::codex_endpoint::RpcFailure::code)?;
        let row = history_thread(&metadata["thread"]);
        if row.thread_id != thread {
            return Err("thread_mismatch");
        }
        if row.history_mode.as_deref() == Some("paginated") {
            let mut detail = history_detail(row, &Value::Null);
            detail.upgrade = Some(State::Upgraded);
            return Ok(CodexResultV1::HistoryDetail { detail });
        }
        if row.history_mode.as_deref() != Some("legacy") {
            return Err("invalid_thread_response");
        }
        let detail = self.legacy_detail(id, &client, row).await?;
        if detail.upgrade != Some(State::Ready) {
            return Ok(CodexResultV1::HistoryDetail { detail });
        }
        if detail.upgrade_revision.as_deref() != Some(revision) {
            return Err("target_changed");
        }
        self.history_settings(id, &client).await?;
        Ok(CodexResultV1::HistoryDetail { detail })
    }
}

/// Return a regular New Command intent. Remote peers supply metadata only,
/// never executable text. The tmux account must still own the verified home.
pub(super) fn history_command(
    target: &str,
    thread: &CodexHistoryThreadV1,
) -> Option<polar_station_protocol::ControlCenterIntentV1> {
    use polar_station_protocol::ControlCenterIntentV1;
    let id = &thread.thread_id;
    if uuid::Uuid::parse_str(id).ok()?.to_string() != *id
        || thread.history_mode.as_deref() != Some("legacy")
        || !matches!(thread.status.as_str(), "idle" | "notLoaded")
    {
        return None;
    }
    let source = Path::new(thread.source_path.as_deref()?);
    if !source.is_absolute()
        || source
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || !source
            .file_name()?
            .to_str()?
            .ends_with(&format!("-{id}.jsonl"))
    {
        return None;
    }
    let home = source
        .ancestors()
        .find(|p| {
            matches!(
                p.file_name().and_then(|name| name.to_str()),
                Some("sessions" | "archived_sessions")
            )
        })?
        .parent()?
        .to_str()?;
    let command = upgrade_script(home, id);
    let intent = ControlCenterIntentV1::CreateSession {
        execution_target_id: target.into(),
        // A previous attempt can still be displaying Codex's busy report.
        name: format!(
            "codex-upgrade-{id}-{}",
            &crate::host_identity::random_uuid_v4()[..8]
        ),
        command: Some(command),
        auto_restart: false,
        working_directory: None,
    };
    intent.validate().ok().map(|()| intent)
}

fn upgrade_script(home: &str, thread: &str) -> String {
    // Command intents reject control characters. Only the verified canonical
    // UUID is substituted in the template. The account path is shell-quoted.
    let body = include_str!("target_tools/upgrade_codex_history.sh")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join(" ")
        .replace("@THREAD@", thread);
    let script = format!(
        "{}; expected_home={}; {body}",
        super::target_tools::CODEX_RESOLVE,
        quote(home)
    );
    format!("exec /bin/sh -lc {}", quote(&script))
}


