//! Shared Columbus input rules for the Host and its standalone SSH helper.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub const LIMIT: usize = 8 * 1024 * 1024;
pub const ITEMS_PER_PAGE: usize = 20;
const PAGES: usize = 4;

/// Stable ID used in v1 JSON documents, history cursors and hit evidence.
pub fn codex_message_key(turn: &str, item: &str) -> String {
    let bytes = serde_json::to_vec(&(turn, item)).expect("string tuple serializes");
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectedInput {
    pub turn: String,
    pub text: String,
    pub time_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub answer: String,
    pub question: String,
}

const REPLY: &str = "<send_user_message_question_reply>";

pub fn internal_text(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with(REPLY)
        || text.starts_with("<realtime_delegation>")
        || text.starts_with("<realtime_delegation ")
        || text.starts_with("<subagent_notification>")
}

/// A plain user message consisting entirely of a continuation request.
pub fn is_continuation_only(text: &str) -> bool {
    let comparable = text
        .trim()
        .trim_end_matches(['.', '。', '!', '！'])
        .trim_end();
    matches!(comparable, "继续" | "请继续" | "继续吧" | "继续干")
}

#[derive(PartialEq, Eq)]
pub enum InputDisposition {
    Keep,
    DecodedChoice,
    Skip,
}

impl CollectedInput {
    /// Apply the same collection policy before exporting an input over SSH.
    pub fn into_searchable(mut self) -> Option<Self> {
        (self.normalize() != InputDisposition::Skip).then_some(self)
    }

    pub fn normalize(&mut self) -> InputDisposition {
        if !self.choices.is_empty() {
            return InputDisposition::Keep;
        }
        let text = self.text.trim();
        let Some(body) = text
            .strip_prefix(REPLY)
            .and_then(|s| s.strip_suffix("</send_user_message_question_reply>"))
        else {
            return if internal_text(text) || is_continuation_only(text) {
                InputDisposition::Skip
            } else {
                InputDisposition::Keep
            };
        };
        let Ok(mut choices) = serde_json::from_str::<Vec<Choice>>(body.trim()) else {
            return InputDisposition::Skip;
        };
        choices.retain(|choice| !choice.answer.trim().is_empty());
        if choices.is_empty() {
            return InputDisposition::Skip;
        }
        self.text = choices
            .iter()
            .map(|choice| choice.answer.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        self.choices = choices;
        InputDisposition::DecodedChoice
    }
}

pub fn user_text(item: &Value) -> Option<String> {
    let text = item["content"]
        .as_array()?
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some(text)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub socket: PathBuf,
    pub thread: String,
    pub boundary: Option<String>,
    pub cursor: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cursor_rejected: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reached_boundary: bool,
    pub head: Option<String>,
    pub next: Option<String>,
    pub inputs: BTreeMap<String, CollectedInput>,
}

impl Batch {
    pub fn collect(&mut self, page: &Value, boundary: Option<&str>) -> Result<()> {
        let entries = page["data"].as_array().context("invalid history page")?;
        self.next = None;
        for entry in entries {
            let turn = entry["turnId"].as_str().context("missing turn ID")?;
            let item = &entry["item"];
            let id = codex_message_key(turn, item["id"].as_str().context("missing item ID")?);
            self.head.get_or_insert_with(|| id.clone());
            if Some(id.as_str()) == boundary {
                self.reached_boundary = true;
                return Ok(());
            }
            if item["type"] != "userMessage" {
                continue;
            }
            if let Some(text) = user_text(item) {
                let time_ms = ["startedAtMs", "completedAtMs"]
                    .iter()
                    .find_map(|key| item[*key].as_i64().or_else(|| entry[*key].as_i64()));
                let input = CollectedInput {
                    turn: turn.into(),
                    text,
                    time_ms,
                    choices: Vec::new(),
                };
                if let Some(input) = input.into_searchable() {
                    self.inputs.insert(id, input);
                }
            }
        }
        if !page["nextCursor"].is_null() {
            let cursor = page["nextCursor"]
                .as_str()
                .context("invalid history cursor")?;
            ensure!(
                !cursor.is_empty() && cursor.len() <= 4096,
                "invalid history cursor"
            );
            self.next = Some(cursor.to_owned());
        }
        Ok(())
    }
}

/// One bounded interval. Only the origin reads full pages.
pub struct Scan<'a> {
    boundary: Option<&'a str>,
    batch: Batch,
    seen: BTreeSet<Option<String>>,
}
impl<'a> Scan<'a> {
    pub fn new(boundary: Option<&'a str>, cursor: Option<&str>) -> Self {
        Self {
            boundary,
            batch: Batch {
                next: cursor.map(str::to_owned),
                ..Default::default()
            },
            seen: BTreeSet::new(),
        }
    }
    pub fn cursor(&self) -> Option<&str> {
        self.batch.next.as_deref()
    }
    pub fn push(&mut self, page: &Value) -> Result<bool> {
        ensure!(
            self.seen.insert(self.batch.next.clone()),
            "repeated history cursor"
        );
        self.batch.collect(page, self.boundary)?;
        Ok(self.batch.next.is_some()
            && self.seen.len() < PAGES
            && self
                .batch
                .inputs
                .values()
                .map(|v| v.text.len())
                .sum::<usize>()
                < LIMIT / 4)
    }
    pub fn rejected(&self) -> Result<Batch> {
        ensure!(
            self.seen.is_empty() && self.cursor().is_some(),
            "codex_rejected"
        );
        Ok(Batch {
            cursor_rejected: true,
            ..Default::default()
        })
    }
    pub fn finish(self) -> Batch {
        self.batch
    }
}


