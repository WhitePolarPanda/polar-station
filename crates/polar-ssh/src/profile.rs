//! Persisted route configuration shared by SSH and Station's wire adapter.
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, net::Ipv4Addr};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteSelection {
    #[default]
    FirstReady,
    PreferRank,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshAddress {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub lan_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump_host_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum SshRouteProfile {
    Legacy {
        lan_address: String,
        #[serde(default = "ssh_port")]
        lan_port: u16,
        wan_host: String,
        wan_port: u16,
        #[serde(default = "providers")]
        doh_providers: Vec<String>,
    },
    Addresses {
        addresses: Vec<SshAddress>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        managed_host_key: Option<String>,
        #[serde(default)]
        selection: RouteSelection,
        #[serde(default = "providers")]
        doh_providers: Vec<String>,
    },
}

fn ssh_port() -> u16 {
    22
}
fn providers() -> Vec<String> {
    vec!["google".into(), "cloudflare".into()]
}

impl SshRouteProfile {
    /// Validate a persisted Station connection as a single backend.
    /// An OpenSSH alias may still supply authentication for explicit OpenSSH addresses.
    pub fn connection_problem(&self, destination: &str) -> Option<(&'static str, &'static str)> {
        if let Some(problem) = self.field_problem() {
            return Some(problem);
        }
        self.destination_problem(destination, self.managed_host_key().is_some())
    }

    /// Only the unauthenticated Station key discovery request accepts this profile.
    pub fn discovery_problem(&self, destination: &str) -> Option<(&'static str, &'static str)> {
        if !matches!(self, Self::Addresses { managed_host_key: None, .. }) {
            return Some(("addresses", "Select Polar SSH addresses for discovery."));
        }
        self.field_problem().or_else(|| self.destination_problem(destination, true))
    }

    fn destination_problem(&self, destination: &str, station: bool) -> Option<(&'static str, &'static str)> {
        if station {
            let (user, host, port) = crate::destination_parts(destination);
            if port.is_some() {
                return Some(("addresses", "Set Polar SSH ports in the address list."));
            }
            if !valid_managed_user(user) {
                return Some(("username", "Enter the Polar SSH username."));
            }
            if !self.addresses().iter().any(|address| address.host == host) {
                return Some(("addresses", "Polar SSH requires a destination from its address list."));
            }
        } else if self.uses_jump_hosts() {
            return Some(("addresses", "Polar SSH jump hosts require the Polar SSH backend."));
        }
        None
    }

    pub fn managed_host_key(&self) -> Option<&str> {
        match self {
            Self::Addresses { managed_host_key, .. } => managed_host_key.as_deref(),
            Self::Legacy { .. } => None,
        }
    }

    pub fn addresses(&self) -> Vec<SshAddress> {
        match self {
            Self::Addresses { addresses, .. } => addresses.clone(),
            Self::Legacy {
                lan_address,
                lan_port,
                wan_host,
                wan_port,
                ..
            } => vec![
                SshAddress {
                    host: lan_address.clone(),
                    port: *lan_port,
                    lan_only: true,
                    jump_host_id: None,
                },
                SshAddress {
                    host: wan_host.clone(),
                    port: *wan_port,
                    lan_only: false,
                    jump_host_id: None,
                },
            ],
        }
    }

    pub fn uses_jump_hosts(&self) -> bool {
        matches!(self, Self::Addresses { addresses, .. } if addresses.iter().any(|address| address.jump_host_id.is_some()))
    }

    pub fn selection(&self) -> RouteSelection {
        match self {
            Self::Legacy { .. } => RouteSelection::FirstReady,
            Self::Addresses { selection, .. } => *selection,
        }
    }

    pub fn providers(&self) -> &[String] {
        match self {
            Self::Legacy { doh_providers, .. } | Self::Addresses { doh_providers, .. } => {
                doh_providers
            }
        }
    }

    pub fn field_problem(&self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Legacy {
                lan_address,
                lan_port,
                wan_host,
                wan_port,
                ..
            } => {
                if lan_address.parse::<Ipv4Addr>().is_err() {
                    return Some(("lan_address", "Enter an IPv4 address."));
                }
                if *lan_port == 0 {
                    return Some(("lan_port", "Use a port from 1 to 65535."));
                }
                if !valid_host(wan_host) {
                    return Some(("wan_host", "Enter a valid host name."));
                }
                if *wan_port == 0 {
                    return Some(("wan_port", "Use a port from 1 to 65535."));
                }
            }
            Self::Addresses { addresses, managed_host_key, .. } => {
                if managed_host_key.as_ref().is_some_and(|key| !crate::DeviceKey::valid_fingerprint(key)) {
                    return Some(("managed_host_key", "Enter the verified server SHA-256 fingerprint."));
                }
                if addresses.is_empty() {
                    return Some(("addresses", "Add at least one address."));
                }
                let mut seen = HashSet::new();
                for entry in addresses {
                    if !valid_host(&entry.host)
                        || (entry.lan_only && entry.host.parse::<Ipv4Addr>().is_err())
                    {
                        return Some((
                            "addresses",
                            "Use a host name or IPv4 address. LAN-only requires an IPv4 address.",
                        ));
                    }
                    if entry.port == 0 {
                        return Some(("addresses", "Use a port from 1 to 65535."));
                    }
                    if let Some(id) = &entry.jump_host_id {
                        if entry.lan_only {
                            return Some(("addresses", "LAN-only applies to direct routes."));
                        }
                        if id == "local"
                            || id.is_empty()
                            || id.len() > 64
                            || !id.bytes().all(|byte| {
                                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
                            })
                        {
                            return Some(("addresses", "Choose a registered remote jump host."));
                        }
                    }
                    if !seen.insert((
                        entry.host.to_ascii_lowercase(),
                        entry.port,
                        entry.lan_only,
                        entry.jump_host_id.as_deref(),
                    )) {
                        return Some(("addresses", "Remove the duplicate address."));
                    }
                }
            }
        }
        let dns = self.providers();
        if dns.is_empty()
            || dns.len() > 2
            || dns
                .iter()
                .any(|p| !matches!(p.as_str(), "google" | "cloudflare"))
            || dns.windows(2).any(|p| p[0] == p[1])
        {
            return Some(("dns", "Choose Google, Cloudflare, or one of each."));
        }
        None
    }

    pub fn validate(&self) -> bool {
        self.field_problem().is_none()
    }

    
}

pub(crate) fn valid_managed_user(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 255
        && !user.starts_with('-')
        && user.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c))
}

fn valid_host(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 253
        && value.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}


