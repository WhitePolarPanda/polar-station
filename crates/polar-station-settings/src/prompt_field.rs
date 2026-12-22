use crate::{VoicePromptField, DEFAULT_COLUMBUS_REVIEW};
use serde::{Deserialize, Serialize};

/// Identity of an instruction editor in a saved Station workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsPromptField {
    Cleanup,
    English,
    Realtime,
    ColumbusReview,
}

impl SettingsPromptField {
    pub fn voice(self) -> Option<VoicePromptField> {
        match self {
            Self::Cleanup => Some(VoicePromptField::Cleanup),
            Self::English => Some(VoicePromptField::English),
            Self::Realtime => Some(VoicePromptField::Realtime),
            Self::ColumbusReview => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        self.voice().map_or("columbus_review", |v| v.as_str())
    }
    pub fn default_prompt(self) -> &'static str {
        self.voice()
            .map_or(DEFAULT_COLUMBUS_REVIEW, |v| v.default_prompt())
    }
}
