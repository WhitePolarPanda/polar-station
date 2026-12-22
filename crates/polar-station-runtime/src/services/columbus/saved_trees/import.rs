//! Convert one explicitly selected, accepted Columbus revision into confirmed deltas.
use super::{columbus_node_uuid, ColumbusStore};
use anyhow::{bail, ensure, Context, Result};
use polar_cas::ContentRef;
use polar_ideacave::{parse_idea, IdeaTree, Limits, Reference};
use polar_ideacave_runtime::active_itree::{Edit, EditBatch, Location, Topic};
use polar_station_session::discovery::SessionSource;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const GROUP: &str = "polar.columbus.group.v1";
const SESSION: &str = "polar.columbus.session.v1";

fn string<'a>(properties: &'a BTreeMap<String, Value>, key: &str) -> Result<&'a str> {
    properties
        .get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("Missing classification {key}"))
}
fn convert(tree: &IdeaTree, revision: &ContentRef) -> Result<EditBatch> {
    let root = tree.root_node();
    ensure!(root.type_id() == GROUP, "Unsupported classification root");
    let tree_id = root.uuid().context("Missing tree UUID")?;
    let title = string(root.properties(), "title")?;
    let perspective = string(root.properties(), "perspective")?;
    let mut edits = vec![Edit::CreateTree {
        title: title.into(),
        perspective: perspective.into(),
    }];
    let mut visited = BTreeSet::from([tree.root().to_owned()]);
    let mut selected = BTreeMap::new();
    let mut assignments = BTreeMap::<(Uuid, Uuid), (u64, String, Vec<Value>)>::new();
    let mut parents = vec![tree.root()];
    while let Some(key) = parents.pop() {
        let node = tree.node(key).context("Missing classification node")?;
        let parent = node.uuid().context("Missing parent UUID")?;
        for (index, (slot, edge)) in node.relations().iter().enumerate() {
            ensure!(
                edge.relation == "polar.contains.v1",
                "Unsupported relation in {key}/{slot}"
            );
            let Reference::Local { node: child_key } = &edge.target else {
                bail!("External classification target in {key}/{slot}")
            };
            let child = tree
                .node(child_key)
                .context("Missing classification child")?;
            let id = child.uuid().context("Missing child UUID")?;
            let props = child.properties();
            let order = edge
                .properties
                .get("rank")
                .and_then(Value::as_u64)
                .or_else(|| slot.split_once('-').and_then(|(_, n)| n.parse().ok()))
                .unwrap_or(index as u64);
            match child.type_id() {
                GROUP => {
                    ensure!(
                        visited.insert(child_key.clone()),
                        "Repeated topic in {key}/{slot}"
                    );
                    edits.push(Edit::CreateTopic {
                        topic: Topic {
                            id,
                            location: Location {
                                parent: (parent != tree_id).then_some(parent),
                                order,
                            },
                            title: string(props, "title")?.into(),
                            description: string(props, "description")?.into(),
                        },
                    });
                    parents.push(child_key);
                }
                SESSION => {
                    let source: SessionSource = serde_json::from_value(
                        props
                            .get("source")
                            .context("Missing session source")?
                            .clone(),
                    )?;
                    ensure!(
                        source.uuid() == id && child.relations().is_empty(),
                        "Unsupported session in {key}/{slot}"
                    );
                    if let Some(old) = selected.insert(id, child_key.as_str()) {
                        ensure!(
                            old == child_key,
                            "Session UUID names multiple legacy records"
                        );
                    } else {
                        edits.push(Edit::SelectObject { object: id, order });
                        if let Some(values) = props.get("keywords") {
                            for value in values.as_array().context("Invalid confirmed keywords")? {
                                edits.push(Edit::ConfirmKeyword {
                                    object: id,
                                    display: value
                                        .as_str()
                                        .context("Invalid confirmed keyword")?
                                        .into(),
                                });
                            }
                        }
                    }
                    visited.insert(child_key.clone());
                    if parent != tree_id {
                        let reason = edge
                            .properties
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let (first, _, proofs) = assignments
                            .entry((parent, id))
                            .or_insert_with(|| (order, reason.to_owned(), Vec::new()));
                        *first = (*first).min(order);
                        proofs.push(json!({"slot":slot,"properties":edge.properties}));
                    }
                }
                _ => bail!("Unsupported classification type in {key}/{slot}"),
            }
        }
    }
    ensure!(
        visited.len() == tree.nodes().len(),
        "Unreachable classification nodes in revision {}",
        revision.id
    );
    for ((topic, object), (order, reason, evidence)) in assignments {
        edits.push(Edit::AddMember {
            topic,
            object,
            order,
            reason,
            evidence: Value::Array(evidence),
        });
    }
    Ok(EditBatch {
        tree: tree_id,
        base: 0,
        request: columbus_node_uuid(&format!("classification-import/{tree_id}/{}", revision.id)),
        origin: json!({"revision":revision,"question":root.properties().get("question"),"conditions":root.properties().get("conditions")}),
        edits,
    })
}

impl ColumbusStore {
    /// The caller selects an existing head. Earlier revisions remain readable in CAS.
    pub async fn import_saved_classification(&self, revision: ContentRef) -> Result<(Uuid, u64)> {
        let batch = self
            .with_documents(move |docs| {
                let heads = docs.heads()?;
                let head = heads
                    .iter()
                    .find(|h| h.revision == revision)
                    .context("Select a current classification revision")?;
                ensure!(
                    heads.iter().filter(|h| h.subject == head.subject).count() == 1,
                    "Classification has multiple current heads"
                );
                let tree = parse_idea(&docs.load(&revision)?, &Limits::default())?;
                let batch = convert(&tree, &revision)?;
                ensure!(
                    head.subject == batch.tree.to_string(),
                    "Classification tree identity mismatch"
                );
                Ok(batch)
            })
            .await?;
        self.with_active_library(true, move |store| {
            let store = store.context("Active classification unavailable")?;
            Ok((batch.tree, store.apply(&batch)?))
        })
        .await
    }
}
