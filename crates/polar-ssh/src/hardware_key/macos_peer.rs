//! Identify the desktop on the accepted control socket using Darwin's audit token.

use core_foundation::{
    array::CFArray,
    base::{CFType, CFTypeRef, TCFType},
    data::CFData,
    string::CFString,
};
use security_framework::os::macos::code_signing::{
    Flags, GuestAttributes, SecCode, SecRequirement,
};
use std::{ffi::c_void, io, os::fd::AsRawFd, ptr};
use tokio::net::UnixStream;

const HOST: &str = "com.polarealm.polar-station.host";
const CLIENT: &str = "com.polarealm.polar-station";

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecTaskCreateFromSelf(allocator: *const c_void) -> CFTypeRef;
    fn SecTaskCopyValueForEntitlement(
        task: CFTypeRef,
        entitlement: *const c_void,
        error: *mut *const c_void,
    ) -> CFTypeRef;
}

fn own_team() -> io::Result<String> {
    let unavailable = || {
        io::Error::other(
        "Polar SSH private needs a provisioned Polar Station Host. Install the official signed app or select another key source."
    )
    };
    let task = unsafe { SecTaskCreateFromSelf(ptr::null()) };
    if task.is_null() {
        return Err(unavailable());
    }
    let task = unsafe { CFType::wrap_under_create_rule(task) };
    let entitlement = |name: &str| {
        let key = CFString::new(name);
        let value = unsafe {
            SecTaskCopyValueForEntitlement(task.as_CFTypeRef(), key.as_CFTypeRef(), ptr::null_mut())
        };
        if value.is_null() {
            return Err(unavailable());
        }
        Ok(unsafe { CFType::wrap_under_create_rule(value) })
    };
    let team = entitlement("com.apple.developer.team-identifier")?
        .downcast_into::<CFString>()
        .ok_or_else(unavailable)?
        .to_string();
    let expected = CFString::new(&format!("{team}.{HOST}"));
    let groups = entitlement("keychain-access-groups")?
        .downcast_into::<CFArray>()
        .ok_or_else(unavailable)?;
    if team.len() != 10
        || !team
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        || entitlement("com.apple.application-identifier")?
            .downcast_into::<CFString>()
            .as_ref()
            != Some(&expected)
        || groups.len() != 1
        || !groups.iter().all(|item| {
            (unsafe { CFType::wrap_under_get_rule(*item) })
                .downcast_into::<CFString>()
                .as_ref()
                == Some(&expected)
        })
    {
        return Err(unavailable());
    }
    let requirement = requirement(HOST, &team)?;
    SecCode::for_self(Flags::NONE)
        .and_then(|code| code.check_validity(Flags::NONE, &requirement))
        .map_err(io::Error::other)?;
    Ok(team)
}

fn requirement(identifier: &str, team: &str) -> io::Result<SecRequirement> {
    format!(r#"anchor apple generic and identifier "{identifier}" and certificate leaf[subject.OU] = "{team}""#)
        .parse()
        .map_err(io::Error::other)
}

pub(crate) fn keychain_group() -> io::Result<String> {
    Ok(format!("{}.{HOST}", own_team()?))
}

pub(crate) fn trusted_client(socket: &UnixStream) -> io::Result<()> {
    let expected = requirement(CLIENT, &own_team()?)?;
    // audit_token_t is eight native UInt32 words. Reject a short result.
    let mut token = [0_u8; 32];
    let mut len = token.len() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERTOKEN,
            token.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if usize::try_from(len) != Ok(token.len()) || token.iter().all(|byte| *byte == 0) {
        return Err(io::Error::other(
            "Station client audit token is unavailable",
        ));
    }
    let data = CFData::from_buffer(&token);
    let mut guest = GuestAttributes::new();
    guest.set_audit_token(data.as_concrete_TypeRef());
    SecCode::copy_guest_with_attribues(None, &guest, Flags::NONE)
        .and_then(|code| code.check_validity(Flags::NONE, &expected))
        .map_err(io::Error::other)
}
