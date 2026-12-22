//! Non-synchronizing Data Protection Keychain entries for the signed Host.
use super::*;
use crate::managed::fido::record::Record;
use security_framework_sys::keychain_item::SecItemAdd;

const SERVICE: &str = "com.polarealm.polar-station.host.ssh-fido.v1";
fn query(group: &str) -> Attributes {
    let mut attributes = protected_attributes(group);
    // SAFETY: Security.framework constants have process lifetime.
    unsafe {
        attribute(
            &mut attributes,
            kSecClass,
            constant(kSecClassGenericPassword),
        );
        attribute(&mut attributes, kSecAttrService, CFString::new(SERVICE));
        attribute(
            &mut attributes,
            kSecAttrSynchronizable,
            CFBoolean::from(false),
        );
    }
    attributes
}
fn save(group: &str, record: &Record) -> io::Result<AgentKey> {
    let key = record.entry()?;
    let protection = SecAccessControl::create_with_protection(
        Some(ProtectionMode::AccessibleWhenUnlockedThisDeviceOnly),
        0,
    )
    .map_err(io::Error::other)?;
    let mut attributes = query(group);
    let data = record.encode()?;
    // SAFETY: dictionary retains the values through SecItemAdd. Duplicate entries are never replaced.
    let status = unsafe {
        attribute(
            &mut attributes,
            kSecAttrAccount,
            CFString::new(&key.identity.fingerprint),
        );
        attribute(&mut attributes, kSecAttrLabel, CFString::new(&key.comment));
        attribute(
            &mut attributes,
            kSecAttrComment,
            CFString::new(&key.public_key),
        );
        attribute(&mut attributes, kSecAttrAccessControl, protection);
        attribute(&mut attributes, kSecValueData, CFData::from_buffer(&data));
        SecItemAdd(attributes.as_concrete_TypeRef(), ptr::null_mut())
    };
    if status != 0 {
        return Err(io::Error::other(SecurityError::from_code(status)));
    }
    Ok(key)
}
pub async fn create_private_fido_key(
    key: HardwareKeyRequest,
    verify: bool,
) -> io::Result<AgentKey> {
    let group = tokio::task::spawn_blocking(keychain_group).await??;
    let record = Record::create(key, verify, None).await?;
    tokio::task::spawn_blocking(move || save(&group, &record)).await?
}
pub(super) fn list(group: &str) -> io::Result<Vec<AgentKey>> {
    let mut attributes = query(group);
    // No kSecReturnData when displaying the list.
    unsafe {
        attribute(&mut attributes, kSecMatchLimit, constant(kSecMatchLimitAll));
        attribute(&mut attributes, kSecReturnAttributes, CFBoolean::from(true));
    }
    let Some(result) = copy_matching(&attributes)? else {
        return Ok(vec![]);
    };
    let bad = || io::Error::other("Invalid FIDO2 Keychain metadata");
    let items: CFArray = result.downcast_into().ok_or_else(bad)?;
    let mut entries = vec![];
    for item in items.iter() {
        let row: CFDictionary = unsafe { CFType::wrap_under_get_rule(*item) }
            .downcast_into()
            .ok_or_else(bad)?;
        let string = |attr| {
            item_attribute(&row, attr)
                .and_then(CFType::downcast_into::<CFString>)
                .map(|v| v.to_string())
                .ok_or_else(bad)
        };
        let public_key = string(unsafe { kSecAttrComment })?;
        let fingerprint = string(unsafe { kSecAttrAccount })?;
        let comment = string(unsafe { kSecAttrLabel })?;
        let key = russh::keys::PublicKey::from_openssh(&public_key).map_err(|_| bad())?;
        if key.fingerprint(russh::keys::HashAlg::Sha256).to_string() != fingerprint {
            return Err(bad());
        }
        entries.push(AgentKey {
            identity: DeviceKey {
                source: AgentSource::StationPrivate,
                fingerprint,
                wait_for_unlock: false,
            },
            public_key,
            comment,
        });
    }
    Ok(entries)
}
pub(crate) async fn lookup(identity: &DeviceKey) -> io::Result<Option<crate::FidoIdentity>> {
    let expected = identity.clone();
    tokio::task::spawn_blocking(move || {
        let mut attributes = query(&keychain_group()?);
        unsafe {
            attribute(
                &mut attributes,
                kSecAttrAccount,
                CFString::new(&expected.fingerprint),
            );
            attribute(&mut attributes, kSecReturnData, CFBoolean::from(true));
        }
        let Some(value) = copy_matching(&attributes)? else {
            return Ok(None);
        };
        let data: CFData = value
            .downcast_into()
            .ok_or_else(|| io::Error::other("Invalid FIDO2 item"))?;
        let record = Record::decode(data.bytes())?;
        if record.entry()?.identity != expected {
            return Err(io::ErrorKind::InvalidData.into());
        }
        record.open().map(Some)
    })
    .await?
}
