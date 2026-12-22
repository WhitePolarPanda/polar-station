//! Immutable transport for a resolved result graph. Edges point to stable local
//! keys. Session properties stay in the page until a consumer asks for them.
use rkyv::{rancor::Error, ser::writer::IoWriter, Archive, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, io::Write};

#[derive(Archive, Serialize)]
pub struct ResultPage {
    version: u32,
    pub root: String,
    pub nodes: Vec<PageNode>,
    pub matches: Vec<String>,
    pub configuration: String,
}

#[derive(Archive, Serialize)]
pub struct PageNode {
    pub key: String,
    pub uuid: String,
    pub kind: String,
    pub title: String,
    pub properties: String,
    pub edges: Vec<PageEdge>,
}

#[derive(Archive, Serialize)]
pub struct PageEdge {
    pub slot: String,
    pub kind: String,
    pub target: String,
    pub properties: String,
}

impl ResultPage {
    pub fn from_resolved_nodes(
        root: &str,
        nodes: BTreeMap<String, Value>,
        configuration: Value,
        matches: Vec<String>,
    ) -> Result<Self, String> {
        let required = |v: &Value, k: &str| {
            v[k].as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("Missing result field {k}"))
        };
        let mut records = Vec::with_capacity(nodes.len());
        for (key, record) in nodes {
            let mut edges = Vec::new();
            for (slot, rel) in record["relations"].as_object().ok_or("Missing relations")? {
                if rel["target"]["kind"] != "local" {
                    return Err("Unresolved result edge".into());
                }
                edges.push(PageEdge {
                    slot: slot.clone(),
                    kind: required(rel, "relation")?,
                    target: required(&rel["target"], "node")?,
                    properties: rel["properties"].to_string(),
                });
            }
            edges.sort_unstable_by(|a, b| a.slot.cmp(&b.slot));
            records.push(PageNode {
                key,
                uuid: required(&record, "uuid")?,
                kind: required(&record, "type")?,
                title: required(&record["properties"], "title")?,
                properties: record["properties"].to_string(),
                edges,
            });
        }
        Ok(Self {
            version: 1,
            root: root.into(),
            nodes: records,
            matches,
            configuration: configuration.to_string(),
        })
    }

    pub fn write(&self, destination: impl Write) -> Result<(), Error> {
        rkyv::api::high::to_bytes_in::<_, Error>(self, IoWriter::new(destination)).map(|_| ())
    }
}
impl ArchivedResultPage {
    pub fn lookup(&self, key: &str) -> Option<&ArchivedPageNode> {
        self.nodes
            .binary_search_by(|n| n.key.as_str().cmp(key))
            .ok()
            .map(|i| &self.nodes[i])
    }
}

pub fn read(bytes: &[u8]) -> Result<&ArchivedResultPage, String> {
    let page = rkyv::access::<ArchivedResultPage, Error>(bytes).map_err(|e| e.to_string())?;
    if page.version != 1
        || !page.nodes.windows(2).all(|p| p[0].key < p[1].key)
        || page.lookup(page.root.as_str()).is_none()
    {
        return Err("Invalid result page header or node order".into());
    }
    for node in page.nodes.iter() {
        if !node.edges.windows(2).all(|p| p[0].slot < p[1].slot) {
            return Err("Invalid result edge slot order".into());
        }
        if node
            .edges
            .iter()
            .any(|e| page.lookup(e.target.as_str()).is_none())
        {
            return Err("Unknown result edge target".into());
        }
    }
    Ok(page)
}
