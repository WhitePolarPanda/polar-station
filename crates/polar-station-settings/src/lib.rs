/// Composition in the local backend descriptor and its service catalog.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StationBackendCompositionV1 {
    Compact,
    Full,
}

pub mod ai_services;
pub mod host_lifetime;
mod columbus;
pub use columbus::*;
mod codex;
mod connectors;
mod model;
mod tmux_status_bar;

pub use codex::*;
pub use connectors::*;
pub use model::*;
pub use tmux_status_bar::*;
pub use polar_dictate::VoicePromptField;

mod themes;
pub use themes::*;

mod edit_lease;
pub use edit_lease::*;

mod prompt_field;
pub use prompt_field::SettingsPromptField;
