//! Shared Settings destinations. Domain controllers retain their own drafts;
//! native adapters retain focus, scroll offsets and Workspace geometry.
mod agents;
pub use agents::AgentCatalog;
use polar_station_settings::ai_services::Adapter;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostService {
    Codex,
    Polar,
}
impl HostService {
    pub fn group(self) -> &'static str {
        match self { Self::Codex => "Codex", Self::Polar => "Polar" }
    }
    pub fn label(self) -> &'static str {
        match self { Self::Codex => "Manage endpoints", Self::Polar => "Manage instances" }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "page", rename_all = "snake_case")]
pub enum SettingsRoute {
    #[default]
    Home,
    Setup {
        remote: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<String>,
    },
    AppearanceGroup,
    Agents,
    AgentHost { target: String },
    RemoteHost {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<String>,
    },
    EditSsh { target: String },
    HostServices { target: String, section: HostService },
    AddHost,
    HostTransfer { section: TransferAction },
    AddEndpoint { target: String },
    AddPolar { target: String },
    Monitoring,
    Summaries,
    AiServices,
    ColumbusPrompt,
    CodexNotify,
    Intelligence,
    Appearance,
    TmuxStatusBar,
    Workspace,
    #[serde(alias = "workspaces")]
    WorkspaceLayout,
    StationBackend,
    Voice { section: Option<String> },
    Connections { target: Option<String>, object: Option<String>, #[serde(default,skip_serializing_if="Option::is_none")] section: Option<super::connections::Page> },
    Notifications,
    Connectors,
    Resources { resource: Option<String> },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferAction { Import, Export }
impl SettingsRoute {
    fn service_adapters(&self) -> Option<&'static [Adapter]> {
        match self {
            Self::Voice { section: Some(section) } if section == "transcription" => {
                Some(&[Adapter::AudioTranscriptions])
            }
            Self::Summaries => Some(&[Adapter::Responses, Adapter::ChatCompletions]),
            Self::Voice { section: Some(section) } if section == "text_processing" => {
                Some(&[Adapter::Responses, Adapter::ChatCompletions])
            }
            _ => None,
        }
    }

    fn setup(remote: bool) -> Self {
        Self::Setup { remote, target: None, section: None }
    }

    fn is_remote_directory(&self) -> bool {
        matches!(self, Self::Setup { remote: true, target: None, section: None })
    }

    fn canonical(self) -> Self {
        match self {
            Self::Connections { target: None, section: None, object: None } => Self::Agents,
            Self::Setup { remote: true, target: Some(target), section } => Self::RemoteHost { target, section },
            Self::AgentHost { target }
            | Self::Connections { target: Some(target), section: Some(super::connections::Page::Connection) | None, object: None }
                if target != "local" => Self::RemoteHost { target, section: None },
            route => route,
        }
    }

    fn remote_host_parent(&self) -> Option<&str> {
        match self {
            Self::EditSsh { target } | Self::HostServices { target, .. } | Self::AddEndpoint { target } | Self::AddPolar { target }
            | Self::Connections { target: Some(target), .. } if target != "local" => Some(target),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct SettingsEntry {
    pub title: String,
    pub subtitle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshSummary>,
    pub group: Option<&'static str>,
    pub symbol: &'static str,
    pub route: SettingsRoute,
}
#[derive(Debug, Clone, Serialize)]
pub struct SshSummary {
    pub status: String,
    pub details: Option<String>,
    pub action: Option<&'static str>,
}
impl SettingsEntry {
    fn group(mut self, name: &'static str) -> Self { self.group = Some(name); self }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingsNavigationInput {
    AgentCatalog(AgentCatalog),
    Open { route: SettingsRoute },
    Navigate { route: SettingsRoute },
    ProfileSaved { adapter: Adapter },
    Back,
    Show,
    ShowLayout,
}
#[derive(Debug, Clone, Serialize)]
pub struct SettingsNavigationView {
    pub service_adapters: Option<&'static [Adapter]>,
    pub is_directory: bool,
    pub is_local_diagnostics: bool,
    pub empty_message: Option<&'static str>,
    pub visible: bool,
    pub route: SettingsRoute,
    pub title: String,
    pub can_back: bool,
    pub back_label: &'static str,
    pub scopes: Vec<SettingsEntry>,
    pub entries: Vec<SettingsEntry>,
}
#[derive(Debug, Default)]
pub struct SettingsNavigation {
    agents: AgentCatalog,
    visible: bool,
    history: Vec<SettingsRoute>,
    route: SettingsRoute,
}
impl SettingsNavigation {
    pub fn dispatch(&mut self, input: SettingsNavigationInput) -> SettingsNavigationView {
        match input {
            SettingsNavigationInput::AgentCatalog(catalog) => self.agents = catalog,
            SettingsNavigationInput::Open { route } => {
                self.visible = true;
                let route = route.canonical();
                if route != self.route {
                    let remote_parent = |target: &str| vec![
                        SettingsRoute::Home,
                        SettingsRoute::setup(true),
                        SettingsRoute::RemoteHost { target: target.to_owned(), section: None },
                    ];
                    // Navigation depth is semantic, not a log of every clicked object.
                    // A feature link always has the directory as its parent.
                    self.history = match (&self.route, &route) {
                        (source @ SettingsRoute::Voice { .. }, SettingsRoute::Setup { section: Some(_), .. }) => vec![SettingsRoute::Home, source.clone()],
                        (_, SettingsRoute::RemoteHost { .. }) =>
                            vec![SettingsRoute::Home, SettingsRoute::setup(true)],
                        (source @ SettingsRoute::Setup { remote: false, .. }, SettingsRoute::HostServices { target, .. }) if target == "local" => {
                            let mut history = self.history.clone();
                            history.push(source.clone());
                            history
                        }
                        (_, route) if route.remote_host_parent().is_some() =>
                            remote_parent(route.remote_host_parent().expect("remote host parent")),
                        (SettingsRoute::Setup { target: None, .. }, SettingsRoute::Setup { target: None, .. }) =>
                            vec![SettingsRoute::Home],
                        (_, SettingsRoute::AddHost | SettingsRoute::HostTransfer { .. }) =>
                            vec![SettingsRoute::Home, SettingsRoute::setup(true)],
                        (source @ (SettingsRoute::Voice { .. } | SettingsRoute::Summaries), SettingsRoute::AiServices) => {
                            let mut history=self.history.clone();
                            history.push(source.clone());
                            history
                        }
                        (_, SettingsRoute::AiServices) => vec![SettingsRoute::Home, SettingsRoute::Agents],
                        (_, SettingsRoute::Voice { section: Some(_) }) => vec![SettingsRoute::Home, SettingsRoute::Voice { section: None }],
                        (source @ SettingsRoute::AgentHost { .. }, SettingsRoute::Setup { .. }) => vec![SettingsRoute::Home, SettingsRoute::Agents, source.clone()],
                        (_, SettingsRoute::Home) => vec![],
                        (_, SettingsRoute::Workspace | SettingsRoute::TmuxStatusBar) => vec![SettingsRoute::Home, SettingsRoute::AppearanceGroup],
                        _ => vec![SettingsRoute::Home],
                    };
                    self.route = route;
                }
            }
            SettingsNavigationInput::Navigate { route } => {
                if route == SettingsRoute::AiServices && self.route.service_adapters().is_some() {
                    return self.dispatch(SettingsNavigationInput::Open { route });
                }
                let current = self.view();
                if (current.is_directory || matches!(current.route, SettingsRoute::RemoteHost { .. }))
                    && current.entries.iter().any(|entry| entry.route == route)
                {
                    let route = route.canonical();
                    if route == self.route { return self.view(); }
                    if route.is_remote_directory() || matches!(route, SettingsRoute::RemoteHost { .. }) {
                        return self.dispatch(SettingsNavigationInput::Open { route });
                    }
                    self.history.push(self.route.clone()); self.route = route; self.visible = true;
                }
            }
            SettingsNavigationInput::ProfileSaved { adapter } => {
                if self.visible && self.caller_adapters().is_some_and(|allowed| allowed.contains(&adapter)) {
                    return self.dispatch(SettingsNavigationInput::Back);
                }
            }
            SettingsNavigationInput::Back => {
                if let Some(route) = self.history.pop() { self.route = route; }
            }
            SettingsNavigationInput::Show => self.visible = true,
            SettingsNavigationInput::ShowLayout => self.visible = false,
        }
        self.view()
    }
    fn caller_adapters(&self) -> Option<&'static [Adapter]> {
        if self.route != SettingsRoute::AiServices { return None; }
        self.history.last()?.service_adapters()
    }
    pub fn view(&self) -> SettingsNavigationView {
        SettingsNavigationView {
            service_adapters: self.caller_adapters(),
            back_label: match self.history.last() {
                Some(route) if route.is_remote_directory() => "Back to Remote hosts",
                Some(SettingsRoute::Setup { remote: false, .. }) => "Back to Local diagnostics",
                Some(SettingsRoute::HostServices { section: HostService::Codex, .. }) => "Back to endpoints",
                Some(SettingsRoute::HostServices { section: HostService::Polar, .. }) => "Back to instances",
                Some(SettingsRoute::Agents) => "Back to Agents & connections",
                Some(SettingsRoute::AgentHost { .. } | SettingsRoute::RemoteHost { .. }) => "Back to host",
                Some(SettingsRoute::Intelligence) => "Back to Session intelligence",
                Some(SettingsRoute::Summaries) => "Back to Automatic summaries",
                Some(SettingsRoute::Voice { section: Some(section) }) if self.route == SettingsRoute::AiServices => match section.as_str() {
                    "transcription" => "Back to Transcription",
                    "text_processing" => "Back to Text processing",
                    _ => "Back to Voice",
                },
                Some(SettingsRoute::Voice { .. }) => "Back to Voice",
                _ => "Back to Settings",
            },
            is_directory: self.route.is_remote_directory() || matches!(self.route, SettingsRoute::Home | SettingsRoute::AppearanceGroup | SettingsRoute::Agents | SettingsRoute::AgentHost { .. } | SettingsRoute::HostServices { .. } | SettingsRoute::Intelligence | SettingsRoute::Voice { section: None }),
            empty_message: (self.route.is_remote_directory() && self.agents.machines.is_empty()
                && self.agents.named_hosts.iter().flatten().next().is_none()).then_some("No remote hosts yet"),
            is_local_diagnostics: matches!(self.route, SettingsRoute::Setup { remote: false, .. }),
            visible: self.visible, route: self.route.clone(), can_back: !self.history.is_empty(),
            title: match &self.route {
                SettingsRoute::Home => "Settings",
                SettingsRoute::Setup { target: Some(target), remote: true, .. } => self.agents.name(target),
                SettingsRoute::Setup { .. } => "Setup & diagnostics",
                SettingsRoute::AppearanceGroup => "Appearance & Workspace",
                SettingsRoute::Agents => "Agents & connections",
                SettingsRoute::AgentHost {target} | SettingsRoute::RemoteHost {target, ..} => self.agents.name(target),
                SettingsRoute::EditSsh {target} => self.agents.ssh_action(target),
                SettingsRoute::HostServices {section, ..} => section.label(),
                SettingsRoute::AddHost => "Add host",
                SettingsRoute::HostTransfer {section} => match section { TransferAction::Import => "Import hosts", TransferAction::Export => "Export hosts" },
                SettingsRoute::AddEndpoint { .. } => "Add endpoint",
                SettingsRoute::AddPolar { .. } => "Add Polar",
                SettingsRoute::Monitoring => "Session monitoring",
                SettingsRoute::ColumbusPrompt => "Columbus search instruction",
                SettingsRoute::Summaries => "Automatic summaries",
                SettingsRoute::AiServices => "AI services",
                SettingsRoute::CodexNotify => "Codex Notify",
                SettingsRoute::Intelligence => "Session intelligence",
                SettingsRoute::Appearance => "Appearance",
                SettingsRoute::TmuxStatusBar => "tmux Status Bar",
                SettingsRoute::Workspace => "Workspace Preferences",
                SettingsRoute::WorkspaceLayout => "Layout",
                SettingsRoute::StationBackend => "Polar Station Host",
                SettingsRoute::Voice { section } => VOICE_MENU.iter().find(|item| Some(item.1) == section.as_deref()).map_or("Voice", |item| item.2),
                SettingsRoute::Connections { .. } => "Agents & connections",
                SettingsRoute::Notifications => "Notifications",
                SettingsRoute::Connectors => "Codex monitoring and messages",
                SettingsRoute::Resources { .. } => "Resources",
            }.into(),
            scopes: if matches!(&self.route, SettingsRoute::RemoteHost { .. } | SettingsRoute::Setup { target: None, .. } | SettingsRoute::Setup { remote: false, .. }) { vec![
                entry("This computer", "", "desktopcomputer", SettingsRoute::setup(false)),
                entry("Remote hosts", "", "network", SettingsRoute::setup(true)),
            ] } else { Vec::new() },
            entries: match &self.route {
                SettingsRoute::Voice { section: None } => voice_entries(),
                SettingsRoute::Voice { .. } | SettingsRoute::AiServices => Vec::new(),
                SettingsRoute::AppearanceGroup => vec![
                    entry("Appearance", "Theme and application text", "paintbrush", SettingsRoute::Appearance),
                    entry("tmux Status Bar", "Static Session fields", "terminal", SettingsRoute::TmuxStatusBar),
                    entry("Workspace Preferences", "Terminal font", "square.split.2x2", SettingsRoute::Workspace),
                ],
                route if route.is_remote_directory() => self.agents.remote_hosts(),
                SettingsRoute::Agents => self.agents.home(),
                SettingsRoute::AgentHost {target} => self.agents.host_services(target),
                SettingsRoute::HostServices {target, section} => self.agents.host_services(target)
                    .into_iter().filter(|entry| entry.group == Some(section.group())).collect(),
                SettingsRoute::RemoteHost {target, ..} => self.agents.remote_host_actions(target),
                SettingsRoute::Intelligence => vec![
                    entry("Session monitoring", "tmux activity and quiet periods", "waveform.path.ecg", SettingsRoute::Monitoring),
                    entry("Columbus search instruction", "Session recommendations and output format", "text.magnifyingglass", SettingsRoute::ColumbusPrompt),
                    entry("Automatic summaries", "Model and provider test", "sparkles", SettingsRoute::Summaries),
                    entry("Codex Notify", "Completion signal", "bell", SettingsRoute::CodexNotify),
                ],
                _ => vec![
                entry("Setup & diagnostics", "This computer and remote hosts", "checkmark.shield", SettingsRoute::setup(false)),
                entry("Appearance & Workspace", "Theme, text and layout", "paintbrush", SettingsRoute::AppearanceGroup),
                entry("Polar Station Host", "Startup and local backend", "server.rack", SettingsRoute::StationBackend),
                entry("Voice", "Dictate, cleanup and terminology", "mic", SettingsRoute::Voice { section: None }),
                entry("Agents & connections", "Hosts, services and session intelligence", "network", SettingsRoute::Agents),
                entry("Notifications", "Delivery and attention", "bell", SettingsRoute::Notifications),
                entry("Resources", "Files, ports and devices", "externaldrive", SettingsRoute::Resources { resource: None }),
            ],
            },
        }
    }
}
fn entry(title: &str, subtitle: &str, symbol: &'static str, route: SettingsRoute) -> SettingsEntry {
    SettingsEntry { title:title.into(), ssh: None, subtitle:subtitle.into(), symbol, route, group: None }
}
// group, section, visible title and native symbol. Setup section names are the
// existing local diagnostics IDs, so both desktop adapters open the same editor.
const VOICE_MENU: &[(&str, &str, &str, &str)] = &[
    ("", "voice_trial", "Dictate", "waveform"),
    ("Dictation", "output", "Recording output", "waveform"),
    ("Dictation", "transcription", "Transcription", "text.bubble"),
    ("Dictation", "text_processing", "Text processing", "textformat"),
    ("Dictation", "shortcut", "Shortcut", "keyboard"),
    ("Language", "terminology", "Terminology", "character.book.closed"),
    ("Language", "learning", "Automatic learning", "lightbulb"),
    ("Language", "instructions", "Instructions", "text.alignleft"),
    ("This computer", "voice_input_device", "Audio input", "mic"),
    ("This computer", "voice_account", "Account", "person.crop.circle"),
    ("This computer", "voice_external_input", "External input", "keyboard"),
    ("This computer", "history", "Recording history", "clock"),
    ("This computer", "retention", "Retention", "calendar"),
];

fn voice_entries() -> Vec<SettingsEntry> {
    VOICE_MENU.iter().map(|&(group, section, title, symbol)| {
        let section_id = Some(section.to_owned());
        let route = if section.starts_with("voice_") {
            SettingsRoute::Setup { remote: false, target: None, section: section_id }
        } else {
            SettingsRoute::Voice { section: section_id }
        };
        SettingsEntry { title:title.into(), ssh: None, subtitle: "".into(), symbol, route, group: Some(group) }
    }).collect()
}


