//! A search owns a frozen set of short evidence excerpts. Each explicit review
//! advances the cursor only after every judgement has been validated.
use super::{classifier::run_turn, ColumbusStore};
use crate::services::codex_control::CodexControlService;
use anyhow::{ensure, Context, Result};
use polar_station_protocol::columbus::{ColumbusFilter, ColumbusResult, ReviewDisplay, ReviewGroup, ReviewGroups};
use polar_station_session::discovery::{Relevance, SessionHit, SessionQuery};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
};

use polar_station_settings::columbus_review_schema as schema;

const EXPAND: &str = "Extract a few terms likely to occur in the original messages, repo names or paths. Preserve proper names and include synonyms or Chinese and English variants. Return only terms.";
const REVIEW_EVIDENCE_TOKENS: usize = 8_000;

#[derive(Default)]
pub(super) struct Searches {
    searches: VecDeque<(String, Arc<tokio::sync::Mutex<Search>>)>,
    views: VecDeque<(String, ColumbusResult, Option<Arc<ReviewSource>>)>,
}

fn result_groups(hits: &[SessionHit]) -> ReviewGroups {
    fn group_by(hits: &[SessionHit], key: impl Fn(&SessionHit) -> Vec<(Vec<String>, String)>) -> Vec<ReviewGroup> {
        let mut groups = Vec::<ReviewGroup>::new();
        let mut positions = std::collections::BTreeMap::new();
        for (index, hit) in hits.iter().enumerate() {
            for (key, label) in key(hit) {
            let position = *positions.entry(key).or_insert_with(|| {
                groups.push(ReviewGroup { label, members: Vec::new() });
                groups.len() - 1
            });
            groups[position].members.push(index);
            }
        }
        groups
    }
    ReviewGroups {
        topic: group_by(hits, |h| h.topic_paths().map(|p| (p.to_vec(), if p.is_empty() { "Uncategorized".into() } else { p.join(" › ") })).collect()),
        host: group_by(hits, |h| vec![(vec![h.host.clone()], h.host.clone())]),
        repo: group_by(hits, |h| vec![(h.repo.clone().into_iter().collect(), h.repo_name.clone().unwrap_or_else(|| "No repo".into()))]),
    }
}

fn filters<'a>(candidates: impl ExactSizeIterator<Item = &'a SessionHit>, hits: &[SessionHit]) -> Vec<ColumbusFilter> {
    let total = candidates.len();
    let mut counts = std::collections::BTreeMap::new();
    for hit in candidates {
        for (field, value) in [("repo", hit.repo.as_ref()), ("host", Some(&hit.host))] {
            if let Some(value) = value.filter(|s| !s.is_empty()) {
                *counts.entry((field, vec![value.clone()])).or_insert(0) += 1;
            }
        }
        let mut prefixes = BTreeSet::new();
        for confirmed in &hit.confirmed_paths {
            let path: Vec<_> = confirmed.split(" › ").map(str::to_owned).collect();
            for depth in 1..=path.len() {
                prefixes.insert(path[..depth].to_vec());
            }
        }
        for path in prefixes {
            *counts.entry(("confirmed_topic", path)).or_insert(0) += 1;
        }
    }
    for hit in hits {
        let prefixes: BTreeSet<_> = hit.topic_paths()
            .flat_map(|path| (1..=path.len()).map(move |depth| &path[..depth]))
            .collect();
        for path in prefixes {
            *counts.entry(("topic", path.to_vec())).or_insert(0) += 1;
        }
    }
    let mut choices: Vec<_> = counts
        .into_iter()
        .filter(|(_, count)| *count < total)
        .map(|((field, path), count)| ColumbusFilter {
            label: if field == "repo" {
                path.first().and_then(|repo| polar_station_session::discovery::repo_display_name(repo))
            } else {
                None
            },
            field: field.into(),
            path,
            count,
        })
        .collect();
    choices.sort_by_key(|f| (f.field != "topic", std::cmp::Reverse(f.count), f.path.len()));
    choices
}

fn member(hit: &SessionHit, filter: &ColumbusFilter) -> bool {
    match filter.field.as_str() {
        "topic" => hit.topic_paths().any(|p| p.starts_with(&filter.path)),
        "confirmed_topic" => hit.confirmed_paths.iter().any(|path| {
            let parts = path.split(" › ");
            parts.take(filter.path.len()).eq(filter.path.iter().map(String::as_str))
        }),
        "host" => filter.path.first() == Some(&hit.host),
        "repo" => hit
            .repo
            .as_ref()
            .is_some_and(|r| filter.path.first() == Some(r)),
        _ => false,
    }
}

impl ColumbusStore {
    pub fn restore_view(&self, id: &str) -> Result<ColumbusResult> {
        self.reviews
            .lock()
            .expect("Columbus searches")
            .views
            .iter()
            .find(|(key, _, _)| key == id)
            .map(|(_, v, _)| v.clone())
            .context("Search view expired")
    }
    pub(super) fn remember_view(&self, result: &ColumbusResult) {
        self.cache_view(result, None);
    }
    fn cache_view(&self, result: &ColumbusResult, source: Option<Arc<ReviewSource>>) {
        let ColumbusResult::Answer { view_id, .. } = result else {
            return;
        };
        let mut cache = self.reviews.lock().expect("Columbus searches");
        cache.views.push_back((view_id.clone(), result.clone(), source));
        if cache.views.len() > 96 {
            cache.views.pop_front();
        }
    }
    fn source_for_view(&self, id: &str) -> Result<Arc<ReviewSource>> {
        self.reviews.lock().expect("Columbus searches").views.iter()
            .find(|(key, _, _)| key == id)
            .and_then(|(_, _, source)| source.clone())
            .context("Search view expired. Submit a new search.")
    }

    fn register_search(&self, id: String, search: Search) {
        let mut cache = self.reviews.lock().expect("Columbus searches");
        cache.searches.push_back((id, Arc::new(tokio::sync::Mutex::new(search))));
        if cache.searches.len() > 32 { cache.searches.pop_front(); }
    }

    pub fn narrow(&self, view: &str, index: usize) -> Result<ColumbusResult> {
        let ColumbusResult::Answer { filters, hits, reviewed, total, mut display, .. } = self.restore_view(view)?
        else { anyhow::bail!("invalid view") };
        let filter = filters.get(index).context("unknown filter")?;
        let parent = self.source_for_view(view)?;
        let kept: Vec<_> = hits.into_iter().filter(|hit| member(hit, filter)).collect();
        let known: BTreeSet<_> = kept.iter().map(|hit| &hit.source).collect();
        let mut cursor = 0;
        let mut indices = Vec::new();
        for (position, &row) in parent.indices.iter().enumerate() {
            let candidate = &parent.rows[row];
            let selected = if filter.field == "topic" {
                // Unknown model classifications are evaluated against this condition on continuation.
                position >= reviewed || known.contains(&candidate.source)
            } else {
                member(candidate, filter)
            };
            if selected {
                indices.push(row);
                cursor += usize::from(position < reviewed);
            }
        }
        display.parent_count = Some(total);
        let caption = filter.label.clone().unwrap_or_else(|| filter.path.join(" › "));
        display.conditions.push(caption.clone());
        let question = if filter.field == "topic" {
            format!("{}\nKeep only sessions about this topic: {}", parent.question, caption)
        } else { parent.question.clone() };
        let source = Arc::new(ReviewSource { indices: indices.into(), question, ..(*parent).clone() });
        let mut search = Search::new(source, *display);
        search.reviewed = cursor;
        search.hits = kept;
        let id = polar_identity::generation::new_uuid_v7().to_string();
        let result = search.publish(self, &id, caption, 0);
        self.register_search(id, search);
        Ok(result)
    }
}

// Child scopes share frozen evidence. Their index lists keep the parent's retrieval order.
#[derive(Clone)]
struct ReviewSource {
    rows: Arc<[SessionHit]>,
    indices: Arc<[usize]>,
    question: String,
    instructions: polar_station_settings::ColumbusPromptSettings,
    relations: Option<Arc<polar_ideacave_runtime::active_itree::ActiveTreeSnapshot>>,
}

impl ReviewSource {
    fn candidates(&self) -> impl ExactSizeIterator<Item = &SessionHit> {
        self.indices.iter().map(|&index| &self.rows[index])
    }
}

struct Search {
    source: Arc<ReviewSource>,
    display: ReviewDisplay,
    reviewed: usize,
    hits: Vec<SessionHit>,
    completed: std::collections::BTreeMap<usize, String>,
}

impl Search {
    fn new(source: Arc<ReviewSource>, display: ReviewDisplay) -> Self {
        Self { source, display, reviewed: 0, hits: Vec::new(), completed: Default::default() }
    }

    fn publish(&mut self, store: &ColumbusStore, id: &str, answer: String, batch: usize) -> ColumbusResult {
        let total = self.source.indices.len();
        self.display.can_continue = self.reviewed < total;
        self.display.groups = result_groups(&self.hits);
        let result = ColumbusResult::Answer {
            answer, search_id: id.to_owned(), view_id: polar_identity::generation::new_uuid_v7().to_string(),
            filters: filters(self.source.candidates(), &self.hits),
            display: Box::new(self.display.clone()), narrowed: self.display.parent_count.is_some(),
            batch, total, reviewed: self.reviewed, hits: self.hits.clone(),
        };
        store.cache_view(&result, Some(self.source.clone()));
        result
    }
}

fn evidence(hit: &SessionHit, key: usize) -> Value {
    let short = |s: &str| s.chars().take(512).collect::<String>();
    let mut row = json!({"key":key,"title":short(&hit.title),"host":short(&hit.host),"repo":hit.repo.as_deref().map(short),
        "project":hit.project.as_deref().map(short),"path":hit.path.as_deref().map(short),
        "kind":if hit.input_id.is_some() {"user_input"} else {"metadata"},
        "text":short(&hit.excerpt),"question":hit.evidence.as_ref().and_then(|e|e.question.as_deref()).map(short)});
    if !hit.confirmed_paths.is_empty() {
        row["confirmed_topics"] = json!(hit.confirmed_paths.iter().take(4).map(|p|short(p)).collect::<Vec<_>>());
    }
    row
}

// Interleave the two ranked sources so a topic-only match can reach the first review.
fn merge_recalls(original: Vec<SessionHit>, saved: Vec<SessionHit>) -> Vec<SessionHit> {
    if saved.is_empty() { return original; }
    let mut ranked = Vec::new();
    let mut positions = std::collections::BTreeMap::new();
    let mut originals = original.into_iter();
    let mut topics = saved.into_iter();
    loop {
        let pair = [originals.next(), topics.next()];
        if pair.iter().all(Option::is_none) { break; }
        for hit in pair.into_iter().flatten() {
            let position = *positions.entry(hit.source.clone()).or_insert(ranked.len());
            if position == ranked.len() {
                ranked.push(hit);
            } else {
                let current = &mut ranked[position];
                if hit.confirmed_paths.is_empty() {
                    let paths = std::mem::take(&mut current.confirmed_paths);
                    *current = hit;
                    current.confirmed_paths = paths;
                } else {
                    current.confirmed_paths = hit.confirmed_paths;
                }
            }
        }
    }
    ranked
}

// An estimate for packing the evidence portion only. Actual model input usage
// includes instructions, schema and framing and is reported by the backend.
fn batch<'a>(hits: impl IntoIterator<Item = &'a SessionHit>, offset: usize, budget: usize) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut cost = 0;
    for (i, hit) in hits.into_iter().enumerate().skip(offset) {
        let row = evidence(hit, i);
        let text = row.to_string();
        let ascii = text.bytes().filter(u8::is_ascii).count();
        let estimate = ascii.div_ceil(3) + (text.len() - ascii).div_ceil(2) + 4;
        if !rows.is_empty() && cost + estimate > budget {
            break;
        }
        rows.push(row);
        cost += estimate;
    }
    rows
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    key: usize,
    relevance: String,
    paraphrase: String,
    reason: String,
    #[serde(default)]
    topic: Vec<String>,
    #[serde(default)]
    topics: Vec<Assignment>,
    #[serde(default)]
    keywords: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    path: Vec<String>,
    reason: String,
    evidence: usize,
    existing: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    summary: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    suggestions: Vec<String>,
    #[serde(default)]
    perspective: String,
    #[serde(default)]
    topic_notes: Vec<polar_station_protocol::columbus::TopicNote>,
    decisions: Vec<Decision>,
    omitted: Vec<usize>,
}

#[derive(serde::Serialize)]
struct KnownTopic {
    #[serde(skip)]
    tree_id: uuid::Uuid,
    #[serde(skip)]
    topic_id: uuid::Uuid,
    tree: String,
    path: Vec<String>,
    include: String,
}

impl ColumbusStore {
    async fn filing_snapshot(&self, target: Option<uuid::Uuid>) -> Result<Option<Arc<polar_ideacave_runtime::active_itree::ActiveTreeSnapshot>>> {
        if target.is_none() { return Ok(None); }
        self.with_active_library(false,|db| db.map(|db| Ok(Arc::new(db.snapshot()?))).transpose()).await
    }
}
async fn review_outline(snapshot:Option<Arc<polar_ideacave_runtime::active_itree::ActiveTreeSnapshot>>, ids: Vec<uuid::Uuid>, target: Option<uuid::Uuid>) -> Result<Vec<KnownTopic>> {
        let Some(snapshot) = snapshot else { return Ok(Vec::new()) };
        tokio::task::spawn_blocking(move || -> Result<_> {
            let mut seeds = std::collections::BTreeMap::<_, BTreeSet<_>>::new();
            for id in ids {
                for (tree, topic) in snapshot.memberships(id)? {
                    if Some(tree)==target { seeds.entry(tree).or_default().insert(topic); }
                }
            }
            if let Some(tree) = target {
                for topic in snapshot.children(tree,None,None,24)? {
                    seeds.entry(tree).or_default().insert(topic.id);
                }
            }
            let mut result = Vec::new();
            let mut bytes = 0;
            for (tree, topics) in seeds {
                let name = snapshot.tree(tree)?.title;
                let outline = snapshot.ancestor_outline(tree, &topics.into_iter().collect::<Vec<_>>())?;
                for topic in outline.values() {
                    let mut path = vec![topic.title.clone()];
                    let mut parent = topic.location.parent;
                    while let Some(id) = parent {
                        let ancestor = outline.get(&id).context("Missing topic ancestor")?;
                        path.push(ancestor.title.clone());
                        parent = ancestor.location.parent;
                    }
                    path.reverse();
                    let node = KnownTopic { tree_id: tree, topic_id: topic.id, tree: name.clone(),
                        path, include: topic.description.clone() };
                    bytes += serde_json::to_vec(&node)?.len();
                    if bytes > 4096 { return Ok(result); }
                    result.push(node);
                }
            }
            Ok(result)
        }).await?
}

fn validate(
    review: Review,
    candidates: &[SessionHit],
    offset: usize,
    outline: &[KnownTopic],
) -> Result<(String, Vec<SessionHit>)> {
    ensure!(
        review.decisions.len() + review.omitted.len() == candidates.len()
            && review.summary.len() <= 4096,
        "incomplete review"
    );
    let mut seen = BTreeSet::new();
    for key in review.omitted {
        ensure!(
            (offset..offset + candidates.len()).contains(&key) && seen.insert(key),
            "unknown or repeated omission"
        );
    }
    let mut selected = Vec::new();
    for decision in review.decisions {
        let hit = decision
            .key
            .checked_sub(offset)
            .and_then(|i| candidates.get(i))
            .context("unknown review key")?;
        ensure!(seen.insert(decision.key), "repeated review key");
        let relevance = match decision.relevance.as_str() {
            "direct" if hit.input_id.is_some() => Relevance::Direct,
            "direct" | "related" => Relevance::Related,
            _ => anyhow::bail!("unknown relevance"),
        };
        ensure!(
            !decision.reason.trim().is_empty()
                && decision.reason.len() <= 1024
                && decision.topic.len() <= 6
                && decision
                    .topic
                    .iter()
                    .all(|t| !t.trim().is_empty() && t.len() <= 160),
            "invalid recommendation"
        );
        let line = decision.paraphrase.trim();
        ensure!(!line.is_empty() && line.chars().count() <= 160
            && !line.chars().any(char::is_control), "invalid result paraphrase");
        let mut hit = hit.clone();
        hit.paraphrase = Some(line.to_owned());
        hit.relevance = Some(relevance);
        hit.reason = Some(decision.reason);
        hit.memberships.clear();
        let mut paths = BTreeSet::new();
        for membership in decision.topics {
            let existing = if let Some(index) = membership.existing {
                let Some(node) = outline.get(index).filter(|n| n.path == membership.path) else {continue};
                Some((node.tree_id, node.topic_id))
            } else { None };
            if membership.evidence != decision.key || membership.path.is_empty()
                || membership.path.len() > 6 || membership.path.iter().any(|s| s.trim().is_empty() || s.len() > 160)
                || membership.reason.trim().is_empty() || membership.reason.len() > 1024
                || !paths.insert(membership.path.clone()) {
                continue;
            }
            hit.memberships.push(polar_station_session::discovery::RecommendedTopic {
                path: membership.path, reason: membership.reason, input_id: hit.input_id.clone(),
                existing,
            });
        }
        hit.topic = hit.memberships.first().map(|m| m.path.clone()).unwrap_or(decision.topic);
        let mut unique = BTreeSet::new();
        hit.suggested_keywords = decision.keywords.into_iter().filter(|s| !s.trim().is_empty()
            && s.len() <= 160 && unique.insert(s.trim().to_lowercase())).take(16).collect();
        selected.push(hit);
    }
    Ok((review.summary, selected))
}

fn expansion_input(question: &str) -> String {
    json!({"question":question}).to_string()
}

fn expansion_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["terms"],"properties":{"terms":{"type":"array","items":{"type":"string"}}}})
}

fn expansion_terms(response: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Expansion {
        terms: Vec<String>,
    }
    Ok(serde_json::from_str::<Expansion>(response)?
        .terms
        .into_iter()
        .filter(|s| !s.trim().is_empty() && s.len() <= 128)
        .take(16)
        .collect())
}

fn review_input(question: &str, rows: &[Value], topics: BTreeSet<&[String]>, outline: &[KnownTopic]) -> String {
    json!({"question":question,"candidates":rows,"previous_paths":topics,"existing_topics":outline}).to_string()
}

impl CodexControlService {
    pub async fn ask_columbus(&self, question: String) -> Result<ColumbusResult> {
        let ColumbusResult::Prepared { search_id, .. } = self.prepare_columbus(question,None).await? else { anyhow::bail!("invalid prepared search") };
        self.continue_columbus(search_id, 0).await
    }

    pub async fn prepare_columbus(&self, question: String,target: Option<uuid::Uuid>) -> Result<ColumbusResult> {
        ensure!(
            !question.trim().is_empty() && question.len() <= 4096,
            "invalid Columbus question"
        );
        let store = self.columbus.get().context("Columbus unavailable")?;
        let prepared_at = std::time::Instant::now();
        let expansion = async {
            let started = std::time::Instant::now();
            let (response, tokens) =
                run_turn(self, EXPAND, expansion_input(&question), expansion_schema()).await?;
            let terms = expansion_terms(&response)?;
            tracing::info!(usage=?tokens, elapsed_ms=started.elapsed().as_millis(), "Columbus expansion completed");
            Ok::<_, anyhow::Error>(terms)
        };
        let boundary = store.capture.snapshot()?;
        let (snapshot, settings, terms, relations) = tokio::try_join!(
            async {
                let result = boundary.await?;
                tracing::info!(elapsed_ms=prepared_at.elapsed().as_millis(), "Columbus index snapshot ready");
                result
            },
            self.columbus_review_settings(),
            expansion, store.filing_snapshot(target)
        )?;
        let parallel_ms = prepared_at.elapsed().as_millis();
        let query = SessionQuery::expanded(&question, &terms);
        let retrieval_started = std::time::Instant::now();
        let mut keywords=terms;
        keywords.push(question.clone());
        let saved = store.recall_confirmed(query.fulltext().to_owned(),keywords,snapshot.clone());
        let original = tokio::task::spawn_blocking(move || {
            super::storage::Archive::search_at(&snapshot, query, 0, usize::MAX, false)
        });
        let (original, saved) = tokio::try_join!(async { original.await? }, saved)?;
        let mut candidates = merge_recalls(original.1, saved);
        let mut confirmed = store.confirmed_paths(candidates.iter().map(|h| h.source.clone()).collect()).await?;
        for hit in &mut candidates {
            for path in confirmed.remove(&hit.source.key()).unwrap_or_default() {
                if !hit.confirmed_paths.contains(&path) { hit.confirmed_paths.push(path); }
            }
        }
        tracing::info!(
            count = candidates.len(), parallel_ms, prepared_ms = prepared_at.elapsed().as_millis(),
            elapsed_ms = retrieval_started.elapsed().as_millis(),
            "Columbus retrieval completed"
        );
        let source = Arc::new(ReviewSource {
            indices: (0..candidates.len()).collect(), rows: candidates.into(),
            question: question.clone(), instructions: settings, relations,
        });
        Ok(self.start_review(store, source, ReviewDisplay { question, target, ..Default::default() }))
    }

    pub async fn refine_columbus(
        &self,
        view_id: &str,
        condition: String,
    ) -> Result<ColumbusResult> {
        let store = self.columbus.get().context("Columbus unavailable")?;
        let ColumbusResult::Answer { total, mut display, .. } = store.restore_view(view_id)? else {
            anyhow::bail!("invalid view")
        };
        let parent = store.source_for_view(view_id)?;
        display.parent_count = Some(total);
        display.conditions.push(condition.clone());
        display.suggestions.clear();
        let source = Arc::new(ReviewSource {
            question: format!("{}\nKeep only sessions that also satisfy: {}", parent.question, condition),
            ..(*parent).clone()
        });
        let ColumbusResult::Prepared { search_id, .. } = self.start_review(store, source, *display)
        else { anyhow::bail!("invalid prepared search") };
        self.continue_columbus(search_id, 0).await
    }

    async fn columbus_review_settings(
        &self,
    ) -> Result<polar_station_settings::ColumbusPromptSettings> {
        let repository = self.settings.clone();
        Ok(tokio::task::spawn_blocking(move || repository.load_columbus_prompt()).await??)
    }

    fn start_review(
        &self,
        store: &ColumbusStore,
        source: Arc<ReviewSource>,
        display: ReviewDisplay,
    ) -> ColumbusResult {
        let total = source.indices.len();
        let id = polar_identity::generation::new_uuid_v7().to_string();
        store.register_search(id.clone(), Search::new(source, display));
        ColumbusResult::Prepared { search_id: id, total }
    }

    pub async fn continue_columbus(&self, id: String, offset: usize) -> Result<ColumbusResult> {
        let store = self.columbus.get().context("Columbus unavailable")?;
        let search = store
            .reviews
            .lock()
            .expect("Columbus searches")
            .searches
            .iter()
            .find(|(key, _)| key == &id)
            .map(|(_, search)| Arc::clone(search))
            .context("Search expired. Submit a new search.")?;
        let mut search = search.lock().await;
        self.review_batch(store, &id, &mut search, offset).await
    }

    async fn review_batch(
        &self,
        store: &ColumbusStore,
        id: &str,
        search: &mut Search,
        offset: usize,
    ) -> Result<ColumbusResult> {
        if let Some(view) = search.completed.get(&offset) {
            return store.restore_view(view);
        }
        ensure!(
            offset == search.reviewed && (offset == 0 || offset < search.source.indices.len()),
            "stale review cursor"
        );
        let rows = batch(search.source.candidates(), offset, REVIEW_EVIDENCE_TOKENS);
        let count = rows.len();
        let (summary, hits) = if rows.is_empty() {
            (String::new(), Vec::new())
        } else {
            let topics: BTreeSet<_> = search
                .hits
                .iter()
                .flat_map(|hit| hit.topic_paths())
                .filter(|t| !t.is_empty())
                .take(48)
                .collect();
            let packet: Vec<_> = search.source.candidates().skip(offset).take(count).cloned().collect();
            let ids = packet.iter().map(|h| h.source.uuid()).collect();
            let outline = review_outline(search.source.relations.clone(), ids, search.display.target).await?;
            let prompt = review_input(&search.source.question, &rows, topics, &outline);
            let start = std::time::Instant::now();
            let (answer, tokens) = run_turn(
                self,
                search.source.instructions.effective(),
                prompt,
                schema(offset, count),
            )
            .await?;
            let review: Review = serde_json::from_str(&answer)?;
            let suggestions = review.suggestions.iter().filter(|s| !s.trim().is_empty() && s.len() <= 256)
                .take(4).cloned().collect::<Vec<_>>();
            ensure!(review.perspective.len() <= 512 && review.topic_notes.len() <= 128 &&
                review.topic_notes.iter().all(|t| t.path.len() <= 6 && t.path.iter().all(|s| s.len() <= 160) && t.explanation.len() <= 1024), "invalid topic descriptions");
            ensure!(review.title.len() <= 512, "Invalid search title");
            let title = review.title.clone();
            let notes = review.topic_notes.clone();
            let perspective = review.perspective.clone();
            let result = validate(
                review,
                &packet,
                offset,
                &outline,
            )?;
            if search.display.title.is_empty() { search.display.title = title; }
            if search.display.perspective.is_empty() { search.display.perspective = perspective; }
            for note in notes {
                if result.1.iter().any(|hit| hit.topic_paths().any(|p| p.starts_with(&note.path)))
                    && !search.display.topic_notes.iter().any(|old| old.path == note.path) {
                    search.display.topic_notes.push(note);
                }
            }
            search.display.suggestions = suggestions;
            tracing::info!(count, prompt_revision=search.source.instructions.revision, usage=?tokens, elapsed_ms=start.elapsed().as_millis(), "Columbus review completed");
            result
        };
        search.hits.extend(hits);
        search.hits.sort_by_key(|hit| hit.relevance);
        search.reviewed += count;
        let result = search.publish(store, id, summary, count);
        if let ColumbusResult::Answer { view_id, .. } = &result {
            search.completed.insert(offset, view_id.clone());
        }
        Ok(result)
    }
}




