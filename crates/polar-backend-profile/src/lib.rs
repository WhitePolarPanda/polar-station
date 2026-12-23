//! Pure profile composition and immutable API connection references.
mod graph;
pub use graph::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub id: String,
    pub revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Adapter {
    AudioTranscriptions,
    Responses,
    ChatCompletions,
}

pub fn valid(s: &str) -> bool {
    !s.trim().is_empty() && s == s.trim() && s.len() <= 128 && !s.chars().any(char::is_control)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    Direct,
    Gateway,
    Unconfirmed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub binding: Binding,
    pub name: String,
    pub destination: Destination,
    pub base_url: String,
    pub credential_ref: Option<String>,
    pub enabled: bool,
}

impl Connection {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid(&self.binding.id) || self.binding.revision == 0 || !valid(&self.name) {
            return Err("Invalid connection identity");
        }
        validate_endpoint(&self.base_url, self.credential_ref.as_deref())
    }
}

pub fn validate_endpoint(base_url: &str, credential_ref: Option<&str>) -> Result<(), &'static str> {
    let url = url::Url::parse(base_url).map_err(|_| "Invalid API URL")?;
    let authority = base_url
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
        .unwrap_or_default();
    if base_url.len() > 2048
        || base_url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || base_url.contains('\\')
        || authority.is_empty()
        || authority.contains('@')
        || !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Use an HTTP(S) base URL without credentials, query or fragment");
    }
    if credential_ref.is_some_and(|key| !valid(key)) {
        return Err("Invalid credential reference");
    }
    Ok(())
}
