//! Private Host API configuration. Device WSS profiles never contain these fields.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Webm,
    Wav,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Adapter {
    AudioTranscriptions,
    Responses,
    ChatCompletions,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub id: String,
    pub adapter: Adapter,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_ref: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub provider_id: String,
    pub model: String,
    #[serde(default)]
    pub format: Format,
    pub revision: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Configuration {
    pub asr: Option<String>,
    pub editing: Option<String>,
    pub providers: Vec<Provider>,
    pub profiles: Vec<Profile>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub id: String,
    pub revision: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub asr: Option<Binding>,
    pub editing: Option<Binding>,
}
fn valid(s: &str) -> bool {
    !s.trim().is_empty() && s == s.trim() && s.len() <= 128 && !s.chars().any(char::is_control)
}
impl Provider {
    pub fn validate(&self) -> Result<()> {
        ensure!(valid(&self.id), "Invalid provider name");
        let url =
            url::Url::parse(&self.base_url).map_err(|_| anyhow::anyhow!("Invalid API URL"))?;
        ensure!(
            self.base_url.len() <= 2048
                && !self.base_url.chars().any(char::is_whitespace)
                && matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "Use an HTTP(S) base URL without credentials, query or fragment"
        );
        if let Some(key) = &self.credential_ref {
            ensure!(valid(key), "Invalid credential reference");
        }
        Ok(())
    }
}
impl Configuration {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
    pub fn resolve(&self, b: &Binding, asr: bool) -> Result<(&Provider, &Profile)> {
        let profile = self
            .profiles
            .iter()
            .find(|p| p.id == b.id && p.revision == b.revision)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Voice profile changed or removed. Restore the original profile to retry."
                )
            })?;
        let provider = self
            .providers
            .iter()
            .find(|p| p.id == profile.provider_id)
            .ok_or_else(|| anyhow::anyhow!("Missing voice provider"))?;
        ensure!(
            (provider.adapter == Adapter::AudioTranscriptions) == asr,
            "Incompatible API type"
        );
        Ok((provider, profile))
    }
    pub fn selection(&self) -> Result<Selection> {
        let get = |id: &String, asr| -> Result<Binding> {
            let p = self
                .profiles
                .iter()
                .find(|p| p.id == *id)
                .ok_or_else(|| anyhow::anyhow!("Unknown voice profile"))?;
            let b = Binding {
                id: id.clone(),
                revision: p.revision,
            };
            self.resolve(&b, asr)?;
            Ok(b)
        };
        Ok(Selection {
            asr: self.asr.as_ref().map(|id| get(id, true)).transpose()?,
            editing: self.editing.as_ref().map(|id| get(id, false)).transpose()?,
        })
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.providers.len() <= 64 && self.profiles.len() <= 128,
            "Too many voice profiles"
        );
        let mut ids = HashSet::new();
        for p in &self.providers {
            p.validate()?;
            ensure!(ids.insert(&p.id), "Duplicate provider");
        }
        let mut names = HashSet::new();
        for p in &self.profiles {
            ensure!(
                p.revision > 0
                    && valid(&p.id)
                    && valid(&p.model)
                    && names.insert(&p.id)
                    && ids.contains(&p.provider_id),
                "Invalid voice profile"
            );
        }
        self.selection()?;
        Ok(())
    }
}

