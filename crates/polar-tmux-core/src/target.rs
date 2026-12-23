use crate::{TmuxControlPlan, TmuxError, TmuxResult};
use polar_tmux_types::{TmuxAttachPlan, REMOTE_TMUX_PATH_ASSIGNMENT, TMUX_EXECUTION_PATH};
use tokio::process::Command;

fn local_execution_path() -> String {
    match std::env::var("HOME") {
        Ok(home) => format!("{home}/.local/share/tmux/bin:{TMUX_EXECUTION_PATH}:{home}/.local/bin"),
        Err(_) => TMUX_EXECUTION_PATH.to_owned(),
    }
}
pub(crate) fn local_executable(executable: &str) -> String {
    if executable == "tmux" {
        if let Ok(home) = std::env::var("HOME") {
            let home = std::path::Path::new(&home);
            let managed = home.join(".local/share/tmux/bin/tmux");
            if managed.is_file() {
                return managed.to_string_lossy().into_owned();
            }
            let fallback = home.join(".local/bin/tmux");
            if fallback.is_file() && !std::env::split_paths(TMUX_EXECUTION_PATH).any(|dir| dir.join("tmux").is_file()) {
                return fallback.to_string_lossy().into_owned();
            }
        }
    }
    executable.to_owned()
}

const TMUX_UTF8_LOCALE: &str = "C.UTF-8";
const REMOTE_TMUX_UTF8_LOCALE_ASSIGNMENT: &str = "LC_ALL=C.UTF-8";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TmuxTarget {
    Local,
    Ssh {
        destination: String,
    },
    Wsl {
        distribution: Option<String>,
    },
}

impl TmuxTarget {
    pub fn ssh(destination: impl Into<String>) -> Self {
        Self::Ssh {
            destination: destination.into(),
        }
    }

    pub fn wsl(distribution: Option<impl Into<String>>) -> Self {
        Self::Wsl {
            distribution: distribution.map(Into::into),
        }
    }

    pub(crate) fn command(
        &self,
        tmux_executable: &str,
        tmux_args: &[String],
    ) -> TmuxResult<Command> {
        match self {
            Self::Local => {
                let mut command = Command::new(local_executable(tmux_executable));
                command.env("LC_ALL", TMUX_UTF8_LOCALE);
                command.env("PATH", local_execution_path());
                command.args(tmux_args);
                Ok(command)
            }
            Self::Ssh { .. } => Err(TmuxError::ssh_master_unavailable(
                "Remote tmux execution requires an injected SSH executor",
            )),
            Self::Wsl { distribution } => {
                let mut command = Command::new("wsl.exe");
                if let Some(distribution) = distribution {
                    command.args(["-d", distribution]);
                }
                command.arg("--");
                command.arg(tmux_executable);
                command.args(tmux_args);
                Ok(command)
            }
        }
    }

    pub(crate) fn control_mode_plan(
        &self,
        tmux_executable: &str,
        tmux_args: &[String],
        initial_commands: Vec<String>,
    ) -> TmuxResult<TmuxControlPlan> {
        let (program, args, environment) = match self {
            Self::Local => (
                local_executable(tmux_executable),
                tmux_args.to_vec(),
                vec![
                    ("LC_ALL".to_owned(), TMUX_UTF8_LOCALE.to_owned()),
                    ("PATH".to_owned(), local_execution_path()),
                ],
            ),
            Self::Ssh { .. } => return Err(TmuxError::ssh_master_unavailable(
                "Remote tmux control requires an injected SSH executor",
            )),
            Self::Wsl { distribution } => {
                let mut args = Vec::new();
                if let Some(distribution) = distribution {
                    args.extend(["-d".to_owned(), distribution.clone()]);
                }
                args.push("--".to_owned());
                args.push(tmux_executable.to_owned());
                args.extend_from_slice(tmux_args);
                ("wsl.exe".to_owned(), args, Vec::new())
            }
        };
        Ok(TmuxControlPlan {
            program,
            args,
            environment,
            initial_commands,
            remote_command: None,
        })
    }

    pub(crate) fn terminal_command(&self, command: String) -> TmuxResult<(String, Vec<String>)> {
        match self {
            Self::Local => Ok(("/bin/sh".into(), vec!["-c".into(), command])),
            Self::Ssh { .. } => Err(TmuxError::ssh_master_unavailable(
                "Remote tmux terminal requires an injected SSH executor",
            )),
            Self::Wsl { .. } => Err(TmuxError::unsupported_target(
                "WSL terminal remains deferred",
            )),
        }
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ssh { .. } => "ssh",
            Self::Wsl { .. } => "wsl",
        }
    }

    pub(crate) fn attach_plan(
        &self,
        tmux_executable: &str,
        tmux_args: &[String],
    ) -> TmuxResult<TmuxAttachPlan> {
        let plan = match self {
            Self::Local => TmuxAttachPlan {
                program: local_executable(tmux_executable),
                args: tmux_args.to_vec(),
            },
            Self::Ssh { .. } => {
                return Err(TmuxError::ssh_master_unavailable("Remote tmux attach requires an injected SSH executor"));
            }
            Self::Wsl { .. } => {
                return Err(TmuxError::unsupported_target(
                    "typed WSL attach remains deferred until the Windows frontend phase",
                ));
            }
        };
        plan.validate().map_err(|_| {
            TmuxError::invalid_input(
                "typed attach requires canonical tmux executable, socket, target, and session arguments",
            )
        })?;
        Ok(plan)
    }
}

pub(crate) fn remote_tmux_command(executable: &str, args: &[String]) -> String {
    std::iter::once(REMOTE_TMUX_PATH_ASSIGNMENT.to_string())
        .chain(std::iter::once(quote_posix(executable)))
        .chain(args.iter().map(|arg| quote_posix(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn remote_tmux_command_with_locale(executable: &str, args: &[String]) -> String {
    format!(
        "{REMOTE_TMUX_UTF8_LOCALE_ASSIGNMENT} {}",
        remote_tmux_command(executable, args)
    )
}

/// Quote an argument parsed by tmux, keeping its line-framed Control Mode wire intact.
/// tmux expands escaped LF/CR inside double quotes, including nested if-shell commands.
pub(crate) fn quote_tmux_argument(value: &str) -> String {
    if !value.contains(['\n', '\r']) {
        return quote_posix(value);
    }
    let mut quoted = String::from("\"");
    for character in value.chars() {
        match character {
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\\' | '"' | '$' | '~' => {
                quoted.push('\\');
                quoted.push(character);
            }
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

pub(crate) use polar_ssh::quote_posix;

/// tmux command grammar is distinct from the surrounding POSIX shell.
pub(crate) fn tmux_command_sequence(args: &[String]) -> String {
    args.split(|arg| arg == ";")
        .map(|command| {
            command
                .iter()
                .map(|arg| quote_tmux_argument(arg))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join(" ; ")
}


