//! The active editor owns the selection. Native controls only forward intents
//! and render the policy returned with that same editor lease.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Terminal,
    Agent,
    Browse,
    History,
    Transfers,
    Page,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Bar {
    pub mode: Mode,
    pub host: String,
    pub directory: String,
    pub recipient: String,
    pub title: String,
    pub choose: bool,
    pub attach: bool,
    pub edit: bool,
    pub quote: bool,
    pub file_quote_reason: String,
    pub file_upload: bool,
}

impl Bar {
    pub(crate) fn is_file(&self) -> bool {
        matches!(self.mode, Mode::Browse | Mode::History | Mode::Transfers)
    }

    pub(crate) fn file_actions(&mut self, browser: &str, origin: Option<&str>) {
        self.file_upload = self.attach
            && self.host != "local"
            && (self.mode == Mode::History || browser == "local");
        self.file_quote_reason = if !self.attach {
            "Choose a recipient first."
        } else if self.mode == Mode::History {
            if self.host == "local" || origin == Some(&self.recipient) {
                ""
            } else {
                "Only the original Thread can quote the remote file. Upload the local copy instead."
            }
        } else if browser != self.host {
            "The file and recipient are on different Hosts."
        } else {
            ""
        }
        .into();
    }

    pub(crate) fn terminal(
        host: &str,
        dir: Option<&str>,
        key: Option<String>,
        agent: bool,
    ) -> Self {
        let directory = dir
            .filter(|p| p.starts_with('/') && p.len() <= 4096 && !p.chars().any(char::is_control))
            .unwrap_or("/");
        Self {
            mode: if agent { Mode::Agent } else { Mode::Terminal },
            host: host.into(),
            directory: directory.into(),
            attach: agent && key.is_some(),
            recipient: key.unwrap_or_default(),
            edit: true,
            quote: true,
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub(crate) struct Browsers {
    // Browsing a different machine must not redirect the composer.
    selections: BTreeMap<String, (String, String, String)>,
}

impl Browsers {
    pub(crate) fn close(&mut self, pane: &str) {
        self.selections.remove(pane);
    }

    pub(crate) fn seed(&mut self, pane: String, source: Bar) {
        if source.mode == Mode::Agent && source.attach {
            self.selections
                .entry(pane)
                .or_insert((source.host, source.recipient, source.title));
        }
    }

    pub(crate) fn select(
        &mut self,
        pane: &str,
        mode: Mode,
        host: String,
        recipient: Option<String>,
        title: String,
    ) -> Result<(String, Bar), String> {
        let mut bar = Bar {
            mode,
            ..Bar::default()
        };
        if !bar.is_file() {
            return Err("Invalid File view".into());
        }
        if mode != Mode::Transfers {
            bar.choose = true;
            if let Some(key) = recipient {
                if key.is_empty() {
                    self.close(pane);
                } else {
                    polar_station_protocol::validate_stable_identifier(&host, "recipient Host")
                        .map_err(|e| e.to_string())?;
                    polar_station_protocol::validate_stable_identifier(&key, "recipient")
                        .map_err(|e| e.to_string())?;
                    self.selections.insert(pane.into(), (host, key, title));
                }
            }
            if let Some((target, key, label)) = self.selections.get(pane) {
                bar.host.clone_from(target);
                bar.recipient.clone_from(key);
                bar.title.clone_from(label);
                bar.attach = true;
                bar.edit = true;
                return Ok((file_key(target, key), bar));
            }
        }
        Ok((format!("file-unbound:{pane}"), bar))
    }
}

pub(crate) fn file_key(host: &str, recipient: &str) -> String {
    serde_json::to_string(&("file-thread", host, recipient)).expect("string tuple")
}
