//! Inclusion-only domain retention: never grants an index-artifact exemption.
//! Intent precedes CAS publication; committed references are mandatory forever.
use super::*;
use cap_fs_ext::DirExt;
use polar_cas::verification::ContentVerifier;

const DIRECTORY: &str = "ideacave-retained-v1";
const MAX_REFERENCES: usize = 100_000;
const MAX_RETAINED_BYTES: u64 = 1 << 40;
const MAX_RETAINED_FILE: u64 = 512 << 20;
const TEMP: &str = "record.tmp";

struct Ledger {
    dir: Dir,
    _lock: File,
    refs: BTreeMap<String, (ContentRef, bool)>,
    total_bytes: u64,
}
fn sync(dir: &Dir) -> Result<()> {
    dir.open(".")?.sync_all()?;
    Ok(())
}
fn child(parent: &Dir, name: &str) -> Result<Dir> {
    match parent.create_dir(name) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let dir = parent.open_dir_nofollow(name)?;
    sync(parent)?;
    Ok(dir)
}
fn verify(store: &LocalCas, reference: &ContentRef) -> Result<bool> {
    let Some(mut file) = store.open_shared_file(reference)? else {
        return Ok(false);
    };
    let mut verifier = ContentVerifier::default();
    let mut buffer = [0u8; 64 << 10];
    let mut bytes = 0u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes = bytes.checked_add(count as u64).ok_or(Error::Limit)?;
        if bytes > reference.size_bytes {
            return Err(Error::Conflict);
        }
        verifier.update(&buffer[..count])?;
    }
    if verifier.finish().reference(&reference.id)? != *reference {
        return Err(Error::Conflict);
    }
    Ok(true)
}
impl Ledger {
    fn open(store: &LocalCas) -> Result<Self> {
        let root = Dir::open_ambient_dir(store.root(), cap_std::ambient_authority())?;
        let metadata = child(&root, ".polar-index-artifacts-v1")?;
        let dir = child(&metadata, DIRECTORY)?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .create(true)
            .follow(FollowSymlinks::No);
        let lock = dir.open_with("lock", &options)?.into_std();
        if !lock.metadata()?.is_file() {
            return Err(Error::Conflict);
        }
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
            .map_err(|e| Error::Io(e.into()))?;
        let mut ledger = Self {
            dir,
            _lock: lock,
            refs: BTreeMap::new(),
            total_bytes: 0,
        };
        for (count, entry) in ledger.dir.entries()?.enumerate() {
            if count >= MAX_REFERENCES * 2 + 2 {
                return Err(Error::Limit);
            }
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| Error::Conflict)?;
            if !ledger.dir.symlink_metadata(&name)?.is_file() {
                return Err(Error::Conflict);
            }
            if name == "lock" || name == TEMP {
                continue;
            }
            let (hex, committed) = if let Some(hex) = name.strip_suffix(".json") {
                (hex, true)
            } else if let Some(hex) = name.strip_suffix(".pending") {
                (hex, false)
            } else {
                return Err(Error::Conflict);
            };
            let mut options = OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            let file = ledger.dir.open_with(&name, &options)?;
            if file.metadata()?.len() > 4096 {
                return Err(Error::Limit);
            }
            let mut bytes = Vec::new();
            file.take(4097).read_to_end(&mut bytes)?;
            if bytes.len() > 4096 {
                return Err(Error::Limit);
            }
            let reference: ContentRef = serde_json::from_slice(&bytes)?;
            reference.id.require_sha256()?;
            if canonical_json_bytes(&reference)? != bytes {
                return Err(Error::Conflict);
            }
            if reference.id.hex() != hex {
                return Err(Error::Conflict);
            }
            ledger.include(&reference, committed)?;
        }
        Ok(ledger)
    }
    fn include(&mut self, reference: &ContentRef, committed: bool) -> Result<()> {
        if reference.size_bytes > MAX_RETAINED_FILE {
            return Err(Error::Limit);
        }
        let key = reference.id.hex();
        if let Some((old, state)) = self.refs.get_mut(&key) {
            if old != reference {
                return Err(Error::Conflict);
            }
            *state |= committed;
            return Ok(());
        }
        if self.refs.len() >= MAX_REFERENCES {
            return Err(Error::Limit);
        }
        let total = self
            .total_bytes
            .checked_add(reference.size_bytes)
            .ok_or(Error::Limit)?;
        if total > MAX_RETAINED_BYTES {
            return Err(Error::Limit);
        }
        self.total_bytes = total;
        self.refs.insert(key, (reference.clone(), committed));
        Ok(())
    }
    fn write(&self, reference: &ContentRef, suffix: &str) -> Result<()> {
        // The only abandoned temporary is unselected metadata, never payload.
        match self.dir.symlink_metadata(TEMP) {
            Ok(meta) if meta.is_file() => self.dir.remove_file(TEMP)?,
            Ok(_) => return Err(Error::Conflict),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        let mut file = self.dir.open_with(TEMP, &options)?;
        file.write_all(&canonical_json_bytes(reference)?)?;
        file.sync_all()?;
        self.dir
            .rename(TEMP, &self.dir, format!("{}{suffix}", reference.id.hex()))?;
        sync(&self.dir)
    }
    fn remove_pending(&self, reference: &ContentRef) -> Result<()> {
        match self
            .dir
            .remove_file(format!("{}.pending", reference.id.hex()))
        {
            Ok(()) => sync(&self.dir),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    fn commit(&mut self, reference: &ContentRef) -> Result<()> {
        self.write(reference, ".json")?;
        self.include(reference, true)?;
        self.remove_pending(reference)
    }
}
pub(super) fn publish(store: &LocalCas, bytes: &[u8]) -> Result<ContentRef> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::Limit);
    }
    let reference = ContentRef {
        id: ObjectId::for_bytes(bytes),
        size_bytes: bytes.len() as u64,
    };
    let mut ledger = Ledger::open(store)?;
    ledger.include(&reference, false)?;
    if !ledger.refs[&reference.id.hex()].1 {
        ledger.write(&reference, ".pending")?;
    }
    ;
    let published = store.publish_shared_generated_bytes(bytes)?;
    ;
    if published != reference {
        return Err(Error::Conflict);
    }
    ledger.commit(&reference)?;
    ;
    Ok(reference)
}
pub(super) fn objects(store: &LocalCas) -> Result<Vec<ContentRef>> {
    let mut ledger = Ledger::open(store)?;
    let entries: Vec<_> = ledger.refs.values().cloned().collect();
    let mut retained = Vec::new();
    for (reference, committed) in entries {
        if !verify(store, &reference)? {
            if committed {
                return Err(Error::Conflict);
            }
            ledger.remove_pending(&reference)?;
            continue;
        }
        if !committed {
            ledger.commit(&reference)?;
        }
        retained.push(reference);
    }
    Ok(retained)
}
pub(super) fn enroll(store: &LocalCas, references: &[ContentRef]) -> Result<()> {
    if references.len() > MAX_REFERENCES {
        return Err(Error::Limit);
    }
    let mut ledger = Ledger::open(store)?;
    // Check the complete imported budget before reading or recording payloads.
    for reference in references {
        reference.id.require_sha256()?;
        ledger.include(reference, false)?;
    }
    for reference in references {
        if !verify(store, reference)? {
            return Err(Error::Conflict);
        }
    }
    for reference in references {
        ledger.commit(reference)?;
    }
    Ok(())
}




