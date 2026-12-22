//! Compact Columbus keeps original user input independently of later classification.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SessionSource {
    pub owner: String,
    pub endpoint: String,
    pub thread: String,
}

impl SessionSource {
    /// Same UUID used by the Columbus Idea Explorer before Ledger ingestion.
    pub fn uuid(&self) -> uuid::Uuid {
        columbus_node_uuid(&self.key())
    }

    pub fn key(&self) -> String {
        let tuple = (&self.owner, &self.endpoint, &self.thread);
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&tuple).expect("string tuple serializes"))
        )
    }
}

pub fn columbus_node_uuid(key: &str) -> uuid::Uuid {
    let hash = Sha256::digest(format!("polar.columbus.v1/{key}").as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

pub use polar_station_codex_inputs::{codex_message_key, is_continuation_only, Choice, CollectedInput};
use polar_station_codex_inputs::{internal_text, InputDisposition};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Classification {
    pub topics: Vec<Vec<String>>,
    pub keywords: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDocument {
    pub version: u32,
    pub source: SessionSource,
    pub title: String,
    pub host: String,
    pub path: Option<String>,
    pub project: Option<String>,
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_anchor: Option<String>,
    #[serde(default)]
    pub classifications: BTreeMap<String, Classification>,
    pub inputs: BTreeMap<String, CollectedInput>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relevance {
    Direct,
    Related,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecommendedTopic {
    pub path: Vec<String>,
    pub reason: String,
    pub input_id: Option<String>,
    pub existing: Option<(uuid::Uuid, uuid::Uuid)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHit {
    pub source: SessionSource,
    pub title: String,
    pub host: String,
    pub path: Option<String>,
    pub project: Option<String>,
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paraphrase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
    pub excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<HitEvidence>,
    pub input_id: Option<String>,
    pub latest_input_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relevance: Option<Relevance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topic: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmed_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memberships: Vec<RecommendedTopic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggested_keywords: Vec<String>,
}

/// Human-readable name for filesystem paths, Git URLs and scp-style remotes.
pub fn repo_display_name(repo: &str) -> Option<String> {
    let last = repo.trim().trim_end_matches(['/', '\\']).rsplit(['/', '\\', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then(|| name.to_owned())
}

impl SessionHit {
    /// Old cached views carry only the primary topic. An empty path groups an unclassified hit.
    pub fn topic_paths(&self) -> impl Iterator<Item = &[String]> {
        self.memberships.iter().map(|m| m.path.as_slice()).chain(
            self.memberships.is_empty().then_some(self.topic.as_slice())
        )
    }
}

/// Text runs for native labels. User content is always plain text, including the highlight.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitEvidence {
    pub before: String,
    pub matched: String,
    pub after: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
}

/// Qualifiers match trusted metadata exactly; free terms may span several fields.
#[derive(Default)]
pub struct SessionQuery {
    natural: bool,
    original_terms: Vec<String>,
    text: String,
    terms: Vec<String>,
    fields: Vec<(String, String)>,
}
impl SessionQuery {
    pub fn fulltext(&self) -> &str {
        &self.text
    }

    pub fn qualifiers(&self) -> &[(String, String)] {
        &self.fields
    }

    pub fn has_topic_filter(&self) -> bool {
        self.fields.iter().any(|(field, _)| field == "topic")
    }

    pub fn natural(question: &str) -> Self {
        let text = question.to_lowercase();
        let mut terms: std::collections::BTreeSet<String> = text
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .take(48)
            .map(str::to_owned)
            .collect();
        let chars: Vec<_> = text.chars().take(128).collect();
        for pair in chars
            .windows(2)
            .filter(|pair| pair.iter().all(|ch| matches!(ch, '一'..='鿿')))
        {
            terms.insert(pair.iter().collect());
        }
        Self {
            text,
            terms: terms.into_iter().collect(),
            natural: true,
            original_terms: Vec::new(),
            fields: Vec::new(),
        }
    }

    pub fn expanded(question: &str, alternatives: &[String]) -> Self {
        let mut query = Self::natural(question);
        query.original_terms.clone_from(&query.terms);
        for alternative in alternatives {
            let extra = Self::natural(alternative);
            query.text.push(' ');
            query.text.push_str(&extra.text);
            query.terms.extend(extra.terms);
        }
        query.terms.sort();
        query.terms.dedup();
        query
    }

    pub fn new(query: &str) -> Self {
        let mut result = Self::default();
        for part in query.trim().to_lowercase().split_whitespace() {
            match part.split_once(':') {
                Some((field, value))
                    if !value.is_empty()
                        && matches!(field, "repo" | "host" | "project" | "topic") =>
                {
                    result.fields.push((field.into(), value.into()))
                }
                _ => result.terms.push(part.into()),
            }
        }
        result.text = result.terms.join(" ");
        result
    }
}
impl SessionDocument {
    /// Insert a source observation or reconcile it with a previously collected input.
    pub fn record_input(&mut self, id: String, mut input: CollectedInput) -> anyhow::Result<()> {
        if input.normalize() == InputDisposition::Skip {
            return Ok(());
        }
        match self.inputs.entry(id) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(input);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let old = entry.get();
                anyhow::ensure!(
                    old.turn == input.turn
                        && old.text == input.text
                        && old.choices == input.choices,
                    "conflicting Columbus input {}",
                    entry.key()
                );
                if old.time_ms.is_none() {
                    entry.get_mut().time_ms = input.time_ms;
                }
            }
        }
        Ok(())
    }

    pub fn new(source: SessionSource, title: String, host: String) -> Self {
        Self {
            version: 1,
            source,
            title,
            host,
            path: None,
            project: None,
            repo: None,
            inputs: BTreeMap::new(),
            classifications: BTreeMap::new(),
            history_anchor: None,
        }
    }

    /// Idempotent at ingestion and on first read of historical Compact documents.
    pub fn normalize_inputs(&mut self) -> bool {
        let mut changed = false;
        self.inputs.retain(|id, input| {
            let disposition = input.normalize();
            if disposition != InputDisposition::Keep {
                changed = true;
                self.classifications.remove(id);
            }
            disposition != InputDisposition::Skip
        });
        if internal_text(&self.title) {
            self.title = "Untitled session".into();
            changed = true;
        }
        changed
    }

    pub fn find(&self, query: &str) -> Option<SessionHit> {
        self.ranked_find(&SessionQuery::new(query))
            .map(|(_, hit)| hit)
    }

    pub fn ranked_find(&self, query: &SessionQuery) -> Option<(usize, SessionHit)> {
        let inputs = self.inputs.iter().map(Ok::<_, std::convert::Infallible>);
        self.rank_inputs(query, inputs)
            .unwrap_or_else(|never| match never {})
    }

    /// Evaluate candidate inputs one at a time. Disk readers only retain the best evidence.
    pub fn rank_inputs<K: AsRef<str>, V: std::borrow::Borrow<CollectedInput>, E>(
        &self,
        query: &SessionQuery,
        inputs: impl IntoIterator<Item = Result<(K, V), E>>,
    ) -> Result<Option<(usize, SessionHit)>, E> {
        for (field, value) in &query.fields {
            let matches = match field.as_str() {
                "host" => self.host.to_lowercase() == *value,
                "repo" => self
                    .repo
                    .as_ref()
                    .is_some_and(|v| v.to_lowercase() == *value),
                "project" => self
                    .project
                    .as_ref()
                    .is_some_and(|v| v.to_lowercase() == *value),
                "topic" => self
                    .classifications
                    .values()
                    .flat_map(|v| &v.topics)
                    .any(|p| {
                        p.iter().any(|v| v.to_lowercase() == *value)
                            || p.join("/").to_lowercase() == *value
                    }),
                _ => false,
            };
            if !matches {
                return Ok(None);
            }
        }
        let terms = &query.terms;
        let metadata = [
            Some(self.title.as_str()),
            Some(self.host.as_str()),
            self.path.as_deref(),
            self.project.as_deref(),
            self.repo.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
        let topics = self
            .classifications
            .values()
            .flat_map(|c| c.keywords.iter().chain(c.topics.iter().flatten()))
            .map(|v| v.to_lowercase())
            .collect::<Vec<_>>()
            .join("\n");
        let mut matched: Vec<_> = terms
            .iter()
            .map(|term| metadata.contains(term.as_str()) || topics.contains(term.as_str()))
            .collect();
        let mut best = None;
        let mut best_score = None;
        let mut latest = None;
        for item in inputs {
            let (id, input) = item?;
            let input = input.borrow();
            latest = latest.max(input.time_ms);
            let plain = input
                .choices
                .is_empty()
                .then_some((input.text.as_str(), None));
            let choices = input
                .choices
                .iter()
                .map(|c| (c.answer.as_str(), Some(c.question.as_str())));
            for (value, question) in plain.into_iter().chain(choices) {
                let text = value.to_lowercase();
                let mut count = 0;
                let mut original_count = 0;
                for (index, term) in terms.iter().enumerate() {
                    if text.contains(term) {
                        matched[index] = true;
                        count += 1;
                        original_count += usize::from(query.original_terms.binary_search(term).is_ok());
                    }
                }
                // A terminal capture can mention many expansion terms in file listings.
                // Prefer authored evidence of the original query for the displayed source.
                let authored = original_count > 0 && !value.starts_with("Captured text\n");
                let in_prose = authored && (!text.contains(['/', '\\']) || text
                    .split(|c: char| c.is_whitespace() || matches!(c, '，' | '。' | '；' | '：'))
                    .filter(|part| !part.contains(['/', '\\']))
                    .any(|part| query.original_terms.iter().any(|term| part.contains(term))));
                let score = (original_count > 0, in_prose, authored, original_count, count, input.time_ms);
                if (count > 0 || terms.is_empty()) && best_score.is_none_or(|old| score > old) {
                    best = Some((
                        id.as_ref().to_owned(),
                        value.to_owned(),
                        question.map(str::to_owned),
                    ));
                    best_score = Some(score);
                }
            }
        }
        let natural_score: usize = if query.natural {
            terms
                .iter()
                .zip(&matched)
                .filter(|(_, found)| **found)
                .map(|(term, _)| term.chars().count().min(12))
                .sum()
        } else {
            0
        };
        if (query.natural && natural_score == 0) || (!query.natural && matched.contains(&false)) {
            return Ok(None);
        }
        let (excerpt, evidence) = if let Some((_, text, question)) = &best {
            let label = if question.is_some() {
                "You selected “"
            } else {
                "You said “"
            };
            let primary = if best_score.is_some_and(|(original, ..)| original) {
                &query.original_terms
            } else { terms };
            make_evidence(text, primary, label, "”", question.clone())
        } else {
            let fields = [
                ("working directory", self.path.as_deref()),
                ("title", Some(self.title.as_str())),
                ("project", self.project.as_deref()),
                ("repository", self.repo.as_deref()),
                ("host", Some(self.host.as_str())),
            ];
            let topics = self
                .classifications
                .values()
                .flat_map(|c| c.keywords.iter().chain(c.topics.iter().flatten()))
                .map(|t| ("topic", Some(t.as_str())));
            fields
                .into_iter()
                .chain(topics)
                .filter_map(|(label, value)| Some((label, value?)))
                .map(|(label, value)| {
                    (
                        terms
                            .iter()
                            .filter(|t| value.to_lowercase().contains(t.as_str()))
                            .count(),
                        label,
                        value,
                    )
                })
                .filter(|(count, _, _)| *count > 0)
                .max_by_key(|(count, _, _)| *count)
                .map_or_else(
                    || (String::new(), None),
                    |(_, label, value)| {
                        make_evidence(value, terms, &format!("Matched {label}\n"), "", None)
                    },
                )
        };
        let rank = if query.natural {
            natural_score
        } else if terms.is_empty() {
            0
        } else if self.title.to_lowercase() == query.text {
            3
        } else if best.is_some() {
            2
        } else if terms.iter().any(|t| topics.contains(t)) {
            1
        } else {
            0
        };
        Ok(Some((
            rank,
            SessionHit {
                source: self.source.clone(),
                title: self.title.clone(),
                host: self.host.clone(),
                path: self.path.clone(),
                project: self.project.clone(),
                repo: self.repo.clone(),
                repo_name: self.repo.as_deref().and_then(repo_display_name),
                paraphrase: None,
                keywords: best
                    .as_ref()
                    .and_then(|(id, _, _)| self.classifications.get(id))
                    .map(|c| c.keywords.clone()),
                excerpt,
                evidence,
                input_id: best.map(|(id, _, _)| id),
                latest_input_ms: latest,
                relevance: None,
                reason: None,
                memberships: vec![], suggested_keywords: vec![],
                topic: Vec::new(),
                confirmed_paths: Vec::new(),
            },
        )))
    }
}

fn make_evidence(
    text: &str,
    terms: &[String],
    prefix: &str,
    suffix: &str,
    question: Option<String>,
) -> (String, Option<HitEvidence>) {
    let folded = text.to_lowercase();
    let longest = terms
        .iter()
        .filter_map(|term| folded.find(term).map(|at| (at, term.len())))
        .max_by_key(|&(at, len)| (len, std::cmp::Reverse(at)));
    let (at, len) = longest.unwrap_or((0, 0));
    let mut offset = 0;
    let mut start = 0;
    let mut end = 0;
    for (byte, ch) in text.char_indices() {
        if offset <= at {
            start = byte;
        }
        if offset >= at + len {
            end = byte;
            break;
        }
        offset += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        end = byte + ch.len_utf8();
    }
    let begin = text[..start]
        .char_indices()
        .rev()
        .nth(39)
        .map_or(0, |(i, _)| i);
    let limit = text[begin..]
        .char_indices()
        .nth(180)
        .map_or(text.len(), |(i, _)| begin + i);
    let end = end.min(limit);
    let excerpt = text[begin..limit].to_owned();
    let evidence = HitEvidence {
        before: format!(
            "{prefix}{}{}",
            if begin > 0 { "…" } else { "" },
            &text[begin..start]
        ),
        matched: text[start..end].into(),
        after: format!(
            "{}{}{suffix}",
            &text[end..limit],
            if limit < text.len() { "…" } else { "" }
        ),
        question,
    };
    (excerpt, Some(evidence))
}
