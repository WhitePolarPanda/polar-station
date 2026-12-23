//! The editor receives only slot choices and the resulting public key.
//! Selection and management authentication stay inside the trusted Host.
use super::*;
use crate::{managed::fido::catalog, HardwareKeyRequest, HardwareKeyType};
use polar_smartcard::Enrollment;
use sha2::{Digest, Sha256};
use std::io::Read;

fn parameters(kind: HardwareKeyType) -> Option<(Slot, Algorithm)> {
    use HardwareKeyType::*;
    Some(match kind {
        Piv9aP384 => (Slot::Authentication, Algorithm::P384),
        Piv9aP256 => (Slot::Authentication, Algorithm::P256),
        Piv9cP384 => (Slot::Signature, Algorithm::P384),
        Piv9cP256 => (Slot::Signature, Algorithm::P256),
        _ => return None,
    })
}

struct Candidate {
    reader: String,
    info: Enrollment,
}

fn candidates() -> io::Result<Vec<Candidate>> {
    let mut available = Vec::new();
    let mut problem = None;
    for reader in polar_smartcard::readers().map_err(io::Error::other)? {
        if reader.chars().any(char::is_control) {
            continue;
        }
        let result = Session::open(&reader).and_then(|s| {
            let info = s.enrollment();
            s.release()?;
            info
        });
        match result {
            Ok(info) => available.push(Candidate { reader, info }),
            Err(e) => problem = Some(e),
        }
    }
    if available.is_empty() {
        return Err(match problem {
            Some(polar_smartcard::Error::Busy) => io::Error::other(
                "Release the card in Polar SSH or close the other application, then try again.",
            ),
            Some(e) => io::Error::other(e),
            None => io::Error::other(
                "Insert a PIV card with an empty slot (9A or 9C), then check again.",
            ),
        });
    }
    Ok(available)
}

pub(crate) async fn supported() -> io::Result<Vec<HardwareKeyType>> {
    let cards = tokio::task::spawn_blocking(candidates).await??;
    Ok(HardwareKeyType::ALL
        .into_iter()
        .filter(|kind| {
            parameters(*kind)
                .is_some_and(|(slot, _)| cards.iter().any(|c| c.info.slots.contains(&slot)))
        })
        .collect())
}

async fn choose(mut cards: Vec<Candidate>) -> io::Result<Candidate> {
    match cards.len() {
        0 => return Err(io::Error::other(polar_smartcard::Error::Occupied)),
        1 => return Ok(cards.remove(0)),
        _ => (),
    }
    let labels = cards
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{} · {} · serial {}", i + 1, c.reader, c.info.serial))
        .collect::<Vec<_>>();
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("/usr/bin/zenity");
        c.args([
            "--list",
            "--title=Polar SSH",
            "--column=Choose a PIV card",
            "--width=560",
            "--height=280",
        ]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("/usr/bin/osascript");
        c.args(["-e","on run argv","-e",r#"set answer to choose from list argv with prompt "Choose a PIV card" with title "Polar SSH""#,"-e","if answer is false then error number -128","-e","return item 1 of answer","-e","end run","--"]);
        c
    };
    cmd.args(&labels);
    let answer = catalog::dialog(cmd).await?;
    let index = labels
        .iter()
        .position(|label| label.as_bytes() == answer.as_slice())
        .ok_or_else(denied)?;
    Ok(cards.remove(index))
}

fn label_path(key: &DeviceKey) -> io::Result<PathBuf> {
    Ok(catalog::data_dir()?
        .join("piv")
        .join(format!("{:x}", Sha256::digest(key.fingerprint.as_bytes()))))
}

pub(super) fn label(key: &DeviceKey) -> Option<String> {
    let path = label_path(key).ok()?;
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut name = String::new();
    fs::File::open(path)
        .ok()?
        .take(193)
        .read_to_string(&mut name)
        .ok()?;
    HardwareKeyRequest::valid_label(&name).then_some(name)
}

pub async fn create_piv_key(request: HardwareKeyRequest) -> io::Result<AgentKey> {
    let (slot, algorithm) = parameters(request.kind)
        .filter(|_| request.valid_name())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut candidates = tokio::task::spawn_blocking(candidates).await??;
    candidates.retain(|c| c.info.slots.contains(&slot));
    let selected = choose(candidates).await?;
    let name = request.name.trim().to_owned();
    let message = format!("Create “{name}” on {} (serial {})\n{} · PIN once · no touch\nEnter the PIV management key, not the PIN.\n{}",
        selected.reader,selected.info.serial,request.kind.label(),selected.info.key_format());
    let (selected, session, file) = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let dir = catalog::data_dir()?.join("piv");
        fs::create_dir_all(&dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(name.as_bytes())?;
        let s = Session::open(&selected.reader).map_err(io::Error::other)?;
        if s.enrollment().map_err(io::Error::other)? != selected.info {
            return Err(io::Error::other(polar_smartcard::Error::Changed));
        }
        Ok((selected, s, file))
    })
    .await??;
    let secret = catalog::prompt(&message).await?;
    tokio::task::spawn_blocking(move ||{
        let key=session.create(&selected.info,slot,algorithm,secret.expose_secret()).map_err(io::Error::other)?;
        drop(secret);
        let public=public(&key)?;
        let path=label_path(&identity(&public))?;
        file.persist_noclobber(path).map_err(|_|io::Error::other("The PIV key was created, but its name could not be saved. Select it in Choose key."))?;
        describe(&selected.reader,&key,&public)
    }).await?
}
