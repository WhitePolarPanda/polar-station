//! Read-only inspection of legacy personal Codex configuration.

use std::fs;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexNotifyConfigStatus {
    Missing,
    Configured,
    Conflict,
    Invalid,
    Unsafe,
}

pub fn default_codex_config_path() -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("CODEX_HOME") {
        return Ok(PathBuf::from(root).join("config.toml"));
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|root| root.join(".codex/config.toml"))
        .ok_or_else(|| "Codex configuration directory is unavailable".to_owned())
}

pub fn station_notify_command() -> Result<Vec<String>, String> {
    let executable = std::env::current_exe()
        .map_err(|_| "Polar Station executable path is unavailable".to_owned())?;
    if !executable.is_absolute() {
        return Err("Polar Station executable path is not absolute".to_owned());
    }
    Ok(vec![
        executable.to_string_lossy().into_owned(),
        "codex-notify".to_owned(),
    ])
}

pub fn inspect_codex_notify(path: &Path, expected: &[String]) -> CodexNotifyConfigStatus {
    if unsafe_path(path) {
        return CodexNotifyConfigStatus::Unsafe;
    }
    let text = match fs::read_to_string(path) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return CodexNotifyConfigStatus::Missing;
        }
        Err(_) => return CodexNotifyConfigStatus::Invalid,
    };
    let Ok(document) = text.parse::<DocumentMut>() else {
        return CodexNotifyConfigStatus::Invalid;
    };
    match document.get("notify") {
        None => CodexNotifyConfigStatus::Missing,
        Some(item) if notify_matches(item, expected) => CodexNotifyConfigStatus::Configured,
        Some(_) => CodexNotifyConfigStatus::Conflict,
    }
}

fn notify_matches(item: &Item, expected: &[String]) -> bool {
    let Some(array) = item.as_array() else {
        return false;
    };
    array.len() == expected.len()
        && array
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual.as_str() == Some(expected.as_str()))
}

fn unsafe_path(path: &Path) -> bool {
    // Reject the file and its direct configuration directory when either is a
    // symlink. Platform roots such as macOS `/var -> /private/var` are outside
    // the Station-owned replacement boundary and must not make every valid
    // per-user configuration appear unsafe.
    for candidate in [Some(path), path.parent()].into_iter().flatten() {
        match fs::symlink_metadata(candidate) {
            Ok(metadata) if metadata.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return true,
        }
    }
    false
}


