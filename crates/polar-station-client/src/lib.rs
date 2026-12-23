//! Authenticated Station IPC clients; no Host execution or provider ownership.
pub mod codex_reading;
#[cfg(all(unix, feature = "desktop"))]
mod reconnect;
#[cfg(feature = "desktop")]
pub mod desktop_client;
#[cfg(feature = "desktop")]
pub mod desktop_terminal;
#[cfg(all(unix, feature = "desktop"))]
pub mod terminal_bridge;
#[cfg(feature = "desktop")]
pub mod terminal_content;
#[cfg(feature = "desktop")]
pub mod session_client;
#[cfg(feature = "desktop")]
pub mod dictate_client;
#[cfg(feature = "desktop")]
pub mod dictate_speech;
#[cfg(feature = "desktop")]
pub mod station_input_client;
#[cfg(feature = "desktop")]
pub mod native_state_file;
#[cfg(feature = "pairing-frames")]
#[path = "mobile/pairing_frames.rs"]
pub mod pairing_frames;
#[cfg(feature = "station-mobile")]
pub mod mobile;
#[cfg(feature = "desktop")]
pub use polar_local_access_runtime::operation_trace;
#[cfg(feature = "desktop")]
pub mod local_ipc {
 pub use polar_local_access_runtime::{effective_uid, codec::{read_json_frame, write_json_frame}, socket_readiness};
 pub use polar_runtime_paths::station::default_socket_path;
}
#[cfg(all(unix, feature = "desktop-pairing"))]
pub mod desktop_pairing;

#[cfg(feature = "keyboard")]
#[path = "mobile/keyboard.rs"]
pub mod keyboard;
