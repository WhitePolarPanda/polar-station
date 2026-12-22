//! Text fields retain uncommitted input, including incomplete ports. Both native
//! editors send field changes here and use the same candidate for Test and Save.
use polar_ssh::{destination_parts, RouteSelection, SshAddress, SshRouteProfile};
use polar_station_protocol::{MachineConnectionV1, SshRouteProfileV1};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddressRow {
    pub id: u64,
    pub host: String,
    pub port: String,
    pub lan_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump_host_id: Option<String>,
}

impl AddressRow {
    fn empty(id: u64) -> Self {
        Self {
            id,
            host: String::new(),
            port: "22".into(),
            lan_only: false,
            jump_host_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JumpHostChoice {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Form {
    pub mode: Mode,
    pub alias: String,
    pub alias_port: String,
    pub username: String,
    pub display_name: String,
    pub auto_connect: bool,
    pub rows: Vec<AddressRow>,
    pub selection: RouteSelection,
    pub dns: Vec<String>,
    pub managed_host_key: String,
    pub jump_hosts: Vec<JumpHostChoice>,
    #[serde(skip)]
    original_mode: Mode,
    #[serde(skip)]
    open_ssh_mode: Mode,
    #[serde(skip)]
    inactive_routes: [Option<RouteDraft>; 3],
    #[serde(skip)]
    next_id: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    OpenSshAddresses,
    OpenSshAlias,
    StationSsh,
}

#[derive(Debug, Clone)]
struct RouteDraft {
    username: String,
    rows: Vec<AddressRow>,
    selection: RouteSelection,
    dns: Vec<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Backend,
    Mode,
    Alias,
    AliasPort,
    Username,
    DisplayName,
    AutoConnect,
    Host,
    Port,
    Lan,
    Add,
    Remove,
    Up,
    Down,
    Strategy,
    Dns,
    ManagedHostKey,
    JumpHost,
}

impl Form {
    pub fn new(m: &MachineConnectionV1, needs_key: bool) -> Self {
        let (username, target, port) = destination_parts(&m.destination);
        let route = m.route_profile.as_ref().map(|r| &r.0);
        let mut rows: Vec<_> = route
            .into_iter()
            .flat_map(SshRouteProfile::addresses)
            .enumerate()
            .map(|(i, a)| AddressRow {
                id: i as u64,
                host: a.host,
                port: a.port.to_string(),
                lan_only: a.lan_only,
                jump_host_id: a.jump_host_id,
            })
            .collect();
        let managed_host_key = route.and_then(SshRouteProfile::managed_host_key);
        let new_connection = needs_key && m.destination.is_empty() && route.is_none() && m.identity.is_none();
        let mode = if managed_host_key.is_some() || new_connection {
            Mode::StationSsh
        } else if port.is_some() || (!target.is_empty() && !rows.iter().any(|row| row.host == target)) {
            Mode::OpenSshAlias
        } else {
            Mode::OpenSshAddresses
        };
        let next_id = rows.len() as u64 + 1;
        if mode != Mode::OpenSshAlias && rows.is_empty() {
            rows.push(AddressRow::empty(0));
        }
        Self {
            mode,
            original_mode: mode,
            open_ssh_mode: if mode == Mode::StationSsh { Mode::OpenSshAlias } else { mode },
            alias: if mode == Mode::OpenSshAlias {
                target.into()
            } else {
                String::new()
            },
            alias_port: port.map(|p| p.to_string()).unwrap_or_default(),
            username: username.into(),
            display_name: m.display_name.clone(),
            auto_connect: m.auto_connect.unwrap_or(true),
            rows,
            selection: route.map(SshRouteProfile::selection).unwrap_or_default(),
            dns: route
                .map(|r| r.providers().to_vec())
                .unwrap_or_else(|| vec!["google".into(), "cloudflare".into()]),
            managed_host_key: managed_host_key.unwrap_or_default().to_owned(),
            jump_hosts: Vec::new(),
            inactive_routes: Default::default(),
            next_id,
        }
    }

    pub fn alias_mode(&self) -> bool {
        self.mode == Mode::OpenSshAlias
    }

    pub fn station_ssh(&self) -> bool {
        self.mode == Mode::StationSsh
    }

    fn select_mode(&mut self, mode: Mode) {
        if mode == self.mode {
            return;
        }
        let mut next = self.inactive_routes[mode as usize].take().unwrap_or_else(|| {
            let rows = if mode == Mode::OpenSshAlias {
                Vec::new()
            } else {
                let row = AddressRow::empty(self.next_id);
                self.next_id += 1;
                vec![row]
            };
            RouteDraft {
                username: if self.station_ssh() || mode == Mode::StationSsh {
                    String::new()
                } else {
                    self.username.clone()
                },
                rows,
                selection: RouteSelection::default(),
                dns: vec!["google".into(), "cloudflare".into()],
            }
        });
        std::mem::swap(&mut self.username, &mut next.username);
        std::mem::swap(&mut self.rows, &mut next.rows);
        std::mem::swap(&mut self.selection, &mut next.selection);
        std::mem::swap(&mut self.dns, &mut next.dns);
        self.inactive_routes[self.mode as usize] = Some(next);
        self.mode = mode;
        if !self.station_ssh() {
            self.open_ssh_mode = mode;
        }
    }

    pub fn update(&mut self, field: Field, id: u64, value: String) {
        match field {
            Field::Backend if value == "station_ssh" => self.select_mode(Mode::StationSsh),
            Field::Backend if value == "open_ssh" => self.select_mode(self.open_ssh_mode),
            Field::Mode if !self.station_ssh() && value == "alias" => self.select_mode(Mode::OpenSshAlias),
            Field::Mode if !self.station_ssh() && value == "direct" => self.select_mode(Mode::OpenSshAddresses),
            Field::Add => {
                self.rows.push(AddressRow::empty(self.next_id));
                self.next_id += 1;
            }
            Field::Alias if self.alias_mode() => self.alias = value,
            Field::AliasPort if self.alias_mode() => self.alias_port = value,
            Field::Username => self.username = value,
            Field::DisplayName => self.display_name = value,
            Field::AutoConnect => self.auto_connect = value == "true",
            Field::Strategy => {
                self.selection = if value == "prefer_rank" {
                    RouteSelection::PreferRank
                } else {
                    RouteSelection::FirstReady
                }
            }
            Field::Dns => self.dns = value.split(',').map(|s| s.trim().to_owned()).collect(),
            Field::ManagedHostKey if self.station_ssh() => self.managed_host_key = value,
            _ => {
                let Some(i) = self.rows.iter().position(|r| r.id == id) else {
                    return;
                };
                match field {
                    Field::Host => {
                        if let Some((user, host)) = value.rsplit_once('@') {
                            if !user.is_empty()
                                && !host.is_empty()
                                && !user.contains('@')
                                && (self.username.is_empty() || self.username == user)
                            {
                                self.username = user.into();
                                self.rows[i].host = host.into();
                                return;
                            }
                        }
                        self.rows[i].host = value;
                    }
                    Field::Port => self.rows[i].port = value,
                    Field::JumpHost if self.station_ssh() => {
                        self.rows[i].jump_host_id = (!value.is_empty()).then_some(value);
                        if self.rows[i].jump_host_id.is_some() {
                            self.rows[i].lan_only = false;
                        }
                    }
                    Field::Lan => self.rows[i].lan_only = value == "true" && self.rows[i].jump_host_id.is_none(),
                    Field::Remove if self.alias_mode() || self.rows.len() > 1 => {
                        self.rows.remove(i);
                    }
                    Field::Up if i > 0 => self.rows.swap(i, i - 1),
                    Field::Down if i + 1 < self.rows.len() => self.rows.swap(i, i + 1),
                    _ => {}
                }
            }
        }
    }

    pub fn candidate(&self, original: &MachineConnectionV1) -> MachineConnectionV1 {
        let mut m = original.clone();
        let (_, original_host, _) = destination_parts(&original.destination);
        // A route reorder changes priority, never the OpenSSH identity used for trust.
        let host = if self.alias_mode() {
            self.alias.as_str()
        } else if self.mode == self.original_mode
            && original.route_profile.is_some()
            && !original_host.is_empty()
            && self.rows.iter().any(|r| !r.host.trim().is_empty())
            && (!self.station_ssh() || self.rows.iter().any(|r| r.host.trim() == original_host))
        {
            original_host
        } else {
            self.rows
                .iter()
                .min_by_key(|r| r.id)
                .map_or("", |r| r.host.trim())
        };
        let host = host.trim();
        let user = self.username.trim();
        m.destination = if host.is_empty() || user.contains('@') {
            String::new()
        } else if user.is_empty() {
            host.into()
        } else {
            format!("{user}@{host}")
        };
        if self.alias_mode() && !self.alias_port.is_empty() {
            m.destination = format!("ssh://{}:{}", m.destination, self.alias_port);
        }
        m.display_name = self.display_name.clone();
        if self.auto_connect != original.auto_connect.unwrap_or(true) {
            m.auto_connect = Some(self.auto_connect);
        }
        let managed_host_key = self.station_ssh()
            .then(|| self.managed_host_key.trim().to_owned()).filter(|key| !key.is_empty());
        let addresses: Vec<_> = self
            .rows
            .iter()
            .map(|r| SshAddress {
                host: r.host.trim().into(),
                port: r.port.parse().unwrap_or(0),
                lan_only: r.lan_only,
                jump_host_id: self.station_ssh().then(|| r.jump_host_id.clone()).flatten(),
            })
            .collect();
        let blank = addresses.len() == 1
            && addresses[0].host.is_empty()
            && self.username.is_empty()
            && addresses[0].port == 22
            && !addresses[0].lan_only
            && addresses[0].jump_host_id.is_none() && managed_host_key.is_none();
        m.route_profile = if addresses.is_empty() || (!self.alias_mode() && blank) {
            None
        } else if original.route_profile.as_ref().is_some_and(|r| {
            r.0.addresses() == addresses
                && r.0.selection() == self.selection
                && r.0.providers() == self.dns
                && r.0.managed_host_key() == managed_host_key.as_deref()
        }) {
            original.route_profile.clone()
        } else {
            Some(SshRouteProfileV1(SshRouteProfile::Addresses {
                addresses,
                managed_host_key,
                selection: self.selection,
                doh_providers: self.dns.clone(),
            }))
        };
        m.clear_address_list = m.route_profile.is_none()
            && original
                .route_profile
                .as_ref()
                .is_some_and(SshRouteProfileV1::is_list);
        m
    }
}


