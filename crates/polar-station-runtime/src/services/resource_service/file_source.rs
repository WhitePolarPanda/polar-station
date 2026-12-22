//! Source identity only. No text parsing, candidate probing or Resource changes.
use super::*;
use polar_station_resources::{
    FileOpenFailure, FileOpenStage, FileOrigin, FileReferenceInput, PathFlavor, ResolvedFileSource,
};

impl ResourceService {
    pub(super) async fn resolve_open_source(
        &self,
        mut origin: FileOrigin,
        input: &FileReferenceInput,
        codex: Option<&super::super::codex_control::CodexControlService>,
        context: Option<SessionFileContext<'_>>,
    ) -> Result<(ResolvedFileSource, Option<polar_station_store_sqlite::DownloadCodexSession>), FileOpenFailure> {
        let unavailable = || {
            FileOpenFailure::new(
                FileOpenStage::Source,
                "source_unavailable",
                "The original source Session is unavailable.",
            )
        };
        let primary = input.recognized_references().next().ok_or_else(unavailable)?;
        let needs_directory = input.recognized_references().find(|reference| !reference.path.starts_with('/'));
        let path = &needs_directory.unwrap_or(primary).path;
        // Absolute paths remain usable if a shell has no recoverable cwd. Resolve
        // the directory only for an explicit edit or a stored correction.
        let lookup_cwd = matches!(input, FileReferenceInput::Recognized { correction: Some(_), .. }
            | FileReferenceInput::Recognized { correction_scope_requested: true, .. })
            && path.starts_with('/') && origin.terminal_session_id.is_some();
        let original = origin.clone();
        let (resolved_origin, _, download_session) = self.resolve_session_file_source(origin, path, codex, context).await?;
        origin = resolved_origin;
        if lookup_cwd && origin.cwd.is_none() {
            if let Ok((binding, _)) = self.session_file_origin(original, ".", codex, context).await {
                if binding.execution_target_id == origin.execution_target_id { origin.cwd = binding.cwd; }
            }
        }
        if !self
            .current_targets()
            .contains_key(&origin.execution_target_id)
        {
            return Err(unavailable());
        }
        origin.terminal_session_id = None;
        let home = if input.recognized_references().any(|reference| reference.path.starts_with("~/") || reference.path == "~") {
            if origin.execution_target_id == crate::target_registry::LOCAL_TARGET_ID {
                std::env::var("HOME").ok()
            } else {
                let registry = self.target_registry.as_ref().ok_or_else(unavailable)?;
                let target = registry
                    .get(&origin.execution_target_id)
                    .ok_or_else(unavailable)?;
                let gate = target.operation_gate();
                let _guard = gate.read().await;
                let ssh = self.candidate_ssh.as_ref().ok_or_else(unavailable)?;
                let lease = target
                    .resource_ssh_lease(ssh)
                    .await
                    .map_err(|_| unavailable())?;
                let client = if let Some(lease) = &lease {
                    target.client_for_lease(ssh, lease.clone()).map_err(|_| unavailable())?
                } else {
                    target.configured_client().clone()
                };
                if let Some(lease) = &lease {
                    ssh.validate(lease).await.map_err(|_| unavailable())?;
                }
                let facts = super::super::target_directory::read(
                    &client,
                    &origin.execution_target_id,
                    None,
                    false,
                )
                .await
                .map_err(|_| unavailable())?;
                if let Some(lease) = &lease {
                    ssh.validate(lease).await.map_err(|_| unavailable())?;
                }
                Some(facts.home)
            }
        } else {
            None
        };
        // These existing local/tmux/SSH adapters are POSIX adapters. Windows
        // grammar support is independent of an unavailable Windows provider.
        Ok((ResolvedFileSource {
            target_configuration_revision: self.file_source_revision(&origin.execution_target_id),
            origin,
            flavor: PathFlavor::Posix,
            home,
        }, download_session))
    }
}

impl ResourceService {
    /// Shared identity/cwd adapter for both the current flow and legacy wires.
    pub(super) async fn session_file_origin(
        &self,
        origin: FileOrigin,
        path: &str,
        codex: Option<&super::super::codex_control::CodexControlService>,
        context: Option<SessionFileContext<'_>>,
    ) -> Result<(FileOrigin, String), FileOpenFailure> {
        self.resolve_session_file_source(origin, path, codex, context)
            .await
            .map(|(origin, path, _)| (origin, path))
    }

    async fn resolve_session_file_source(
        &self,
        mut origin: FileOrigin,
        path: &str,
        codex: Option<&super::super::codex_control::CodexControlService>,
        context: Option<SessionFileContext<'_>>,
    ) -> Result<(FileOrigin, String, Option<polar_station_store_sqlite::DownloadCodexSession>), FileOpenFailure> {
        let Some(session) = origin.terminal_session_id.clone() else {
            return Ok((origin, path.into(), None));
        };
        let invalid = || {
            FileOpenFailure::new(
                FileOpenStage::Source,
                "source_unavailable",
                "The original source Session is unavailable.",
            )
        };
        let key = polar_station_workspace::SessionKey::new(
            polar_station_workspace::ExecutionTargetId::new(origin.execution_target_id.clone())
                .map_err(|_| invalid())?,
            polar_station_workspace::StableTmuxSessionId::new(session.clone())
                .map_err(|_| invalid())?,
        );
        if let Some(codex) = codex {
            if let Some((origin, path, session)) = codex
                .terminal_file_source(&key, path)
                .await
                .map_err(|e| FileOpenFailure::new(FileOpenStage::Source, &e.code, e.message))?
            {
                return Ok((origin, path, Some(session)));
            }
        }
        origin.cwd = if path.starts_with('/') {
            None
        } else {
            Some(
                context
                    .ok_or_else(invalid)?
                    .directory(&origin.execution_target_id, &session)
                    .await
                    .map_err(|_| invalid())?,
            )
        };
        Ok((origin, path.into(), None))
    }
}
