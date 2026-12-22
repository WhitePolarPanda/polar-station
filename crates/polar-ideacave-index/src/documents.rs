//! Canonical document-to-index projection shared by Full and Compact IDEA-CAVE.
use polar_cas::ContentRef;
use polar_ideacave::{etree::EntityTree, itree::Relation, IdeaTree, NodeRef};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Node {
    pub reference: NodeRef,
    pub kind: String,
    pub properties: Value,
    pub strings: BTreeMap<String, String>,
    pub relations: BTreeMap<String, Relation>,
}
impl Node {
    pub fn key(&self) -> String {
        node_key(&self.reference)
    }
    pub fn title(&self) -> &str {
        self.strings.get("/title").map(String::as_str).unwrap_or("")
    }
    pub fn body(&self) -> String {
        self.strings
            .iter()
            .filter(|(k, _)| k.as_str() != "/title")
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}
pub fn node_key(r: &NodeRef) -> String {
    format!("{}/{}", r.document.id, r.node)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub format: polar_ideacave::TreeFormat,
    pub document: ContentRef,
    pub root: String,
    pub nodes: Vec<Arc<Node>>,
}
fn strings(value: &Value, path: &str, out: &mut BTreeMap<String, String>) {
    match value {
        Value::String(s) => {
            out.insert(path.into(), s.clone());
        }
        Value::Object(map) => {
            for (k, v) in map {
                strings(v, &format!("{path}/{}", escape_pointer_segment(k)), out);
            }
        }
        Value::Array(v) => {
            for (i, v) in v.iter().enumerate() {
                strings(v, &format!("{path}/{i}"), out);
            }
        }
        _ => {}
    }
}
pub fn escape_pointer_segment(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
pub fn idea(document: &ContentRef, tree: &IdeaTree) -> serde_json::Result<Record> {
    let mut nodes = vec![];
    for (key, n) in tree.nodes() {
        let properties = serde_json::to_value(n.properties())?;
        let mut text = BTreeMap::new();
        strings(&properties, "", &mut text);
        nodes.push(Arc::new(Node {
            reference: NodeRef {
                document: document.clone(),
                node: key.clone(),
                expected_uuid: n.uuid(),
            },
            kind: n.type_id().into(),
            properties,
            strings: text,
            relations: n.relations().clone(),
        }));
    }
    Ok(Record {
        format: polar_ideacave::TreeFormat::Itree,
        document: document.clone(),
        root: tree.root().into(),
        nodes,
    })
}
pub fn entity(document: &ContentRef, tree: &EntityTree) -> Record {
    Record {
        format: polar_ideacave::TreeFormat::Etree,
        document: document.clone(),
        root: tree.root().into(),
        nodes: tree
            .nodes()
            .iter()
            .map(|(key, n)| {
                let mut properties = json!({
                    "definition": n.definition(),
                    "value": n.value(),
                });
                if let Some(occurrence) = n.occurrence() {
                    properties["occurrence"] = json!(occurrence);
                }
                let mut text = BTreeMap::new();
                strings(&properties, "", &mut text);
                Arc::new(Node {
                    reference: NodeRef {
                        document: document.clone(),
                        node: key.clone(),
                        expected_uuid: n.uuid(),
                    },
                    kind: tree.schema().into(),
                    properties,
                    strings: text,
                    relations: n.relations().clone(),
                })
            })
            .collect(),
    }
}
