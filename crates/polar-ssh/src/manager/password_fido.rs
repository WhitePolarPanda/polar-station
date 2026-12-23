//! In-memory authorization for password-protected handles. Only the owner
//! process supplies approved bindings. No password or handle enters a route.
use super::*;
use crate::{DeviceKey, FidoIdentity, FidoPassword, PrivateKeyBinding};

#[derive(Default)]
pub(super) struct PasswordKeys(StdMutex<HashMap<crate::DeviceKeyId, Slot>>);

#[derive(Default)]
struct Slot {
    attempt: Arc<()>,
    grant: Option<Arc<Grant>>,
}

pub(super) struct Grant {
    key: FidoIdentity,
    hosts: HashMap<String, PrivateKeyBinding>,
}

impl PasswordKeys {
    pub(super) fn revoke_all(&self) {
        for slot in self.0.lock().expect("FIDO keys").values_mut() {
            *slot = Slot::default();
        }
    }

    pub(super) fn waiting(&self, key: &DeviceKey) -> Option<bool> {
        if !key.source.requires_station_ssh() {
            return None;
        }
        let waiting = self
            .0
            .lock()
            .expect("FIDO keys")
            .get(&key.key_id())
            .map(|slot| slot.grant.is_none() || key.wait_for_unlock);
        waiting.or_else(|| (key.source == crate::AgentSource::PasswordFido2).then_some(true))
    }

    // The handshake keeps only a weak reference. Re-locking drops the grant
    // even when a connection is still negotiating or waiting on another signer.
    pub(super) fn authorize(
        &self,
        key: &DeviceKey,
        target: Option<&str>,
        user: &str,
        pin: &str,
    ) -> Result<Option<Weak<Grant>>, SshConnectionError> {
        if !key.source.requires_station_ssh() {
            return Ok(None);
        }
        let keys = self.0.lock().expect("FIDO keys");
        let Some(slot) = keys.get(&key.key_id()) else {
            if key.source == crate::AgentSource::PasswordFido2 {
                return Err(SshConnectionManager::invalid_managed_host());
            }
            return Ok(None);
        };
        let grant = slot
            .grant
            .as_ref()
            .ok_or_else(SshConnectionManager::invalid_managed_host)?;
        if !target
            .and_then(|id| grant.hosts.get(id))
            .is_some_and(|b| b.identity == *key && b.user == user && b.server_fingerprint == pin)
        {
            return Err(SshConnectionManager::invalid_managed_host());
        }
        Ok(Some(Arc::downgrade(grant)))
    }
}

impl Grant {
    pub(super) fn for_signature(ticket: &Weak<Self>) -> Option<FidoIdentity> {
        ticket.upgrade().map(|grant| grant.key.clone())
    }
}

impl SshConnectionManager {
    pub async fn password_fido_probe(
        &self,
        key: DeviceKey,
        destination: &str,
        pin: &str,
    ) -> io::Result<Self> {
        use crate::managed::fido::catalog;
        if key.source != crate::AgentSource::PasswordFido2
            || !DeviceKey::valid_fingerprint(pin)
            || destination.chars().any(char::is_control)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = catalog::path(&key)?;
        let pass = catalog::prompt(&format!(
            "Unlock FIDO2 for this connection test only.\n{destination}\nServer {pin}\nKey {}",
            key.fingerprint
        ))
        .await?;
        let identity =
            tokio::task::spawn_blocking(move || FidoIdentity::open_password(&path, &key, pass))
                .await
                .map_err(io::Error::other)??;
        Ok(self.for_fido_probe(identity))
    }

    pub async fn release_password_fido(
        &self,
        key: DeviceKey,
        approved: Vec<(String, PrivateKeyBinding)>,
    ) -> io::Result<()> {
        use crate::managed::fido::catalog;
        let path = catalog::path(&key)?;
        if approved.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut message = format!(
            "Unlock FIDO2 key {} for the following hosts until the Host stops:",
            key.fingerprint
        );
        for (id, b) in &approved {
            if !valid_target_id(id)
                || !Self::valid_managed_user(&b.user)
                || !DeviceKey::valid_fingerprint(&b.server_fingerprint)
                || b.identity != key
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            message.push_str(&format!("\n{}@{}  {}", b.user, id, b.server_fingerprint));
        }
        let pass = catalog::prompt(&message).await?;
        self.unlock_password_fido(path, key, pass, approved).await
    }

    /// Register a locked password identity on startup, or revoke it. This
    /// also invalidates an in-flight unlock before it can publish its result.
    pub fn lock_password_fido(&self, key: &DeviceKey) -> io::Result<()> {
        self.begin_password_unlock(key).map(drop)
    }

    fn begin_password_unlock(&self, key: &DeviceKey) -> io::Result<Arc<()>> {
        if !key.validate() || !key.source.requires_station_ssh() || key.wait_for_unlock {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let slot = Slot::default();
        let ticket = slot.attempt.clone();
        let mut keys = self.inner.password_keys.0.lock().expect("FIDO keys");
        if self.inner.stopping.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        keys.insert(key.key_id(), slot);
        Ok(ticket)
    }

    /// Only accept hosts explicitly approved in the local unlock action.
    /// Never reconstruct the approval set from route candidates.
    pub async fn unlock_password_fido(
        &self,
        path: PathBuf,
        key: DeviceKey,
        password: FidoPassword,
        approved: Vec<(String, PrivateKeyBinding)>,
    ) -> io::Result<()> {
        let mut hosts = HashMap::new();
        for (id, binding) in approved {
            if !valid_target_id(&id)
                || binding.identity != key
                || !Self::valid_managed_user(&binding.user)
                || !DeviceKey::valid_fingerprint(&binding.server_fingerprint)
                || hosts.insert(id, binding).is_some()
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
        }
        if hosts.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let ticket = self.begin_password_unlock(&key)?;
        let _guard = self.lock_signer(&key).await;
        let opened =
            tokio::task::spawn_blocking(move || FidoIdentity::open_password(&path, &key, password))
                .await
                .map_err(io::Error::other)??;
        let mut keys = self.inner.password_keys.0.lock().expect("FIDO keys");
        let identity = opened.identity();
        let slot = keys
            .get_mut(&identity.key_id())
            .filter(|slot| Arc::ptr_eq(&slot.attempt, &ticket))
            .ok_or(io::ErrorKind::Interrupted)?;
        slot.grant = Some(Arc::new(Grant { key: opened, hosts }));
        Ok(())
    }
}


