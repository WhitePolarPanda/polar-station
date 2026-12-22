//! Filesystem validation uses the original Host target and its verified transport.
use super::*;
use polar_station_resources::{FileAccess, FileOrigin, FileReference, PathFlavor, ResolvedFileSource};
#[derive(Debug)]
pub(super) struct ProbeError {
    pub(super) code: &'static str,
    pub(super) message: &'static str,
}

impl From<&'static str> for ProbeError {
    fn from(message: &'static str) -> Self {
        Self { code: "source_file_check_failed", message }
    }
}

impl ProbeError {
    fn denied() -> Self {
        Self { code: "source_check_denied", message: "Reading a file or entering its directory was denied." }
    }

    fn remote(error: anyhow::Error) -> Self {
        use std::io::ErrorKind;
        let kind = error.downcast_ref::<std::io::Error>().map(std::io::Error::kind);
        let (code, message) = match kind {
            Some(ErrorKind::ConnectionRefused) => ("source_channel_refused",
                "The SSH server declined the channel request. The file check did not start."),
            Some(ErrorKind::TimedOut) => ("source_check_timeout", "No file check result arrived within 10 seconds."),
            Some(ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::NotConnected) =>
                ("source_check_disconnected", "The source connection closed before the check completed."),
            Some(ErrorKind::PermissionDenied) => ("source_command_rejected", "The remote command was denied before it could check the path."),
            _ => return "The source query failed without returning a file check result.".into(),
        };
        Self { code, message }
    }
}

impl ResourceService {
    pub(super) async fn resolve_file_candidates(
        &self,
        request: ResourcesRequestEnvelopeV1,
        origin: FileOrigin,
        candidates: Vec<FileReference>,
    ) -> ResourcesResponseEnvelopeV1 {
        if origin.terminal_session_id.is_some()
            || !self
                .current_targets()
                .contains_key(&origin.execution_target_id)
        {
            return self
                .error_response(
                    request.request_id,
                    "resource_session_origin_unavailable",
                    "The original file source is unavailable.",
                )
                .await;
        }
        let source = ResolvedFileSource {
            target_configuration_revision: self.file_source_revision(&origin.execution_target_id),
            origin: origin.clone(),
            flavor: PathFlavor::Posix,
            home: None,
        };
        let refs = match super::file_open::resolve_references(&source, candidates) {
            Ok(refs) => refs,
            Err(failure) => {
                return self
                    .error_response(request.request_id, "resource_file_invalid", failure.message)
                    .await
            }
        };
        let existing = match self
            .existing_candidate_paths(&origin.execution_target_id, &refs, false)
            .await
        {
            Ok(files) => files,
            Err(message) => {
                return self
                    .error_response(request.request_id, "resource_file_check_failed", message.message)
                    .await
            }
        };
        if existing.is_empty() {
            return self.error_response(request.request_id,"resource_file_not_found","No matching file exists on the source machine. Select the complete path and try again.").await;
        }
        if existing.len() > 1 {
            let revision = self.catalog.lock().await.revision;
            return ResourcesResponseEnvelopeV1 {
                protocol_version: PROTOCOL_VERSION,
                api: request.api,
                request_id: request.request_id,
                revision,
                result: ResourcesResultV1::FileAccess {
                    access: FileAccess::ChooseFile {
                        origin,
                        candidates: existing,
                    },
                },
            };
        }
        let reference = existing.into_iter().next().unwrap();
        match self
            .access_resolution(polar_station_resources::ResolvedFile {
                source,
                reference: reference.clone(),
            })
            .await
        {
            Ok(polar_station_resources::FileOpenResolution::Resolved { access_plan, .. }) => {
                ResourcesResponseEnvelopeV1 {
                    protocol_version: PROTOCOL_VERSION,
                    api: request.api,
                    request_id: request.request_id,
                    revision: self.catalog.lock().await.revision,
                    result: ResourcesResultV1::FileAccess {
                        access: FileAccess::Verified {
                            reference,
                            access: Box::new(super::file_open::legacy_access(access_plan)),
                        },
                    },
                }
            }
            Err(failure) => {
                self.error_response(request.request_id, "resource_file_invalid", failure.message)
                    .await
            }
            _ => unreachable!("access planning does not choose files"),
        }
    }

    pub(super) async fn existing_candidate_paths(
        &self,
        target_id: &str,
        candidates: &[FileReference],
        allow_directories: bool,
    ) -> Result<Vec<FileReference>, ProbeError> {
        let mut grouped = BTreeMap::<_, Vec<_>>::new();
        for reference in candidates {
            let directory_allowed = allow_directories
                && reference.anchor.is_none()
                && reference.location.is_none();
            grouped.entry((reference.path.clone(), directory_allowed)).or_default().push(reference);
        }
        let unique: Vec<_> = grouped.keys().cloned().collect();
        let found = self.probe_candidate_paths(target_id, &unique).await?;
        let mut result = Vec::new();
        for (index, path) in found {
            for original in &grouped[&unique[index]] {
                let mut reference = (*original).clone();
                reference.path.clone_from(&path);
                if !result.contains(&reference) { result.push(reference); }
            }
        }
        Ok(result)
    }

    async fn probe_candidate_paths(&self, target_id: &str, candidates: &[(String, bool)]) -> Result<Vec<(usize, String)>, ProbeError> {
        if candidates.is_empty() { return Ok(Vec::new()); }
        if target_id == crate::target_registry::LOCAL_TARGET_ID {
            let candidates = candidates.to_vec();
            return tokio::task::spawn_blocking(move || -> Result<_, ProbeError> {
                let mut existing = Vec::new();
                for (index, (mut path, directory_allowed)) in candidates.into_iter().enumerate() {
                    match std::fs::metadata(&path) {
                        Ok(metadata) if metadata.is_file() || (directory_allowed && metadata.is_dir()) => {
                            if metadata.is_dir() {
                                std::fs::metadata(std::path::Path::new(&path).join("."))
                                    .and_then(|_| std::fs::read_dir(&path))
                                    .map_err(local_check_error)?;
                            } else {
                                std::fs::File::open(&path)
                                    .map_err(local_check_error)?;
                            }
                            if has_parent_component(&path) {
                                path = std::fs::canonicalize(&path)
                                    .map_err(|_| "Cannot resolve the source path.")?
                                    .into_os_string().into_string()
                                    .map_err(|_| "The source path is not UTF-8.")?;
                            }
                            // Keep explicit directory syntax for the native launcher.
                            if metadata.is_dir() && !path.ends_with('/') {
                                path.push('/');
                            }
                            existing.push((index, path));
                        }
                        Ok(_) => {}
                        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
                        Err(error) => return Err(local_check_error(error)),
                    }
                }
                Ok(existing)
            })
            .await
            .map_err(|_| "File checking was interrupted.")?;
        }
        let registry = self
            .target_registry
            .as_ref()
            .ok_or("The source machine is unavailable.")?;
        let ssh = self
            .candidate_ssh
            .as_ref()
            .ok_or("The source connection is unavailable.")?;
        let target = registry
            .get(target_id)
            .ok_or("The source machine is unavailable.")?;
        let gate = target.operation_gate();
        let _guard = gate.read().await;
        let lease = target
            .resource_ssh_lease(ssh)
            .await
            .map_err(|_| "Cannot connect to the source machine.")?;
        let client = if let Some(lease) = &lease {
            target.client_for_lease(ssh, lease.clone()).map_err(|_| "The source connection cannot resolve file paths.")?
        } else {
            target.configured_client().clone()
        };
        if let Some(lease) = &lease {
            ssh.validate(lease)
                .await
                .map_err(|_| "The source connection changed; retry.")?;
        }
        // Resolve .. on the source filesystem; lexical collapse is wrong when
        // a preceding component is a symlink. Reuse target directory facts.
        let mut candidates = candidates.to_vec();
        for (candidate, _) in &mut candidates {
            if has_parent_component(candidate) {
                let path = std::path::Path::new(candidate);
                let directory = path
                    .parent()
                    .and_then(|p| p.to_str())
                    .ok_or("Invalid source directory.")?;
                let name = path
                    .file_name()
                    .and_then(|p| p.to_str())
                    .ok_or("Invalid source file name.")?;
                let facts = super::super::target_directory::read(
                    &client,
                    target_id,
                    Some(directory),
                    false,
                )
                .await
                .map_err(|_| "Cannot resolve the source directory.")?;
                *candidate = format!("{}/{name}", facts.path.trim_end_matches('/'));
            }
        }
        let mut script = String::from("set --");
        for (candidate, allow_directory) in &candidates {
            script.push_str(if *allow_directory { " d " } else { " f " });
            script.push_str(&quote(candidate));
        }
        script.push_str(r#"
denied() { printf 'denied\n'; exit 0; }
i=0
while [ "$#" -gt 0 ]; do
    mode="$1"
    p="$2"
    shift 2
    if [ -f "$p" ]; then
        [ -r "$p" ] || denied
        printf '%s f\n' "$i"
    elif [ "$mode" = d ] && [ -d "$p" ]; then
        [ -r "$p" ] && [ -x "$p" ] || denied
        printf '%s d\n' "$i"
    elif [ ! -e "$p" ]; then
        parent="$(dirname -- "$p")"
        if [ -d "$parent" ] && [ ! -x "$parent" ]; then denied; fi
    fi
    i=$((i+1))
done
"#);
        let bytes = super::super::target_directory::client_output(&client, &script)
            .await
            .map_err(ProbeError::remote)?;
        if let Some(lease) = &lease {
            ssh.validate(lease)
                .await
                .map_err(|_| "The source connection changed; retry.")?;
        }
        let text =
            std::str::from_utf8(&bytes).map_err(|_| "Invalid source file check response.")?;
        text.lines()
            .map(|line| {
                if line == "denied" { return Err(ProbeError::denied()); }
                let invalid = "Invalid source file check response.";
                let (index, kind) = line.split_once(' ').ok_or(invalid)?;
                let index: usize = index.parse().map_err(|_| invalid)?;
                let (path, allow_directory) = candidates.get(index).ok_or(invalid)?;
                match kind {
                    "d" if *allow_directory => Ok((index, format!("{}/", path.trim_end_matches('/')))),
                    "f" => Ok((index, path.clone())),
                    _ => Err(invalid.into()),
                }
            })
            .collect()
    }
}
fn local_check_error(error: std::io::Error) -> ProbeError {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        ProbeError::denied()
    } else {
        "Could not inspect the local file or directory.".into()
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn has_parent_component(path: &str) -> bool {
    std::path::Path::new(path)
        .components()
        .any(|c| c == std::path::Component::ParentDir)
}


