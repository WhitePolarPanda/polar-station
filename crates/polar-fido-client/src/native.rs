//! Private libfido2 ABI. Every object and symbol is scoped to a live library.
use super::*;
use libloading::Library;
use rand_core::{OsRng, RngCore};
use std::{
    ffi::{c_char, c_int, c_void},
    ptr, slice,
};
type H = *mut c_void;
type Text = *const c_char;
type Bytes = *const u8;
type Int = c_int;

macro_rules! api {
    ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)+) => {
        struct Api {
            $($name:unsafe extern "C" fn($($arg),*) $(-> $ret)?,)+
            _library:Library,
        }
        impl Api {
            fn load()->io::Result<Self>{
                // SAFETY: symbols are specified by libfido2 1.x fido.h. No caller-supplied paths.
                unsafe{
                    #[cfg(target_os="macos")]
                    let path=std::env::current_exe()?.parent().ok_or_else(||io::Error::other("Missing executable directory"))?.join("../Frameworks/libfido2.1.dylib");
                    #[cfg(not(target_os="macos"))]
                    let path="libfido2.so.1";
                    let lib=Library::new(path).map_err(io::Error::other)?;
                    let api=Self{
                        $($name:*lib.get(concat!(stringify!($name),"\0").as_bytes()).map_err(io::Error::other)?,)+
                        _library:lib,
                    };
                    (api.fido_init)(0);
                    Ok(api)
                }
            }
        }
    };
}

api! {
 fido_init(Int);
 fido_dev_info_new(usize)->H;
 fido_dev_info_free(*mut H,usize);
 fido_dev_info_manifest(H,usize,*mut usize)->Int;
 fido_dev_info_ptr(H,usize)->H;
 fido_dev_info_path(H)->Text;
 fido_dev_info_product_string(H)->Text;
 fido_dev_new()->H;
 fido_dev_free(*mut H);
 fido_dev_open(H,Text)->Int;
 fido_dev_close(H)->Int;
 fido_dev_set_timeout(H,Int)->Int;
 fido_dev_is_fido2(H)->bool;
 fido_dev_has_pin(H)->bool;
 fido_dev_has_uv(H)->bool;
 fido_cbor_info_new()->H;
 fido_cbor_info_free(*mut H);
 fido_dev_get_cbor_info(H,H)->Int;
 fido_cbor_info_algorithm_count(H)->usize;
 fido_cbor_info_algorithm_cose(H,usize)->Int;
 fido_cred_new()->H;
 fido_cred_free(*mut H);
 fido_cred_set_type(H,Int)->Int;
 fido_cred_set_clientdata_hash(H,Bytes,usize)->Int;
 fido_cred_set_rp(H,Text,Text)->Int;
 fido_cred_set_user(H,Bytes,usize,Text,Text,Text)->Int;
 fido_cred_set_rk(H,Int)->Int;
 fido_cred_set_uv(H,Int)->Int;
 fido_dev_make_cred(H,H,Text)->Int;
 fido_cred_flags(H)->u8;
 fido_cred_x5c_len(H)->usize;
 fido_cred_verify(H)->Int;
 fido_cred_verify_self(H)->Int;
 fido_cred_id_ptr(H)->Bytes;
 fido_cred_id_len(H)->usize;
 fido_cred_pubkey_ptr(H)->Bytes;
 fido_cred_pubkey_len(H)->usize;
 fido_assert_new()->H;
 fido_assert_free(*mut H);
 fido_assert_set_rp(H,Text)->Int;
 fido_assert_set_clientdata_hash(H,Bytes,usize)->Int;
 fido_assert_allow_cred(H,Bytes,usize)->Int;
 fido_assert_set_up(H,Int)->Int;
 fido_assert_set_uv(H,Int)->Int;
 fido_dev_get_assert(H,H,Text)->Int;
 fido_assert_count(H)->usize;
 fido_assert_flags(H,usize)->u8;
 fido_assert_sigcount(H,usize)->u32;
 fido_assert_sig_ptr(H,usize)->Bytes;
 fido_assert_sig_len(H,usize)->usize;
 fido_assert_id_ptr(H,usize)->Bytes;
 fido_assert_id_len(H,usize)->usize;
}

fn check(code: Int) -> io::Result<()> {
    let kind = match code {
        0 => return Ok(()),
        5 | 0x2f | 0x3a => io::ErrorKind::TimedOut,
        0x2d => io::ErrorKind::Interrupted,
        0x2e => io::ErrorKind::NotFound,
        0x27 | 0x31..=0x38 => io::ErrorKind::PermissionDenied,
        _ => io::ErrorKind::Other,
    };
    Err(io::Error::new(
        kind,
        format!("FIDO2 operation failed ({code:#x})"),
    ))
}

struct Object<'a> {
    raw: H,
    api: &'a Api,
    free: unsafe extern "C" fn(*mut H),
    opened: bool,
}
impl Drop for Object<'_> {
    fn drop(&mut self) {
        // SAFETY: unique owned handle; release before the library.
        unsafe {
            if self.opened {
                (self.api.fido_dev_close)(self.raw);
            }
            (self.free)(&mut self.raw);
        }
    }
}
impl Api {
    fn object(
        &self,
        new: unsafe extern "C" fn() -> H,
        free: unsafe extern "C" fn(*mut H),
    ) -> io::Result<Object<'_>> {
        // SAFETY: private callers always supply matching alloc/free pairs.
        let raw = unsafe { new() };
        if raw.is_null() {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        Ok(Object {
            raw,
            api: self,
            free,
            opened: false,
        })
    }
    fn open(&self, path: &CStr, timeout: Int) -> io::Result<Object<'_>> {
        let mut d = self.object(self.fido_dev_new, self.fido_dev_free)?;
        // SAFETY: device lives through all calls. Only CTAP2 is supported.
        unsafe {
            check((self.fido_dev_set_timeout)(d.raw, timeout))?;
            check((self.fido_dev_open)(d.raw, path.as_ptr()))?;
            d.opened = true;
            if !(self.fido_dev_is_fido2)(d.raw) {
                return Err(io::ErrorKind::Unsupported.into());
            }
        }
        Ok(d)
    }
}

pub fn devices() -> io::Result<Vec<Device>> {
    let a = Api::load()?;
    const LIMIT: usize = 64;
    let mut result = vec![];
    // SAFETY: manifest owns the strings until free. Copy names and paths first.
    unsafe {
        // Local ABI probe only. Keep the device list intact: an empty list implies ES256.
        let client_es384 = a.object(a.fido_cred_new, a.fido_cred_free)
            .is_ok_and(|cred| (a.fido_cred_set_type)(cred.raw, Algorithm::Es384 as Int) == 0);
        let mut list = (a.fido_dev_info_new)(LIMIT);
        if list.is_null() {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        let mut count = 0;
        let status = (a.fido_dev_info_manifest)(list, LIMIT, &mut count);
        if status == 0 {
            for i in 0..count.min(LIMIT) {
                let item = (a.fido_dev_info_ptr)(list, i);
                if item.is_null() {
                    continue;
                }
                let path = (a.fido_dev_info_path)(item);
                if path.is_null() {
                    continue;
                }
                let path = CStr::from_ptr(path).to_owned();
                let Ok(d) = a.open(&path, 500) else { continue };
                let Ok(info) = a.object(a.fido_cbor_info_new, a.fido_cbor_info_free) else {
                    continue;
                };
                if (a.fido_dev_get_cbor_info)(d.raw, info.raw) != 0 {
                    continue;
                }
                let product = (a.fido_dev_info_product_string)(item);
                let name = if product.is_null() {
                    "FIDO2".to_owned()
                } else {
                    CStr::from_ptr(product).to_string_lossy().into_owned()
                };
                let cose = (0..(a.fido_cbor_info_algorithm_count)(info.raw).min(64))
                    .map(|i| (a.fido_cbor_info_algorithm_cose)(info.raw, i))
                    .collect();
                result.push(Device {
                    path,
                    name,
                    cose,
                    client_es384,
                    pin_configured: (a.fido_dev_has_pin)(d.raw),
                    uv_configured: (a.fido_dev_has_uv)(d.raw),
                });
            }
        }
        (a.fido_dev_info_free)(&mut list, LIMIT);
        check(status)?;
        if count > 0 && result.is_empty() {
            return Err(io::Error::other(
                "No readable FIDO2 devices. Check device access.",
            ));
        }
    }
    Ok(result)
}

unsafe fn bytes(p: Bytes, len: usize) -> io::Result<Vec<u8>> {
    if p.is_null() || len == 0 || len > 4096 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // SAFETY: pointer and length come from the same live libfido2 object.
    Ok(unsafe { slice::from_raw_parts(p, len) }.to_vec())
}
const FALSE: Int = 1;
const TRUE: Int = 2;

pub fn enroll(
    device: &Device,
    rp: &CStr,
    algorithm: Algorithm,
    verify: bool,
    pin: Option<&CStr>,
) -> io::Result<Credential> {
    if !device.supports(algorithm) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let a = Api::load()?;
    let d = a.open(&device.path, 30000)?;
    let cred = a.object(a.fido_cred_new, a.fido_cred_free)?;
    let c = cred.raw;
    let mut challenge = [0; 32];
    let mut user = [0; 32];
    OsRng
        .try_fill_bytes(&mut challenge)
        .map_err(io::Error::other)?;
    OsRng.try_fill_bytes(&mut user).map_err(io::Error::other)?;
    // SAFETY: all arguments live until the synchronous call returns; pointers are copied before free.
    unsafe {
        check((a.fido_cred_set_type)(c, algorithm as Int))?;
        check((a.fido_cred_set_rp)(c, rp.as_ptr(), rp.as_ptr()))?;
        check((a.fido_cred_set_user)(
            c,
            user.as_ptr(),
            user.len(),
            rp.as_ptr(),
            ptr::null(),
            ptr::null(),
        ))?;
        check((a.fido_cred_set_clientdata_hash)(
            c,
            challenge.as_ptr(),
            challenge.len(),
        ))?;
        check((a.fido_cred_set_rk)(c, FALSE))?;
        if verify && pin.is_none() {
            check((a.fido_cred_set_uv)(c, TRUE))?;
        }
        check((a.fido_dev_make_cred)(
            d.raw,
            c,
            pin.map_or(ptr::null(), CStr::as_ptr),
        ))?;
        check_flags((a.fido_cred_flags)(c), verify)?;
        if (a.fido_cred_x5c_len)(c) == 0 {
            check((a.fido_cred_verify_self)(c))?
        } else {
            check((a.fido_cred_verify)(c))?
        }
        Ok(Credential {
            public_key: bytes((a.fido_cred_pubkey_ptr)(c), (a.fido_cred_pubkey_len)(c))?,
            handle: Zeroizing::new(bytes((a.fido_cred_id_ptr)(c), (a.fido_cred_id_len)(c))?),
        })
    }
}

/// Caller must verify the signature using the enrolled public key before use.
pub fn assertion(
    device: &Device,
    rp: &CStr,
    handle: &[u8],
    hash: &[u8; 32],
    verify: bool,
    pin: Option<&CStr>,
) -> io::Result<Assertion> {
    if handle.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let a = Api::load()?;
    let d = a.open(&device.path, 30000)?;
    let request = a.object(a.fido_assert_new, a.fido_assert_free)?;
    let r = request.raw;
    // SAFETY: index 0 is accessed only after verifying the count. Single-entry
    // allow lists permit the authenticator to omit the credential id.
    unsafe {
        check((a.fido_assert_set_rp)(r, rp.as_ptr()))?;
        check((a.fido_assert_set_clientdata_hash)(
            r,
            hash.as_ptr(),
            hash.len(),
        ))?;
        check((a.fido_assert_allow_cred)(r, handle.as_ptr(), handle.len()))?;
        check((a.fido_assert_set_up)(r, TRUE))?;
        if verify && pin.is_none() {
            check((a.fido_assert_set_uv)(r, TRUE))?;
        }
        check((a.fido_dev_get_assert)(
            d.raw,
            r,
            pin.map_or(ptr::null(), CStr::as_ptr),
        ))?;
        if (a.fido_assert_count)(r) != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let n = (a.fido_assert_id_len)(r, 0);
        if n != 0 && Zeroizing::new(bytes((a.fido_assert_id_ptr)(r, 0), n)?).as_slice() != handle {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let flags = (a.fido_assert_flags)(r, 0);
        check_flags(flags, verify)?;
        Ok(Assertion {
            flags,
            counter: (a.fido_assert_sigcount)(r, 0),
            signature: bytes((a.fido_assert_sig_ptr)(r, 0), (a.fido_assert_sig_len)(r, 0))?,
        })
    }
}
