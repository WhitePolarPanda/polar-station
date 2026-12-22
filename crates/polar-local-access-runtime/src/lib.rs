//! Bounded local transport and connection execution, independent of Station/Kernel.
pub mod codec;
pub mod local_extensions;
pub mod server;

pub mod listener;

pub fn effective_uid() -> u32 {
    unsafe { libc::geteuid() }
}

pub mod operation_trace;
pub mod socket_readiness;

#[cfg(unix)]
pub mod readonly_page;

#[cfg(unix)]
pub mod terminal_io;
