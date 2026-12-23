//! In-house persistence and compatibility projection for shared backend profiles.
use crate::InhouseBackendProfileRecord;
pub use polar_backend_profile::{
    Change, ConnectionKind, Harness, Profile, Provider, Settings, Write,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Configuration {
    pub revision: u64,
    pub harnesses: Vec<Harness>,
    pub providers: Vec<Provider>,
    pub profiles: Vec<Profile>,
}

/// Deterministic private components preserve old accounts instead of guessing
/// equality from a URL, account name or provider label.
pub fn split(
    record: &InhouseBackendProfileRecord,
) -> Result<(Harness, Option<Provider>, Profile), String> {
    let (settings, connection, profile_settings) = polar_backend_profile::split_settings(
        &record.backend_driver,
        serde_json::from_str(&record.backend_config_json).map_err(|e| e.to_string())?,
    );
    let harness_id = format!("legacy-harness:{}", record.backend_profile_id);
    let provider = connection.map(|(kind, connection_settings)| Provider {
        id: format!("legacy-provider:{}", record.backend_profile_id),
        name: format!("{} connection", record.display_name),
        enabled: true,
        kind,
        settings: connection_settings,
    });
    let profile = Profile {
        id: record.backend_profile_id.clone(),
        name: record.display_name.clone(),
        enabled: record.enabled,
        harness_id: harness_id.clone(),
        provider_id: provider.as_ref().map(|p| p.id.clone()),
        settings: profile_settings,
        created_at: record.created_at.as_secs(),
        updated_at: record.updated_at.as_secs(),
    };
    Ok((
        Harness {
            id: harness_id,
            name: format!("{} harness", record.display_name),
            enabled: true,
            driver: record.backend_driver.clone(),
            settings,
        },
        provider,
        profile,
    ))
}

pub fn compose(
    profile: &Profile,
    harness: &Harness,
    provider: Option<&Provider>,
) -> Result<InhouseBackendProfileRecord, String> {
    Ok(project(
        profile,
        polar_backend_profile::compose(profile, harness, provider)?,
    ))
}

fn project(
    profile: &Profile,
    resolved: polar_backend_profile::Resolved,
) -> InhouseBackendProfileRecord {
    InhouseBackendProfileRecord {
        backend_profile_id: profile.id.clone(),
        display_name: profile.name.clone(),
        enabled: resolved.enabled,
        backend_driver: resolved.driver,
        backend_config_json: Value::Object(resolved.settings).to_string(),
        created_at: polar_identity::UnixTimestamp::from_secs(profile.created_at),
        updated_at: polar_identity::UnixTimestamp::from_secs(profile.updated_at),
    }
}

impl Configuration {
    pub fn resolve(&self, id: &str) -> Result<InhouseBackendProfileRecord, String> {
        let (profile, resolved) =
            polar_backend_profile::resolve(&self.harnesses, &self.providers, &self.profiles, id)?;
        Ok(project(profile, resolved))
    }

    pub fn apply(&mut self, change: Change) -> Result<(), String> {
        polar_backend_profile::apply(
            &mut self.harnesses,
            &mut self.providers,
            &mut self.profiles,
            change,
        )
    }
}
