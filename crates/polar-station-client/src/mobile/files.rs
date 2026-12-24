//! One authenticated connection per transfer. Browse and Detail stay independent.
mod cache;
use super::{MobileConnection, MobileProfile};
use anyhow::{ensure, Context, Result};
pub(super) use cache::clear_previews;
use polar_station_protocol::mobile_file_wire::*;
use russh_sftp::client::SftpSession;
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};

#[derive(serde::Serialize)]
pub struct CachedFile {
    pub path: PathBuf,
    #[serde(skip)]
    pub(super) pin: std::fs::File,
    pub ready: MobileFileReadyV1,
}

pub(super) struct Progress {
    pub token: String,
    pub events: tokio::sync::watch::Sender<serde_json::Value>,
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.events
            .send_replace(serde_json::json!({"token":self.token,"finished":true}));
    }
}

async fn copy(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    mut done: u64,
    receipt: &MobileFileReadyV1,
    progress: Option<&Progress>,
) -> Result<()> {
    let total = receipt.version.size;
    let mut buf = vec![0; 65536];
    let mut last = None;
    loop {
        if let Some(progress) = progress {
            if done == total
                || last.is_none_or(|at: std::time::Instant| at.elapsed().as_millis() >= 150)
            {
                progress.events.send_replace(serde_json::json!({"token":progress.token,"bytes":done,"total":total,"id":receipt.id}));
                last = Some(std::time::Instant::now());
            }
        }
        let count = (total - done).saturating_add(1).min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..count]).await?;
        if n == 0 {
            break;
        }
        ensure!(n as u64 <= total - done, "File exceeded its declared size");
        writer.write_all(&buf[..n]).await?;
        done += n as u64;
    }
    ensure!(done == total, "Incomplete file");
    writer.flush().await?;
    Ok(())
}

async fn fingerprint(file: &mut File) -> Result<MobileFileVersionV1> {
    ensure!(file.metadata().await?.is_file(), "Expected a regular file");
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buffer = vec![0; 65536];
    loop {
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        size += n as u64;
    }
    file.rewind().await?;
    Ok(MobileFileVersionV1 {
        size,
        sha256: hash.finalize().into(),
    })
}

async fn begin(
    mut connection: MobileConnection,
    request: MobileFileRequestV1,
) -> Result<(MobileConnection, MobileFileReadyV1)> {
    let result = connection
        .call(MOBILE_FILE_METHOD, serde_json::to_value(request)?)
        .await?;
    Ok((connection, serde_json::from_value(result)?))
}

// russh-sftp spawns its own reader and writer. Keep socket ownership here so
// cancellation (including dropping the caller future) closes the network side.
async fn transfer<F, T>(
    mut connection: MobileConnection,
    run: impl FnOnce(SftpSession) -> F,
) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    let mut wire = polar_tunnel::wss::borrow_upgraded(
        &mut connection.wire,
        NonZeroUsize::new(MOBILE_FILE_FRAME).unwrap(),
    );
    let (mut bridge, stream) = tokio::io::duplex(65536);
    tokio::select! {
        result=async{
            let session=SftpSession::new(stream).await?;
            run(session).await
        }=>result,
        result=tokio::io::copy_bidirectional(&mut bridge,&mut wire)=>{
            result?;
            anyhow::bail!("File connection ended before SFTP completion")
        }
    }
}

/// The provider URL must remain accessible for this operation. Only a leaf
/// name, content version and platform cross the device boundary.
pub async fn upload(
    profile: &MobileProfile,
    address: Option<SocketAddr>,
    path: &Path,
    platform: MobileFilePlatformV1,
) -> Result<MobileFileReadyV1> {
    let mut connection = MobileConnection::connect(profile, address).await?;
    connection.activate(profile.offer_id).await?;
    upload_on(connection, path, platform, None, None, |_| Ok(())).await
}

pub(super) async fn upload_on(
    connection: MobileConnection,
    path: &Path,
    platform: MobileFilePlatformV1,
    resume: Option<String>,
    progress: Option<&Progress>,
    before_close: impl FnOnce(&MobileFileReadyV1) -> Result<()>,
) -> Result<MobileFileReadyV1> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Invalid file name")?
        .to_owned();
    let mut file = File::open(path).await?;
    let version = fingerprint(&mut file).await?;
    let (connection, ready) = begin(
        connection,
        MobileFileRequestV1::Receive {
            name,
            platform,
            resume: resume.clone(),
            version,
        },
    )
    .await?;
    ensure!(
        ready.version == version && !ready.unchanged,
        "Unexpected upload version"
    );
    ensure!(
        resume.is_some() == ready.prefix.is_some()
            && resume.as_ref().is_none_or(|id| id == &ready.id),
        "Unexpected upload receipt"
    );
    let mut offset = 0;
    if let Some(prefix) = ready.prefix {
        ensure!(prefix.size <= version.size, "Invalid resume position");
        let mut hash = Sha256::new();
        let mut buf = vec![0; 65536];
        while offset < prefix.size {
            let n = (prefix.size - offset).min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..n]).await?;
            hash.update(&buf[..n]);
            offset += n as u64;
        }
        ensure!(
            <[u8; 32]>::from(hash.finalize()) == prefix.sha256,
            "The partial upload changed. Cancel it before starting a new upload."
        );
    }
    let receipt = &ready;
    transfer(connection, |session| async move {
        let mut dest = if resume.is_some() {
            session
                .open_with_flags(MOBILE_FILE_OBJECT, russh_sftp::protocol::OpenFlags::WRITE)
                .await?
        } else {
            session.create(MOBILE_FILE_OBJECT).await?
        };
        dest.seek(std::io::SeekFrom::Start(offset)).await?;
        copy(&mut file, &mut dest, offset, receipt, progress).await?;
        // The Host can publish before the client sees CLOSE succeed.
        before_close(receipt)?;
        dest.close().await?;
        Ok(())
    })
    .await?;
    Ok(ready)
}

/// Use a private OS cache root, partitioned by Host, pairing and History identity.
pub async fn open(
    profile: &MobileProfile,
    address: Option<SocketAddr>,
    source: MobileFileSourceV1,
    cache_root: &Path,
) -> Result<CachedFile> {
    let connection = MobileConnection::connect(profile, address).await?;
    activate_and_open(profile, connection, source, cache_root).await
}

/// The carrier is already established. Device authentication and file
/// eligibility still require the same Station upgrade and activation.
#[cfg(feature = "tunnel-io")]
pub async fn open_over(
    profile: &MobileProfile,
    stream: polar_tunnel::BoxIo,
    source: MobileFileSourceV1,
    cache_root: &Path,
) -> Result<CachedFile> {
    let connection = MobileConnection::connect_over(profile, stream).await?;
    activate_and_open(profile, connection, source, cache_root).await
}

async fn activate_and_open(
    profile: &MobileProfile,
    mut connection: MobileConnection,
    source: MobileFileSourceV1,
    cache_root: &Path,
) -> Result<CachedFile> {
    connection.activate(profile.offer_id).await?;
    open_on(connection, profile.offer_id, source, cache_root, None).await
}

async fn cache_directory(path: &Path) -> Result<()> {
    tokio::fs::create_dir_all(path).await?;
    ensure!(
        tokio::fs::symlink_metadata(path).await?.is_dir(),
        "Expected a private cache directory"
    );
    Ok(())
}

// Keep the viewer URL stable when another version of the same Host object
// arrives. The Host name only contributes a short, safe file extension.
pub(super) fn preview_path(root: &Path, ready: &MobileFileReadyV1) -> PathBuf {
    let digest: sha2::digest::Output<Sha256> = ready.version.sha256.into();
    let mut path = root.join(format!("{digest:x}")).join("preview");
    if let Some(ext) = Path::new(&ready.name)
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        path.set_extension(ext);
    }
    path
}

pub(super) async fn open_on(
    connection: MobileConnection,
    offer: uuid::Uuid,
    source: MobileFileSourceV1,
    cache_root: &Path,
    progress: Option<&Progress>,
) -> Result<CachedFile> {
    let key = serde_json::to_vec(&(&connection.host_node_id, offer, &source))?;
    let root = cache_root.join(format!("{:x}", Sha256::digest(key)));
    cache_directory(cache_root).await?;
    cache_directory(&root).await?;
    let target = root.join("content");
    // Pin the exact inode before hashing. A concurrent replacement of the
    // latest link cannot change the bytes underlying this open.
    let stage = tempfile::tempdir_in(&root)?;
    let existing = stage.path().join("existing");
    let cached = match tokio::fs::hard_link(&target, &existing).await {
        Ok(()) => {
            ensure!(
                tokio::fs::symlink_metadata(&existing).await?.is_file(),
                "Invalid file cache entry"
            );
            let mut opts = File::options();
            opts.read(true);
            #[cfg(unix)]
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            let mut file = opts.open(&existing).await?;
            Some(fingerprint(&mut file).await?)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut saved = cache::partial(&root).await?;
    let partial = saved.as_ref().map(|(p, _)| p.clone());
    let (connection, ready) = begin(
        connection,
        MobileFileRequestV1::Open {
            source,
            cached,
            partial,
        },
    )
    .await?;
    let preview = preview_path(&root, &ready);
    let dir = preview.parent().context("Invalid preview path")?;
    cache_directory(dir).await?;
    let pin = cache::pin(dir)?;
    pin.set_modified(std::time::SystemTime::now())?;
    if ready.unchanged {
        ensure!(cached == Some(ready.version), "Cache entry missing");
        tokio::fs::rename(&existing, &preview).await?;
    } else {
        let path = dir.join(".transfer.part");
        let saved = saved
            .take()
            .filter(|(part, _)| dir.ends_with(&part.version_sha256));
        let offset = ready.prefix.map_or(0, |p| p.size);
        if let Some(prefix) = ready.prefix {
            ensure!(
                prefix.size <= ready.version.size
                    && saved.as_ref().is_some_and(|(p, _)| p.bytes == prefix),
                "Unexpected resume offset"
            );
        }
        let mut out = match saved {
            Some((_, file)) => file,
            None => cache::writer(&path, true)?,
        };
        if offset == 0 {
            out.set_len(0).await?;
        }
        ensure!(
            out.metadata().await?.len() == offset,
            "Saved prefix changed"
        );
        out.seek(std::io::SeekFrom::Start(offset)).await?;
        let budget_root = cache_root.to_owned();
        let extra = ready.version.size - offset;
        let _reservation =
            tokio::task::spawn_blocking(move || cache::reserve(&budget_root, extra)).await??;
        let version = ready.version;
        let receipt = &ready;
        let locked = transfer(connection, |session| async move {
            let mut remote = session.open(MOBILE_FILE_OBJECT).await?;
            remote.seek(std::io::SeekFrom::Start(offset)).await?;
            copy(&mut remote, &mut out, offset, receipt, progress).await?;
            remote.close().await?;
            out.flush().await?;
            out.rewind().await?;
            ensure!(
                fingerprint(&mut out).await? == version,
                "File digest mismatch"
            );
            out.sync_all().await?;
            Ok(out)
        })
        .await?;
        // Publish both names atomically without first unlinking a viewer's
        // path. Staging and the version directory share the same filesystem.
        let latest = stage.path().join("latest");
        use std::os::unix::fs::MetadataExt;
        let actual = locked.metadata().await?;
        let named = path.symlink_metadata()?;
        ensure!(
            named.is_file()
                && named.dev() == actual.dev()
                && named.ino() == actual.ino()
                && named.nlink() == 1,
            "Partial file changed"
        );
        tokio::fs::rename(&path, &preview).await?;
        drop(locked);
        tokio::fs::hard_link(&preview, &latest).await?;
        tokio::fs::rename(latest, target).await?;
    }
    Ok(CachedFile {
        path: preview,
        pin,
        ready,
    })
}

/// Only a complete indexed object is eligible. Never open the latest alias
/// or a supplied path in place of the indexed version.
pub(super) async fn offline_file(
    root: &Path,
    entry: &super::cache::previews::Preview,
    verify: bool,
) -> Result<CachedFile> {
    let path = entry.path(root)?;
    let dir = path.parent().context("Missing preview directory")?;
    for ancestor in [root, dir.parent().context("Missing preview object")?, dir] {
        ensure!(
            ancestor.symlink_metadata()?.is_dir(),
            "Preview directory changed"
        );
    }
    let pin = cache::pin(dir)?;
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() == entry.version.size,
        "Saved preview is unavailable"
    );
    if verify {
        let mut file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .await?;
        ensure!(
            file.metadata().await?.is_file() && fingerprint(&mut file).await? == entry.version,
            "Saved preview changed. Open it again online."
        );
        pin.set_modified(std::time::SystemTime::now())?;
    }
    Ok(CachedFile {
        path,
        pin,
        ready: entry.ready(),
    })
}


