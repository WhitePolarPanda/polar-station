//! Station owns the purpose assignments. A saved profile pins one connection revision.
use polar_backend_profile::valid;
pub use polar_backend_profile::{Adapter, Binding, Connection, Destination};
pub use polar_voice_profile::Format;
use polar_voice_profile::{Configuration, Selection};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceProfile {
    pub binding: Binding,
    pub name: String,
    pub connection: Binding,
    pub adapter: Adapter,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<Format>,
    pub enabled: bool,
}

/// Bound by the Host, never supplied by the desktop or inferred from a URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceScope {
    pub host_id: String,
    pub composition: crate::StationBackendCompositionV1,
    pub owner: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub scope: ServiceScope,
    pub revision: u64,
    pub connections: Vec<Connection>,
    pub profiles: Vec<ServiceProfile>,
}

#[derive(Clone, Debug)]
pub struct Services {
    pub catalog: Catalog,
    pub selection: Selection,
    pub voice_revision: u64,
    pub summary: crate::SessionSummarySettingsV1,
    pub settings_revision: u64,
}

pub fn summary_binding(value: &str) -> Option<Binding> {
    let (id, revision) = value.strip_prefix("adam:")?.rsplit_once('@')?;
    let revision = revision.parse().ok()?;
    (valid(id) && revision > 0).then(|| Binding {
        id: id.to_owned(),
        revision,
    })
}

impl Catalog {
    /// Import each old account privately, even when URLs happen to match.
    pub fn legacy(config: &Configuration, scope: &ServiceScope) -> Result<Self, String> {
        config.validate().map_err(|e| e.to_string())?;
        let connections = config
            .providers
            .iter()
            .map(|p| Connection {
                binding: Binding {
                    id: p.id.clone(),
                    revision: 1,
                },
                name: p.id.clone(),
                base_url: p.base_url.clone(),
                credential_ref: p.credential_ref.clone(),
                destination: Destination::Unconfirmed,
                enabled: true,
            })
            .collect();
        let mut profiles = Vec::new();
        for p in &config.profiles {
            let adapter = config
                .providers
                .iter()
                .find(|v| v.id == p.provider_id)
                .ok_or("Missing original API connection")?
                .adapter;
            profiles.push(ServiceProfile {
                binding: Binding {
                    id: p.id.clone(),
                    revision: p.revision,
                },
                name: p.id.clone(),
                connection: Binding {
                    id: p.provider_id.clone(),
                    revision: 1,
                },
                model: p.model.clone(),
                adapter,
                enabled: true,
                format: (adapter == Adapter::AudioTranscriptions).then_some(p.format),
            });
        }
        Ok(Self {
            scope: scope.clone(),
            revision: 0,
            connections,
            profiles,
        })
    }

    pub fn connection(&self, binding: &Binding) -> Result<&Connection, &'static str> {
        self.connections
            .iter()
            .find(|v| v.binding == *binding)
            .ok_or("API connection version unavailable")
    }

    pub fn resolve(
        &self,
        binding: &Binding,
        asr: bool,
    ) -> Result<(&Connection, &ServiceProfile), &'static str> {
        let profile = self
            .profiles
            .iter()
            .find(|v| v.binding == *binding)
            .ok_or("Profile version unavailable")?;
        let connection = self.connection(&profile.connection)?;
        if !(connection.enabled && profile.enabled) {
            return Err("This connection or profile is disabled");
        }
        if (profile.adapter == Adapter::AudioTranscriptions) != asr {
            return Err("Incompatible API type");
        }
        Ok((connection, profile))
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        let mut ids = HashSet::new();
        for c in &self.connections {
            c.validate()?;
            if !ids.insert((&c.binding.id, c.binding.revision)) {
                return Err("Duplicate connection version");
            }
        }
        ids.clear();
        for p in &self.profiles {
            self.connection(&p.connection)?;
            if !valid(&p.binding.id)
                || p.binding.revision == 0
                || !valid(&p.name)
                || !valid(&p.model)
                || !ids.insert((&p.binding.id, p.binding.revision))
                || (p.adapter == Adapter::AudioTranscriptions) != p.format.is_some()
            {
                return Err("Invalid service profile or duplicate version");
            }
        }
        Ok(())
    }

    /// All earlier versions remain addressable. Only revocation may mutate a saved row.
    pub fn validate_successor(&self, next: &Self) -> Result<(), &'static str> {
        if next.scope != self.scope {
            return Err("Cannot change AI service ownership");
        }
        next.validate()?;
        for original in &self.connections {
            let actual = next.connection(&original.binding)?;
            let mut expected = original.clone();
            expected.enabled &= actual.enabled;
            if &expected != actual {
                return Err("Saved connections are immutable");
            }
        }
        for original in &self.profiles {
            let actual = next
                .profiles
                .iter()
                .find(|p| p.binding == original.binding)
                .ok_or("Saved profile missing")?;
            let mut expected = original.clone();
            expected.enabled &= actual.enabled;
            if &expected != actual {
                return Err("Saved profiles are immutable");
            }
        }
        for profile in &next.profiles {
            if !self.profiles.iter().any(|p| p.binding == profile.binding)
                && !next.connection(&profile.connection)?.enabled
            {
                return Err("Cannot use a disabled connection");
            }
        }
        Ok(())
    }
}


