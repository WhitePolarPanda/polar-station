use super::*;
pub use age::secrecy::SecretString as FidoPassword;

use age::secrecy::ExposeSecret;
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use zeroize::Zeroizing;

const PURPOSE: &[u8] = b"Polar SSH FIDO2 credential v1\0";
const MAX_SIZE: usize = 32768;
const LOG_N: u8 = 17;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Cannot unlock this FIDO2 key. Check the password and selected identity.",
    )
}

impl FidoIdentity {
    /// Blocking, for use by the credential owner on a worker thread.
    pub fn save_password(&self, path: &Path, name: &str, password: FidoPassword) -> io::Result<()> {
        if password.expose_secret().trim().is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if path.try_exists()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let parent = path
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or_else(invalid)?;
        let record = record::Record::from_identity(self, name)?.encode()?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let mut recipient = age::scrypt::Recipient::new(password);
        recipient.set_work_factor(LOG_N);
        let encryptor =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .map_err(io::Error::other)?;
        let mut out = encryptor.wrap_output(&mut tmp)?;
        out.write_all(PURPOSE)?;
        out.write_all(&record)?;
        out.finish()?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
        File::open(parent)?.sync_all()
    }

    /// Never invokes HID, Keychain or the TPM service while unlocking.
    pub fn open_password(
        path: &Path,
        expected: &DeviceKey,
        password: FidoPassword,
    ) -> io::Result<Self> {
        if !expected.validate() || !expected.source.requires_station_ssh() {
            return Err(denied());
        }
        let mut key = Self::read_password_record(path, password)?
            .open()
            .map_err(|_| denied())?;
        key.1 = expected.source;
        if &key.identity() != expected {
            return Err(denied());
        }
        Ok(key)
    }
    pub(super) fn read_password_record(
        path: &Path,
        password: FidoPassword,
    ) -> io::Result<record::Record> {
        if !path.is_absolute() || password.expose_secret().trim().is_empty() {
            return Err(denied());
        }
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(denied());
        }
        let mut ciphertext = Vec::new();
        file.take((MAX_SIZE + 1) as u64)
            .read_to_end(&mut ciphertext)?;
        if ciphertext.len() > MAX_SIZE {
            return Err(denied());
        }
        let decryptor = age::Decryptor::new(ciphertext.as_slice()).map_err(|_| denied())?;
        if !decryptor.is_scrypt() {
            return Err(denied());
        }
        let mut identity = age::scrypt::Identity::new(password);
        identity.set_max_work_factor(LOG_N);
        let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_SIZE + 1));
        decryptor
            .decrypt(std::iter::once(&identity as &dyn age::Identity))
            .map_err(|_| denied())?
            .take((MAX_SIZE + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| denied())?;
        let data = bytes.strip_prefix(PURPOSE).ok_or_else(denied)?;
        record::Record::decode(data).map_err(|_| denied())
    }
}


