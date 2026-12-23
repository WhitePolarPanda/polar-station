//! Bind a mobile file hit to the original Codex thread, then use the same
//! recognition, source checks and candidate probes as desktop File Open.
use super::{file_open::VerifiedFiles, ResourceService};
use crate::services::codex_control::CodexControlService;
use polar_station_protocol::{
    mobile_file_wire::{MobileFileResolutionV1 as Resolution, MobileFileSourceV1},
    mobile_wire::MobileAuthorizationV1,
    CodexBindingV1, ExecutionTarget,
};
use polar_station_resources::{
    recognize_file_capture, Browse, FileOpenFailure, FileOpenStage, FileOrigin, FileReferenceInput,
    PathFlavor, RemoteFileLocation, ResolvedFile,
};

use polar_station_resources::FileCorrections;
use polar_station_store_sqlite::ActiveMobileGrant;
use sha2::{Digest, Sha256};

fn unavailable() -> FileOpenFailure {
    FileOpenFailure::new(
        FileOpenStage::Source,
        "source_changed",
        "The original conversation or its file source changed. Reopen the conversation.",
    )
}

/// Only constructed from a verified Chat occurrence or live subscription.
pub struct MobileReference<'a> {
    grant: &'a ActiveMobileGrant,
    key: [u8; 32],
    edit: Option<String>,
    choice: Option<String>,
    accepted: Option<uuid::Uuid>,
}

impl<'a> MobileReference<'a> {
    pub fn new(
        grant: &'a ActiveMobileGrant,
        occurrence: &[u8],
        edit: Option<String>,
        choice: Option<String>,
        accepted: Option<uuid::Uuid>,
    ) -> Self {
        let mut digest = Sha256::new();
        digest.update(
            serde_json::to_vec(&(
                "station.mobile.reference",
                &grant.device_node_id,
                &grant.grant_id,
                grant.revision,
            ))
            .expect("grant identity is serializable"),
        );
        digest.update(occurrence);
        Self {
            grant,
            key: digest.finalize().into(),
            edit,
            choice,
            accepted,
        }
    }
}

impl ResourceService {
    fn mobile_corrections(&self) -> Option<FileCorrections> {
        let root = self.downloads.as_ref()?.database.path().parent()?;
        Some(FileCorrections::in_directory(
            root.join("mobile-file-corrections"),
        ))
    }

    async fn mobile_capture(
        &self,
        original: FileReferenceInput,
        request: &MobileReference<'_>,
    ) -> Result<FileReferenceInput, FileOpenFailure> {
        if request.accepted.is_some() && request.edit.is_none() {
            return Err(unavailable());
        }
        let capture = match &request.edit {
            Some(text) => FileReferenceInput::Selection { text: text.clone() },
            None => original,
        };
        let mut input = recognize_file_capture(capture, PathFlavor::Posix)?;
        if let FileReferenceInput::Recognized {
            correction,
            correction_scope_requested,
            ..
        } = &mut input
        {
            *correction_scope_requested = request.edit.is_some();
            *correction = None;
            if request.edit.is_none() {
                if let Some(store) = self.mobile_corrections() {
                    let key = request.key;
                    *correction = tokio::task::spawn_blocking(move || store.for_occurrence(&key))
                        .await
                        .ok()
                        .flatten()
                        .map(Box::new);
                }
            }
        }
        Ok(input)
    }

    pub async fn mobile_chat_reference(
        &self,
        codex: &CodexControlService,
        binding: &CodexBindingV1,
        key: &polar_station_protocol::SessionKeyV1,
        auth: &MobileAuthorizationV1,
        input: FileReferenceInput,
        request: &MobileReference<'_>,
    ) -> Result<Resolution, FileOpenFailure> {
        if !auth.validate() || !auth.read.contains(&key.execution_target) {
            return Err(unavailable());
        }
        let input = self.mobile_capture(input, request).await?;
        let origin = FileOrigin {
            execution_target_id: key.execution_target.as_str().to_string(),
            terminal_session_id: Some(key.tmux_session_id.clone()),
            cwd: None,
        };
        // No terminal cwd fallback for a Chat hit.
        let (source, session) = self
            .resolve_open_source(origin, &input, Some(codex), None)
            .await?;
        let session = session
            .filter(|s| {
                s.owner_host_id == binding.owner_host_id
                    && s.endpoint_id == binding.endpoint_id
                    && s.session_id == binding.thread_id
            })
            .ok_or_else(unavailable)?;
        if !auth
            .read
            .iter()
            .any(|t| t.as_str() == source.origin.execution_target_id)
        {
            return Err(unavailable());
        }
        let verified = self
            .verify_open_files(Ok((source, Some(session))), input)
            .await?;
        self.mobile_verified_reference(auth, verified, request)
            .await
    }

    pub async fn mobile_notice_reference(
        &self,
        codex: &CodexControlService,
        origin: &polar_station_inbox::CodexCompletionOrigin,
        auth: &MobileAuthorizationV1,
        input: FileReferenceInput,
        request: &MobileReference<'_>,
    ) -> Result<Resolution, FileOpenFailure> {
        if !auth.validate()
            || !auth
                .read
                .iter()
                .any(|t| t.as_str() == origin.execution_target_id)
        {
            return Err(unavailable());
        }
        let input = self.mobile_capture(input, request).await?;
        let path = input
            .recognized_references()
            .find(|r| !r.path.starts_with('/'))
            .or_else(|| input.recognized_references().next())
            .ok_or_else(unavailable)?;
        // An absolute edit can only be remembered if the original thread's
        // directory can also be established. Keep offline absolute opens usable.
        let (mut source, _, session) = codex
            .original_thread_file_source(
                origin.owner_host_id.clone(),
                origin.endpoint_id.clone(),
                origin.thread_id.clone(),
                None,
                &path.path,
            )
            .await
            .map_err(|e| FileOpenFailure::new(FileOpenStage::Source, &e.code, e.message))?;
        if source.cwd.is_none()
            && matches!(
                &input,
                FileReferenceInput::Recognized {
                    correction: Some(_),
                    ..
                } | FileReferenceInput::Recognized {
                    correction_scope_requested: true,
                    ..
                }
            )
        {
            if let Ok((with_cwd, _, _)) = codex
                .original_thread_file_source(
                    origin.owner_host_id.clone(),
                    origin.endpoint_id.clone(),
                    origin.thread_id.clone(),
                    None,
                    ".",
                )
                .await
            {
                if with_cwd.execution_target_id == source.execution_target_id {
                    source.cwd = with_cwd.cwd;
                }
            }
        }
        if source.execution_target_id != origin.execution_target_id {
            return Err(unavailable());
        }
        let (source, _) = self.resolve_open_source(source, &input, None, None).await?;
        let verified = self
            .verify_open_files(Ok((source, Some(session))), input)
            .await?;
        self.mobile_verified_reference(auth, verified, request)
            .await
    }

    pub async fn mobile_shell_reference(
        &self,
        auth: &MobileAuthorizationV1,
        target: &ExecutionTarget,
        target_revision: u64,
        cwd: String,
        input: FileReferenceInput,
        request: &MobileReference<'_>,
    ) -> Result<Resolution, FileOpenFailure> {
        if !auth.validate()
            || !auth.read.contains(target)
            || self.file_source_revision(target.as_str()) != Some(target_revision)
        {
            return Err(unavailable());
        }
        let origin = FileOrigin {
            execution_target_id: target.as_str().to_owned(),
            terminal_session_id: None,
            cwd: cwd.starts_with('/').then_some(cwd),
        };
        let input = self.mobile_capture(input, request).await?;
        let source = self.resolve_open_source(origin, &input, None, None).await?;
        if source.0.target_configuration_revision != Some(target_revision) {
            return Err(unavailable());
        }
        let verified = self.verify_open_files(Ok(source), input).await?;
        self.mobile_verified_reference(auth, verified, request)
            .await
    }

    async fn mobile_verified_reference(
        &self,
        auth: &MobileAuthorizationV1,
        verified: VerifiedFiles,
        request: &MobileReference<'_>,
    ) -> Result<Resolution, FileOpenFailure> {
        let VerifiedFiles {
            source,
            files,
            session,
            context,
        } = verified;
        let target_id = source.origin.execution_target_id.clone();
        if !auth.read.iter().any(|t| t.as_str() == target_id) {
            return Err(unavailable());
        }
        let choice = request.choice.as_deref();
        if choice.is_none() && files.len() > 1 {
            return Ok(Resolution::Choices {
                paths: files.into_iter().map(|r| r.path).collect(),
            });
        }
        let reference = files
            .into_iter()
            .find(|r| choice.is_none_or(|path| path == r.path))
            .ok_or_else(|| unavailable().with_context(context))?;
        let file = ResolvedFile { source, reference };
        self.check_resolved_file(&file)?;
        let path = &file.reference.path;
        if path.ends_with('/') {
            let directory = path.trim_end_matches('/');
            return Ok(Resolution::Directory {
                folder: RemoteFileLocation {
                    target_id,
                    path: if directory.is_empty() {
                        "/".into()
                    } else {
                        directory.into()
                    },
                },
            });
        }
        let (parent, name) = path.rsplit_once('/').ok_or_else(unavailable)?;
        let folder = RemoteFileLocation {
            target_id,
            path: if parent.is_empty() {
                "/".into()
            } else {
                parent.into()
            },
        };
        let local = ExecutionTarget::local();
        if !auth.read.contains(&local) {
            return Err(unavailable());
        }
        // A viewer callback must never issue another Browse or SSH download.
        if let Some(token) = request.accepted {
            let downloads = self.downloads.as_ref().ok_or_else(unavailable)?;
            let mut store = self.mobile_corrections().ok_or_else(unavailable)?;
            let key = request.key;
            let mut previews = downloads.previews.lock().await;
            if !previews.accept(&key, token, &file) {
                return Err(unavailable());
            }
            let saved = tokio::task::spawn_blocking(move || store.remember_occurrence(&key, &file))
                .await
                .map_err(|_| unavailable())?;
            return saved
                .then_some(Resolution::Remembered)
                .ok_or_else(unavailable);
        }
        let source = if folder.target_id == local.as_str() {
            // Local previews also use the regular directory snapshot capability.
            let query = Browse {
                location: folder.clone(),
                action: Default::default(),
                trail: Default::default(),
                query: String::new(),
                hidden: true,
                order: Default::default(),
                snapshot: None,
                selection: None,
                reveal: Some(name.into()),
                offset: 0,
            };
            query.validate().map_err(|_| unavailable())?;
            let polar_station_protocol::FileBrowserResultV1::Listing(list) = self
                .browse_query(query, 1, false)
                .await
                .map_err(|_| unavailable())?
            else {
                return Err(unavailable());
            };
            self.checked_browser_file(&list.snapshot, name, auth)
                .await
                .map_err(|_| unavailable())?;
            MobileFileSourceV1::Browse {
                snapshot: list.snapshot,
                name: name.into(),
            }
        } else {
            if !auth.write.contains(&local) {
                return Err(FileOpenFailure::new(
                    FileOpenStage::Access,
                    "permission_denied",
                    "Saving a remote copy requires permission to write to History.",
                ));
            }
            let row = self.download_file(&file, session).await?;
            MobileFileSourceV1::Download {
                download_id: row.download_id,
            }
        };
        if request.edit.is_some() && file.source.origin.cwd.is_some() {
            if let Some(downloads) = &self.downloads {
                downloads.previews.lock().await.stage(
                    request.key,
                    request.grant,
                    source.clone(),
                    file,
                );
            }
        }
        Ok(Resolution::Ready { source, folder })
    }
}




