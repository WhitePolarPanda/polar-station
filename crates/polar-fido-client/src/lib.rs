//! Blocking CTAP2 device client. No SSH routes, agent, or persistence.
mod native;


use std::{
    ffi::{CStr, CString},
    io,
};
use zeroize::Zeroizing;

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
#[repr(i32)]
pub enum Algorithm {
    Es256 = -7,
    Ed25519 = -8,
    Es384 = -35,
}

fn supports(cose: &[i32], algorithm: Algorithm, client_es384: bool) -> bool {
    if algorithm == Algorithm::Es384 && !client_es384 {
        return false;
    }
    cose.contains(&(algorithm as i32)) || (cose.is_empty() && algorithm == Algorithm::Es256)
}

fn check_flags(flags: u8, verify: bool) -> io::Result<()> {
    let required = if verify { 5 } else { 1 };
    if flags & required != required {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Missing FIDO2 presence or user verification",
        ));
    }
    Ok(())
}

/// Ephemeral selection, never a durable key identifier.
#[derive(Clone)]
pub struct Device {
    path: CString,
    pub name: String,
    pub cose: Vec<i32>,
    client_es384: bool,
    pub pin_configured: bool,
    pub uv_configured: bool,
}
impl Device {
    pub fn supports(&self, algorithm: Algorithm) -> bool {
        supports(&self.cose, algorithm, self.client_es384)
    }
    pub fn path(&self) -> &CStr {
        &self.path
    }
}

pub struct Credential {
    pub public_key: Vec<u8>,
    pub handle: Zeroizing<Vec<u8>>,
}
pub struct Assertion {
    pub signature: Vec<u8>,
    pub flags: u8,
    pub counter: u32,
}

pub use native::{assertion, devices, enroll};
