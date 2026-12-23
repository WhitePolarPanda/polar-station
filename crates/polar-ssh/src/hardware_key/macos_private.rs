//! Station-owned Secure Enclave keys and their bounded system authorization.
pub(crate) mod fido;
use super::{macos_peer::keychain_group, HardwareKeyRequest, HardwareKeyType};
use crate::{AgentKey, AgentSource, DeviceKey, PrivateKeyBinding};
use block2::RcBlock;
use core_foundation::{
    array::CFArray,
    base::{CFType, CFTypeRef, TCFType},
    boolean::CFBoolean,
    data::CFData,
    dictionary::{CFDictionary, CFMutableDictionary},
    error::{CFError, CFErrorRef},
    number::CFNumber,
    string::{CFString, CFStringRef},
};
use objc2::{rc::Retained, runtime::Bool};
use objc2_foundation::{NSError, NSString};
use objc2_local_authentication::{LAAccessControlOperation, LAContext};
use security_framework::{
    access_control::{ProtectionMode, SecAccessControl},
    base::Error as SecurityError,
    key::{Algorithm, SecKey},
    passwords::{self, AccessControlOptions, PasswordOptions},
};
use security_framework_sys::{
    base::{errSecItemNotFound as ERR_SEC_ITEM_NOT_FOUND, SecKeyRef},
    item::*,
    key::{SecKeyCreateRandomKey, SecKeyGetTypeID},
    keychain_item::{SecItemCopyMatching, SecItemDelete},
};
use ssh_key::{
    public::{EcdsaPublicKey, KeyData},
    HashAlg, PublicKey, Signature,
};
use std::{
    collections::HashMap,
    io, ptr,
    sync::{LazyLock, Mutex},
    time::Duration,
};

const PREFIX: &str = "Polar Station SSH/";
const BINDINGS_SERVICE: &str = "com.polarealm.polar-station.host.ssh-binding";

#[link(name = "Security", kind = "framework")]
extern "C" {
    // The pinned security-framework-sys release does not export this constant.
    static kSecAttrApplicationTag: CFStringRef;
}

type Attributes = CFMutableDictionary<CFString, CFType>;

fn attribute(attributes: &mut Attributes, key: CFStringRef, value: impl TCFType) {
    // All keys are the exported Security-framework attribute constants.
    attributes.set(
        unsafe { CFString::wrap_under_get_rule(key) },
        value.into_CFType(),
    );
}

fn constant(value: CFStringRef) -> CFString {
    // All callers pass exported, process-lifetime constants.
    unsafe { CFString::wrap_under_get_rule(value) }
}

fn protected_attributes(group: &str) -> Attributes {
    let mut attributes = Attributes::new();
    unsafe {
        attribute(
            &mut attributes,
            kSecUseDataProtectionKeychain,
            CFBoolean::from(true),
        );
        attribute(&mut attributes, kSecAttrAccessGroup, CFString::new(group));
    }
    attributes
}

fn access_control(biometry: bool) -> io::Result<SecAccessControl> {
    let mut options = AccessControlOptions::PRIVATE_KEY_USAGE;
    if biometry {
        options |= AccessControlOptions::BIOMETRY_CURRENT_SET;
    }
    SecAccessControl::create_with_protection(
        Some(ProtectionMode::AccessibleWhenUnlockedThisDeviceOnly),
        options.bits(),
    )
    .map_err(io::Error::other)
}

fn context() -> Retained<LAContext> {
    unsafe {
        let context = LAContext::new();
        context.setInteractionNotAllowed(true);
        context.setLocalizedFallbackTitle(Some(&NSString::from_str("")));
        context
    }
}

fn add_context(attributes: &mut Attributes, context: &LAContext) {
    // Security.framework accepts LAContext under this attribute and retains it
    // through its Core Foundation container while the request is active.
    let value = unsafe { CFType::wrap_under_get_rule((context as *const LAContext).cast()) };
    attribute(attributes, unsafe { kSecUseAuthenticationContext }, value);
}

fn lookup(group: &str, tag: Option<&str>, context: &LAContext) -> Attributes {
    let mut attributes = protected_attributes(group);
    add_context(&mut attributes, context);
    unsafe {
        attribute(&mut attributes, kSecClass, constant(kSecClassKey));
        attribute(
            &mut attributes,
            kSecAttrKeyClass,
            constant(kSecAttrKeyClassPrivate),
        );
        attribute(
            &mut attributes,
            kSecAttrKeyType,
            constant(kSecAttrKeyTypeECSECPrimeRandom),
        );
        if let Some(tag) = tag {
            attribute(
                &mut attributes,
                kSecAttrApplicationTag,
                CFData::from_buffer(tag.as_bytes()),
            );
        }
    }
    attributes
}

fn copy_matching(query: &Attributes) -> io::Result<Option<CFType>> {
    let mut result: CFTypeRef = ptr::null();
    let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
    match status {
        ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        0 if !result.is_null() => Ok(Some(unsafe { CFType::wrap_under_create_rule(result) })),
        _ => Err(io::Error::other(SecurityError::from_code(status))),
    }
}

fn item_attribute(item: &CFDictionary, name: CFStringRef) -> Option<CFType> {
    item.find(name.cast::<std::ffi::c_void>())
        .map(|value| unsafe { CFType::wrap_under_get_rule(*value) })
}

fn key_reference(reference: CFType) -> io::Result<SecKey> {
    if reference.type_of() != unsafe { SecKeyGetTypeID() } {
        return Err(io::Error::other("Invalid Station Keychain key reference"));
    }
    Ok(unsafe { SecKey::wrap_under_get_rule(reference.as_CFTypeRef().cast_mut().cast()) })
}

fn key_entry(key: &SecKey, label: &str) -> io::Result<Option<AgentKey>> {
    let Some((policy, name)) = label
        .strip_prefix(PREFIX)
        .and_then(|label| label.split_once('/'))
    else {
        return Ok(None);
    };
    let requires_biometry = match policy {
        "automatic" => false,
        "touch-id" => true,
        _ => return Ok(None),
    };
    let token = item_attribute(&key.attributes(), unsafe { kSecAttrTokenID });
    if token.and_then(CFType::downcast_into::<CFString>)
        != Some(unsafe { constant(kSecAttrTokenIDSecureEnclave) })
    {
        return Ok(None);
    }
    let Some(point) = key
        .public_key()
        .and_then(|public| public.external_representation())
    else {
        return Err(io::Error::other(
            "Secure Enclave could not read its public key",
        ));
    };
    let point =
        p384::ecdsa::VerifyingKey::from_sec1_bytes(point.bytes()).map_err(io::Error::other)?;
    let public = PublicKey::new(KeyData::Ecdsa(EcdsaPublicKey::from(point)), "");
    Ok(Some(AgentKey {
        identity: DeviceKey {
            source: AgentSource::StationPrivate,
            fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
            wait_for_unlock: requires_biometry,
        },
        comment: name.to_owned(),
        public_key: public.to_openssh().map_err(io::Error::other)?,
    }))
}

fn read_keys(group: &str, context: &LAContext) -> io::Result<Vec<(SecKey, AgentKey)>> {
    let mut query = lookup(group, None, context);
    unsafe {
        attribute(&mut query, kSecMatchLimit, constant(kSecMatchLimitAll));
        attribute(&mut query, kSecReturnRef, CFBoolean::from(true));
        attribute(&mut query, kSecReturnAttributes, CFBoolean::from(true));
    }
    let Some(result) = copy_matching(&query)? else {
        return Ok(Vec::new());
    };
    let list: CFArray = result
        .downcast_into()
        .ok_or_else(|| io::Error::other("Invalid device key list"))?;
    let mut keys = Vec::new();
    for result in list.iter() {
        let Some(item) =
            (unsafe { CFType::wrap_under_get_rule(*result) }).downcast_into::<CFDictionary>()
        else {
            return Err(io::Error::other("Invalid Station Keychain item"));
        };
        let tag = item_attribute(&item, unsafe { kSecAttrApplicationTag })
            .and_then(CFType::downcast_into::<CFData>)
            .and_then(|tag| std::str::from_utf8(tag.bytes()).ok().map(str::to_owned));
        let label = tag.or_else(|| {
            item_attribute(&item, unsafe { kSecAttrLabel })
                .and_then(CFType::downcast_into::<CFString>)
                .map(|label| label.to_string())
        });
        let Some(label) = label.filter(|label| label.starts_with(PREFIX)) else {
            continue;
        };
        let key = key_reference(
            item_attribute(&item, unsafe { kSecValueRef })
                .ok_or_else(|| io::Error::other("Missing Station Keychain key reference"))?,
        )?;
        if let Some(entry) = key_entry(&key, &label)? {
            keys.push((key, entry));
        }
    }
    Ok(keys)
}

// A valid profile does not imply the Mac has usable P-384 hardware.
// Probe once without storing a key or requesting user authentication.
fn check_enclave() -> io::Result<()> {
    static READY: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if READY.get().is_some() {
        return Ok(());
    }
    let mut attributes = Attributes::new();
    let mut error: CFErrorRef = ptr::null_mut();
    let reference = unsafe {
        attribute(&mut attributes, kSecAttrKeyType, constant(kSecAttrKeyTypeECSECPrimeRandom));
        attribute(&mut attributes, kSecAttrKeySizeInBits, CFNumber::from(384));
        attribute(&mut attributes, kSecAttrTokenID, constant(kSecAttrTokenIDSecureEnclave));
        SecKeyCreateRandomKey(attributes.as_concrete_TypeRef(), &mut error)
    };
    let unavailable = || io::Error::other(
        "Polar SSH private requires Secure Enclave P-384 on this Mac. Select another key source."
    );
    if reference.is_null() {
        if !error.is_null() {
            let cause = unsafe { CFError::wrap_under_create_rule(error) };
            return Err(io::Error::other(format!("{} ({cause})", unavailable())));
        }
        return Err(unavailable());
    }
    let key = unsafe { SecKey::wrap_under_create_rule(reference) };
    let token = item_attribute(&key.attributes(), unsafe { kSecAttrTokenID });
    if token.and_then(CFType::downcast_into::<CFString>)
        != Some(unsafe { constant(kSecAttrTokenIDSecureEnclave) })
    {
        return Err(unavailable());
    }
    let _ = READY.set(());
    Ok(())
}

pub(crate) async fn list() -> io::Result<Vec<AgentKey>> {
    tokio::task::spawn_blocking(|| {
        let group = keychain_group()?;
        let mut entries = fido::list(&group)?;
        match check_enclave() {
            Ok(()) => entries.extend(read_keys(&group, &context())?
                .into_iter()
                .map(|(_, entry)| entry)),
            Err(error) if entries.is_empty() => return Err(error),
            Err(_) => {}
        }
        Ok(entries)
    })
    .await?
}

pub(crate) async fn create(request: HardwareKeyRequest) -> io::Result<AgentKey> {
    if request.kind != HardwareKeyType::StationPrivateP384 || !request.valid_name() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Polar SSH key request",
        ));
    }
    static CREATION: Mutex<()> = Mutex::new(());
    tokio::task::spawn_blocking(move || {
        let _creation = CREATION.lock().map_err(|_| io::Error::other("Polar SSH key creation unavailable"))?;
        let group = keychain_group()?;
        let context = context();
        let name = request.name.trim();
        if let Some((_, existing)) = read_keys(&group, &context)?.into_iter().find(|(_, key)| key.comment == name) {
            return if existing.identity.wait_for_unlock == request.require_biometry {
                Ok(existing)
            } else {
                Err(io::Error::new(io::ErrorKind::AlreadyExists, "Choose a different name for the new key."))
            };
        }
        let policy = if request.require_biometry { "touch-id" } else { "automatic" };
        let label = format!("{PREFIX}{policy}/{name}");
        let mut private = Attributes::new();
        let mut attributes = Attributes::new();
        let access = access_control(request.require_biometry)?;
        unsafe {
            attribute(&mut private, kSecAttrIsPermanent, CFBoolean::from(true));
            attribute(&mut private, kSecAttrAccessGroup, CFString::new(&group));
            attribute(&mut private, kSecAttrLabel, CFString::new(&label));
            attribute(&mut private, kSecAttrApplicationTag, CFData::from_buffer(label.as_bytes()));
            attribute(&mut private, kSecAttrAccessControl, access);
            attribute(&mut attributes, kSecAttrKeyType, constant(kSecAttrKeyTypeECSECPrimeRandom));
            attribute(&mut attributes, kSecAttrKeySizeInBits, CFNumber::from(384));
            attribute(&mut attributes, kSecAttrTokenID, constant(kSecAttrTokenIDSecureEnclave));
            attribute(&mut attributes, kSecUseDataProtectionKeychain, CFBoolean::from(true));
            attribute(&mut attributes, kSecPrivateKeyAttrs, private);
        }
        add_context(&mut attributes, &context);
        let mut error: CFErrorRef = ptr::null_mut();
        let reference: SecKeyRef = unsafe { SecKeyCreateRandomKey(attributes.as_concrete_TypeRef(), &mut error) };
        if reference.is_null() {
            return if error.is_null() {
                Err(io::Error::other("Secure Enclave did not create a P-384 key"))
            } else {
                Err(io::Error::other(unsafe { CFError::wrap_under_create_rule(error) }.to_string()))
            };
        }
        let key = unsafe { SecKey::wrap_under_create_rule(reference) };
        // Reopen the exact persisted item and verify it has the same public key.
        let mut query = lookup(&group, Some(&label), &context);
        unsafe { attribute(&mut query, kSecReturnRef, CFBoolean::from(true)) };
        let persisted = (|| -> io::Result<Option<AgentKey>> {
            let Some(reference) = copy_matching(&query)? else { return Ok(None) };
            let reopened = key_reference(reference)?;
            let expected = key_entry(&key, &label)?;
            Ok(key_entry(&reopened, &label)?.filter(|result| Some(result) == expected.as_ref()))
        })();
        if let Ok(Some(saved)) = persisted {
            return Ok(saved);
        }
        let query = lookup(&group, Some(&label), &context);
        unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
        persisted?;
        Err(io::Error::other("macOS could not reopen the new Station key. Check the Host signature and Keychain access."))
    })
    .await?
}

fn record_options(host_id: &str) -> io::Result<PasswordOptions> {
    let mut options = PasswordOptions::new_generic_password(BINDINGS_SERVICE, host_id);
    options.set_access_group(&keychain_group()?);
    options.use_protected_keychain();
    options.set_access_synchronized(Some(false));
    Ok(options)
}

pub(crate) fn access_unavailable(error: &io::Error) -> bool {
    error.get_ref().and_then(|e| e.downcast_ref::<security_framework::base::Error>())
        .is_some_and(|e| e.code() == -25308 /* errSecInteractionNotAllowed */)
}

fn saved_binding(host_id: &str) -> io::Result<Option<Vec<u8>>> {
    match passwords::generic_password(record_options(host_id)?) {
        Ok(record) => Ok(Some(record)),
        Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        Err(error) => Err(io::Error::other(error)),
    }
}

pub(crate) fn approved(host_id: &str, binding: &PrivateKeyBinding) -> io::Result<bool> {
    let Some(record) = saved_binding(host_id)? else { return Ok(false) };
    Ok(serde_json::from_slice::<PrivateKeyBinding>(&record)? == *binding)
}

fn write_binding(host_id: &str, value: Option<&[u8]>) -> io::Result<()> {
    let options = record_options(host_id)?;
    if let Some(value) = value {
        return passwords::set_generic_password_options(value, options).map_err(io::Error::other);
    }
    match passwords::delete_generic_password_options(options) {
        Ok(()) => Ok(()),
        Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
        Err(error) => Err(io::Error::other(error)),
    }
}

pub fn with_private_key_binding<E: From<io::Error> + std::fmt::Display>(
    host_id: &str,
    binding: Option<&PrivateKeyBinding>,
    persist: impl FnOnce() -> Result<(), E>,
) -> Result<(), E> {
    if binding.is_some_and(|value| !value.identity.source.requires_station_ssh() || !value.identity.validate()
        || !crate::profile::valid_managed_user(&value.user) || !DeviceKey::valid_fingerprint(&value.server_fingerprint))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid Polar SSH key binding").into());
    }
    let prior = saved_binding(host_id)?;
    let next = binding.map(serde_json::to_vec).transpose().map_err(io::Error::other)?;
    write_binding(host_id, next.as_deref())?;
    match persist() {
        Ok(()) => Ok(()),
        Err(error) => {
            write_binding(host_id, prior.as_deref()).map_err(|rollback| io::Error::other(
                format!("{error}. Could not restore the previous SSH key approval: {rollback}")
            ))?;
            Err(error)
        }
    }
}

struct Unlocked {
    context: Retained<LAContext>,
    key: SecKey,
}

// LAContext and its SecKey are accessed serially behind the authorization
// mutex. Evaluation completes before the context is transferred to this cache.
unsafe impl Send for Unlocked {}
impl Drop for Unlocked {
    fn drop(&mut self) {
        unsafe { self.context.invalidate() };
    }
}

static UNLOCKED: LazyLock<Mutex<HashMap<String, Unlocked>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn unlocked() -> io::Result<std::sync::MutexGuard<'static, HashMap<String, Unlocked>>> {
    UNLOCKED
        .lock()
        .map_err(|_| io::Error::other("Polar SSH authorization unavailable"))
}

pub(crate) fn is_unlocked(key: &DeviceKey) -> bool {
    unlocked().is_ok_and(|cache| cache.contains_key(&key.fingerprint))
}

pub(crate) async fn unlock(identity: DeviceKey) -> io::Result<()> {
    if is_unlocked(&identity) {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        let context = context();
        let group = keychain_group()?;
        let (_, entry) = read_keys(&group, &context)?
            .into_iter()
            .find(|(_, entry)| entry.identity == identity)
            .ok_or_else(|| io::Error::other("Polar SSH key is unavailable"))?;
        if !entry.identity.wait_for_unlock {
            return Ok(());
        }
        let access = access_control(true)?;
        let mac_access = unsafe {
            &*access
                .as_concrete_TypeRef()
                .cast::<objc2_security::SecAccessControl>()
        };
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let callback = RcBlock::new(move |ok: Bool, _: *mut NSError| {
            let _ = send.try_send(ok.as_bool());
        });
        let reason = NSString::from_str(&format!(
            "Unlock \"{}\" for Polar SSH",
            entry.comment
        ));
        unsafe {
            context.setInteractionNotAllowed(false);
            context.evaluateAccessControl_operation_localizedReason_reply(
                mac_access,
                LAAccessControlOperation::UseKeySign,
                &reason,
                &callback,
            );
        }
        let success = receive
            .recv_timeout(Duration::from_secs(45))
            .unwrap_or(false);
        unsafe { context.setInteractionNotAllowed(true) };
        if !success {
            unsafe { context.invalidate() };
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Touch ID verification was not completed.",
            ));
        }
        let (key, _) = read_keys(&group, &context)?
            .into_iter()
            .find(|(_, entry)| entry.identity == identity)
            .ok_or_else(|| io::Error::other("Polar SSH key is unavailable"))?;
        unlocked()?.insert(identity.fingerprint, Unlocked { context, key });
        Ok(())
    })
    .await?
}

pub(crate) struct Signer {
    identity: DeviceKey,
    automatic: Option<SecKey>,
}

pub(crate) async fn signer(identity: &DeviceKey) -> io::Result<(russh::keys::PublicKey, Signer)> {
    let requested = identity.clone();
    tokio::task::spawn_blocking(move || {
        let group = keychain_group()?;
        let (key, entry) = read_keys(&group, &context())?
            .into_iter()
            .find(|(_, entry)| entry.identity == requested)
            .ok_or_else(|| io::Error::other("Polar SSH key is unavailable"))?;
        let public =
            russh::keys::PublicKey::from_openssh(&entry.public_key).map_err(io::Error::other)?;
        Ok((
            public,
            Signer {
                automatic: (!requested.wait_for_unlock).then_some(key),
                identity: requested,
            },
        ))
    })
    .await?
}

impl russh::Signer for Signer {
    type Error = russh::AgentAuthError;

    async fn auth_sign(
        &mut self,
        _: &russh::keys::agent::AgentIdentity,
        _: Option<russh::keys::HashAlg>,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        use russh::keys::ssh_encoding::Encode;
        let identity = self.identity.clone();
        let automatic = self.automatic.clone();
        let (mut data, signature) = tokio::task::spawn_blocking(move || {
            let sign = |key: &SecKey| {
                key.create_signature(Algorithm::ECDSASignatureMessageX962SHA384, &data)
                    .map_err(|error| io::Error::other(error.to_string()))
            };
            let der = if let Some(ref key) = automatic {
                sign(key)?
            } else {
                let mut cache = unlocked()?;
                let grant = cache.get(&identity.fingerprint).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Unlock this Polar SSH key first",
                    )
                })?;
                match sign(&grant.key) {
                    Ok(signature) => signature,
                    Err(error) => {
                        cache.remove(&identity.fingerprint);
                        return Err(error);
                    }
                }
            };
            let signature = p384::ecdsa::Signature::from_der(&der).map_err(io::Error::other)?;
            let encoded = Signature::try_from(signature)
                .and_then(Vec::<u8>::try_from)
                .map_err(io::Error::other)?;
            Ok::<_, io::Error>((data, encoded))
        })
        .await
        .map_err(io::Error::other)
        .and_then(|result| result)
        .map_err(russh::keys::Error::from)?;
        signature
            .encode(&mut data)
            .map_err(russh::keys::Error::from)?;
        Ok(data)
    }
}
