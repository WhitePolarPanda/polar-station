//! Non-starting, socket-specific inspection. No shell profiles or tmux
//! configuration files are executed by the probe.
use crate::{target::quote_posix, TmuxClient};

impl TmuxClient {
    pub fn environment_script(&self) -> String {
        format!(
            "{}\nexport PATH\nstation_exe={}\nstation_socket={}\n{}",
            polar_tmux_types::REMOTE_TMUX_PATH_ASSIGNMENT,
            quote_posix(&self.tmux_executable),
            quote_posix(self.socket_name.as_deref().unwrap_or("")),
            include_str!("environment.sh")
        )
    }
}

// A release sorts after its preview. Do not replace unknown vendor builds.
fn version(value: &str) -> Option<(u32, u32, bool)> {
    let preview = value.starts_with("next-");
    let (major, minor) = value
        .strip_prefix("next-")
        .unwrap_or(value)
        .split_once('.')?;
    let minor = minor
        .strip_suffix(|c: char| c.is_ascii_lowercase())
        .unwrap_or(minor);
    Some((major.parse().ok()?, minor.parse().ok()?, !preview))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TmuxEnvironment {
    pub installed: Option<String>,
    pub upgrade: bool,
    pub server: Option<String>,
    pub sessions: usize,
    pub pending_switch: bool,
    pub server_below_recommended: bool,
    pub mouse: bool,
    pub custom: bool,
    pub lines: Option<u32>,
}

impl TmuxEnvironment {
    pub fn needs_setup(&self) -> bool {
        self.installed.is_none()
            || self.upgrade
            || !self.mouse
            || self.lines.is_none()
            || (!self.custom && self.lines == Some(5))
    }

    pub fn parse(output: &str, recommended: &str) -> Option<Self> {
        let mut rows = output.lines();
        let valid = |v: &str| {
            !v.is_empty()
                && v.len() <= 64
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-+_".contains(&b))
        };
        let disk = rows.next().filter(|v| valid(v))?;
        let recommended = version(recommended)?;
        let installed = (disk != "missing").then(|| disk.to_owned());
        let upgrade = version(disk).is_some_and(|v| v < recommended);
        let (server, sessions) = match rows.next()? {
            "none" => (None, 0),
            value => {
                let mut parts = value.split_whitespace();
                let running = parts.next().filter(|v| valid(v))?;
                let count = parts.next()?.parse().ok()?;
                parts.next()?.parse::<u32>().ok()?;
                if parts.next().is_some() {
                    return None;
                }
                (Some(running.to_owned()), count)
            }
        };
        let live = server.as_deref().and_then(version);
        let server_below_recommended = live.is_some_and(|v| v < recommended);
        let pending_switch = live
            .zip(version(disk))
            .is_some_and(|(live, client)| live < client);
        let mut config = rows.next()?.split_whitespace();
        let mut mouse = config.next()?;
        let mut step = config.next()?.parse::<u32>().ok()?;
        let mut custom = match config.next()? {
            "custom" => true,
            "default" => false,
            _ => return None,
        };
        if server.is_some() {
            mouse = rows.next()?;
            step = rows.next()?.parse().ok()?;
            for _ in 1..4 {
                if rows.next()?.parse::<u32>().ok()? != step {
                    step = 0;
                }
            }
            custom |= step != 5;
        } else if !custom {
            step = 5;
        }
        if rows.next().is_some() || !matches!(mouse, "on" | "off") {
            return None;
        }
        Some(Self {
            installed,
            upgrade,
            server,
            sessions,
            pending_switch,
            server_below_recommended,
            mouse: mouse == "on",
            custom,
            lines: (step != 0).then_some(step),
        })
    }
}


