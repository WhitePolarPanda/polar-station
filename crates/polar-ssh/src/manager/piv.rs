//! Only a verified route may sign. A test connection owns a temporary
//! grant; it never widens the permissions of a configured connection.
use super::*;
use crate::{AgentKey, AgentSource, DeviceKey, DeviceKeyId, PrivateKeyBinding, SetupProbeFailure};
use age::secrecy::ExposeSecret;
use polar_smartcard::{Algorithm, Key, Session, Slot};
use russh::{
    keys::{
        agent::AgentIdentity,
        ssh_encoding::Encode,
        ssh_key::{public::EcdsaPublicKey, Signature},
        HashAlg, PublicKey,
    },
    AgentAuthError, Signer,
};
use std::collections::BTreeMap;

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
fn public(key: &Key) -> io::Result<PublicKey> {
    let ec = EcdsaPublicKey::from_sec1_bytes(key.public_point()).map_err(io::Error::other)?;
    Ok(PublicKey::new(ec.into(), ""))
}

#[derive(Clone)]
struct Entry {
    reader: String,
    key: Key,
    public: PublicKey,
    session: Arc<Session>,
}
impl Entry {
    fn identity(&self) -> DeviceKey {
        identity(&self.public)
    }
    fn describe(&self) -> io::Result<AgentKey> {
        describe(&self.reader, &self.key, &self.public)
    }
}
pub(crate) mod enroll;
fn identity(public: &PublicKey) -> DeviceKey {
    DeviceKey {
        source: AgentSource::Piv,
        fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        wait_for_unlock: true,
    }
}
fn describe(reader: &str, key: &Key, public: &PublicKey) -> io::Result<AgentKey> {
    let curve = match key.algorithm() {
        Algorithm::P256 => "P-256",
        Algorithm::P384 => "P-384",
    };
    let policy = if key.supports_unlock_once() {
        "Unlock once"
    } else {
        "Unlock once unavailable"
    };
    let identity = identity(public);
    let name = enroll::label(&identity)
        .map(|s| format!("{s} · "))
        .unwrap_or_default();
    Ok(AgentKey {
        identity,
        public_key: public.to_openssh().map_err(io::Error::other)?,
        comment: format!(
            "{name}{reader} · {:02X} · {curve} · {policy}",
            key.slot() as u8
        ),
    })
}

// Keep one reader open only for the selected identity. Discovery never
// verifies a PIN and does not assume missing metadata means an empty slot.
fn scan(
    held: BTreeMap<String, Arc<Session>>,
    wanted: Option<DeviceKey>,
) -> io::Result<(Vec<AgentKey>, Option<Entry>)> {
    let mut available = Vec::new();
    let mut problem = None;
    for reader in polar_smartcard::readers().map_err(io::Error::other)? {
        if reader.chars().any(char::is_control) {
            continue;
        }
        let shared = held.get(&reader);
        let session = match shared {
            Some(card) => card.clone(),
            None => match Session::open(&reader) {
                Ok(card) => Arc::new(card),
                Err(e) => {
                    problem = Some(e);
                    continue;
                }
            },
        };
        for slot in [Slot::Authentication, Slot::Signature] {
            let key = match session.inspect(slot) {
                Ok(key) => key,
                Err(polar_smartcard::Error::NotFound) => continue,
                Err(e) => {
                    problem = Some(e);
                    continue;
                }
            };
            let entry = Entry {
                reader: reader.clone(),
                public: public(&key)?,
                key,
                session: session.clone(),
            };
            if Some(&entry.identity()) == wanted.as_ref() {
                return Ok((available, Some(entry)));
            }
            available.push(entry.describe()?);
        }
        if shared.is_none() {
            session.release().map_err(io::Error::other)?;
        }
    }
    if available.is_empty() {
        return Err(problem.map(io::Error::other).unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Insert a PIV card with a P-384 or P-256 key in slot 9A or 9C.",
            )
        }));
    }
    Ok((available, None))
}

pub(crate) async fn list_available() -> io::Result<Vec<AgentKey>> {
    tokio::task::spawn_blocking(|| scan(BTreeMap::new(), None).map(|v| v.0)).await?
}

#[derive(Default)]
struct State {
    active: HashMap<DeviceKeyId, Arc<Grant>>,
    // A probe cannot authorize a saved host. A card-wide lock must still
    // revoke a probe or an ongoing PIN prompt before it can sign.
    borrowed: HashMap<DeviceKeyId, (String, Weak<Session>)>,
}

#[derive(Default)]
pub(super) struct Cards(StdMutex<State>);

#[derive(PartialEq, Eq)]
enum Scope {
    Saved(BTreeMap<String, PrivateKeyBinding>),
    Setup {
        host: String,
        binding: PrivateKeyBinding,
        save_for: Option<String>,
    },
}
impl Scope {
    fn admits(&self, id: Option<&str>, key: &DeviceKey, user: &str, server: &str) -> bool {
        let binding = match (self, id) {
            (Self::Saved(hosts), Some(id)) => hosts.get(id),
            (Self::Setup { binding, .. }, None) => Some(binding),
            _ => None,
        };
        binding
            .is_some_and(|b| b.identity == *key && b.user == user && b.server_fingerprint == server)
    }
    fn saved_binding(&self) -> Option<(&str, &PrivateKeyBinding)> {
        match self {
            Self::Setup {
                save_for: Some(id),
                binding,
                ..
            } => Some((id, binding)),
            _ => None,
        }
    }
    fn description(&self, identity: &DeviceKey) -> io::Result<String> {
        let mut text = format!("PIV key {}\n", identity.fingerprint);
        let add = |text: &mut String, id: &str, b: &PrivateKeyBinding| -> io::Result<()> {
            if b.identity != *identity
                || !SshConnectionManager::valid_managed_user(&b.user)
                || !DeviceKey::valid_fingerprint(&b.server_fingerprint)
            {
                return Err(denied());
            }
            text.push_str(&format!("\n{}@{}  {}", b.user, id, b.server_fingerprint));
            Ok(())
        };
        match self {
            Self::Saved(hosts) if !hosts.is_empty() => {
                text.push_str("Unlock for these hosts until the card is released:");
                for (id, b) in hosts {
                    if !valid_target_id(id) {
                        return Err(denied());
                    }
                    add(&mut text, id, b)?;
                }
            }
            Self::Setup {
                host,
                binding,
                save_for,
            } => {
                if let Some(id) = save_for {
                    if !valid_target_id(id) {
                        return Err(denied());
                    }
                    text.push_str("Unlock for this host if saved, until the card is released:");
                } else {
                    text.push_str("Unlock for this connection test only:");
                }
                add(&mut text, host, binding)?;
            }
            _ => return Err(denied()),
        }
        text.push_str("\n\nEnter the card PIN. Incorrect attempts can lock your card.");
        Ok(text)
    }
}

pub(super) struct Grant {
    entry: Entry,
    scope: Scope,
}
impl Grant {
    pub(super) fn live_for(&self, key: &DeviceKey) -> bool {
        !self.entry.session.revoked() && self.entry.identity() == *key
    }
}
impl Cards {
    pub(super) fn ready(&self, key: &DeviceKey) -> bool {
        self.0
            .lock()
            .expect("PIV grants")
            .active
            .get(&key.key_id())
            .is_some_and(|g| g.live_for(key))
    }
    fn sessions(&self) -> BTreeMap<String, Arc<Session>> {
        let mut state = self.0.lock().expect("PIV grants");
        state
            .borrowed
            .retain(|_, (_, card)| card.strong_count() > 0);
        state
            .active
            .values()
            .map(|g| (g.entry.reader.clone(), g.entry.session.clone()))
            .chain(
                state
                    .borrowed
                    .values()
                    .filter_map(|(reader, card)| Some((reader.clone(), card.upgrade()?))),
            )
            .filter(|(_, card)| !card.revoked())
            .collect()
    }
    fn take_card(&self, key: &DeviceKey) -> Option<Arc<Session>> {
        let mut state = self.0.lock().expect("PIV grants");
        let id = key.key_id();
        let card = state
            .active
            .get(&id)
            .map(|g| g.entry.session.clone())
            .or_else(|| state.borrowed.get(&id)?.1.upgrade())?;
        card.revoke();
        state
            .borrowed
            .retain(|_, (_, session)| !session.ptr_eq(&Arc::downgrade(&card)));
        state
            .active
            .retain(|_, grant| !Arc::ptr_eq(&card, &grant.entry.session));
        Some(card)
    }
    pub(super) async fn shutdown(&self) {
        let old = std::mem::take(&mut *self.0.lock().expect("PIV grants"));
        let _ = tokio::task::spawn_blocking(move || {
            for card in old.active.values().map(|g| g.entry.session.clone()).chain(
                old.borrowed
                    .values()
                    .filter_map(|(_, session)| session.upgrade()),
            ) {
                if let Err(error) = card.release() {
                    tracing::warn!(%error,"PIV reset unconfirmed");
                }
            }
        })
        .await;
    }
}

impl SshConnectionManager {
    pub async fn list_piv_keys(&self) -> io::Result<Vec<AgentKey>> {
        let held = self.inner.piv.sessions();
        tokio::task::spawn_blocking(move || scan(held, None).map(|v| v.0)).await?
    }
    async fn open_piv(&self, key: &DeviceKey, scope: Scope) -> io::Result<Arc<Grant>> {
        if !key.validate() || key.source != AgentSource::Piv {
            return Err(denied());
        }
        let message = scope.description(key)?;
        let held = self.inner.piv.sessions();
        let wanted = key.clone();
        let entry = tokio::task::spawn_blocking(move || scan(held, Some(wanted)))
            .await??
            .1
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Insert the PIV card matching the selected key.",
                )
            })?;
        if !entry.key.supports_unlock_once() {
            return Err(io::Error::other("Unlock once requires a confirmed PIN Once and Touch Never policy. This slot was not modified."));
        }
        {
            let mut state = self.inner.piv.0.lock().expect("PIV grants");
            if self.inner.stopping.load(Ordering::Acquire) || entry.session.revoked() {
                return Err(denied());
            }
            state.borrowed.insert(
                key.key_id(),
                (entry.reader.clone(), Arc::downgrade(&entry.session)),
            );
        }
        let pin = crate::managed::fido::catalog::prompt(&message).await?;
        tokio::task::spawn_blocking(move || {
            entry
                .session
                .unlock_once(&entry.key, pin.expose_secret().as_bytes())
                .map_err(io::Error::other)?;
            Ok(Arc::new(Grant { entry, scope }))
        })
        .await?
    }
    pub async fn unlock_piv(
        &self,
        key: DeviceKey,
        bindings: Vec<(String, PrivateKeyBinding)>,
    ) -> io::Result<()> {
        let _guard = self.lock_signer(&key).await;
        let id = key.key_id();
        let scope = Scope::Saved(bindings.into_iter().collect());
        if self
            .inner
            .piv
            .0
            .lock()
            .expect("PIV grants")
            .active
            .get(&id)
            .is_some_and(|grant| grant.live_for(&key) && grant.scope == scope)
        {
            return Ok(());
        }
        let grant = self.open_piv(&key, scope).await?;
        let mut state = self.inner.piv.0.lock().expect("PIV grants");
        if self.inner.stopping.load(Ordering::Acquire) || !grant.live_for(&key) {
            return Err(denied());
        }
        state.active.insert(id, grant);
        Ok(())
    }
    pub async fn lock_piv(&self, key: &DeviceKey) -> io::Result<()> {
        if let Some(session) = self.inner.piv.take_card(key) {
            tokio::task::spawn_blocking(move || session.release())
                .await?
                .map_err(io::Error::other)?;
        }
        Ok(())
    }
    pub async fn piv_probe(
        &self,
        key: &DeviceKey,
        destination: &str,
        pin: &str,
        save_for: Option<&str>,
    ) -> io::Result<Self> {
        let _guard = self.lock_signer(key).await;
        if !crate::is_canonical_ssh_destination(destination) {
            return Err(denied());
        }
        let (user, host, port) = crate::destination_parts(destination);
        let host = port.map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
        let scope = Scope::Setup {
            host,
            save_for: save_for.map(str::to_owned),
            binding: PrivateKeyBinding {
                identity: key.clone(),
                user: user.to_owned(),
                server_fingerprint: pin.to_owned(),
            },
        };
        let approved = self
            .inner
            .piv
            .0
            .lock()
            .expect("PIV grants")
            .active
            .get(&key.key_id())
            .filter(|g| g.live_for(key) && g.scope.admits(save_for, key, user, pin))
            .map(|g| g.entry.clone());
        let grant = match approved {
            Some(entry) => Arc::new(Grant { entry, scope }),
            None => self.open_piv(key, scope).await?,
        };
        let mut manager = self.with_identity(Some(key)).for_private_key_probe();
        manager.piv_probe = Some(grant);
        Ok(manager)
    }
    /// Called only after verification and a successful revision-checked save.
    /// A pure Test has no destination ID and cannot become a persistent grant.
    pub fn retain_saved_piv(self) -> bool {
        let Some(grant) = self.piv_probe else {
            return false;
        };
        let Some((id, binding)) = grant.scope.saved_binding() else {
            return false;
        };
        let mut state = self.inner.piv.0.lock().expect("PIV grants");
        if self.inner.stopping.load(Ordering::Acquire) || !grant.live_for(&binding.identity) {
            return false;
        }
        let key = binding.identity.key_id();
        let mut hosts = match state.active.get(&key) {
            Some(old) if Arc::ptr_eq(&old.entry.session, &grant.entry.session) => {
                let Scope::Saved(hosts) = &old.scope else {
                    return false;
                };
                if hosts.get(id) == Some(binding) {
                    return true;
                }
                hosts.clone()
            }
            _ => BTreeMap::new(),
        };
        hosts.insert(id.to_owned(), binding.clone());
        state.active.insert(
            key,
            Arc::new(Grant {
                entry: grant.entry.clone(),
                scope: Scope::Saved(hosts),
            }),
        );
        true
    }

    pub(super) fn piv_grant(
        &self,
        key: &DeviceKey,
        id: Option<&str>,
        user: &str,
        pin: &str,
    ) -> Result<Option<Weak<Grant>>, SshConnectionError> {
        if key.source != AgentSource::Piv {
            return Ok(None);
        }
        let state = self.inner.piv.0.lock().expect("PIV grants");
        let grant = match (&self.piv_probe, id) {
            (Some(g), None) if self.private_key_probe => Some(g),
            (None, Some(_)) => state.active.get(&key.key_id()),
            _ => None,
        }
        .filter(|g| g.live_for(key) && g.scope.admits(id, key, user, pin))
        .ok_or_else(Self::invalid_managed_host)?;
        Ok(Some(Arc::downgrade(grant)))
    }
}

fn append_signature(data: &mut Vec<u8>, algorithm: Algorithm, der: &[u8]) -> io::Result<()> {
    let signature = match algorithm {
        Algorithm::P256 => {
            Signature::try_from(p256::ecdsa::Signature::from_der(der).map_err(io::Error::other)?)
        }
        Algorithm::P384 => {
            Signature::try_from(p384_sk::ecdsa::Signature::from_der(der).map_err(io::Error::other)?)
        }
    }
    .map_err(io::Error::other)?;
    let bytes = Vec::<u8>::try_from(signature).map_err(io::Error::other)?;
    bytes.encode(data).map_err(io::Error::other)?;
    Ok(())
}

struct CardSigner(Weak<Grant>);
impl Signer for CardSigner {
    type Error = AgentAuthError;
    async fn auth_sign(
        &mut self,
        _: &AgentIdentity,
        _: Option<HashAlg>,
        mut data: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        let ticket = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let entry = ticket.upgrade().ok_or_else(denied)?.entry.clone();
            let der = entry
                .session
                .sign(&entry.key, &data)
                .map_err(io::Error::other)?;
            append_signature(&mut data, entry.key.algorithm(), &der)?;
            if ticket.upgrade().is_none() || entry.session.revoked() {
                return Err(denied());
            }
            Ok(data)
        })
        .await
        .map_err(io::Error::other)
        .and_then(|r| r)
        .map_err(|e| russh::keys::Error::from(e).into())
    }
}

pub(super) async fn authenticate(
    handshake: crate::managed::PinnedHandshake,
    user: &str,
    ticket: Weak<Grant>,
) -> Result<crate::ManagedSshConnection, SetupProbeFailure> {
    let public = ticket
        .upgrade()
        .ok_or(SetupProbeFailure::SigningFailed)?
        .entry
        .public
        .clone();
    handshake
        .authenticate_signer(user, public, CardSigner(ticket))
        .await
}


