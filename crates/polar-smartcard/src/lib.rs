//! PIV via exclusive PC/SC connections. Invoke blocking device operations
//! outside async executors. Reader names are hints, never identities.
#![cfg(any(target_os = "macos", target_os = "linux"))]
mod enrollment;
pub use enrollment::Enrollment;
mod pcsc;
mod piv;


use p384::ecdsa::signature::Verifier;
pub use pcsc::readers;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("Could not verify that this slot is empty. No key was written.")]
    UnconfirmedSlot,
    #[error("No empty PIV slot. Choose an existing key or use a different card.")]
    Occupied,
    #[error("Enter the management key in hexadecimal. This is not the card PIN.")]
    ManagementFormat,
    #[error("PIV management authentication failed. No key was written.")]
    ManagementDenied,
    #[error("The card may have created a key. Check Choose key before trying again.")]
    CreationUnknown,
    #[error("PC/SC is unavailable. Check the smart card service and reader driver.")]
    Service,
    #[error("Another application is using this card. Close it and try again.")]
    Busy,
    #[error("The card was removed or reset. Reconnect it to continue.")]
    Removed,
    #[error("Could not confirm the card reset. Unplug the card and check for any newly created key before retrying.")]
    ResetFailed,
    #[error("PC/SC error 0x{0:08x}.")]
    Transport(u32),
    #[error("Card rejected the request (0x{0:04x}).")]
    Card(u16),
    #[error("The card returned an invalid response.")]
    Malformed,
    #[error("Enter a 6 to 8 digit PIV PIN.")]
    PinFormat,
    #[error("Incorrect PIV PIN. Remaining attempts: {0}.")]
    WrongPin(u8),
    #[error("PIV PIN blocked. Use your card management tool to unblock it.")]
    PinBlocked,
    #[error("The card did not authorize this operation.")]
    Authorization,
    #[error("The card does not support this operation.")]
    Unsupported,
    #[error("No PIV key was found in this slot.")]
    NotFound,
    #[error("The selected key or its authorization policy has changed.")]
    Changed,
    #[error("The signature does not match the selected PIV key.")]
    InvalidSignature,
    #[error("The card is locked. Unlock it to continue.")]
    Locked,
}

trait Transport: Send {
    fn transmit(&mut self, command: &[u8]) -> Result<Vec<u8>, Error>;
    fn reset(&mut self) -> Result<(), Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Slot {
    Authentication = 0x9a,
    Signature = 0x9c,
    KeyManagement = 0x9d,
    CardAuthentication = 0x9e,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Algorithm {
    P256 = 0x11,
    P384 = 0x14,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinPolicy {
    Unknown,
    Never,
    Once,
    Always,
}
impl PinPolicy {
    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Never,
            2 => Self::Once,
            3 => Self::Always,
            _ => Self::Unknown,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPolicy {
    Unknown,
    Never,
    Always,
    Cached,
}
impl TouchPolicy {
    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Never,
            2 => Self::Always,
            3 => Self::Cached,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    slot: Slot,
    algorithm: Algorithm,
    point: Vec<u8>,
    pin: PinPolicy,
    touch: TouchPolicy,
}
impl Key {
    fn new(
        slot: Slot,
        algorithm: Algorithm,
        point: &[u8],
        pin: PinPolicy,
        touch: TouchPolicy,
    ) -> Result<Self, Error> {
        let valid = match algorithm {
            Algorithm::P256 => p256::ecdsa::VerifyingKey::from_sec1_bytes(point).is_ok(),
            Algorithm::P384 => p384::ecdsa::VerifyingKey::from_sec1_bytes(point).is_ok(),
        };
        if !valid || !point.starts_with(&[4]) {
            return Err(Error::Malformed);
        }
        Ok(Self {
            slot,
            algorithm,
            point: point.to_vec(),
            pin,
            touch,
        })
    }
    pub fn slot(&self) -> Slot {
        self.slot
    }
    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }
    pub fn public_point(&self) -> &[u8] {
        &self.point
    }
    pub fn policies(&self) -> (PinPolicy, TouchPolicy) {
        (self.pin, self.touch)
    }
    pub fn supports_unlock_once(&self) -> bool {
        self.pin == PinPolicy::Once && self.touch == TouchPolicy::Never
    }
    fn verify_signature(&self, data: &[u8], der: &[u8]) -> Result<(), Error> {
        match self.algorithm {
            Algorithm::P256 => {
                let public = p256::ecdsa::VerifyingKey::from_sec1_bytes(&self.point)
                    .map_err(|_| Error::Malformed)?;
                let signature =
                    p256::ecdsa::Signature::from_der(der).map_err(|_| Error::Malformed)?;
                public
                    .verify(data, &signature)
                    .map_err(|_| Error::InvalidSignature)
            }
            Algorithm::P384 => {
                let public = p384::ecdsa::VerifyingKey::from_sec1_bytes(&self.point)
                    .map_err(|_| Error::Malformed)?;
                let signature =
                    p384::ecdsa::Signature::from_der(der).map_err(|_| Error::Malformed)?;
                public
                    .verify(data, &signature)
                    .map_err(|_| Error::InvalidSignature)
            }
        }
    }
}

struct State {
    card: Box<dyn Transport>,
    unlocked: Vec<Key>,
    reset: Option<Result<(), Error>>,
}

/// All slots of a reader share one exclusive connection. Never reconnect a
/// detached device under an existing authorization.
pub struct Session {
    revoked: AtomicBool,
    state: Mutex<State>,
}
impl Session {
    pub fn open(reader: &str) -> Result<Self, Error> {
        Self::select(Box::new(pcsc::Exclusive::open(reader)?))
    }
    fn select(mut card: Box<dyn Transport>) -> Result<Self, Error> {
        if let Err(e) = piv::select(card.as_mut()) {
            card.reset()?;
            return Err(e);
        }
        Ok(Self {
            revoked: AtomicBool::new(false),
            state: Mutex::new(State {
                card,
                unlocked: Vec::new(),
                reset: None,
            }),
        })
    }
    fn access<T>(
        &self,
        operation: impl FnOnce(&mut State) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Locked)?;
        if self.revoked.load(Ordering::Acquire) {
            return Err(Error::Locked);
        }
        let result = operation(&mut state);
        if self.revoked.load(Ordering::Acquire) {
            return Err(Error::Locked);
        }
        if matches!(
            result,
            Err(Error::Removed
                | Error::Transport(_)
                | Error::Malformed
                | Error::InvalidSignature
                | Error::Service
                | Error::Authorization
                | Error::WrongPin(_)
                | Error::PinBlocked)
        ) {
            self.revoked.store(true, Ordering::Release);
            state.reset()?;
        }
        result
    }
    pub fn revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }
    pub fn inspect(&self, slot: Slot) -> Result<Key, Error> {
        self.access(|s| piv::inspect(s.card.as_mut(), slot))
    }
    /// Never infer policy from slot defaults or from a certificate.
    pub fn unlock_once(&self, key: &Key, pin: &[u8]) -> Result<(), Error> {
        if !key.supports_unlock_once() {
            return Err(Error::Unsupported);
        }
        self.access(|s| {
            if &piv::inspect(s.card.as_mut(), key.slot)? != key {
                return Err(Error::Changed);
            }
            piv::verify(s.card.as_mut(), pin)?;
            if !s.unlocked.contains(key) {
                s.unlocked.push(key.clone());
            }
            Ok(())
        })
    }
    /// Return a verified DER signature for an already admitted key only.
    pub fn sign(&self, key: &Key, message: &[u8]) -> Result<Vec<u8>, Error> {
        self.access(|s| {
            if !s.unlocked.contains(key) {
                return Err(Error::Locked);
            }
            piv::sign(s.card.as_mut(), key, message)
        })
    }
    /// Stop admitting work before waiting for an in-flight signature.
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }
    pub fn release(&self) -> Result<(), Error> {
        self.revoke();
        self.state.lock().unwrap_or_else(|e| e.into_inner()).reset()
    }
}
impl State {
    fn reset(&mut self) -> Result<(), Error> {
        self.unlocked.clear();
        match self.reset.get_or_insert_with(|| self.card.reset()) {
            Ok(()) => Ok(()),
            Err(_) => Err(Error::ResetFailed),
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.release();
    }
}
