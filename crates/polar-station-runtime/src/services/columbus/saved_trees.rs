//! Confirmed search classifications. Only Save publishes document history.
mod import;
mod filing;
mod selections;
use super::{explorer, ColumbusStore};
use anyhow::{ensure, Context, Result};
use polar_cas::{source::RequestKey, ContentRef};
use polar_ideacave_runtime::compact_documents::CompactDocuments;
use polar_station_protocol::columbus::{
    ColumbusResult, DraftMember, DraftTopic, ReviewDisplay, TreeDraft, TreeEntry,
};
use polar_station_session::discovery::{columbus_node_uuid, SessionHit, SessionSource};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

fn topic_id(tree: Uuid, path: &[String]) -> Uuid {
    columbus_node_uuid(&serde_json::to_string(&(tree, path)).expect("topic path"))
}

fn document(draft: &TreeDraft, display: &ReviewDisplay, hits: &[SessionHit]) -> Result<Value> {
    let valid = |s: &str| !s.trim().is_empty() && s.len() <= 4096;
    ensure!(
        !draft.id.is_nil()
            && valid(&draft.title)
            && valid(&draft.perspective)
            && !draft.members.is_empty(),
        "Enter a search name and perspective and select at least one session"
    );
    let topics: BTreeMap<_, _> = draft.topics.iter().map(|t| (t.id, t)).collect();
    ensure!(topics.len() == draft.topics.len(), "Duplicate topic");
    let by_source: BTreeMap<_, _> = hits.iter().map(|h| (&h.source, h)).collect();
    let mut nodes = explorer::Nodes::new();
    nodes.insert("columbus".into(),json!({"uuid":draft.id,"type":"polar.columbus.group.v1","properties":{
        "title":draft.title,"question":display.question,"conditions":display.conditions,"perspective":draft.perspective},"relations":{}}));
    for topic in &draft.topics {
        ensure!(
            valid(&topic.title)
                && topic.explanation.len() <= 4096
                && !topic.id.is_nil()
                && topic.id != draft.id,
            "Invalid topic"
        );
        let mut seen = BTreeSet::new();
        let mut current = Some(topic.id);
        while let Some(id) = current {
            ensure!(seen.len() < 64 && seen.insert(id), "Topic hierarchy contains a cycle or exceeds the depth limit");
            current = topics.get(&id).context("Parent topic not found")?.parent;
        }
        nodes.insert(
            topic.id.to_string(),
            json!({"uuid":topic.id,"type":"polar.columbus.group.v1","properties":{
            "title":topic.title,"description":topic.explanation},"relations":{}}),
        );
    }
    let parent_key = |id: Option<Uuid>| {
        id.map(|v| v.to_string())
            .unwrap_or_else(|| "columbus".into())
    };
    for (rank, t) in draft.topics.iter().enumerate() {
        explorer::link(
            &mut nodes,
            &parent_key(t.parent),
            &format!("topic-{rank:08}"),
            &t.id.to_string(),
            explorer::CONTAINS,
        );
    }
    let mut selected = BTreeSet::new();
    for (rank, m) in draft.members.iter().enumerate() {
        let hit = by_source.get(&m.source).context("Session is outside this search")?;
        ensure!(
            selected.insert(&m.source) && m.topic.is_none_or(|id| topics.contains_key(&id)),
            "Invalid topic assignment"
        );
        let key = m.source.key();
        let parent = parent_key(m.topic);
        nodes.insert(key.clone(),json!({"uuid":m.source.uuid(),"type":"polar.columbus.session.v1","properties":{
            "title":hit.title,"source":m.source,"host":hit.host,"project":hit.project,"repo":hit.repo,"path":hit.path},"relations":{}}));
        let slot = format!("session-{rank:08}");
        explorer::link(&mut nodes, &parent, &slot, &key, explorer::CONTAINS);
        let mut at = m.topic;
        let mut path = Vec::new();
        while let Some(id) = at {
            let t = topics[&id];
            path.push(t.title.clone());
            at = t.parent;
        }
        path.reverse();
        nodes.get_mut(&key).context("Session not found")?["properties"]["classification"] = json!(path);

        nodes.get_mut(&parent).context("Topic not found")?["relations"][&slot]["properties"] = json!({
            "rank":rank,"recommended_path":hit.topic,"input_id":hit.input_id,"reason":hit.reason,"provenance":if path==hit.topic {"accepted"} else {"user"}});
    }
    Ok(explorer::tree("columbus", nodes))
}

impl ColumbusStore {
    fn saved_view(&self, view: &str) -> Result<(ReviewDisplay, Vec<SessionHit>)> {
        let ColumbusResult::Answer { display, hits, .. } = self.restore_view(view)? else {
            anyhow::bail!("Search has expired")
        };
        Ok((*display, hits))
    }

    pub fn tree_draft(&self, view: &str, sources: Vec<SessionSource>) -> Result<ColumbusResult> {
        let (display, hits) = self.saved_view(view)?;
        let wanted: BTreeSet<_> = sources.iter().collect();
        let mut draft = TreeDraft {
            result_name: None,
            sequence: 0, targets: vec![],
            id: polar_identity::generation::new_uuid_v7(),
            title: if display.title.trim().is_empty() { display.question.clone() } else { display.title.clone() },
            perspective: if display.perspective.is_empty() {
                "Topics".into()
            } else {
                display.perspective
            },
            topics: vec![],
            members: vec![],
        };
        let mut seen = BTreeSet::new();
        for hit in hits.iter().filter(|h| wanted.contains(&h.source)) {
            let mut assignments = Vec::new();
            for topic_path in hit.topic_paths() {
                let mut parent = None;
                for (i, title) in topic_path.iter().enumerate() {
                    let path = &topic_path[..=i];
                    let id = topic_id(draft.id, path);
                    if seen.insert(id) {
                        let explanation = display
                            .topic_notes
                            .iter()
                            .find(|n| n.path == path)
                            .map(|n| n.explanation.clone())
                            .unwrap_or_default();
                        draft.topics.push(DraftTopic {
                            order: draft.topics.len() as u64,
                            id,
                            parent,
                            title: title.clone(),
                            explanation,
                        });
                    }
                    parent = Some(id);
                }
                if let Some(id) = parent { assignments.push(id); }
            }
            let mut assignments = assignments.into_iter();
            draft.members.push(DraftMember {
                source: hit.source.clone(),
                title: hit.title.clone(),
                topic: assignments.next(),
                additional_topics: assignments.collect(),
                keywords: hit.suggested_keywords.clone(),
            });
        }
        ensure!(
            !wanted.is_empty() && draft.members.len() == wanted.len(),
            "Selected session is outside these results"
        );
        Ok(ColumbusResult::Draft {
            view_id: view.into(),
            question: display.question,
            base: None,
            draft: Box::new(draft),
        })
    }

    pub(super) async fn with_documents<T: Send + 'static>(
        &self,
        f: impl FnOnce(&CompactDocuments) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let root = self.directory.with_file_name("classifications");
        let library = self.classifications.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = library
                .lock()
                .map_err(|_| anyhow::anyhow!("Topic library unavailable"))?;
            if guard.is_none() {
                *guard = Some(CompactDocuments::open(
                    &root,
                    columbus_node_uuid("saved-searches"),
                )?);
            }
            f(guard.as_ref().expect("opened document library"))
        })
        .await?
    }

    pub(super) async fn recall_archived(&self, text: String, excluded:BTreeSet<Uuid>) -> Result<Vec<SessionHit>> {
        if !tokio::fs::try_exists(self.directory.with_file_name("classifications").join("cas")).await? {
            return Ok(Vec::new());
        }
        self.with_documents(move |docs| {
            let mut hits: Vec<SessionHit> = Vec::new();
            let mut positions = BTreeMap::<SessionSource, usize>::new();
            for (title, node) in docs.current_members_matching_except(&text, "polar.columbus.group.v1",
                "polar.columbus.session.v1", "polar.contains.v1",&excluded)? {
                let props = &node.properties;
                let source = serde_json::from_value::<SessionSource>(props["source"].clone())?;
                let mut path = vec![title.as_str()];
                path.extend(props["classification"].as_array().into_iter().flatten().filter_map(Value::as_str));
                let label = path.join(" › ");
                if let Some(&i) = positions.get(&source) {
                    if !hits[i].confirmed_paths.contains(&label) { hits[i].confirmed_paths.push(label); }
                    continue;
                }
                positions.insert(source.clone(), hits.len());
                hits.push(SessionHit {
                    source, title: node.title().to_owned(), host: props["host"].as_str().context("Missing session host")?.into(),
                    paraphrase: None, repo_name: props["repo"].as_str().and_then(polar_station_session::discovery::repo_display_name),
                    repo: props["repo"].as_str().map(String::from), project: props["project"].as_str().map(String::from),
                    path: props["path"].as_str().map(String::from), excerpt: String::new(), evidence: None,
                    input_id: None, keywords: None, latest_input_ms: None, reason: None, relevance: None,
                    memberships: vec![], suggested_keywords: vec![], topic: Vec::new(), confirmed_paths: vec![label],
                });
            }
            Ok(hits)
        }).await
    }

    pub(super) async fn confirmed_paths(
        &self,
        sources: Vec<SessionSource>,
    ) -> Result<BTreeMap<String, Vec<String>>> {
        let keys: BTreeMap<_, _> = sources.into_iter().map(|s| (s.uuid(), s.key())).collect();
        let ancestry = self
            .current_ancestry(keys.keys().copied().collect())
            .await?;
        let mut paths = BTreeMap::<String, BTreeSet<String>>::new();
        for (tree, branch) in ancestry {
            let mut parents = BTreeMap::<Uuid, Vec<Uuid>>::new();
            for (parent, _, child) in branch.edges {
                parents.entry(child).or_default().push(parent);
            }
            for (object, groups) in &parents {
                let Some(key) = keys.get(object) else {
                    continue;
                };
                for group in groups {
                    let mut at = *group;
                    let mut labels = Vec::new();
                    let mut seen = BTreeSet::new();
                    while at != tree && seen.insert(at) {
                        let label = branch.groups.get(&at).context("Missing topic title")?;
                        labels.push(label.as_str());
                        at = *parents
                            .get(&at)
                            .and_then(|p| p.first())
                            .context("Missing topic parent")?;
                    }
                    labels.push(branch.title.as_str());
                    labels.reverse();
                    paths
                        .entry(key.clone())
                        .or_default()
                        .insert(labels.join(" › "));
                }
            }
        }
        Ok(paths
            .into_iter()
            .map(|(s, v)| (s, v.into_iter().collect()))
            .collect())
    }

    pub async fn save_tree(
        &self,
        view: &str,
        draft: TreeDraft,
        base: Option<ContentRef>,
        request: String,
    ) -> Result<ColumbusResult> {
        let (display, hits) = self.saved_view(view)?;
        self.with_documents(move |docs| {
            let bytes = serde_json::to_vec(&document(&draft, &display, &hits)?)?;
            let saved = docs.save(&bytes, base, RequestKey::new(request)?)?;
            Ok(ColumbusResult::Saved {
                entry: TreeEntry {
                    tree: saved.subject,
                    title: draft.title,
                    revision: saved.revision,
                    height: saved.height,
                },
            })
        })
        .await
    }

    pub async fn saved_trees(&self, history: Option<(Uuid, usize)>) -> Result<ColumbusResult> {
        let active = if history.is_none() {
            self.with_active_library(false, |db| {
                let Some(db) = db else { return Ok(Vec::new()) };
                Ok(db.snapshot()?.trees()?.into_iter().map(|t| polar_station_protocol::columbus::ActiveTreeEntry {
                    tree: t.id, title: t.title, sequence: t.sequence
                }).collect())
            }).await?
        } else { Vec::new() };
        if !tokio::fs::try_exists(self.directory.with_file_name("classifications").join("cas")).await? {
            return Ok(ColumbusResult::Trees { entries: vec![], active, more: false });
        }
        self.with_documents(move |docs| {
            let (refs, more) = if let Some((tree, offset)) = history {
                let versions = docs.versions(tree, offset)?;
                (
                    versions
                        .entries
                        .into_iter()
                        .map(|v| (tree, v.revision, v.height))
                        .collect::<Vec<_>>(),
                    versions.truncated,
                )
            } else {
                let mut refs = Vec::new();
                for head in docs.heads()? {
                    let tree = head.subject.parse()?;
                    let version = docs
                        .versions(tree, 0)?
                        .entries
                        .into_iter()
                        .find(|v| v.revision == head.revision)
                        .context("Current version missing")?;
                    refs.push((tree, head.revision, version.height));
                }
                (refs, false)
            };
            let mut entries = Vec::new();
            for (tree, revision, height) in refs {
                let value: Value = serde_json::from_slice(&docs.load(&revision)?)?;
                entries.push(TreeEntry {
                    tree,
                    revision,
                    height,
                    title: value["nodes"]["columbus"]["properties"]["title"]
                        .as_str()
                        .context("Tree name missing")?
                        .into(),
                });
            }
            Ok(ColumbusResult::Trees { entries, active, more })
        })
        .await
    }

    pub async fn edit_saved(&self, revision: ContentRef) -> Result<ColumbusResult> {
        let base = revision.clone();
        let value: Value = self
            .with_documents(move |docs| Ok(serde_json::from_slice(&docs.load(&revision)?)?))
            .await?;
        let nodes = value["nodes"].as_object().context("Topic tree nodes missing")?;
        let root = &nodes["columbus"];
        let props = &root["properties"];
        let field = |v: &Value, k: &str| v[k].as_str().map(String::from).context("Topic tree property missing");
        let question = field(props, "question")?;
        let mut draft = TreeDraft {
            result_name: None,
            sequence: 0, targets: vec![],
            id: serde_json::from_value(root["uuid"].clone())?,
            title: field(props, "title")?,
            perspective: field(props, "perspective")?,
            topics: vec![],
            members: vec![],
        };
        let mut topics = BTreeMap::new();
        let mut members = BTreeMap::new();
        for (parent_key, parent) in nodes {
            let parent_id = if parent_key == "columbus" {
                None
            } else {
                Some(serde_json::from_value(parent["uuid"].clone())?)
            };
            for (slot, edge) in parent["relations"].as_object().context("Invalid topic relation")? {
                let key = edge["target"]["node"]
                    .as_str()
                    .context("Topic relation target missing")?;
                let node = nodes.get(key).context("Invalid topic reference")?;
                let p = &node["properties"];
                if slot.starts_with("topic-") {
                    topics.insert(
                        slot,
                        DraftTopic {
                            order: 0,
                            id: serde_json::from_value(node["uuid"].clone())?,
                            parent: parent_id,
                            title: field(p, "title")?,
                            explanation: field(p, "description")?,
                        },
                    );
                } else if slot.starts_with("session-") {
                    let r = &edge["properties"];
                    let hit: SessionHit = serde_json::from_value(
                        json!({"source":p["source"],"title":p["title"],"host":p["host"],
                        "project":p["project"],"repo":p["repo"],"path":p["path"],"input_id":r["input_id"],"reason":r["reason"],
                        "topic":r.get("recommended_path").unwrap_or(&p["classification"]),"excerpt":"","latest_input_ms":null}),
                    )?;
                    members.insert(
                        slot,
                        (
                            DraftMember {
                                source: hit.source.clone(),
                                title: hit.title.clone(),
                                topic: parent_id,
                                additional_topics: vec![], keywords: vec![],
                            },
                            hit,
                        ),
                    );
                }
            }
        }
        draft.topics = topics.into_values().collect();
        let (assigned, hits): (Vec<_>, Vec<_>) = members.into_values().unzip();
        draft.members = assigned;
        let view_id = polar_identity::generation::new_uuid_v7().to_string();
        let count = hits.len();
        self.remember_view(&ColumbusResult::Answer {
            answer: String::new(),
            search_id: view_id.clone(),
            view_id: view_id.clone(),
            filters: vec![],
            display: Box::new(ReviewDisplay {
                question: question.clone(),
                conditions: serde_json::from_value(props["conditions"].clone())?,
                ..Default::default()
            }),
            narrowed: false,
            batch: 0,
            reviewed: count,
            total: count,
            hits,
        });
        Ok(ColumbusResult::Draft {
            draft: Box::new(draft),
            view_id,
            question,
            base: Some(base),
        })
    }

    pub async fn saved_explorer(&self, revision: ContentRef) -> Result<ColumbusResult> {
        let bundle=self.with_documents(move |docs| {
            let value:Value=serde_json::from_slice(&docs.load(&revision)?)?;
            let root=&value["nodes"]["columbus"];
            let name=root["properties"]["perspective"].as_str().context("Tree perspective missing")?;
            let mut config=explorer::configuration_for(&[("columbus",name)]);
            config["nodes"]["root-columbus"]["relations"]["root-00"]["target"]["uuid"]=root["uuid"].clone();
            let matches:Vec<_>=value["nodes"].as_object().context("Tree nodes missing")?.values().filter(|v|v["type"]=="polar.columbus.session.v1").map(|v|v["uuid"].clone()).collect();
            Ok(serde_json::to_string(&json!({"files":{"topics.itree.json":value},"configuration":config,"matches":matches,"filtered":true}))?)
        }).await?;
        self.cache_projection(bundle)
    }
}


