//! Columbus maps source facts to Ledger records. Only the importer reads v1 session JSON.
use super::{is_assistant_workdir, save_json};
use anyhow::{ensure, Context, Result};
use polar_ideacave_ledger::{Entry, Ledger, SearchFields};
use polar_station_session::discovery::{
    Classification, CollectedInput, SessionDocument, SessionHit, SessionQuery,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::BufReader,
    path::Path,
};
use uuid::Uuid;

pub(super) struct Archive {
    ledger: Ledger,
}
const SEAL_BYTES: u64 = 1 << 20;
const META: &str = "metadata";
const LATEST: &str = "latest";

fn exact_tag(field: &str, value: &str) -> String {
    format!("{field}={}", value.to_lowercase())
}
fn project(key: &str, value: &Value) -> SearchFields {
    let mut tags = Vec::new();
    if key == META {
        let title = value["title"].as_str().unwrap_or_default().to_owned();
        let body = ["host", "repo", "project", "path"]
            .iter()
            .filter_map(|f| value[*f].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for field in ["host", "repo", "project"] {
            if let Some(v) = value[field].as_str() {
                tags.push(exact_tag(field, v));
            }
        }
        return SearchFields { title, body, tags };
    }
    let body = if key.starts_with("input/") {
        value["text"].as_str().unwrap_or_default().to_owned()
    } else if key.starts_with("class/") {
        let mut words = Vec::new();
        if let Some(values) = value["keywords"].as_array() {
            words.extend(values.iter().filter_map(Value::as_str));
        }
        if let Some(paths) = value["topics"].as_array() {
            for path in paths.iter().filter_map(Value::as_array) {
                let parts = path.iter().filter_map(Value::as_str).collect::<Vec<_>>();
                tags.extend(parts.iter().map(|p| exact_tag("topic", p)));
                tags.push(exact_tag("topic", &parts.join("/")));
                words.extend(parts);
            }
        }
        words.join("\n")
    } else {
        String::new()
    };
    SearchFields {
        title: String::new(),
        body,
        tags,
    }
}
fn entry(key: String, value: impl Serialize) -> Result<Entry> {
    Ok(Entry {
        key,
        value: serde_json::to_value(value)?,
    })
}
pub(super) fn snapshot_metadata(snapshot:&polar_ideacave_ledger::Snapshot,id:Uuid)->Result<Option<SessionDocument>> {snapshot_get(snapshot,id,META)}
fn snapshot_get<T: DeserializeOwned>(
    snapshot: &polar_ideacave_ledger::Snapshot,
    stream: Uuid,
    key: &str,
) -> Result<Option<T>> {
    Ok(snapshot
        .get(stream, key)?
        .map(serde_json::from_value)
        .transpose()?)
}

impl Archive {
    pub fn open(directory: &Path) -> Result<Self> {
        let root = directory.with_file_name("ledger");
        let mut archive = Self {
            ledger: Ledger::open_with_sealing(
                &root,
                project,
                SEAL_BYTES,
                Box::new(polar_ideacave_runtime::compact_documents::CompactLedgerPublisher::new(
                    root.join("archive"),
                    polar_station_session::discovery::columbus_node_uuid("ledger-archive"),
                )),
            )?,
        };
        let marker = root.join("imported-sessions-v1");
        if !marker.try_exists()? {
            let mut complete = true;
            if directory.try_exists()? {
                for item in fs::read_dir(directory)? {
                    let path = item?.path();
                    if path.extension().is_none_or(|s| s != "json") {
                        continue;
                    }
                    let key = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .context("invalid legacy file name")?;
                    let id = polar_station_session::discovery::columbus_node_uuid(key);
                    if archive.get::<bool>(id, "imported-v1")? == Some(true) {
                        continue;
                    }
                    let reader = BufReader::new(fs::File::open(&path)?);
                    match serde_json::from_reader::<_, SessionDocument>(reader) {
                        Ok(mut doc) if doc.version == 1 && doc.source.key() == key => {
                            if !doc.path.as_deref().is_some_and(is_assistant_workdir) {
                                doc.normalize_inputs();
                                archive.merge_records(doc, None, true, None)?;
                            }
                        }
                        _ => {
                            tracing::warn!(path=%path.display(),"invalid Columbus import file; retained for recovery");
                            complete = false;
                        }
                    }
                }
            }
            if complete {
                save_json(&marker, &1)?;
            }
        }
        Ok(archive)
    }
    pub fn get<T: DeserializeOwned>(&self, stream: Uuid, key: &str) -> Result<Option<T>> {
        self.ledger
            .get(stream, key)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(Into::into)
    }
    pub fn needs_reopen(&self) -> bool {
        self.ledger.needs_reopen()
    }
    pub fn metadata(&self, id: Uuid) -> Result<Option<SessionDocument>> {
        self.get(id, META)
    }
    fn add(&mut self, id: Uuid, entries: Vec<Entry>) -> Result<bool> {
        if entries.is_empty() {
            return Ok(false);
        }
        self.ledger.append(id, self.ledger.end(id), &entries)?;
        Ok(true)
    }
    pub fn merge(
        &mut self,
        doc: SessionDocument,
        history_start: Option<Option<String>>,
    ) -> Result<bool> {
        self.merge_records(doc, history_start, false, None)
    }
    pub fn capture(&mut self, docs: &[SessionDocument]) -> Result<bool> {
        let mut doc = docs.last().context("empty Columbus group")?.clone();
        doc.inputs.clear();
        let mut order = Vec::new();
        for event in docs {
            ensure!(event.source == doc.source, "Columbus source collision");
            for (key, input) in &event.inputs {
                if !doc.inputs.contains_key(key) {
                    order.push(key.clone());
                }
                doc.record_input(key.clone(), input.clone())?;
            }
        }
        self.merge_records(doc, None, false, Some(order))
    }
    fn merge_records(
        &mut self,
        mut doc: SessionDocument,
        history_start: Option<Option<String>>,
        import: bool,
        capture_order: Option<Vec<String>>,
    ) -> Result<bool> {
        let id = doc.source.uuid();
        if import {
            doc.classifications
                .retain(|key, _| doc.inputs.contains_key(key));
        }
        let mut inputs = std::mem::take(&mut doc.inputs);
        let buffered = capture_order.is_some();
        let ordered = match capture_order {
            Some(keys) => keys
                .into_iter()
                .map(|k| {
                    let v = inputs.remove(&k).expect("captured key");
                    (k, v)
                })
                .collect(),
            None => inputs.into_iter().collect::<Vec<_>>(),
        };
        let classes = std::mem::take(&mut doc.classifications);
        let old = self.metadata(id)?;
        if let Some(previous) = &old {
            ensure!(previous.source == doc.source, "Columbus source collision");
            if import
                || history_start
                    .as_ref()
                    .is_some_and(|head| head != &previous.history_anchor)
            {
                doc = previous.clone();
            } else if doc.history_anchor.is_none() {
                doc.history_anchor.clone_from(&previous.history_anchor);
            }
        }
        let mut batch = Vec::new();
        if old.as_ref() != Some(&doc) {
            batch.push(entry(META.into(), &doc)?);
        }
        let previous_latest: Option<(Option<i64>, String)> = self.get(id, LATEST)?;
        let mut latest = previous_latest.clone();
        for (key, input) in ordered {
            let storage_key = format!("input/{key}");
            let saved: Option<CollectedInput> = self.get(id, &storage_key)?;
            // Use the domain's replay/conflict rule without reconstructing the stream history.
            if let Some(previous) = &saved {
                doc.inputs.insert(key.clone(), previous.clone());
            }
            doc.record_input(key.clone(), input)?;
            let Some(input) = doc.inputs.remove(&key) else {
                continue;
            };
            if latest.as_ref().is_none_or(|(time, k)| {
                input.time_ms > *time || (input.time_ms == *time && key < *k)
            }) {
                latest = Some((input.time_ms, key.clone()));
            }
            if saved.as_ref() != Some(&input) {
                batch.push(entry(storage_key, input)?);
            }
        }
        if latest != previous_latest {
            batch.push(entry(LATEST.into(), latest)?);
        }
        for (key, class) in classes {
            let storage_key = format!("class/{key}");
            if self.get::<Classification>(id, &storage_key)?.as_ref() != Some(&class) {
                batch.push(entry(storage_key, class)?);
            }
        }
        if import {
            batch.push(entry("imported-v1".into(), true)?);
        }
        if buffered && !batch.is_empty() {
            self.ledger
                .append_buffered(id, self.ledger.end(id), &batch)?;
            Ok(true)
        } else {
            self.add(id, batch)
        }
    }

    
    pub fn streams(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.ledger.streams()
    }
    
    pub fn fill(&self, doc: &mut SessionDocument, key: &str) -> Result<()> {
        let id = doc.source.uuid();
        if let Some(k) = key.strip_prefix("input/") {
            if let Some(input) = self.get(id, key)? {
                doc.inputs.insert(k.into(), input);
            }
        } else if let Some(k) = key.strip_prefix("class/") {
            if let Some(class) = self.get(id, key)? {
                doc.classifications.insert(k.into(), class);
            }
        }
        Ok(())
    }
    pub fn browse_metadata(&self, id: Uuid) -> Result<SessionDocument> {
        let mut doc = self
            .metadata(id)?
            .context("missing Ledger session metadata")?;
        for key in self.ledger.keys(id, "class/")? {
            self.fill(&mut doc, &key)?;
        }
        Ok(doc)
    }
    pub fn snapshot(&mut self) -> Result<polar_ideacave_ledger::Snapshot> {
        self.ledger.snapshot()
    }

    pub fn search(
        &mut self,
        query: SessionQuery,
        offset: usize,
        limit: usize,
    ) -> Result<(usize, Vec<SessionHit>)> {
        let snapshot = self.ledger.snapshot()?;
        Self::search_at(&snapshot, query, offset, limit, true)
    }

    pub fn search_at(
        snapshot: &polar_ideacave_ledger::Snapshot,
        query: SessionQuery,
        offset: usize,
        limit: usize,
        include_latest: bool,
    ) -> Result<(usize, Vec<SessionHit>)> {
        let text = query.fulltext();
        let expression = (!text.trim().is_empty()).then(|| snapshot.prepare_text(text));
        let mut candidates = expression
            .as_ref()
            .map(|q| snapshot.matching_streams(q))
            .transpose()?;
        for (field, value) in query.qualifiers() {
            let mut tagged = snapshot.tagged_streams(&exact_tag(field, value))?;
            if let Some(found) = &mut candidates {
                found.retain(|id, _| tagged.contains_key(id));
            } else {
                tagged.values_mut().for_each(|score| *score = 0.0);
                candidates = Some(tagged);
            }
        }
        let candidates = match candidates {
            Some(found) => found,
            None => snapshot.streams().map(|id| (id, 0.0)).collect(),
        };
        let keep = offset.saturating_add(limit);
        let mut total = 0;
        let mut hits = Vec::new();
        let order = |a: &(f32, usize, SessionHit), b: &(f32, usize, SessionHit)| {
            b.0.total_cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.latest_input_ms.cmp(&a.2.latest_input_ms))
                .then_with(|| a.2.source.cmp(&b.2.source))
        };
        for (id, score) in candidates {
            let mut doc: SessionDocument =
                snapshot_get(snapshot, id, META)?.context("missing Ledger session metadata")?;
            let mut keys = BTreeSet::new();
            if let Some(expression) = &expression {
                snapshot.visit_stream(expression, id, |key| {
                    if let Some(k) = key.strip_prefix("input/") {
                        keys.insert(k.to_owned());
                    } else if let Some(k) = key.strip_prefix("class/") {
                        keys.insert(k.to_owned());
                        if let Some(class) = snapshot_get(snapshot, id, key)? {
                            doc.classifications.insert(k.into(), class);
                        }
                    }
                    Ok(())
                })?;
            }
            if query.has_topic_filter() {
                for k in snapshot.keys(id, "class/")? {
                    if let Some(class) = snapshot_get(snapshot, id, &k)? {
                        doc.classifications
                            .insert(k["class/".len()..].into(), class);
                    }
                }
            }
            let latest: Option<(Option<i64>, String)> = snapshot_get(snapshot, id, LATEST)?;
            if include_latest || expression.is_none() {
                if let Some((_, key)) = &latest {
                    keys.insert(key.clone());
                }
            }
            let inputs = keys.into_iter().map(|key| -> Result<_> {
                let input: CollectedInput = snapshot_get(snapshot, id, &format!("input/{key}"))?
                    .context("missing indexed user input")?;
                Ok((key, input))
            });
            if let Some((rank, mut hit)) = doc.rank_inputs(&query, inputs)? {
                if let Some(key) = &hit.input_id {
                    hit.keywords =
                        snapshot_get::<Classification>(snapshot, id, &format!("class/{key}"))?
                            .map(|c| c.keywords);
                }

                hit.latest_input_ms = latest.and_then(|(time, _)| time);
                total += 1;
                hits.push((score, rank, hit));
                if keep > 0 && hits.len() > keep.saturating_mul(2) {
                    hits.select_nth_unstable_by(keep, order);
                    hits.truncate(keep);
                }
            }
        }
        hits.sort_by(order);
        Ok((
            total,
            hits.into_iter()
                .skip(offset)
                .take(limit)
                .map(|(_, _, hit)| hit)
                .collect(),
        ))
    }


}


