//! Standard content and browsing-configuration I-trees for the Station Idea Explorer.
use super::{save_json, ColumbusStore};
use anyhow::{ensure, Result};
use polar_ideacave::{parse_idea, Limits};
use polar_station_session::discovery::{SessionDocument, SessionHit};
use polar_ideacave_runtime::compact_documents::MemberAncestry;
use uuid::Uuid;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const CONTAINS: &str = "polar.contains.v1";
const GROUP: &str = "polar.columbus.group.v1";
const SESSION: &str = "polar.columbus.session.v1";

pub(super) type Nodes = BTreeMap<String, Value>;

fn uuid(key: &str) -> String {
    polar_station_session::discovery::columbus_node_uuid(key).to_string()
}

fn node(key: &str, kind: &str, properties: Value) -> Value {
    json!({"uuid":uuid(key),"type":kind,"properties":properties,"relations":{}})
}
fn relation(target: Value, kind: &str) -> Value {
    json!({"relation":kind,"target":target,"properties":{}})
}
pub(super) fn link(nodes: &mut Nodes, parent: &str, slot: &str, child: &str, kind: &str) {
    nodes.get_mut(parent).expect("existing parent")["relations"][slot] =
        relation(json!({"kind":"local","node":child}), kind);
}
pub(super) fn tree(root: &str, nodes: Nodes) -> Value {
    json!({"schema":"polar.ideacave.itree.v1","root":root,"nodes":nodes})
}
const VIEWS: [(&str, &str); 3] = [("topics", "Topics"), ("repos", "Repo"), ("hosts", "Host")];
fn configuration() -> Value { configuration_for(&VIEWS) }
pub(super) fn configuration_for(views: &[(&str, &str)]) -> Value {
    let mut nodes = Nodes::new();
    nodes.insert(
        "configuration".into(),
        node(
            "configuration",
            "polar.document.group.v1",
            json!({"title":"Columbus"}),
        ),
    );
    nodes.insert("organization".into(),node("organization","polar.explorer.organization.v1",json!({"title":"Browse hierarchy","algorithm":"breadth_first","relation_policy":[{"direction":"outgoing","relation":CONTAINS}]})));
    nodes.insert(
        "groups".into(),
        node(
            "groups",
            "polar.explorer.grouping.v1",
            json!({"title":"Session groups","algorithm":"semantic_anchors","anchor_node_types":[GROUP]}),
        ),
    );
    for (order, (key, title)) in views.iter().copied().enumerate() {
        let view = format!("view-{key}");
        let roots = format!("root-{key}");
        let mut entry = node(&roots, "polar.explorer.root.v1", json!({"title":title}));
        entry["relations"]["root-00"] =
            relation(json!({"kind":"object","uuid":uuid(key)}), "polar.uses.v1");
        nodes.insert(roots.clone(), entry);
        nodes.insert(view.clone(),node(&view,"polar.explorer.view.v1",json!({"title":title,"role":"business-perspective","order":order,"business_question":format!("Find sessions by {title}")})));
        link(&mut nodes, "configuration", &view, &view, CONTAINS);
        for (slot, target) in [
            ("root", roots.as_str()),
            ("organization", "organization"),
            ("grouping", "groups"),
        ] {
            link(&mut nodes, &view, slot, target, "polar.uses.v1");
        }
    }
    tree("configuration", nodes)
}

fn add_group(
    nodes: &mut Nodes,
    parent: &str,
    dimension: &str,
    value: Option<&str>,
    fallback: &str,
) -> String {
    group_at_rank(nodes, parent, dimension, value, fallback, None)
}

fn group_at_rank(
    nodes: &mut Nodes,
    parent: &str,
    dimension: &str,
    value: Option<&str>,
    fallback: &str,
    rank: Option<usize>,
) -> String {
    let identity = serde_json::to_string(&(parent, dimension, value)).expect("string tuple");
    let key = uuid(&identity);
    if let std::collections::btree_map::Entry::Vacant(entry) = nodes.entry(key.clone()) {
        entry.insert(node(
            &key,
            GROUP,
            json!({"title":value.unwrap_or(fallback)}),
        ));
        let slot = rank
            .map(|i| format!("group-{i:08}"))
            .unwrap_or_else(|| key.clone());
        link(nodes, parent, &slot, &key, CONTAINS);
    }
    key
}

fn roots() -> Nodes {
    let mut nodes = Nodes::new();
    nodes.insert(
        "columbus".into(),
        node(
            "columbus",
            "polar.document.group.v1",
            json!({"title":"Columbus Sessions"}),
        ),
    );
    for (key, title) in VIEWS {
        nodes.insert(key.into(), node(key, GROUP, json!({"title":title})));
        link(&mut nodes, "columbus", key, key, CONTAINS);
    }
    nodes
}

fn add_session(nodes: &mut Nodes, key: &str, doc: &SessionDocument) {
    let keywords: BTreeSet<_> = doc
        .classifications
        .values()
        .flat_map(|v| v.keywords.iter())
        .collect();
    nodes.insert(key.to_owned(),node(key,SESSION,json!({"title":doc.title,"host":doc.host,"repo":doc.repo,"project":doc.project,"path":doc.path,"source":doc.source,"keywords":keywords})));
    for (root, value, fallback) in [
        ("repos", doc.repo.as_deref(), "Unknown repo"),
        ("hosts", Some(doc.host.as_str()), "Unknown host"),
    ] {
        let group = add_group(nodes, root, root, value, fallback);
        link(nodes, &group, key, key, CONTAINS);
    }
    let paths: BTreeSet<_> = doc
        .classifications
        .values()
        .flat_map(|v| &v.topics)
        .collect();
    if paths.is_empty() {
        let group = add_group(nodes, "topics", "topic", None, "Uncategorized");
        link(nodes, &group, key, key, CONTAINS);
    }
    for path in paths {
        let mut parent = "topics".to_owned();
        for topic in path {
            parent = add_group(nodes, &parent, "topic", Some(topic), "");
        }
        link(nodes, &parent, key, key, CONTAINS);
    }
}


/// Keep identity references resolvable across files even when the Host has thousands of sessions.
fn shards(mut nodes: Nodes) -> Vec<Value> {
    let main = nodes.remove_entry("columbus").expect("content root");
    let mut all = std::iter::once(main).chain(nodes);
    let mut files = Vec::new();
    loop {
        let mut chunk: Nodes = all.by_ref().take(1000).collect();
        if chunk.is_empty() {
            break;
        }
        let root = if files.is_empty() {
            "columbus".to_owned()
        } else {
            chunk.keys().next().unwrap().clone()
        };
        let members: BTreeSet<_> = chunk.keys().cloned().collect();
        for record in chunk.values_mut() {
            for edge in record["relations"].as_object_mut().unwrap().values_mut() {
                if let Some(target) = edge["target"]["node"]
                    .as_str()
                    .filter(|key| !members.contains(*key))
                {
                    edge["target"] = json!({"kind":"object","uuid":uuid(target)});
                }
            }
        }
        files.push(tree(&root, chunk));
    }
    files
}

fn add_saved_perspective(
    nodes: &mut Nodes,
    session_keys: &BTreeMap<Uuid, (String, String)>,
    tree_id: Uuid,
    tree: MemberAncestry,
) -> (String, String) {
    let group_key = |id| uuid(&format!("saved-{tree_id}-{id}"));
    let root = group_key(tree_id);
    let title = tree.title;
    nodes.insert(
        root.clone(),
        node(&root, GROUP, json!({"title":title,"tree_uuid":tree_id})),
    );
    link(nodes, "columbus", &root, &root, CONTAINS);
    for (id, title) in tree.groups {
        if id != tree_id {
            let key = group_key(id);
            nodes.insert(
                key.clone(),
                node(
                    &key,
                    GROUP,
                    json!({"title":title,"tree_uuid":tree_id,"topic_uuid":id}),
                ),
            );
        }
    }
    let mut assigned = BTreeSet::new();
    for (parent, slot, child) in tree.edges {
        let target = if let Some((key, _)) = session_keys.get(&child) {
            if parent == tree_id {
                continue;
            }
            assigned.insert(child);
            key.clone()
        } else {
            group_key(child)
        };
        link(nodes, &group_key(parent), &slot, &target, CONTAINS);
    }
    let mut unclassified = None;
    for (id, (key, slot)) in session_keys {
        if !assigned.contains(id) {
            let group = unclassified.get_or_insert_with(|| {
                add_group(nodes, &root, "unclassified", None, "Unclassified")
            });
            link(nodes, group, slot, key, CONTAINS);
        }
    }
    (root, title)
}

impl ColumbusStore {
    /// Materialize only when a client opens the Explorer. The source documents remain authoritative.
    pub async fn explorer(
        &self,
        query: String,
        sources: Option<Vec<polar_station_session::discovery::SessionSource>>,
    ) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        if let Some(sources) = sources {
            let hits = if sources.is_empty() { Vec::new() } else {
                self.access(move |_, archive| {
                    let mut seen = BTreeSet::new();
                    let mut hits = Vec::new();
                    let query = polar_station_session::discovery::SessionQuery::new("");
                    for source in sources {
                        if !seen.insert(source.uuid()) { continue; }
                        let Some(doc) = archive.metadata(source.uuid())? else { continue; };
                        hits.extend(doc.ranked_find(&query).map(|(_, hit)| hit));
                    }
                    Ok(hits)
                }).await?
            };
            return self.result_explorer(hits, String::new()).await;
        }
        let snapshot=self.access(move |dir,archive|{
            let root = dir.parent().expect("sessions directory");
            let mut files = BTreeMap::new();
            let mut nodes=roots();
            let mut all=Vec::new();
            for id in archive.streams() {
                let doc=archive.browse_metadata(id)?;
                let key=doc.source.key();
                add_session(&mut nodes,&key,&doc);
                all.push(uuid(&key));
            }
            for (i, content) in shards(nodes).into_iter().enumerate() {
                let path = if i == 0 {
                    "topics.itree.json".into()
                } else {
                    format!("topics-{i}.itree.json")
                };
                let file = root.join(&path);
                let bytes = serde_json::to_vec(&content)?;
                parse_idea(&bytes, &Limits::default())?;
                if std::fs::read(&file).ok().as_ref() != Some(&bytes) {
                    save_json(&file, &content)?;
                }
                files.insert(path,content);
            }
            let config = configuration();
            let path = root.join("browsing.itree.json");
            let bytes = serde_json::to_vec(&config)?;
            parse_idea(&bytes, &Limits::default())?;
            if std::fs::read(&path).ok().as_ref() != Some(&bytes) {
                save_json(&path, &config)?;
            }
            let filtered=!query.trim().is_empty();
            let matches=if filtered {
                archive.search(polar_station_session::discovery::SessionQuery::new(&query),0,usize::MAX)?.1
                    .into_iter().map(|hit|hit.source.uuid().to_string()).collect()
            } else {all};
            Ok(serde_json::to_string(&json!({"files":files,"configuration":config,"matches":matches,"filtered":filtered}))?)
        }).await?;
        self.cache_projection(snapshot)
    }

    pub async fn review_explorer(
        &self,
        id: &str,
    ) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        let polar_station_protocol::columbus::ColumbusResult::Answer { hits, display, .. } =
            self.restore_view(id)?
        else {
            anyhow::bail!("invalid Columbus view")
        };
        self.result_explorer(hits, display.perspective).await
    }

    pub(super) async fn result_explorer(
        &self,
        hits: Vec<SessionHit>,
        perspective: String,
    ) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        let trees = self.result_trees(&hits).await?;
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let (nodes, config, matches) = Self::result_nodes(hits, trees, &perspective);
            store.cache_result_documents(nodes, config, matches)
        })
        .await?
    }

    async fn result_trees(&self, hits: &[SessionHit]) -> Result<BTreeMap<Uuid, MemberAncestry>> {
        self.current_ancestry(hits.iter().map(|hit|hit.source.uuid()).collect()).await
    }

    pub(super) async fn review_result_page(&self, id: &str) -> Result<super::PublishedPage> {
        let polar_station_protocol::columbus::ColumbusResult::Answer { hits, display, .. } =
            self.restore_view(id)?
        else {
            anyhow::bail!("Invalid Columbus view");
        };
        self.build_result_page(hits, display.perspective).await
    }

    pub(super) async fn build_result_page(&self, hits: Vec<SessionHit>, perspective: String) -> Result<super::PublishedPage> {
        let trees = self.result_trees(&hits).await?;
        tokio::task::spawn_blocking(move || {
            let (nodes, config, matches) = Self::result_nodes(hits, trees, &perspective);
            let page = polar_ideacave_presentation::result_page::ResultPage::from_resolved_nodes(
                "columbus", nodes, config, matches,
            )
            .map_err(anyhow::Error::msg)?;
            super::PublishedPage::publish(|writer| {
                page.write(writer).map_err(|e| anyhow::anyhow!("{e}"))
            })
        })
        .await?
    }

    pub async fn publish_result_page(
        &self,
        id: &str,
    ) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        self.publish_page_ticket(self.review_result_page(id).await?).await
    }

    pub(super) async fn publish_page_ticket(&self, page: super::PublishedPage) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        let page = std::sync::Arc::new(page);
        let size = page.as_ref().as_ref().len();
        let content = page.clone();
        let digest = tokio::task::spawn_blocking(move || {
            format!("{:x}", Sha256::digest(content.as_ref().as_ref()))
        })
        .await?;
        let ticket = polar_identity::generation::new_uuid_v4();
        let mut cache = self.pages.lock().expect("result pages");
        if cache.len() >= 4 {
            cache.pop_front();
        }
        cache.push_back((ticket, page));
        Ok(
            polar_station_protocol::columbus::ColumbusResult::ResultPage {
                ticket,
                size,
                digest,
            },
        )
    }
    pub async fn deliver_result_page(
        &self,
        ticket: Uuid,
        socket: std::os::unix::net::UnixStream,
        prefer_handle: bool,
    ) -> Result<bool> {
        let page = self
            .published_result_page(ticket)
            .ok_or_else(|| anyhow::anyhow!("Explorer result page expired"))?;
        let received =
            tokio::task::spawn_blocking(move || page.deliver(&socket, prefer_handle)).await??;
        if received {
            self.pages
                .lock()
                .expect("result pages")
                .retain(|(id, _)| *id != ticket);
        }
        Ok(received)
    }

    fn published_result_page(&self, ticket: Uuid) -> Option<std::sync::Arc<super::PublishedPage>> {
        self.pages
            .lock()
            .ok()?
            .iter()
            .find(|(key, _)| *key == ticket)
            .map(|(_, p)| p.clone())
    }

    fn result_nodes(hits: Vec<SessionHit>, trees:BTreeMap<Uuid,MemberAncestry>, perspective: &str) -> (Nodes,Value,Vec<String>) {
        let mut nodes = roots();
        let perspective = perspective.trim();
        let title = if perspective.is_empty() { "Topics" } else { perspective };
        let mut views = vec![
            ("topics".to_owned(), title.to_owned()),
            ("hosts".into(), "Host".into()),
            ("repos".into(), "Repo".into()),
        ];
        let mut session_keys = BTreeMap::new();
        let mut matches = Vec::with_capacity(hits.len());
        for (rank, hit) in hits.into_iter().enumerate() {
            let key = hit.source.key();
            let slot = format!("session-{rank:08}");
            for path in hit.topic_paths() {
            let mut parent = "topics".to_owned();
            if path.is_empty() {
                parent = group_at_rank(
                    &mut nodes,
                    &parent,
                    "topic",
                    None,
                    "Uncategorized",
                    Some(rank),
                );
            }
            for topic in path {
                parent = group_at_rank(&mut nodes, &parent, "topic", Some(topic), "", Some(rank));
            }
            link(&mut nodes, &parent, &slot, &key, CONTAINS);
            }
            let host = group_at_rank(&mut nodes, "hosts", "host", Some(&hit.host), "", Some(rank));
            let repo = group_at_rank(
                &mut nodes,
                "repos",
                "repo",
                hit.repo.as_deref(),
                "No repo",
                Some(rank),
            );
            for group in [&host, &repo] {
                link(&mut nodes, group, &slot, &key, CONTAINS);
            }
            let session_id = hit.source.uuid();
            session_keys.insert(session_id, (key.clone(), slot));
            matches.push(session_id.to_string());
            nodes.insert(key.clone(),node(&key,SESSION,json!({"title":hit.title,"host":hit.host,"project":hit.project,
                "repo":hit.repo,"path":hit.path,"source":hit.source,"rank":rank,"reason":hit.reason,
                "input_id":hit.input_id,"excerpt":hit.excerpt,"evidence":hit.evidence,"keywords":hit.keywords,
                "latest_input_ms":hit.latest_input_ms,"relevance":hit.relevance})));
        }
        if !trees.is_empty() {
            let mut names = BTreeSet::new();
            let mut repeated_names = BTreeSet::new();
            for tree in trees.values() {
                if !names.insert(tree.title.clone()) {
                    repeated_names.insert(tree.title.clone());
                }
            }
            for (tree_id, tree) in trees {
                let (key, title) = add_saved_perspective(&mut nodes, &session_keys, tree_id, tree);
                let label = if repeated_names.contains(&title) {
                    format!("Saved · {title} ({tree_id})")
                } else {
                    format!("Saved · {title}")
                };
                views.push((key, label));
            }
        }
        let views = views
            .iter()
            .map(|(key, title)| (key.as_str(), title.as_str()))
            .collect::<Vec<_>>();
        let mut config = configuration_for(&views);
        config["nodes"]["groups"]["properties"]["include_root"] = json!(false);
        config["nodes"]["groups"]["properties"]["member_node_type"] = json!(SESSION);
        (nodes,config,matches)
    }

    fn cache_result_documents(&self,nodes:Nodes,config:Value,matches:Vec<String>) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        let mut files = BTreeMap::new();
        let mut sources = BTreeMap::new();
        for (i, content) in shards(nodes).into_iter().enumerate() {
            let name = if i == 0 {
                "topics.itree.json".into()
            } else {
                format!("topics-{i}.itree.json")
            };
            let bytes = serde_json::to_vec(&content)?;
            parse_idea(&bytes, &Limits::default())?;
            sources.insert(
                name.clone(),
                json!({"sha256":format!("{:x}", Sha256::digest(&bytes)),"size_bytes":bytes.len()}),
            );
            files.insert(name, content);
        }
        self.cache_projection(serde_json::to_string(
            &json!({"files":files,"sources":sources,
            "configuration":config,"matches":matches,"filtered":true}),
        )?)
    }

    pub fn transfer_answer(&self, mut result: polar_station_protocol::columbus::ColumbusResult) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        if let polar_station_protocol::columbus::ColumbusResult::Answer { display, .. } = &mut result {
            display.result_page_version=1;
            let payload = serde_json::to_string(&result)?;
            if payload.len() > polar_station_protocol::MAX_APPLICATION_PAYLOAD_BYTES / 2 {
                return self.cache_projection(payload);
            }
        }
        Ok(result)
    }

    pub(super) fn cache_projection(&self, snapshot: String) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        let digest = format!("{:x}", Sha256::digest(snapshot.as_bytes()));
        let mut cache = self.snapshots.lock().expect("projection cache");
        if !cache.iter().any(|(id, _)| id == &digest) {
            if cache.len() >= 4 {
                cache.pop_front();
            }
            cache.push_back((digest.clone(), snapshot.into()));
        }
        drop(cache);
        self.explorer_chunk(digest, 0)
    }

    pub fn explorer_chunk(
        &self,
        digest: String,
        offset: usize,
    ) -> Result<polar_station_protocol::columbus::ColumbusResult> {
        let cache = self.snapshots.lock().expect("projection cache");
        let data = &cache
            .iter()
            .find(|(id, _)| *id == digest)
            .ok_or_else(|| anyhow::anyhow!("Columbus snapshot expired"))?
            .1;
        ensure!(
            offset < data.len() && data.is_char_boundary(offset),
            "invalid Columbus projection offset"
        );
        let mut end = offset.saturating_add(24 * 1024).min(data.len());
        while !data.is_char_boundary(end) {
            end -= 1;
        }
        Ok(polar_station_protocol::columbus::ColumbusResult::Chunk {
            digest,
            content: data[offset..end].into(),
            offset,
            next: (end < data.len()).then_some(end),
        })
    }
}


