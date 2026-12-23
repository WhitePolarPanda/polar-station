//! Directories built from the same host projection used by the connection editors.
use super::{entry, SettingsEntry, SshSummary, SettingsRoute, TransferAction};
use crate::control_center::connections::Page;
use polar_station_protocol::{MachineConnectionStatusV1, MachineConnectionV1, PolarConnectionV1};
use polar_station_settings::CodexEndpointSettingsV1;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AgentCatalog {
    pub machines: Vec<MachineConnectionV1>,
    #[serde(default)]
    pub named_hosts: Option<Vec<polar_station_protocol::NamedHostV1>>,
    pub machine_statuses: Vec<MachineConnectionStatusV1>,
    pub polar_instances: Vec<PolarConnectionV1>,
    pub codex_endpoints: Vec<CodexEndpointSettingsV1>,
    pub codex_endpoint_states: BTreeMap<String, String>,
    #[serde(default)]
    pub host_transfer_supported: bool,
}

impl AgentCatalog {
    pub fn name(&self, id: &str) -> &str {
        if id == "local" { return "This computer"; }
        if let Some(host) = self.named_hosts.iter().flatten().find(|h| h.id == id) { return &host.display_name; }
        self.machines.iter().find(|m| m.id == id).map_or("Unavailable host", |m| m.display_name.as_str())
    }

    fn ssh_status(&self, id: &str) -> &str {
        self.machine_statuses.iter().find(|m| m.id == id)
            .map_or("SSH · Not checked", |m| m.connection.accessibility_label.as_str())
    }

    pub fn home(&self) -> Vec<SettingsEntry> {
        let mut rows = vec![entry("This computer", "Local services", "desktopcomputer", SettingsRoute::AgentHost { target: "local".into() })];
        rows.push(entry("Remote hosts", "Manage SSH in Setup & diagnostics", "network", SettingsRoute::setup(true)));
        rows.push(entry("AI services", "Connections and profiles", "server.rack", SettingsRoute::AiServices).group("Preferences"));
        rows.push(entry("Session intelligence", "Monitoring and summaries", "sparkles", SettingsRoute::Intelligence).group("Preferences"));
        rows
    }

    pub fn remote_hosts(&self) -> Vec<SettingsEntry> {
        let mut rows = vec![entry("Add host", "SSH connection", "plus", SettingsRoute::AddHost).group("Remote hosts")];
        let mut listed = std::collections::HashSet::new();
        for machine in &self.machines {
            if let Some(key) = &machine.identity {
                let waiting = |id: &str| self.machine_statuses.iter().any(|s| s.id == id && s.waiting_for_key);
                if waiting(&machine.id) && listed.insert(key) {
                    let names = self.machines.iter().filter(|m| m.identity.as_ref() == Some(key) && waiting(&m.id))
                        .map(|m| m.display_name.as_str()).collect::<Vec<_>>().join(", ");
                    rows.push(entry("Unlock SSH key", &names, "key", SettingsRoute::Connections {
                        target: Some(machine.id.clone()), section:Some(Page::Connection), object:None
                    }).group("Waiting for unlock"));
                }
            }
            rows.push(entry(&machine.display_name, self.ssh_status(&machine.id), "server.rack", SettingsRoute::RemoteHost { target: machine.id.clone(), section: None }).group("Remote hosts"));
        }
        for host in self.named_hosts.iter().flatten() {
            rows.push(entry(&host.display_name, "SSH not configured", "server.rack", SettingsRoute::RemoteHost { target: host.id.clone(), section: None }).group("Remote hosts"));
        }
        if self.host_transfer_supported {
            rows.push(entry("Import hosts…", "", "square.and.arrow.down", SettingsRoute::HostTransfer {section:TransferAction::Import}));
            rows.push(entry("Export hosts…", "", "square.and.arrow.up", SettingsRoute::HostTransfer {section:TransferAction::Export}));
        }
        rows
    }

    pub fn ssh_action(&self, target: &str) -> &'static str {
        if self.machines.iter().any(|m| m.id == target) { "Edit SSH" } else { "Add SSH" }
    }

    pub fn remote_host_actions(&self, target: &str) -> Vec<SettingsEntry> {
        let (destination, ssh) = if let Some(machine) = self.machines.iter().find(|m| m.id == target) {
            self.ssh_summary(machine)
        } else if self.named_hosts.iter().flatten().any(|host| host.id == target) {
            (String::new(), SshSummary { status:"Not configured".into(), details:None, action:None })
        } else {
            return Vec::new();
        };
        let mut edit = entry(self.ssh_action(target), &destination, "pencil",
            SettingsRoute::EditSsh { target: target.into() });
        edit.ssh = Some(ssh);
        vec![edit]
    }

    fn ssh_summary(&self, machine: &MachineConnectionV1) -> (String, SshSummary) {
        use polar_station_protocol::{ControlConnectionStatusV1, ControlConnectionRouteV1};
        let status = self.machine_statuses.iter().find(|status| status.id == machine.id);
        let Some(live) = status.filter(|s| s.connection.status == ControlConnectionStatusV1::Connected) else {
            let label = status.map_or("Not checked", |s| s.connection.label.as_str());
            let action = match status {
                Some(s) if s.waiting_for_key => "Unlock and connect",
                Some(s) if s.connection.status == ControlConnectionStatusV1::Offline => "Reconnect",
                _ => "Connect",
            };
            return (machine.destination.clone(), SshSummary {
                status: label.into(), details: None, action: Some(action),
            });
        };
        let route = machine.route_profile.as_ref().map(|profile| &profile.0);
        let mut destination = machine.destination.clone();
        if let Some(address) = route.zip(live.active_address)
            .and_then(|(profile, index)| profile.addresses().into_iter().nth(index))
        {
            let (user, _, _) = polar_ssh::destination_parts(&machine.destination);
            let account = if user.is_empty() { String::new() } else { format!("{user}@") };
            let via = address.jump_host_id.as_deref().map(|id| format!(" via {}", self.name(id))).unwrap_or_default();
            destination = format!("{account}{}:{}{via}", address.host, address.port);
        }
        let backend = if route.is_some_and(|r| r.managed_host_key().is_some()) { "Polar SSH" } else { "OpenSSH" };
        let key = machine.identity.as_ref().map(|key|
            format!(" · {}", super::super::connections::source_label(Some(key.source)))).unwrap_or_default();
        let path = match live.connection.route {
            Some(ControlConnectionRouteV1::Lan) => " · LAN",
            Some(ControlConnectionRouteV1::Wan) => " · WAN",
            None => "",
        };
        let algorithms = live.negotiated_algorithms.as_deref().unwrap_or("Not reported");
        (destination, SshSummary {
            status: format!("{}{path}", live.connection.label),
            details: Some(format!("{backend}{key}\n{algorithms}")),
            action: None,
        })
    }

    pub fn host_services(&self, target: &str) -> Vec<SettingsEntry> {
        let service = |page, object| SettingsRoute::Connections {
            target: Some(target.to_owned()), section: Some(page), object,
        };
        let mut rows = Vec::new();
        for endpoint in self.codex_endpoints.iter().filter(|e| e.execution_target_id == target) {
            let state = self.codex_endpoint_states.get(&endpoint.id).map_or("Not checked", String::as_str);
            let (name, status) = if target == "local" && endpoint.id == "auto-codex-local" {
                ("Local app-server", format!("{state} · Auto-discovered"))
            } else { (endpoint.id.as_str(), state.to_owned()) };
            rows.push(entry(name, &status, "terminal", service(Page::Codex, Some(endpoint.id.clone()))).group("Codex"));
        }
        rows.push(entry("Add endpoint", "", "plus", SettingsRoute::AddEndpoint { target:target.into() }).group("Codex"));
        for instance in self.polar_instances.iter().filter(|p| p.execution_target_id == target) {
            rows.push(entry(&instance.display_name, "", "hexagon", service(Page::Polar, Some(instance.id.clone()))).group("Polar"));
        }
        rows.push(entry("Add Polar", "", "plus", SettingsRoute::AddPolar { target:target.into() }).group("Polar"));
        if target == "local" {
            rows.push(entry("Setup & diagnostics", "Tools and accounts", "checkmark.shield", SettingsRoute::Setup {
                remote: false, target: None, section: None,
            }).group("Diagnostics"));
        }
        rows
    }
}
