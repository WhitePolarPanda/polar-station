//! PC/SC is optional. Never load a path supplied by an SSH peer or a saved host.
use crate::{Error, Transport};
use libloading::Library;
use std::{
    ffi::{c_char, c_void, CString},
    ptr,
};

#[cfg(target_os = "macos")]
type Word = u32;
#[cfg(target_os = "macos")]
type Handle = i32;
#[cfg(target_os = "linux")]
type Word = std::ffi::c_ulong;
#[cfg(target_os = "linux")]
type Handle = std::ffi::c_long;

#[repr(C)]
struct Pci {
    protocol: Word,
    length: Word,
}

// ABI from PCSC/winscard.h. macOS uses 32-bit words even on 64-bit hosts.
struct Api {
    establish: unsafe extern "C" fn(Word, *const c_void, *const c_void, *mut Handle) -> Handle,
    release: unsafe extern "C" fn(Handle) -> Handle,
    readers: unsafe extern "C" fn(Handle, *const c_char, *mut c_char, *mut Word) -> Handle,
    connect:
        unsafe extern "C" fn(Handle, *const c_char, Word, Word, *mut Handle, *mut Word) -> Handle,
    disconnect: unsafe extern "C" fn(Handle, Word) -> Handle,
    transmit: unsafe extern "C" fn(
        Handle,
        *const Pci,
        *const u8,
        Word,
        *mut Pci,
        *mut u8,
        *mut Word,
    ) -> Handle,
    _lib: Library,
}

impl Api {
    fn open() -> Result<Self, Error> {
        #[cfg(target_os = "macos")]
        const NAME: &str = "/System/Library/Frameworks/PCSC.framework/PCSC";
        #[cfg(target_os = "linux")]
        const NAME: &str = "libpcsclite.so.1";
        // SAFETY: these symbols are part of the system PC/SC ABI above.
        // The library remains loaded until the last call including Drop.
        unsafe {
            let lib = Library::new(NAME).map_err(|_| Error::Service)?;
            Ok(Self {
                establish: *lib
                    .get(b"SCardEstablishContext\0")
                    .map_err(|_| Error::Service)?,
                release: *lib
                    .get(b"SCardReleaseContext\0")
                    .map_err(|_| Error::Service)?,
                readers: *lib.get(b"SCardListReaders\0").map_err(|_| Error::Service)?,
                connect: *lib.get(b"SCardConnect\0").map_err(|_| Error::Service)?,
                disconnect: *lib.get(b"SCardDisconnect\0").map_err(|_| Error::Service)?,
                transmit: *lib.get(b"SCardTransmit\0").map_err(|_| Error::Service)?,
                _lib: lib,
            })
        }
    }
}

fn check(status: Handle) -> Result<(), Error> {
    match status as u32 {
        0 => Ok(()),
        0x8010000b => Err(Error::Busy),
        0x8010000c | 0x80100017 | 0x80100067..=0x80100069 => Err(Error::Removed),
        0x8010001d | 0x8010001e => Err(Error::Service),
        code => Err(Error::Transport(code)),
    }
}

struct Context {
    api: Api,
    id: Handle,
}
impl Context {
    fn new() -> Result<Self, Error> {
        let api = Api::open()?;
        let mut id = 0;
        // SAFETY: SCARD_SCOPE_USER, both reserved pointers are NULL.
        check(unsafe { (api.establish)(0, ptr::null(), ptr::null(), &mut id) })?;
        Ok(Self { api, id })
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: only this object owns the context.
        unsafe {
            (self.api.release)(self.id);
        }
    }
}

pub fn readers() -> Result<Vec<String>, Error> {
    let ctx = Context::new()?;
    let mut size = 0;
    // SAFETY: no group filter, NULL output requests the MULTI_SZ byte count.
    let status = unsafe { (ctx.api.readers)(ctx.id, ptr::null(), ptr::null_mut(), &mut size) };
    if status as u32 == 0x8010002e {
        return Ok(Vec::new());
    }
    check(status)?;
    if size == 0 {
        return Ok(Vec::new());
    }
    if size > 65536 {
        return Err(Error::Malformed);
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: size is the capacity of this writable buffer.
    check(unsafe { (ctx.api.readers)(ctx.id, ptr::null(), data.as_mut_ptr().cast(), &mut size) })?;
    let names = data.get(..size as usize).ok_or(Error::Malformed)?;
    if !names.ends_with(&[0]) {
        return Err(Error::Malformed);
    }
    names
        .split(|&c| c == 0)
        .take_while(|n| !n.is_empty())
        .map(|n| {
            std::str::from_utf8(n)
                .map(str::to_owned)
                .map_err(|_| Error::Malformed)
        })
        .collect()
}

pub(super) struct Exclusive {
    ctx: Context,
    card: Option<Handle>,
    send: Pci,
}

impl Exclusive {
    pub(super) fn open(reader: &str) -> Result<Self, Error> {
        let name = CString::new(reader).map_err(|_| Error::Malformed)?;
        let ctx = Context::new()?;
        let (mut card, mut protocol) = (0, 0);
        const EXCLUSIVE: Word = 1;
        const T0_OR_T1: Word = 3;
        // SAFETY: name is NUL terminated and output slots outlive this call.
        check(unsafe {
            (ctx.api.connect)(
                ctx.id,
                name.as_ptr(),
                EXCLUSIVE,
                T0_OR_T1,
                &mut card,
                &mut protocol,
            )
        })?;
        let connection = Self {
            ctx,
            card: Some(card),
            send: Pci {
                protocol,
                length: std::mem::size_of::<Pci>() as Word,
            },
        };
        if !matches!(protocol, 1 | 2) {
            return Err(Error::Unsupported);
        }
        Ok(connection)
    }
}

impl Transport for Exclusive {
    fn transmit(&mut self, command: &[u8]) -> Result<Vec<u8>, Error> {
        let id = self.card.ok_or(Error::Removed)?;
        let mut response = vec![0; 4098];
        let mut len = response.len() as Word;
        let count = Word::try_from(command.len()).map_err(|_| Error::Malformed)?;
        // SAFETY: PC/SC reads exactly count bytes and writes at most len bytes.
        check(unsafe {
            (self.ctx.api.transmit)(
                id,
                &self.send,
                command.as_ptr(),
                count,
                ptr::null_mut(),
                response.as_mut_ptr(),
                &mut len,
            )
        })?;
        if len as usize > response.len() {
            return Err(Error::Malformed);
        }
        response.truncate(len as usize);
        Ok(response)
    }

    fn reset(&mut self) -> Result<(), Error> {
        let Some(card) = self.card.take() else {
            return Ok(());
        };
        const RESET_CARD: Word = 1;
        // SAFETY: the handle is taken exactly once, even if reset fails.
        check(unsafe { (self.ctx.api.disconnect)(card, RESET_CARD) })
            .map_err(|_| Error::ResetFailed)
    }
}
impl Drop for Exclusive {
    fn drop(&mut self) {
        let _ = self.reset();
    }
}
