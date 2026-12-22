use anyhow::{ensure, Result};
use std::path::Path;
use tokio::net::UnixListener;
pub fn bind_private(path: &Path) -> Result<UnixListener> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("socket needs private parent directory"))?;
    let meta = std::fs::symlink_metadata(parent)?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && (meta.mode() & 0o077) == 0,
        "SSH socket directory must be owned by this user and mode 0700"
    );
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}
