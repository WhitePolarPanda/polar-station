//! Read current confirmed classifications at a consistent generation; search never creates a tree.
use super::{storage, ColumbusStore};
use anyhow::{Context, Result};
use polar_ideacave_ledger::Snapshot;
use polar_ideacave_runtime::{active_itree::ActiveTreeStore, compact_documents::MemberAncestry};
use polar_station_session::discovery::{columbus_node_uuid, SessionHit, SessionQuery};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type Ancestry = BTreeMap<Uuid, MemberAncestry>;
impl ColumbusStore {
    pub(super) async fn with_active_library<T: Send + 'static>(
        &self,
        create: bool,
        action: impl FnOnce(Option<&mut ActiveTreeStore>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let library = self.active_classifications.clone();
        let dir = self.directory.with_file_name("classifications");
        tokio::task::spawn_blocking(move || {
            let mut locked = library
                .lock()
                .map_err(|_| anyhow::anyhow!("Classification library unavailable"))?;
            if locked.is_none() && (create || dir.join("operations").try_exists()?) {
                *locked = Some(ActiveTreeStore::open(
                    &dir,
                    columbus_node_uuid("classification-operations"),
                )?);
            }
            let result = action(locked.as_mut());
            if locked.as_ref().is_some_and(|db| db.needs_reopen()) {
                locked.take();
            }
            result
        })
        .await?
    }
    pub(super) async fn current_ancestry(&self, ids: Vec<Uuid>) -> Result<Ancestry> {
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let legacy =
            tokio::fs::try_exists(self.directory.with_file_name("classifications").join("cas"))
                .await?;
        let requested = ids.clone();
        let (current, active_ids) = self
            .with_active_library(false, move |store| {
                let Some(store) = store else {
                    return Ok((Ancestry::new(), BTreeSet::new()));
                };
                let snapshot = store.snapshot()?;
                Ok((
                    snapshot.member_ancestry(&requested)?,
                    snapshot.trees()?.into_iter().map(|t| t.id).collect(),
                ))
            })
            .await?;
        if !legacy {
            return Ok(current);
        }
        let mut archived = self
            .with_documents(move |docs| {
                Ok(docs.member_ancestry(
                    &ids,
                    "polar.columbus.group.v1",
                    "polar.columbus.session.v1",
                    "polar.contains.v1",
                )?)
            })
            .await?;
        archived.retain(|id, _| !active_ids.contains(id));
        archived.extend(current);
        Ok(archived)
    }
    pub(super) async fn recall_confirmed(
        &self,
        text: String,
        keywords: Vec<String>,
        records: std::sync::Arc<Snapshot>,
    ) -> Result<Vec<SessionHit>> {
        let query = text.clone();
        let snapshot = self
            .with_active_library(false, |db| {
                db.map(ActiveTreeStore::search_snapshot).transpose()
            })
            .await?;
        let Some(snapshot) = snapshot else {
            return self.recall_archived(text, BTreeSet::new()).await;
        };
        let (excluded, mut hits, missing) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut labels = BTreeMap::new();
            let mut hits = Vec::new();
            let mut missing = Vec::new();
            let empty = SessionQuery::new("");
            for (id, match_) in snapshot.recall(&query, &keywords)? {
                let mut paths = Vec::new();
                for (tree, topic) in match_.topics {
                    let label = match labels.entry((tree, topic)) {
                        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::btree_map::Entry::Vacant(e) => {
                            e.insert(snapshot.relations.topic_path(tree, topic)?.join(" › "))
                        }
                    };
                    paths.push(label.clone());
                }
                paths.extend(match_.keywords.iter().map(|k| format!("Keyword · {k}")));
                let rank = (
                    match_.keywords.is_empty(),
                    match_.best_topic_rank.unwrap_or(usize::MAX),
                );
                if let Some(doc) = storage::snapshot_metadata(&records, id)? {
                    let mut hit = doc
                        .ranked_find(&empty)
                        .context("Missing session metadata")?
                        .1;
                    hit.confirmed_paths = paths;
                    hits.push((rank, id, hit));
                } else {
                    missing.push((rank, id, paths));
                }
            }
            Ok((
                snapshot
                    .relations
                    .trees()?
                    .into_iter()
                    .map(|t| t.id)
                    .collect(),
                hits,
                missing,
            ))
        })
        .await??;
        let archived = self.recall_archived(text, excluded).await?;
        if !missing.is_empty()
            && tokio::fs::try_exists(self.directory.with_file_name("classifications").join("cas"))
                .await?
        {
            hits.extend(
                self.with_documents(move |docs| {
                    let mut found = Vec::new();
                    for (rank, id, paths) in missing {
                        if let Some((_, props)) = docs.current_definitions(id)?.into_iter().next() {
                            found.push((rank, id, metadata_hit(props, paths, id)?));
                        }
                    }
                    Ok(found)
                })
                .await?,
            );
        }
        hits.sort_by_key(|(rank, id, _)| (*rank, *id));
        let mut result: Vec<_> = hits.into_iter().map(|(_, _, hit)| hit).collect();
        let mut positions: BTreeMap<_, _> = result
            .iter()
            .enumerate()
            .map(|(i, h)| (h.source.clone(), i))
            .collect();
        for hit in archived {
            if let Some(&i) = positions.get(&hit.source) {
                for path in hit.confirmed_paths {
                    if !result[i].confirmed_paths.contains(&path) {
                        result[i].confirmed_paths.push(path);
                    }
                }
            } else {
                positions.insert(hit.source.clone(), result.len());
                result.push(hit);
            }
        }
        Ok(result)
    }
}
fn metadata_hit(props: serde_json::Value, paths: Vec<String>, id: Uuid) -> Result<SessionHit> {
    #[derive(Deserialize)]
    struct Metadata {
        source: polar_station_session::discovery::SessionSource,
        title: String,
        host: String,
        path: Option<String>,
        project: Option<String>,
        repo: Option<String>,
    }
    let v: Metadata = serde_json::from_value(props)?;
    anyhow::ensure!(v.source.uuid() == id, "Confirmed session identity mismatch");
    Ok(SessionHit {
        source: v.source,
        title: v.title,
        host: v.host,
        path: v.path,
        project: v.project,
        repo_name: v.repo.as_deref().and_then(polar_station_session::discovery::repo_display_name),
        repo: v.repo,
        paraphrase: None,
        confirmed_paths: paths,
        keywords: None,
        excerpt: String::new(),
        evidence: None,
        input_id: None,
        latest_input_ms: None,
        relevance: None,
        reason: None,
        memberships: vec![], suggested_keywords: vec![], topic: Vec::new(),
    })
}


