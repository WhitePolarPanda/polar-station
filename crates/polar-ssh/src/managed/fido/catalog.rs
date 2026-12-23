//! Password-protected FIDO records. Only public key metadata leaves the local Host.
use super::*;
use crate::{AgentKey, HardwareKeyRequest, HardwareKeyType};
use age::secrecy::ExposeSecret;
use std::{
    fs,
    io::Read,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
};
use zeroize::Zeroizing;

pub(crate) fn data_dir() -> io::Result<PathBuf> {
    let home = std::env::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or_else(invalid)?;
    Ok(home
        .join(if cfg!(target_os = "macos") {
            "Library/Application Support/Polar Station"
        } else {
            ".local/share/polar-station"
        }))
}

fn root() -> io::Result<PathBuf> {
    Ok(data_dir()?.join("fido2"))
}

fn stem(key: &DeviceKey) -> io::Result<String> {
    if !key.validate() || key.source != AgentSource::PasswordFido2 || key.wait_for_unlock {
        return Err(invalid());
    }
    Ok(format!("{:x}", Sha256::digest(key.fingerprint.as_bytes())))
}
pub(crate) fn path(key: &DeviceKey) -> io::Result<PathBuf> {
    Ok(root()?.join(stem(key)?).join("handle.age"))
}

fn read(dir: &Path) -> io::Result<AgentKey> {
    if !dir.symlink_metadata()?.is_dir() || !dir.join("handle.age").symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let f = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("public.json"))?;
    if !f.metadata()?.is_file() || f.metadata()?.len() > 4096 {
        return Err(invalid());
    }
    let key: AgentKey = serde_json::from_reader(f.take(4096)).map_err(|_| invalid())?;
    let pk = PublicKey::from_openssh(&key.public_key).map_err(|_| invalid())?;
    use russh::keys::ssh_key::public::KeyData;
    let app = match pk.key_data() {
        KeyData::SkEd25519(k) => k.application(),
        KeyData::SkEcdsaSha2NistP384(k) => k.application(),
        KeyData::SkEcdsaSha2NistP256(k) => k.application(),
        _ => return Err(invalid()),
    };
    if app.as_bytes() != APPLICATION.to_bytes()
        || !pk.comment().is_empty()
        || key.public_key != pk.to_openssh().map_err(|_| invalid())?
        || key.identity.fingerprint != pk.fingerprint(HashAlg::Sha256).to_string()
        || dir.file_name() != Some(std::ffi::OsStr::new(&stem(&key.identity)?))
        || !(HardwareKeyRequest {
            name: key.comment.clone(),
            require_biometry: false,
            kind: HardwareKeyType::PasswordFidoP256,
        })
        .valid_name()
    {
        return Err(invalid());
    }
    Ok(key)
}

pub(crate) fn list() -> io::Result<Vec<AgentKey>> {
    let base = root()?;
    if !base.try_exists()? {
        return Ok(vec![]);
    }
    let mut keys = vec![];
    for entry in fs::read_dir(base)? {
        let item = entry?;
        if item.file_name().len() == 64 && item.file_type()?.is_dir() {
            keys.push(read(&item.path())?);
        }
    }
    keys.sort_by(|a, b| a.comment.cmp(&b.comment));
    Ok(keys)
}

fn store(
    base: &Path,
    key: &FidoIdentity,
    name: &str,
    password: FidoPassword,
) -> io::Result<AgentKey> {
    let mut public = record::Record::from_identity(key, name)?.entry()?;
    public.identity.source = AgentSource::PasswordFido2;
    let dir = base.join(stem(&public.identity)?);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(base)?;
    if dir.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let tmp = tempfile::tempdir_in(base)?;
    key.save_password(&tmp.path().join("handle.age"), name, password)?;
    let f = fs::File::create_new(tmp.path().join("public.json"))?;
    serde_json::to_writer(&f, &public).map_err(io::Error::other)?;
    f.sync_all()?;
    fs::File::open(tmp.path())?.sync_all()?;
    fs::rename(tmp.path(), &dir)?;
    fs::File::open(base)?.sync_all()?;
    read(&dir)
}

// The dialog receives only public labels. The secret travels once via an anonymous
// pipe, never through the editor projection, control request or command line.
pub(crate) async fn prompt(message: &str) -> io::Result<FidoPassword> {
    #[cfg(target_os = "linux")]
    let cmd = {
        let mut c = tokio::process::Command::new("/usr/bin/zenity");
        c.args([
            "--entry",
            "--hide-text",
            "--no-markup",
            "--title=Polar SSH",
            "--text",
            message,
        ]);
        c
    };
    #[cfg(target_os = "macos")]
    let cmd = {
        let mut c = tokio::process::Command::new("/usr/bin/osascript");
        c.args(["-e","on run argv","-e",r#"return text returned of (display dialog (item 1 of argv) with title "Polar SSH" default answer "" with hidden answer)"#,"-e","end run","--",message]);
        c
    };
    let bytes = dialog(cmd).await?;
    let value = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    if value.trim().is_empty() || value.len() > 1024 || value.contains(['\r', '\n', '\0']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(FidoPassword::from(value.to_owned()))
}

pub(crate) async fn dialog(mut cmd: tokio::process::Command) -> io::Result<Zeroizing<Vec<u8>>> {
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        cmd.kill_on_drop(true)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| io::ErrorKind::TimedOut)??;
    let mut bytes = Zeroizing::new(output.stdout);
    if !output.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Polar SSH authorization cancelled.",
        ));
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(bytes)
}

fn transfer(
    base: &Path,
    file: &Path,
    selected: Option<&DeviceKey>,
    password: FidoPassword,
) -> io::Result<()> {
    if let Some(key) = selected {
        let dir = base.join(stem(key)?);
        let entry = read(&dir)?;
        let identity = FidoIdentity::open_password(&dir.join("handle.age"), key, password.clone())?;
        identity.save_password(file, &entry.comment, password)
    } else {
        let record = FidoIdentity::read_password_record(file, password.clone())?;
        let name = record.entry()?.comment;
        store(base, &record.open()?, &name, password)?;
        Ok(())
    }
}

/// Only the local Host handles file paths, passphrases and encrypted files.
pub async fn transfer_password_fido_key(selected: Option<DeviceKey>) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    if let Some(key) = &selected {
        stem(key)?;
    }
    let save = selected.is_some();
    #[cfg(target_os = "linux")]
    let cmd = {
        let mut cmd = tokio::process::Command::new("/usr/bin/zenity");
        cmd.arg("--file-selection");
        if save {
            cmd.args([
                "--save",
                "--filename=polar-ssh.age",
                "--title=Save encrypted FIDO2 handle",
            ]);
        } else {
            cmd.arg("--title=Restore encrypted FIDO2 handle");
        }
        cmd
    };
    #[cfg(target_os = "macos")]
    let cmd = {
        let mut cmd = tokio::process::Command::new("/usr/bin/osascript");
        cmd.arg("-e").arg(if save {
            r#"POSIX path of (choose file name with prompt "Save encrypted FIDO2 handle" default name "polar-ssh.age")"#
        } else {
            r#"POSIX path of (choose file with prompt "Restore encrypted FIDO2 handle")"#
        });
        cmd
    };
    let file = PathBuf::from(std::ffi::OsStr::from_bytes(&dialog(cmd).await?));
    if !file.is_absolute() {
        return Err(invalid());
    }
    if save && file.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let password = prompt(if save {
        "Enter the key password. This copy will use the same password and still requires the original security key."
    } else {
        "Enter the backup password. Restoring the handle still requires the original security key to sign."
    }).await?;
    tokio::task::spawn_blocking(move || transfer(&root()?, &file, selected.as_ref(), password))
        .await
        .map_err(io::Error::other)?
}

pub async fn create_password_fido_key(request: HardwareKeyRequest) -> io::Result<AgentKey> {
    if !request.valid_name() {
        return Err(invalid());
    }
    let algorithm = enrollment_algorithm(request.kind, true).ok_or_else(invalid)?;
    let password = prompt(
        "Choose a local password to protect the FIDO2 key handle. This is not the device PIN.",
    )
    .await?;
    let confirm = prompt("Confirm the local key password.").await?;
    if password.expose_secret() != confirm.expose_secret() {
        return Err(io::Error::other("The passwords do not match."));
    }
    drop(confirm);
    let device = selection::choose(algorithm, false, None).await?;
    let key = FidoIdentity::enroll(device, algorithm, false).await?;
    tokio::task::spawn_blocking(move || store(&root()?, &key, &request.name, password))
        .await
        .map_err(io::Error::other)?
}


