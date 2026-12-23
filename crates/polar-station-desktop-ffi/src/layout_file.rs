//! Synchronous local I/O for the Mac persistence queue. GTK uses the same
//! LayoutFile through the desktop client's existing serial worker.
use crate::native_state_file::LayoutFile;
use std::ffi::{c_char, CStr, CString};
use std::path::Path;
use std::sync::Mutex;

#[unsafe(no_mangle)]
pub extern "C" fn polar_station_layout_new() -> *mut Mutex<LayoutFile> {
    Box::into_raw(Box::default())
}

/// # Safety
/// Release a live layout handle once, after its last use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn polar_station_layout_free(handle: *mut Mutex<LayoutFile>) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

/// # Safety
/// Pass a live handle, a NUL-terminated UTF-8 path and a writable output.
/// Success with a null output means absent. Free other outputs with desktop_string_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn polar_station_layout_read(
    handle: *const Mutex<LayoutFile>,
    path: *const c_char,
    output: *mut *mut c_char,
) -> bool {
    if handle.is_null() || path.is_null() || output.is_null() {
        return false;
    }
    std::panic::catch_unwind(|| {
        let path = Path::new(unsafe { CStr::from_ptr(path) }.to_str().ok()?);
        let document = unsafe { &*handle }.lock().ok()?.load(path).ok()?;
        let text = document.map(CString::new).transpose().ok()?;
        unsafe { *output = text.map_or(std::ptr::null_mut(), CString::into_raw) };
        Some(())
    })
    .is_ok_and(|result| result.is_some())
}

/// Apply a local command and return only the committed changes. Runs on the
/// Mac persistence queue. GTK uses LayoutFile::apply on its worker.
///
/// # Safety
/// Supply a live handle, a UTF-8 path and len readable bytes. Release the
/// returned string with polar_station_desktop_string_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn polar_station_layout_edit(
    handle: *const Mutex<LayoutFile>,
    path: *const c_char,
    bytes: *const u8,
    len: usize,
) -> *mut c_char {
    if handle.is_null() || path.is_null() || bytes.is_null() || len > LayoutFile::LIMIT {
        return std::ptr::null_mut();
    }
    std::panic::catch_unwind(|| {
        let path = Path::new(unsafe { CStr::from_ptr(path) }.to_str().ok()?);
        let request =
            std::str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, len) }).ok()?;
        let change = unsafe { &*handle }
            .lock()
            .ok()?
            .apply(path, request, polar_station_workspace::LayoutFormat::MacOS)
            .ok()?;
        CString::new(change).ok().map(CString::into_raw)
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}
