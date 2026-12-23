//! No native pointers or UI models are retained by the connection.
use super::DesktopClientHandle;
use polar_station_client::desktop_client::workspace::WorkspaceFeed;
use polar_station_protocol::ExecutionTargetKind;
use polar_station_workspace::TransportStatus;
use polar_station_workspace::{
    pane_switcher::{Binding, Change, ChangeSet},
    LAYOUT_LIMIT,
};
use std::{
    collections::HashMap,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
    sync::{Arc, Mutex},
};

type Source = Arc<Mutex<WorkspaceFeed>>;

pub struct View {
    source: Source,
    id: u64,
}
impl Drop for View {
    fn drop(&mut self) {
        self.source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .index
            .close(self.id);
    }
}
pub struct Batch {
    _storage: ChangeSet,
    _rows: Vec<PaneRow>,
}

#[derive(Copy, Clone, Default)]
#[repr(C)]
struct Span {
    offset: u32,
    length: u32,
}
impl Span {
    fn decode(self, text: &[u8]) -> Option<Option<String>> {
        if self.length == 0 {
            return Some(None);
        }
        let offset = self.offset as usize;
        let bytes = text.get(offset..offset.checked_add(self.length as usize)?)?;
        Some(Some(std::str::from_utf8(bytes).ok()?.to_owned()))
    }
}
#[repr(C)]
#[derive(Default)]
pub struct RowBinding {
    tab: Span,
    id: Span,
    target: Span,
    session: Span,
    thread: Span,
    kind: Span,
    host: Span,
    cwd: Span,
    hidden: bool,
}

#[repr(C)]
struct Text {
    data: *const u8,
    len: usize,
}
impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Self {
            data: s.as_ptr(),
            len: s.len(),
        }
    }
}
impl From<Option<&str>> for Text {
    fn from(s: Option<&str>) -> Self {
        s.map_or(
            Self {
                data: ptr::null(),
                len: 0,
            },
            Into::into,
        )
    }
}
#[repr(C)]
struct PaneRow {
    tab: Text,
    id: Text,
    kind: Text,
    icon_path: Text,
    title: Text,
    label: Text,
    host: Text,
    project: Text,
    cwd: Text,
    preview: Text,
    replacement: Text,
    visibility_label: Text,
    session_name: Text,
    updated_at: i64,
    number: u32,
    up: u32,
    down: u32,
    transport: u8,
    remote: bool,
    can_restart: bool,
    hidden: bool,
    can_toggle: bool,
    file: bool,
}
impl From<&Change> for PaneRow {
    fn from(change: &Change) -> Self {
        let r = &change.row;
        let session = change.session.as_deref();
        Self {
            tab: change.tab.as_str().into(),
            id: r.id.as_str().into(),
            kind: r.kind.into(),
            icon_path: r.icon_path.into(),
            title: r.title.as_str().into(),
            label: r.label.as_str().into(),
            host: r.host.as_deref().into(),
            project: r.project.as_deref().into(),
            cwd: r.cwd.as_deref().into(),
            preview: r.preview.as_deref().into(),
            replacement: r.replacement.as_deref().into(),
            visibility_label: r.visibility_label.into(),
            session_name: session.map(|s| s.display.session_name.as_str()).into(),
            updated_at: r.updated_at.unwrap_or_default(),
            number: r.number as u32,
            up: r.up.map_or(u32::MAX, |x| x as u32),
            down: r.down.map_or(u32::MAX, |x| x as u32),
            transport: session.map_or(0, |s| match s.display.transport_status {
                TransportStatus::Online => 1,
                TransportStatus::Offline => 2,
                TransportStatus::Recovering => 3,
            }),
            remote: session.is_some_and(|s| s.display.target_kind == ExecutionTargetKind::Ssh),
            can_restart: session.is_some_and(|s| s.can_restart),
            hidden: r.hidden,
            can_toggle: r.can_toggle,
            file: r.file,
        }
    }
}
#[repr(C)]
pub struct Changes {
    rows: *const PaneRow,
    count: usize,
    generation: u64,
    start: u64,
    end: u64,
    reset: bool,
}

/// # Safety
/// The client must be live for this call. Free the returned source once.
#[no_mangle]
pub unsafe extern "C" fn polar_station_workspace_source(
    client: *mut DesktopClientHandle,
) -> *mut Source {
    let Some(c) = (unsafe { client.as_ref() }) else {
        return ptr::null_mut();
    };
    Box::into_raw(Box::new(
        c.client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspace
            .clone(),
    ))
}

/// # Safety
/// Release the source once after its last use. Views retain the index.
#[no_mangle]
pub unsafe extern "C" fn polar_station_workspace_source_free(source: *mut Source) {
    if !source.is_null() {
        drop(unsafe { Box::from_raw(source) });
    }
}

/// # Safety
/// Source must be null or live for this call. Free the returned view once.
#[no_mangle]
pub unsafe extern "C" fn polar_station_workspace_view_new(source: *const Source) -> *mut View {
    let source = unsafe { source.as_ref() }.cloned().unwrap_or_default();
    let id = source
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .index
        .open();
    Box::into_raw(Box::new(View { source, id }))
}

/// # Safety
/// Release a live view once after its last read.
#[no_mangle]
pub unsafe extern "C" fn polar_station_workspace_view_free(view: *mut View) {
    if !view.is_null() {
        drop(unsafe { Box::from_raw(view) });
    }
}

fn decode(bindings: &[RowBinding], text: &[u8]) -> Option<HashMap<String, Vec<Binding>>> {
    let mut tabs = HashMap::<_, Vec<_>>::new();
    let mut remaining = LAYOUT_LIMIT;
    for b in bindings {
        for s in [
            b.tab, b.id, b.target, b.session, b.thread, b.kind, b.host, b.cwd,
        ] {
            remaining = remaining.checked_sub(s.length as usize)?;
        }
        tabs.entry(b.tab.decode(text)??).or_default().push(Binding {
            id: b.id.decode(text)??,
            hidden: b.hidden,
            target: b.target.decode(text)?,
            session: b.session.decode(text)?,
            thread: b.thread.decode(text)?,
            kind: b.kind.decode(text)?,
            host: b.host.decode(text)?,
            cwd: b.cwd.decode(text)?,
        });
    }
    Some(tabs)
}

/// # Safety
/// Supply a live view, writable out, and readable arrays of the specified lengths.
/// Empty arrays may be null. Free the returned batch once after consuming all slices.
#[no_mangle]
pub unsafe extern "C" fn polar_station_workspace_read(
    view: *mut View,
    sequence: u64,
    replace: bool,
    bindings: *const RowBinding,
    count: usize,
    text: *const u8,
    len: usize,
    out: *mut Changes,
) -> *mut Batch {
    catch_unwind(AssertUnwindSafe(|| {
        let view = unsafe { view.as_ref() }?;
        let out = unsafe { out.as_mut() }?;
        let tabs = if replace {
            if count > LAYOUT_LIMIT / std::mem::size_of::<RowBinding>()
                || len > LAYOUT_LIMIT
                || (count != 0 && bindings.is_null())
                || (len != 0 && text.is_null())
            {
                return None;
            }
            let bindings = if count == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(bindings, count) }
            };
            let text = if len == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(text, len) }
            };
            Some(decode(bindings, text)?)
        } else {
            None
        };
        let storage = {
            let mut feed = view.source.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tabs) = tabs {
                feed.index.bind(view.id, tabs)?;
            }
            feed.index.read(view.id, sequence)?
        };
        let rows: Vec<_> = storage.rows.iter().map(PaneRow::from).collect();
        *out = Changes {
            rows: rows.as_ptr(),
            count: rows.len(),
            generation: storage.generation,
            start: storage.start,
            end: storage.end,
            reset: storage.reset,
        };
        Some(Box::into_raw(Box::new(Batch {
            _storage: storage,
            _rows: rows,
        })))
    }))
    .ok()
    .flatten()
    .unwrap_or(ptr::null_mut())
}

/// # Safety
/// Release a returned batch exactly once after reading it.
#[no_mangle]
pub unsafe extern "C" fn polar_station_workspace_batch_free(batch: *mut Batch) {
    if !batch.is_null() {
        drop(unsafe { Box::from_raw(batch) });
    }
}

use polar_station_client::desktop_client::workspace::LayoutAdmissions;

#[no_mangle]
pub extern "C" fn polar_station_layout_admissions_new() -> *mut LayoutAdmissions {
    Box::into_raw(Box::default())
}

/// # Safety
/// One live owner, called serially on the main actor.
#[no_mangle]
pub unsafe extern "C" fn polar_station_layout_reserve(
    owner: *mut LayoutAdmissions,
    token: u64,
    size: usize,
) -> bool {
    unsafe { owner.as_mut() }.is_some_and(|b| b.reserve(token, size))
}

/// # Safety
/// One live owner, called serially after cancellation or delivery.
#[no_mangle]
pub unsafe extern "C" fn polar_station_layout_ack(owner: *mut LayoutAdmissions, token: u64) {
    if let Some(b) = unsafe { owner.as_mut() } {
        b.release(token);
    }
}

/// # Safety
/// Release the owner after its final acknowledgement.
#[no_mangle]
pub unsafe extern "C" fn polar_station_layout_admissions_free(owner: *mut LayoutAdmissions) {
    if !owner.is_null() {
        drop(unsafe { Box::from_raw(owner) });
    }
}


