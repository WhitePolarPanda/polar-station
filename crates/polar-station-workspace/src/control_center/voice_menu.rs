//! Read-only Voice directory values from the same observations used by Setup.
use std::collections::BTreeMap;

use polar_dictate::{DictateOutputMode, RetentionPolicy, TranscriptionMode};
use serde::Deserialize;

use super::diagnostics::{
    DiagnosticHostConnection, DiagnosticPermission, DiagnosticsFacts, VoiceDiagnosticsFacts,
    project_diagnostics,
};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct VoiceMenuFacts {
    pub host: DiagnosticHostConnection,
    pub voice: VoiceDiagnosticsFacts,
    pub output: Option<DictateOutputMode>,
    pub transcription: Option<TranscriptionMode>,
    pub shortcut: Option<String>,
    pub learning: Option<bool>,
    pub retention: Option<RetentionPolicy>,
}

impl VoiceMenuFacts {
    pub fn summaries(self) -> BTreeMap<&'static str, String> {
        let mut rows = BTreeMap::new();
        if let Some(output) = self.output {
            rows.insert("output", output.label().into());
        }
        if let Some(mode) = self.transcription {
            rows.insert(
                "transcription",
                match mode {
                    TranscriptionMode::Realtime => "Realtime",
                    TranscriptionMode::Segmented => "Dictate",
                }
                .into(),
            );
        }
        if let Some(shortcut) = self.shortcut {
            rows.insert("shortcut", shortcut);
        }
        if let Some(enabled) = self.learning {
            rows.insert("learning", if enabled { "On" } else { "Off" }.into());
        }
        if let Some(policy) = self.retention {
            rows.insert(
                "retention",
                if policy.enabled {
                    format!("{} days", policy.days)
                } else {
                    "Off".into()
                },
            );
        }
        if let Some(name) = &self.voice.input_name {
            rows.insert("voice_input_device", name.clone());
        }
        if self.voice.direct_asr {
            rows.insert("voice_account", "Direct API".into());
        } else if let Some(connected) = self.voice.account_signed_in {
            rows.insert(
                "voice_account",
                if connected { "Connected" } else { "Sign in" }.into(),
            );
        }
        rows.insert(
            "voice_external_input",
            match self.voice.external_input_permission {
                DiagnosticPermission::Granted => "Allowed",
                DiagnosticPermission::NotRequired => "Desktop access",
                DiagnosticPermission::Unknown => "Not checked",
                _ => "Permission needed",
            }
            .into(),
        );
        let facts = DiagnosticsFacts {
            host: self.host,
            voice: Some(self.voice),
            ..Default::default()
        };
        let projection = project_diagnostics(&facts);
        if facts.voice.as_ref().is_some_and(|voice| voice.global_shortcut.is_some()) {
            let ready = projection.local.iter().any(|row| row.id == "voice_external_input"
                && row.state == super::diagnostics::DiagnosticState::Ready);
            rows.insert("voice_external_input", if ready { "Enabled" } else { "Optional" }.into());
        }
        let card = projection.dictate_card;
        let status = if card.has_valid_receipt(&facts) {
            "✓ Verified".into()
        } else {
            card.status
        };
        rows.insert("voice_trial", status);
        rows
    }
}


