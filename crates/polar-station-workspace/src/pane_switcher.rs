//! Identity and row actions for the projection of the current native tab in keyboard shortcut order.
//! A label or ordinal is never a delivery or activation address.
use serde::{Deserialize, Serialize};

// 20-unit paths match bottom-bar-pane-icons-review.svg. The native views supply the theme color.
const SHELL: &str = "M3 5l5 5-5 5M10 15h7";
const COMMAND: &str = "M5 3.5v13L16 10Z";
const CODEX: &str = "M9 2a2 2 0 0 1 2 0l6 3.4a2 2 0 0 1 1 1.7v5.8a2 2 0 0 1-1 1.7L11 18a2 2 0 0 1-2 0l-6-3.4a2 2 0 0 1-1-1.7V7.1a2 2 0 0 1 1-1.7ZM7 7l3 3-3 3M11.5 13H14";
const CLAUDE: &str = "M12.18 10.31L18.22 11.16M11.73 11.35L16.54 15.11M10.82 12.04L13.11 17.70M9.69 12.18L8.84 18.22M8.65 11.73L4.89 16.54M7.96 10.82L2.30 13.11M7.82 9.69L1.78 8.84M8.27 8.65L3.46 4.89M9.18 7.96L6.89 2.30M10.31 7.82L11.16 1.78M11.35 8.27L15.11 3.46M12.04 9.18L17.70 6.89";
const CHAT: &str = "M6 3h8q4 0 4 4v5q0 3-4 3H9l-5 3v-3q-2 0-2-3V7q0-4 4-4ZM6 9h8";
const TREE: &str = "M7.5 2h5v4h-5ZM10 6v4M4.5 14v-4h11v4M2 14h5v4H2ZM13 14h5v4h-5Z";
const FILE: &str =
    "M2 8V5q0-1.5 1.5-1.5H8L10 6h6q1.5 0 1.5 1.5V9M2 8v7q0 1.5 1.5 1.5h12q1 0 1.3-1L19 9H5.5L3 16";
const DIAG: &str = "M2 11h4l2.4-7 3.4 12 2.6-7 1.4 2H18";
const HOSTS: &str = "M3 3h14q1 0 1 1v8q0 1-1 1H3q-1 0-1-1V4q0-1 1-1ZM10 13v4m-4 0h8";
const SETTINGS: &str = "M2 6h3m5 0h8M2 14h8m5 0h3M10 6a2.5 2.5 0 1 0-5 0 2.5 2.5 0 1 0 5 0M15 14a2.5 2.5 0 1 0-5 0 2.5 2.5 0 1 0 5 0";
const TEXT: &str = "M4 2h8l4 4v12H4ZM12 2v5h4M7 10h6M7 14h4";
const TOOLS: &str =
    "M17.5 5.5A5 5 0 0 1 11 12l-5 5a2.1 2.1 0 0 1-3-3l5-5A5 5 0 0 1 14.5 2.5L11 6l3 3Z";
const WARN: &str = "M10 2L1.5 17h17ZM10 7v4m0 3v.1";

#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Pane {
    #[serde(default)]
    hidden: bool,
    id: String,
    kind: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    agent_title: Option<String>,
    cwd: Option<String>,
    session: Option<String>,
    target: Option<String>,
    thread: Option<String>,
    #[serde(default)]
    agents: Vec<Agent>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
struct Agent {
    target: String,
    thread: String,
    title: String,
    #[serde(default)]
    located: bool,
    cwd: Option<String>,
    preview: Option<String>,
    updated_at: Option<i64>,
}

impl Pane {
    // A terminal location can disambiguate endpoints. It cannot override a
    // known original thread, even if another process reused the terminal.
    fn bound_agent(&self) -> Option<&Agent> {
        if !matches!(self.kind.as_str(), "codex_plane" | "unknown_terminal") {
            return None;
        }
        let target = self.target.as_deref()?;
        let mut matches = self.agents.iter().filter(|agent| {
            agent.target == target
                && self
                    .thread
                    .as_ref()
                    .map_or(agent.located, |id| *id == agent.thread)
        });
        let mut located = matches.clone().filter(|agent| agent.located);
        let (first, second) = if let Some(found) = located.next() {
            (Some(found), located.next())
        } else {
            (matches.next(), matches.next())
        };
        first.filter(|_| second.is_none())
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Row {
    pub hidden: bool,
    pub can_toggle: bool,
    pub replacement: Option<String>,
    pub up: Option<usize>,
    pub down: Option<usize>,
    pub visibility_label: &'static str,
    pub id: String,
    pub number: usize,
    pub kind: &'static str,
    pub icon_path: &'static str,
    pub title: String,
    pub label: String,
    pub file: bool,
    pub host: Option<String>,
    pub project: Option<String>,
    pub cwd: Option<String>,
    pub preview: Option<String>,
    pub updated_at: Option<i64>,
}

pub fn project(panes: Vec<Pane>) -> Option<Vec<Row>> {
    let mut seen = std::collections::HashSet::new();
    // Keep canonical indices even when a placement is absent from the physical tree.
    let count = panes.len();
    let visible: Vec<_> = panes
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.hidden)
        .map(|(i, p)| (i, p.id.clone()))
        .collect();
    panes
        .into_iter()
        .enumerate()
        .map(|(index, pane)| {
            if pane.id.is_empty() || !seen.insert(pane.id.clone()) {
                return None;
            }
            Some(project_one(pane, index, count, &visible))
        })
        .collect()
}

fn project_one(mut pane: Pane, index: usize, count: usize, visible: &[(usize, String)]) -> Row {
    if pane.kind == "unknown_terminal" {
        if let Some((provider, id)) = pane
            .session
            .as_deref()
            .and_then(crate::SessionKind::from_terminal_name)
        {
            pane.kind = if provider == crate::SessionKind::CodexPlane {
                "codex_plane"
            } else {
                "claude_plane"
            }
            .into();
            pane.thread.get_or_insert_with(|| id.to_owned());
        }
    }
    let agent = pane.bound_agent();
    let (kind, fallback, icon_path) = match pane.kind.as_str() {
        "unknown_terminal" if agent.is_some() => ("codex", "Codex", CODEX),
        "unknown_terminal" => ("shell", "Shell", SHELL),
        "codex_plane" => ("codex", "Codex", CODEX),
        "claude_plane" => ("claude", "Claude", CLAUDE),
        "terminal" => ("shell", "Shell", SHELL),
        "command" => ("command", "Command", COMMAND),
        "lgp_text" => ("chat", "Polar Chat", CHAT),
        "idea_tree" => ("idea", "Idea Tree", TREE),
        "file_browser" => ("file", "File Browser", FILE),
        "settings_text" => ("text", "Settings Text", TEXT),
        "settings_pane" => ("settings", "Settings", SETTINGS),
        "remote_hosts" => ("hosts", "Remote Hosts", HOSTS),
        "local_diagnostics" => ("diag", "Local Diagnostics", DIAG),
        "tool_setup" => ("tools", "Tool Setup", TOOLS),
        _ => ("unavailable", "Unavailable", WARN),
    };
    let title = agent
        .map(|a| &a.title)
        .into_iter()
        .chain(pane.agent_title.iter())
        .chain(pane.name.iter())
        .map(|s| s.trim())
        .find(|s| {
            !s.is_empty()
                && !s.chars().any(char::is_control)
                && uuid::Uuid::parse_str(s).is_err()
                && !(matches!(kind, "codex" | "claude") && s.eq_ignore_ascii_case(kind))
                && crate::SessionKind::from_terminal_name(s).is_none()
        })
        .unwrap_or(fallback)
        .to_owned();
    let number = index + 1;
    let host = pane
        .host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut label = format!("{number}  {title}");
    if let Some(host) = host {
        label.push_str("  ·  ");
        label.push_str(host);
    }
    let cwd = agent
        .and_then(|a| a.cwd.as_deref())
        .or(pane.cwd.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control));
    let project = cwd
        .and_then(|dir| std::path::Path::new(dir).file_name())
        .and_then(|name| name.to_str())
        .map(str::to_owned);
    let preview = agent
        .and_then(|a| a.preview.as_deref())
        .map(|text| {
            let mut chars = text
                .chars()
                .filter(|c| !c.is_control() || c.is_whitespace());
            let snippet: String = chars.by_ref().take(256).collect();
            let mut line = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
            if !line.is_empty() && chars.next().is_some() {
                line.push('…');
            }
            line
        })
        .filter(|line| !line.is_empty());
    let updated_at = agent.and_then(|a| a.updated_at).filter(|t| *t > 0);
    let host = host.map(str::to_owned);
    let cwd = cwd.map(str::to_owned);
    let replacement = visible
        .iter()
        .find(|(i, _)| *i > index)
        .or_else(|| visible.iter().rev().find(|(i, _)| *i < index))
        .map(|(_, id)| id.clone());
    let can_toggle = pane.hidden || replacement.is_some();
    Row {
        hidden: pane.hidden,
        can_toggle,
        replacement,
        up: index.checked_sub(1),
        down: (index + 1 < count).then_some(index + 1),
        visibility_label: if pane.hidden {
            "Show Pane"
        } else if can_toggle {
            "Hide Pane"
        } else {
            "Keep at least one Pane visible"
        },
        host,
        project,
        cwd,
        preview,
        updated_at,
        id: pane.id,
        number,
        kind,
        icon_path,
        title,
        label,
        file: kind == "file",
    }
}

mod indexed;
pub use indexed::*;





// Independent full calculation for equivalence tests only.







