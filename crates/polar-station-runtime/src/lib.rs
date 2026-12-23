//! Station execution resources, shared by terminal, file and supervisor callers.
//! No socket listener or native layout ownership.

// Code generation checks the embedded Codex app-server's nested MCP types.
#![recursion_limit = "256"]

#[cfg(unix)]
pub mod terminal_io;

pub use target_registry::StationExecutionResources;

pub mod target_registry;
pub mod polar_target_config;
pub mod ssh_connection_manager;

pub mod services;
pub mod host_identity;
#[cfg(unix)]
pub mod local_ipc;
pub mod native_account;
mod ai_services;
pub mod dictate_host;
pub mod local_extensions;
#[cfg(unix)]
pub mod polar_gateway;
#[cfg(unix)]
pub mod polar_access_transport;
#[cfg(unix)]
pub mod pane_host;
pub use polar_local_access_runtime::operation_trace;


