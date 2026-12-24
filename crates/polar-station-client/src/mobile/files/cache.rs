//! Files owns a private tree of object/version/preview links. A directory lock
//! protects the lifetime of the native preview, even across a replacement.
use super::*;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
};

pub(super) const LIMIT: u64 = 2 * 1024 * 1024 * 1024;

fn directories(root: &Path) -> Result<Vec<PathBuf>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.len() == 64
            && name.as_encoded_bytes().iter().all(u8::is_ascii_hexdigit)
            && entry.file_type()?.is_dir()
        {
            entries.push(entry.path());
        }
    }
    Ok(entries)
}

pub(super) fn pin(path: &Path) -> Result<fs::File> {
    let dir = fs::File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    dir.try_lock_shared()
        .context("Preview cache is being cleaned")?;
    Ok(dir)
}

pub(super) fn writer(path: &Path, create: bool) -> std::io::Result<File> {
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create(create)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 || m.mode() & 0o077 != 0 {
        return Err(ErrorKind::PermissionDenied.into());
    }
    file.try_lock()?;
    Ok(File::from_std(file))
}

pub(super) async fn partial(root: &Path) -> Result<Option<(MobileFilePrefixV1, File)>> {
    let mut candidates = directories(root)?;
    candidates.sort_by_key(|p| {
        p.join(".transfer.part")
            .symlink_metadata()
            .and_then(|m| m.modified())
            .ok()
    });
    for path in candidates.into_iter().rev() {
        let mut file = match writer(&path.join(".transfer.part"), false) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let bytes = fingerprint(&mut file).await?;
        if bytes.size != 0 {
            return Ok(Some((
                MobileFilePrefixV1 {
                    version_sha256: path.file_name().unwrap().to_string_lossy().into_owned(),
                    bytes,
                },
                file,
            )));
        }
    }
    Ok(None)
}

fn identity(m: &fs::Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}

// Every preview link to one inode counts once. Never sweep an unknown path,
// an active reader or a resumable prefix.
pub(super) fn reserve(root: &Path, extra: u64) -> Result<fs::File> {
    let parent = root
        .parent()
        .filter(|p| p.ends_with("StationFiles"))
        .unwrap_or(root);
    let guard = fs::File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(parent)?;
    guard
        .try_lock()
        .context("Another preview is reserving cache space")?;
    make_room(root, extra, LIMIT)?;
    Ok(guard)
}

pub(super) fn make_room(root: &Path, extra: u64, limit: u64) -> Result<()> {
    ensure!(extra <= limit, "This file exceeds the preview cache limit");
    sweep(root, extra, Some(limit))
}

pub(in crate::mobile) fn clear_previews(host: &str, root: &Path) -> Result<()> {
    let expected = format!("{:x}", Sha256::digest(host.as_bytes()));
    ensure!(
        root.file_name().and_then(|s| s.to_str()) == Some(&expected),
        "Wrong preview cache Host"
    );
    match root.symlink_metadata() {
        Ok(m) => ensure!(m.is_dir(), "Invalid preview cache"),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    sweep(root, 0, None)
}

fn sweep(root: &Path, extra: u64, budget: Option<u64>) -> Result<()> {
    let mut used = 0u64;
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    let installation = root.parent().filter(|p| p.ends_with("StationFiles"));
    let objects = if let Some(all) = installation.filter(|_| budget.is_some()) {
        let mut objects = Vec::new();
        for host in directories(all)? {
            objects.extend(directories(&host)?);
        }
        objects
    } else {
        directories(root)?
    };
    for object in objects {
        for dir in directories(&object)? {
            let mut bytes = 0;
            let mut links = Vec::new();
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name();
                if !(name == ".transfer.part"
                    || name == "preview"
                    || name.to_string_lossy().starts_with("preview."))
                    || !entry.file_type()?.is_file()
                {
                    continue;
                }
                let m = entry.metadata()?;
                let unique = seen.insert(identity(&m));
                if unique {
                    used = used.saturating_add(m.len());
                }
                if name == ".transfer.part" {
                    continue;
                }
                if unique {
                    bytes += m.len();
                }
                links.push((entry.path(), identity(&m)));
            }
            if !links.is_empty() {
                entries.push((dir.metadata()?.modified()?, dir, links, bytes));
            }
        }
    }
    entries.sort_by_key(|v| v.0);
    for (_, dir, links, bytes) in entries {
        if budget.is_some_and(|limit| used.saturating_add(extra) <= limit) {
            break;
        }
        let guard = fs::File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&dir)?;
        if guard.try_lock().is_err() {
            continue;
        }
        let latest = dir.parent().unwrap().join("content");
        for (path, id) in links {
            if latest
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && identity(&m) == id)
            {
                fs::remove_file(&latest)?;
            }
            ensure!(
                path.symlink_metadata()
                    .is_ok_and(|m| m.is_file() && identity(&m) == id),
                "Preview changed during cleanup"
            );
            fs::remove_file(path)?;
        }
        used = used.saturating_sub(bytes);
    }
    ensure!(
        budget.is_none_or(|limit| used.saturating_add(extra) <= limit),
        "Not enough preview cache space. Close another preview or clear the cache."
    );
    Ok(())
}


