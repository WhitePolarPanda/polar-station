use super::*;
/// Stable Polar Voice device transport identifier.
///
/// The version describes the wire contract only; it does not describe the
/// hosting platform.  A Worker, VPS, Polar Host, or another adapter may
/// implement the same transport.
pub const VOICE_TRANSPORT_PROTOCOL_V1: &str = "polar.voice.transport.v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceServiceProfile {
    pub id: String,
    pub label_zh: String,
    pub label_en: String,
    pub endpoint: String,
    pub protocol: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub route: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceServiceProfileSet {
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_transcribe_profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_synthesis_profile_id: Option<String>,
    pub profiles: Vec<VoiceServiceProfile>,
}

impl VoiceServiceProfileSet {
    /// Validates the device-facing profile contract before it is staged into
    /// a connector binding. Provider names and credentials are intentionally
    /// absent from this shared domain type.
    pub fn is_valid(&self) -> bool {
        if self.revision == 0 || self.profiles.is_empty() {
            return false;
        }
        for (index, profile) in self.profiles.iter().enumerate() {
            if !valid_profile_id(&profile.id)
                || profile.protocol != VOICE_TRANSPORT_PROTOCOL_V1
                || profile.endpoint.len() <= 6
                || !profile.endpoint.starts_with("wss://")
                || profile.endpoint[6..].contains(char::is_whitespace)
                || profile.capabilities.is_empty()
                || profile
                    .capabilities
                    .iter()
                    .any(|capability| !matches!(capability.as_str(), "transcribe" | "synthesize"))
                || profile.capabilities.len()
                    != profile
                        .capabilities
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                || self.profiles[..index]
                    .iter()
                    .any(|previous| previous.id == profile.id)
            {
                return false;
            }
        }
        self.default_transcribe_profile_id
            .as_deref()
            .is_none_or(|id| {
                self.profiles.iter().any(|profile| {
                    profile.id == id
                        && profile
                            .capabilities
                            .iter()
                            .any(|capability| capability == "transcribe")
                })
            })
            && self
                .default_synthesis_profile_id
                .as_deref()
                .is_none_or(|id| {
                    self.profiles.iter().any(|profile| {
                        profile.id == id
                            && profile
                                .capabilities
                                .iter()
                                .any(|capability| capability == "synthesize")
                    })
                })
    }
}

fn valid_profile_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit())
        && id.len() <= 64
        && chars.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '.' | '_' | '-')
        })
}


