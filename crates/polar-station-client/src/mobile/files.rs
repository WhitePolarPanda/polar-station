//! One authenticated connection per transfer. Browse and Detail stay independent.
use super::{MobileConnection, MobileProfile};
use anyhow::{ensure, Context, Result};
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
    pub ready: MobileFileReadyV1,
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
    upload_on(connection, path, platform, |_| Ok(())).await
}

pub(super) async fn upload_on(
    connection: MobileConnection,
    path: &Path,
    platform: MobileFilePlatformV1,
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
            version,
        },
    )
    .await?;
    ensure!(
        ready.version == version && !ready.unchanged,
        "Unexpected upload version"
    );
    let receipt = &ready;
    transfer(connection, |session| async move {
        let mut dest = session.create(MOBILE_FILE_OBJECT).await?;
        ensure!(
            tokio::io::copy(&mut file, &mut dest).await? == version.size,
            "Upload source changed"
        );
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
    let mut connection = MobileConnection::connect(profile, address).await?;
    connection.activate(profile.offer_id).await?;
    open_on(connection, profile.offer_id, source, cache_root).await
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
fn preview_path(root: &Path, ready: &MobileFileReadyV1) -> PathBuf {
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
    let (connection, ready) =
        begin(connection, MobileFileRequestV1::Open { source, cached }).await?;
    let preview = preview_path(&root, &ready);
    cache_directory(preview.parent().context("Invalid preview path")?).await?;
    if ready.unchanged {
        ensure!(cached == Some(ready.version), "Cache entry missing");
        tokio::fs::rename(&existing, &preview).await?;
    } else {
        let temp = tempfile::NamedTempFile::new_in(&root)?;
        let mut out = File::from_std(temp.reopen()?);
        let version = ready.version;
        transfer(connection, |session| async move {
            let mut remote = session.open(MOBILE_FILE_OBJECT).await?;
            let n = tokio::io::copy(
                &mut (&mut remote).take(version.size.saturating_add(1)),
                &mut out,
            )
            .await?;
            ensure!(n == version.size, "Incomplete file");
            remote.close().await?;
            out.flush().await?;
            out.rewind().await?;
            ensure!(
                fingerprint(&mut out).await? == version,
                "File digest mismatch"
            );
            out.sync_all().await?;
            Ok(())
        })
        .await?;
        // Publish both names atomically without first unlinking a viewer's
        // path. Staging and the version directory share the same filesystem.
        let latest = stage.path().join("latest");
        tokio::fs::hard_link(temp.path(), &latest).await?;
        temp.persist(&preview)?;
        tokio::fs::rename(latest, target).await?;
    }
    Ok(CachedFile {
        path: preview,
        ready,
    })
}


