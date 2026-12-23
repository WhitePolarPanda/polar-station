//! Only flat TOML files cross the wire. No remote paths or executable actions.
use super::normalize;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const LIMIT: usize = 48 * 1024;
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pack {
    pub hash: String,
    pub files: BTreeMap<String, String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u8,
    default: String,
    #[serde(default)]
    types: BTreeMap<String, String>,
}
fn identifier(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}

impl Pack {
    pub fn builtin() -> Self {
        Self::new(BTreeMap::from([
            (
                "config.toml".into(),
                "version=2\ndefault='terminal'\n".into(),
            ),
            ("terminal.toml".into(), super::DEFAULT.into()),
        ]))
    }
    fn new(files: BTreeMap<String, String>) -> Self {
        let mut digest = Sha256::new();
        for (k, v) in &files {
            for part in [k, v] {
                digest.update((part.len() as u64).to_be_bytes());
                digest.update(part.as_bytes());
            }
        }
        Self {
            files,
            hash: format!("{:x}", digest.finalize()),
        }
    }
    pub fn check(&self) -> Result<Value> {
        ensure!(
            self.files.len() <= 33 && serde_json::to_vec(self)?.len() <= LIMIT,
            "Maximum 32 layouts and 48 KiB serialized"
        );
        ensure!(
            Self::new(self.files.clone()).hash == self.hash,
            "Keyboard digest mismatch"
        );
        let index: Index = toml::from_str(
            self.files
                .get("config.toml")
                .context("Missing config.toml")?,
        )?;
        ensure!(index.version == 2, "Expected version 2");
        let mut layouts = BTreeMap::new();
        for (file, body) in &self.files {
            if file == "config.toml" {
                continue;
            }
            let id = file
                .strip_suffix(".toml")
                .filter(|s| identifier(s))
                .context("Invalid keyboard filename")?;
            layouts.insert(
                id,
                normalize(body, false).with_context(|| format!("Invalid layout {id}"))?,
            );
        }
        ensure!(
            layouts.contains_key(index.default.as_str())
                && index
                    .types
                    .values()
                    .all(|id| layouts.contains_key(id.as_str())),
            "Missing referenced layout"
        );
        Ok(json!({"layouts":layouts,"types":index.types,"fallback":index.default,"pack":self}))
    }
    pub fn reply(&self, known: &str) -> Value {
        if self.hash == known {
            json!({"hash":self.hash})
        } else {
            json!({"hash":self.hash,"pack":self})
        }
    }
}

fn read_bounded(path: &Path) -> Result<String> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Expected regular file"
    );
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected regular file");
    let mut data = String::new();
    file.take((LIMIT + 1) as u64).read_to_string(&mut data)?;
    ensure!(data.len() <= LIMIT, "Oversized keyboard file");
    Ok(data)
}
pub fn read(dir: &Path) -> Result<Option<Pack>> {
    if !dir.try_exists()? {
        return Ok(None);
    }
    ensure!(
        fs::symlink_metadata(dir)?.is_dir(),
        "Expected keyboard directory"
    );
    let mut files = BTreeMap::new();
    let mut total = 0;
    for e in fs::read_dir(dir)? {
        let e = e?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid filename"))?;
        ensure!(
            name.ends_with(".toml") && files.len() < 33,
            "Only TOML layouts allowed"
        );
        let body = read_bounded(&e.path())?;
        total += body.len();
        ensure!(total <= LIMIT, "Oversized keyboard directory");
        files.insert(name, body);
    }
    if files.is_empty() {
        return Ok(None);
    }
    let pack = Pack::new(files);
    pack.check()?;
    Ok(Some(pack))
}
fn backup(dir: &Path) -> PathBuf {
    dir.with_file_name(".station-keyboards.previous.json")
}
pub fn previous(dir: &Path) -> Result<Pack> {
    let p: Pack = serde_json::from_str(&read_bounded(&backup(dir))?)?;
    p.check()?;
    Ok(p)
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn exchange(a: &Path, b: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // Both C strings live through the syscall. Swap siblings on one filesystem.
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    #[cfg(target_vendor = "apple")]
    let status = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    if status != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
fn exchange(_: &Path, _: &Path) -> Result<()> {
    anyhow::bail!("Atomic exchange unavailable")
}

pub fn replace(dir: &Path, expected: &str, next: &Pack) -> Result<()> {
    static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = WRITES
        .lock()
        .map_err(|_| anyhow::anyhow!("Keyboard store unavailable"))?;
    next.check()?;
    let parent = dir.parent().context("Missing parent")?;
    fs::create_dir_all(parent)?;
    let tmp = tempfile::tempdir_in(parent)?;
    for (name, body) in &next.files {
        fs::write(tmp.path().join(name), body)?;
    }
    let old = read(dir)?;
    ensure!(
        old.as_ref().map_or("", |p| p.hash.as_str()) == expected,
        "Keyboard changed. Review again."
    );
    if let Some(old) = old {
        if old == *next {
            return Ok(());
        }
        let mut save = tempfile::NamedTempFile::new_in(parent)?;
        save.write_all(&serde_json::to_vec(&old)?)?;
        save.as_file().sync_all()?;
        save.persist(backup(dir))?;
    }
    if dir.try_exists()? {
        exchange(tmp.path(), dir)?
    } else {
        fs::rename(tmp.path(), dir)?
    }
    Ok(())
}


