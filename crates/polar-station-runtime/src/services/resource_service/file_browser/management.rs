//! Mutations are tied to confirmed Browse snapshots. Never resolve through the Agent recipient.
use super::super::file_transfer::{BrowserProgress, Progress, Transfer};
use super::{FileBrowserResultV1, RemoteFileLocation as Location, ResourceService};
use polar_ssh::{RemoteEntryKind as Kind, SftpEntryInfo as Info, SftpFiles, SshConnectionLease};
use polar_station_resources::{
    ConflictChoice, FileAction as Action, FileClipboard, FileManagement as Command, FileOutcome,
};
use std::{io, os::unix::fs::MetadataExt, path::Path, time::Duration};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
};

struct Files {
    remote: Option<SftpFiles>,
    _lease: Option<SshConnectionLease>,
}

fn path_string(p: std::path::PathBuf) -> io::Result<String> {
    p.into_os_string()
        .into_string()
        .map_err(|_| io::ErrorKind::InvalidData.into())
}
fn child(parent: &Location, name: &str) -> io::Result<Location> {
    parent.browser_child(name).map_err(io::Error::other)
}
fn error(e: io::Error) -> String {
    match e.kind() {
        io::ErrorKind::TimedOut
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::NotConnected
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::ConnectionReset => {
            format!("{e}. Outcome unknown. Refresh before retrying.")
        }
        io::ErrorKind::CrossesDevices => {
            format!("{e}. Use Copy instead. The source was not removed.")
        }
        _ => e.to_string(),
    }
}
impl Files {
    async fn info(&self, path: &str) -> io::Result<Info> {
        if let Some(r) = &self.remote {
            return r.entry_info(path).await;
        }
        let m = fs::symlink_metadata(path).await?;
        let kind = if m.is_dir() {
            Kind::Directory
        } else if m.is_file() {
            Kind::File
        } else if m.is_symlink() {
            Kind::Symlink
        } else {
            Kind::Other
        };
        Ok(Info {
            kind,
            size: Some(m.len()),
            mode: Some(m.mode()),
            modified: Some(m.mtime()),
        })
    }
    async fn exists(&self, path: &str) -> io::Result<bool> {
        match self.info(path).await {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
    async fn canonical(&self, path: &str) -> io::Result<String> {
        if let Some(r) = &self.remote {
            return r.canonical_path(path).await;
        }
        path_string(fs::canonicalize(path).await?)
    }
    async fn children(&self, path: &str) -> io::Result<Vec<String>> {
        if let Some(r) = &self.remote {
            return r.children(path).await;
        }
        let mut dir = fs::read_dir(path).await?;
        let mut names = vec![];
        while let Some(entry) = dir.next_entry().await? {
            names.push(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| io::ErrorKind::InvalidData)?,
            );
        }
        Ok(names)
    }
    async fn mkdir(&self, path: &str) -> io::Result<()> {
        if let Some(r) = &self.remote {
            return r.create_directory(path).await;
        }
        fs::create_dir(path).await
    }
    async fn link(&self, path: &str) -> io::Result<String> {
        if let Some(r) = &self.remote {
            return r.read_link(path).await;
        }
        path_string(fs::read_link(path).await?)
    }
    async fn new_link(&self, target: &str, path: &str) -> io::Result<()> {
        if let Some(r) = &self.remote {
            return r.link_to(target, path).await;
        }
        fs::symlink(target, path).await
    }
    async fn new_file(&self, path: &str) -> io::Result<Box<dyn AsyncWrite + Unpin + Send>> {
        if let Some(r) = &self.remote {
            return Ok(Box::new(r.write_new(path).await?));
        }
        Ok(Box::new(
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .await?,
        ))
    }
    async fn rename(&self, src: &str, dst: &str) -> io::Result<()> {
        if let Some(r) = &self.remote {
            return r.rename_exclusive(src, dst).await;
        }
        let from = std::ffi::CString::new(src)?;
        let to = std::ffi::CString::new(dst)?;
        tokio::task::spawn_blocking(move || {
            // SAFETY: both NUL-terminated paths live through the call. Never use
            // std::fs::rename here because a concurrent creator must win.
            #[cfg(target_os = "linux")]
            let rc = unsafe {
                libc::renameat2(
                    libc::AT_FDCWD,
                    from.as_ptr(),
                    libc::AT_FDCWD,
                    to.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            };
            #[cfg(target_os = "macos")]
            let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let rc = -1;
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        })
        .await?
    }
    async fn copy_bytes(
        &self,
        src: &str,
        dst: &str,
        expected: Option<u64>,
        progress: &mut Progress,
        job: &mut Transfer,
    ) -> io::Result<()> {
        let mut reader: Box<dyn AsyncRead + Send + Unpin> = match &self.remote {
            Some(r) => Box::new(r.read_regular(src).await?),
            None => Box::new(
                fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(src)
                    .await?,
            ),
        };
        let stage = Path::new(dst).with_file_name(format!(
            ".station-{}",
            polar_identity::generation::new_uuid_v4()
        ));
        let tmp = stage.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        let mut writer = self.new_file(tmp).await?;
        let result = async {
            let mut buf = vec![0; 128 * 1024];
            let mut bytes = 0;
            loop {
                cancelled(job)?;
                let n =
                    tokio::time::timeout(Duration::from_secs(30), reader.read(&mut buf)).await??;
                if n == 0 {
                    break;
                }
                tokio::time::timeout(Duration::from_secs(30), writer.write_all(&buf[..n]))
                    .await??;
                progress.advance(n);
                bytes += n as u64;
            }
            tokio::time::timeout(Duration::from_secs(30), writer.shutdown()).await??;
            if expected.is_some_and(|size| size != bytes) {
                return Err(io::Error::other("The source changed during copy."));
            }
            cancelled(job)?;
            self.rename(tmp, dst).await
        }
        .await;
        drop(writer);
        if result.is_err() {
            if let Some(r) = &self.remote {
                let _ = r.discard_stage(tmp).await;
            } else {
                let _ = fs::remove_file(tmp).await;
            }
        }
        result
    }
}

fn cancelled(job: &mut Transfer) -> io::Result<()> {
    if job.cancel.as_mut().is_some_and(|r| r.try_recv().is_ok()) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
    }
    Ok(())
}

impl ResourceService {
    pub(in crate::services::resource_service) async fn manage_files(&self, cmd: Command) -> Result<FileBrowserResultV1, String> {
        cmd.validate()?;
        let loc = &cmd.location;
        let invalid = "Directory changed or expired. Refresh and try again.";
        let listing = self
            .directories
            .0
            .lock()
            .await
            .get(&cmd.snapshot)
            .cloned()
            .ok_or(invalid)?;
        let revision = {
            let mut entry = listing.lock().await;
            if &entry.location != loc
                || !cmd
                    .names
                    .iter()
                    .all(|n| entry.pending.iter().any(|item| item.name == *n))
            {
                return Err(invalid.into());
            }
            entry.accessed = tokio::time::Instant::now();
            entry.revision.to_string()
        };
        if cmd
            .clipboard
            .as_ref()
            .is_some_and(|c| c.revision != revision)
        {
            return Err(invalid.into());
        }
        let files = if loc.target_id == "local" {
            Files {
                remote: None,
                _lease: None,
            }
        } else {
            let manager = self.candidate_ssh.as_ref().ok_or("SSH unavailable")?;
            let target = self
                .target_registry
                .as_ref()
                .and_then(|r| r.get(&loc.target_id))
                .ok_or(invalid)?;
            if target.configuration_revision().to_string() != revision {
                return Err(invalid.into());
            }
            let lease = target
                .resource_ssh_lease(manager)
                .await
                .map_err(|e| format!("{} · {e}", loc.target_id))?
                .ok_or(invalid)?;
            let remote = manager.open_sftp(&lease).await.map_err(error)?;
            Files {
                remote: Some(remote),
                _lease: Some(lease),
            }
        };
        let context = format!(
            "{} · {} · {}/{}",
            cmd.action.label(),
            loc.target_id,
            loc.path.trim_end_matches('/'),
            cmd.name
                .as_ref()
                .or(cmd.names.first())
                .map_or("", String::as_str)
        );
        self.execute_management(files, cmd, revision)
            .await
            .map(|v| FileBrowserResultV1::Managed(Box::new(v)))
            .map_err(|e| format!("{} · {context}", error(e)))
    }

    async fn execute_management(
        &self,
        files: Files,
        cmd: Command,
        revision: String,
    ) -> io::Result<FileOutcome> {
        let mut out = FileOutcome::default();
        let loc = &cmd.location;
        let entry = || child(loc, &cmd.names[0]);
        match cmd.action {
            Action::NewFile | Action::NewFolder | Action::Rename => {
                let name = cmd.name.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
                let dst = child(loc, name)?;
                if files.exists(&dst.path).await? {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                match cmd.action {
                    Action::NewFolder => files.mkdir(&dst.path).await?,
                    Action::NewFile => files.new_file(&dst.path).await?.shutdown().await?,
                    _ => files.rename(&entry()?.path, &dst.path).await?,
                }
                out.reveal = Some(name.clone());
            }
            Action::Copy | Action::Cut => {
                out.notice = Some(format!(
                    "{} · {} selected on {}",
                    cmd.action.label(),
                    cmd.names.len(),
                    loc.target_id
                ));
                out.clipboard = Some(FileClipboard {
                    location: cmd.location,
                    names: cmd.names,
                    revision,
                    cut: cmd.action == Action::Cut,
                });
            }
            Action::Trash => {
                out.trash_paths = cmd
                    .names
                    .iter()
                    .map(|n| child(loc, n).map(|p| p.path))
                    .collect::<io::Result<_>>()?;
            }
            Action::Properties => {
                let src = entry()?;
                let info = files.info(&src.path).await?;
                out.directory = info.kind == Kind::Directory;
                let mode = info
                    .mode
                    .map(|m| format!("{:04o}", m & 0o7777))
                    .unwrap_or_else(|| "—".into());
                let when = info
                    .modified
                    .and_then(|t| time::OffsetDateTime::from_unix_timestamp(t).ok())
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "—".into());
                let link = if info.kind == Kind::Symlink {
                    format!("\nLink → {}", files.link(&src.path).await?)
                } else {
                    String::new()
                };
                let size = match (out.directory, info.size) {
                    (false, Some(n)) => format!("\n{n} bytes"),
                    _ => String::new(),
                };
                out.notice = Some(format!(
                    "{} · {}\n{:?}{size}\nPermissions  {mode}\nModified  {when}{link}",
                    loc.target_id, src.path, info.kind
                ));
            }
            Action::CalculateSize | Action::Paste => {
                let mut work = vec![];
                let mut skipped = 0;
                let mut moving = false;
                if let Some(clip) = &cmd.clipboard {
                    moving = clip.cut;
                    let dest = files.canonical(&loc.path).await?;
                    for name in &clip.names {
                        let src = child(&clip.location, name)?;
                        let info = files.info(&src.path).await?;
                        if info.kind == Kind::Directory
                            && Path::new(&dest).starts_with(files.canonical(&src.path).await?)
                        {
                            return Err(io::Error::other(format!(
                                "Cannot paste {} inside itself.",
                                src.path
                            )));
                        }
                        let mut dst = child(loc, name)?;
                        if files.exists(&dst.path).await? {
                            match cmd.conflict {
                                ConflictChoice::Ask => {
                                    out.conflict = Some(dst.path);
                                    return Ok(out);
                                }
                                ConflictChoice::Skip => {
                                    skipped += 1;
                                    continue;
                                }
                                ConflictChoice::KeepBoth => {
                                    let (base, ext) = if info.kind == Kind::File {
                                        match name.rfind('.').filter(|i| *i > 0) {
                                            Some(i) => name.split_at(i),
                                            None => (name.as_str(), ""),
                                        }
                                    } else {
                                        (name.as_str(), "")
                                    };
                                    let mut i = 2;
                                    loop {
                                        dst = child(loc, &format!("{base} ({i}){ext}"))?;
                                        if !files.exists(&dst.path).await?
                                            && !clip
                                                .names
                                                .iter()
                                                .any(|n| Path::new(&dst.path).ends_with(n))
                                        {
                                            break;
                                        }
                                        i += 1;
                                    }
                                }
                            }
                        }
                        work.push((src, Some(dst)));
                    }
                } else {
                    work.push((entry()?, None))
                }
                if work.is_empty() {
                    out.notice = Some(format!("{skipped} skipped"));
                    return Ok(out);
                }
                let id = format!("fm-{}", polar_identity::generation::new_uuid_v4());
                let job = self.reserve(&id).map_err(io::Error::other)?;
                let folder = loc.clone();
                job.browser_update(
                    &folder.path,
                    &folder.target_id,
                    "Starting…".into(),
                    BrowserProgress::Running,
                );
                tokio::spawn(run_job(files, job, work, folder, moving, skipped));
                out.job_id = Some(id);
            }
        }
        Ok(out)
    }
}

async fn run_job(
    files: Files,
    mut job: Transfer,
    mut work: Vec<(Location, Option<Location>)>,
    folder: Location,
    moving: bool,
    skipped: usize,
) {
    let mut progress = job.progress(0);
    let mut success = 0;
    let mut failed = 0;
    let mut size = 0;
    let mut detail = String::new();
    let mut last = std::time::Instant::now();
    let operation = if moving {
        "Move"
    } else if work[0].1.is_none() {
        "Size"
    } else {
        "Copy"
    };
    while let Some((src, dst)) = work.pop() {
        if cancelled(&mut job).is_err() {
            detail = "Cancelled".into();
            break;
        }
        if success + failed == 0 || last.elapsed() >= Duration::from_millis(400) {
            job.browser_update(
                &src.path,
                &folder.target_id,
                format!("{operation} · {success} completed · {failed} failed"),
                BrowserProgress::Running,
            );
            last = std::time::Instant::now();
        }
        let step = async {
            if moving {
                let to = &dst.as_ref().ok_or(io::ErrorKind::InvalidInput)?.path;
                if files.exists(to).await? {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                return files.rename(&src.path, to).await;
            }
            let info = files.info(&src.path).await?;
            match info.kind {
                Kind::Directory => {
                    let names = files.children(&src.path).await?;
                    if let Some(dest) = &dst {
                        files.mkdir(&dest.path).await?
                    }
                    for name in names {
                        let sub = child(&src, &name)?;
                        let destination = dst.as_ref().map(|d| child(d, &name)).transpose()?;
                        work.push((sub, destination));
                    }
                }
                Kind::File => {
                    if let Some(dest) = &dst {
                        files
                            .copy_bytes(&src.path, &dest.path, info.size, &mut progress, &mut job)
                            .await?;
                    }
                    size += info.size.unwrap_or(0);
                }
                Kind::Symlink => {
                    if let Some(dest) = &dst {
                        files
                            .new_link(&files.link(&src.path).await?, &dest.path)
                            .await?
                    }
                }
                Kind::Other => return Err(io::Error::other("Special file not copied")),
            }
            Ok(())
        }
        .await;
        match step {
            Ok(()) => success += 1,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                detail = "Cancelled".into();
                break;
            }
            Err(e) => {
                failed += 1;
                let stop = super::super::file_transfer::disconnected(&e);
                if failed <= 3 {
                    detail.push_str(&format!("\n{} · {}", src.path, error(e)));
                }
                if stop {
                    break;
                }
            }
        }
    }
    let complete = failed == 0 && detail.is_empty() && skipped == 0;
    let status = if complete { "Done" } else { "Incomplete" };
    let state = if moving && complete {
        BrowserProgress::Moved
    } else {
        BrowserProgress::Finished
    };
    let bytes = if moving {
        String::new()
    } else {
        format!(" · {size} bytes")
    };
    let note = format!(
        "{status} · {operation}{bytes} · {success} completed · {failed} failed · {skipped} skipped {detail}"
    );
    job.browser_update(&folder.path, &folder.target_id, note, state);
}


