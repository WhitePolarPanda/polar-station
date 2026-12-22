//! Read-only identity of the execution user and machine behind an authenticated channel.
use sha2::{Digest, Sha256};
use std::io;
pub(crate) const MAX_RESPONSE_BYTES: usize = 8192;

pub const SCRIPT: &str = r#"
station_identity_platform=$(uname -s) || exit 1
station_identity_host=$(hostname) || station_identity_host=
station_identity_user=$(id -un) || exit 1
station_identity_uid=$(id -u) || exit 1
station_identity_kind=
station_identity_machine=
case "$station_identity_platform" in
  Linux)
    station_identity_kind=linux-machine-id
    station_identity_machine=$(cat /etc/machine-id 2>/dev/null) || station_identity_machine=
    ;;
  Darwin)
    station_identity_kind=darwin-io-platform-uuid
    station_identity_machine=$(/usr/sbin/ioreg -rd1 -c IOPlatformExpertDevice 2>/dev/null | awk -F '"' '/"IOPlatformUUID"/ {print $(NF-1); exit}')
    ;;
esac
printf '%s\000' "$station_identity_platform" "$station_identity_host" "$station_identity_user" "$station_identity_uid" "$station_identity_kind" "$station_identity_machine"
"#;

pub use crate::ExecutionIdentity;
impl ExecutionIdentity {
    pub(crate) fn same_account(&self, other: &Self) -> bool {
        self.system.is_some()
            && self.system == other.system
            && self.username == other.username
            && self.uid == other.uid
    }
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid Host identity response")
}
pub fn parse(bytes: &[u8]) -> io::Result<ExecutionIdentity> {
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(invalid());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let fields: Vec<_> = text.split('\0').collect();
    if fields.len() != 7
        || !fields[6].is_empty()
        || fields
            .iter()
            .any(|s| s.len() > 1024 || s.chars().any(char::is_control))
        || fields[0].is_empty()
        || fields[2].is_empty()
    {
        return Err(invalid());
    }
    let uid = fields[3].parse::<u32>().map_err(|_| invalid())?;
    let raw_id = fields[5].to_ascii_lowercase();
    // Unavailable, all-zero or malformed system IDs remain unknown. Never use a hostname fallback.
    let valid_id = match (fields[0], fields[4]) {
        ("Linux", "linux-machine-id") => {
            raw_id.len() == 32 && raw_id.bytes().all(|b| b.is_ascii_hexdigit())
        }
        ("Darwin", "darwin-io-platform-uuid") => {
            raw_id.len() == 36
                && raw_id.bytes().enumerate().all(|(i, b)| {
                    if [8, 13, 18, 23].contains(&i) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
        }
        _ => false,
    } && raw_id.bytes().any(|b| b != b'0' && b != b'-');
    let system = valid_id.then(|| {
        let mut hash = Sha256::new();
        hash.update(b"polar-station/host-system-identity/v1\0");
        hash.update(fields[4].as_bytes());
        hash.update([0]);
        hash.update(raw_id.as_bytes());
        (
            format!("{}:polar-station-sha256-v1", fields[4]),
            format!("{:x}", hash.finalize()),
        )
    });
    Ok(ExecutionIdentity {
        system,
        username: fields[2].into(),
        uid,
        hostname: (!fields[1].is_empty()).then(|| fields[1].into()),
        platform: fields[0].into(),
    })
}
