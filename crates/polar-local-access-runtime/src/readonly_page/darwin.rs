//! A one-shot Mach reply port transports page-aligned anonymous VM by virtual copy.
//! The bootstrap name identifies a rendezvous, never the memory or the fetch ticket.
//! Both peers must match the kernel identity of the dedicated Unix connection.
use anyhow::{ensure, Context, Result};
use mach2::{
    bootstrap::{bootstrap_look_up, bootstrap_port, bootstrap_register},
    mach_port::{mach_port_allocate, mach_port_deallocate, mach_port_destroy},
    message::*,
    port::{mach_port_t, MACH_PORT_NULL, MACH_PORT_RIGHT_RECEIVE},
    traps::mach_task_self,
    vm::mach_vm_remap,
    vm_inherit::VM_INHERIT_NONE,
    vm_statistics::VM_FLAGS_OVERWRITE,
};
use memmap2::{Mmap, MmapMut};
use std::{
    ffi::CString,
    fs::File,
    io::{Read, Write},
    mem::{size_of, MaybeUninit},
    os::{fd::AsRawFd, unix::net::UnixStream},
};

const TIMEOUT_MS: u32 = 1000;
const REQUEST: i32 = 0x507301;
const RESPONSE: i32 = 0x507302;

fn check(status: i32) -> Result<()> {
    ensure!(status == 0, "Mach result transfer failed ({status})");
    Ok(())
}
fn peer_pid(socket: &UnixStream) -> Result<u32> {
    let mut pid: libc::pid_t = 0;
    let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: the kernel writes one pid into the provided output.
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut len,
        )
    };
    ensure!(
        rc == 0 && pid > 0 && len as usize == size_of::<libc::pid_t>(),
        "Missing local peer PID"
    );
    Ok(pid as u32)
}
struct Port {
    raw: mach_port_t,
    receive: bool,
}
impl Port {
    fn receive() -> Result<Self> {
        let mut raw = MACH_PORT_NULL;
        // SAFETY: allocate in this task and immediately take ownership.
        check(unsafe { mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &mut raw) })?;
        Ok(Self { raw, receive: true })
    }
    fn lookup(name: &CString) -> Result<Self> {
        let mut raw = MACH_PORT_NULL;
        check(unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut raw) })?;
        Ok(Self {
            raw,
            receive: false,
        })
    }
}
impl Drop for Port {
    fn drop(&mut self) {
        unsafe {
            if self.receive {
                mach_port_destroy(mach_task_self(), self.raw)
            } else {
                mach_port_deallocate(mach_task_self(), self.raw)
            }
        };
    }
}

fn service_name(nonce: [u8; 16]) -> CString {
    CString::new(format!(
        "com.polarealm.station.page.{:032x}",
        u128::from_be_bytes(nonce)
    ))
    .unwrap()
}
struct Rendezvous {
    port: Port,
    name: CString,
    nonce: [u8; 16],
}
impl Rendezvous {
    fn create() -> Result<Self> {
        use mach2::mach_port::mach_port_insert_right;
        let mut nonce = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let name = service_name(nonce);
        let port = Port::receive()?;
        unsafe {
            check(mach_port_insert_right(
                mach_task_self(),
                port.raw,
                port.raw,
                MACH_MSG_TYPE_MAKE_SEND,
            ))?;
            check(bootstrap_register(
                bootstrap_port,
                name.as_ptr().cast_mut(),
                port.raw,
            ))?;
        }
        Ok(Self { port, name, nonce })
    }
}
impl Drop for Rendezvous {
    fn drop(&mut self) {
        unsafe {
            bootstrap_register(
                bootstrap_port,
                self.name.as_ptr().cast_mut(),
                MACH_PORT_NULL,
            )
        };
    }
}

// Darwin aligns Mach descriptors to four bytes even on arm64.
#[repr(C, packed(4))]
struct PageMessage {
    header: mach_msg_header_t,
    body: mach_msg_body_t,
    data: mach_msg_ool_descriptor_t,
}
#[repr(C, align(8))]
struct Packet<T> {
    msg: T,
    audit: mach_msg_audit_trailer_t,
}
struct Received<T>(Packet<T>);
impl<T> Drop for Received<T> {
    fn drop(&mut self) {
        // SAFETY: receive() only constructs this guard after a successful kernel receive.
        unsafe { mach_msg_destroy((&raw mut self.0.msg).cast()) };
    }
}
fn receive<T>(port: &Port, pid: u32, id: i32) -> Result<Received<T>> {
    // Private callers use C-layout, plain-data Mach messages without Rust validity restrictions.
    let mut packet = MaybeUninit::<Packet<T>>::zeroed();
    let header = packet.as_mut_ptr().cast::<mach_msg_header_t>();
    unsafe {
        check(mach_msg(
            header,
            MACH_RCV_MSG | MACH_RCV_TIMEOUT | ((MACH_RCV_TRAILER_AUDIT as i32) << 24),
            0,
            size_of::<Packet<T>>() as u32,
            port.raw,
            TIMEOUT_MS,
            MACH_PORT_NULL,
        ))?;
        let packet = Received(packet.assume_init());
        let header = (&raw const packet.0.msg).cast::<mach_msg_header_t>();
        ensure!(
            (*header).msgh_size as usize == size_of::<T>() && (*header).msgh_id == id,
            "Unexpected Mach result message"
        );
        let audit = &packet.0.audit;
        ensure!(
            audit.msgh_trailer_type == MACH_MSG_TRAILER_FORMAT_0
                && audit.msgh_trailer_size as usize >= size_of::<mach_msg_audit_trailer_t>()
                && audit.msgh_audit.val[5] == pid,
            "Result transfer peer mismatch"
        );
        Ok(packet)
    }
}
fn transmit(header: *mut mach_msg_header_t, size: usize) -> Result<()> {
    unsafe {
        check(mach_msg(
            header,
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            size as u32,
            0,
            MACH_PORT_NULL,
            TIMEOUT_MS,
            MACH_PORT_NULL,
        ))
    }
}
fn aligned_len(len: usize) -> Result<usize> {
    let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) })?;
    ensure!(page.is_power_of_two());
    Ok(len.next_multiple_of(page))
}

pub(super) fn send(mut socket: &UnixStream, bytes: &Mmap, len: usize) -> Result<bool> {
    let Ok(server) = Rendezvous::create() else {
        return Ok(false);
    };
    let pid = peer_pid(socket)?;
    socket.write_all(b"M")?;
    socket.write_all(&server.nonce)?;
    let mut request = receive::<mach_msg_header_t>(&server.port, pid, REQUEST)?;
    let header = &mut request.0.msg;
    ensure!(
        header.msgh_bits & MACH_MSGH_BITS_COMPLEX == 0
            && header.msgh_bits & MACH_MSGH_BITS_REMOTE_MASK == MACH_MSG_TYPE_MOVE_SEND_ONCE
            && header.msgh_remote_port != MACH_PORT_NULL,
        "Invalid result reply right"
    );
    let size = aligned_len(len)?;
    ensure!(size <= bytes.len());
    let mut message = PageMessage {
        header: mach_msg_header_t {
            msgh_bits: MACH_MSGH_BITS_COMPLEX | MACH_MSG_TYPE_MOVE_SEND_ONCE,
            msgh_remote_port: header.msgh_remote_port,
            msgh_id: RESPONSE,
            ..Default::default()
        },
        body: mach_msg_body_t {
            msgh_descriptor_count: 1,
        },
        data: mach_msg_ool_descriptor_t::new(
            bytes.as_ptr().cast_mut().cast(),
            false,
            MACH_MSG_VIRTUAL_COPY,
            size as u32,
        ),
    };
    transmit((&raw mut message).cast(), size_of::<PageMessage>())?;
    header.msgh_remote_port = MACH_PORT_NULL;
    Ok(true)
}

pub(super) fn receive_page(mut socket: &UnixStream, len: usize) -> Result<Mmap> {
    let mut nonce = [0; 16];
    socket.read_exact(&mut nonce)?;
    let server = Port::lookup(&service_name(nonce))?;
    let reply = Port::receive()?;
    let mut req = mach_msg_header_t {
        msgh_bits: MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE),
        msgh_remote_port: server.raw,
        msgh_local_port: reply.raw,
        msgh_id: REQUEST,
        ..Default::default()
    };
    transmit(&mut req, size_of::<mach_msg_header_t>())?;
    let packet = receive::<PageMessage>(&reply, peer_pid(socket)?, RESPONSE)?;
    let msg = &packet.0.msg;
    let desc = msg.data;
    let size = aligned_len(len)?;
    ensure!(
        msg.header.msgh_bits & MACH_MSGH_BITS_COMPLEX != 0
            && msg.body.msgh_descriptor_count == 1
            && desc.type_ == MACH_MSG_OOL_DESCRIPTOR as u8
            && desc.size as usize == size
            && !desc.address.is_null(),
        "Invalid Mach result page"
    );
    let mut mapping = MmapMut::map_anon(len)?;
    let mut addr = mapping.as_mut_ptr() as u64;
    let (mut cur, mut max) = (0, 0);
    // SAFETY: replace only our own page-aligned anonymous reservation with an alias of
    // the authenticated kernel-delivered snapshot. The message guard drops its own
    // mapping, while memmap2 owns the new alias and unmaps it normally on Drop.
    unsafe {
        check(mach_vm_remap(
            mach_task_self(),
            &mut addr,
            size as u64,
            0,
            VM_FLAGS_OVERWRITE,
            mach_task_self(),
            desc.address as u64,
            0,
            &mut cur,
            &mut max,
            VM_INHERIT_NONE,
        ))?;
    }
    mapping.make_read_only().context("Protect Mach result page")
}


