//! Reusable Polar Station Host runtime.
//!
//! The `polar-tmux` executable is one standalone composition of this library.
//! The `polar` process may compose the same Host runtime explicitly. Desktop
//! presentation processes use the shared control client; terminal bytes remain
//! on the separate Pane Host bridge.

// The embedded Codex app-server carries deeply nested MCP connection types.
#![recursion_limit = "256"]

mod discovery;
mod standalone_runtime;
pub use standalone_runtime::run_standalone_runtime;
use polar_station_runtime::services as host;
pub use polar_station_runtime::host_identity;
#[cfg(feature = "codex-control")]
pub use polar_station_runtime::services::columbus::export_inputs;
pub mod host_runtime;
#[cfg(unix)]
pub use polar_station_runtime::local_ipc;
#[cfg(unix)]
pub use polar_station_runtime::pane_host;
#[cfg(unix)]
pub use polar_station_runtime::terminal_io;
pub mod ssh_connection_manager;
use polar_station_runtime::target_registry;

pub use polar_station_runtime::local_extensions;
pub use polar_station_runtime::dictate_host;

/// Run the standalone macOS Host with its Messages adapter on the process main thread.
#[cfg(target_os = "macos")]
pub fn run_with_messages_main_thread<F>(future: F) -> anyhow::Result<()>
where
    F: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    host::imessage_sender::macos::run_on_process_main(move || run_standalone_runtime(future))
}

#[cfg(unix)]
pub use polar_station_runtime::polar_access_transport;

pub use polar_station_runtime::polar_target_config;
#[cfg(unix)]
use polar_station_runtime::polar_gateway;

pub use polar_local_access_runtime::operation_trace;


mod desktop_lifetime;
