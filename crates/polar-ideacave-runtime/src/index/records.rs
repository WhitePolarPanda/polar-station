use crate::{Error, Result};
use polar_cas::{ObjectId, canonical::canonical_json_bytes};
use polar_cas_local::shared_index::{partitions::ValueChange, values::ValueRecord};
use polar_ideacave::Reference;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_INPUT_BYTES: u64 = 256 << 20;
pub const MAX_NODES: usize = 100_000;
pub const MAX_DOCUMENTS: usize = 10_000;
pub use polar_ideacave_index::documents::{entity, idea, node_key, Node, Record};
use polar_ideacave_index::documents::escape_pointer_segment;
pub fn key(parts: Value) -> Result<Vec<u8>> {
    if parts.get(0).and_then(Value::as_str) == Some("target_uuid") {
        let id: uuid::Uuid = parts
            .get(1)
            .and_then(Value::as_str)
            .ok_or(Error::Conflict)?
            .parse()
            .map_err(|_| Error::Conflict)?;
        let scope: uuid::Uuid = parts
            .get(2)
            .and_then(Value::as_str)
            .map(str::parse)
            .transpose()
            .map_err(|_| Error::Conflict)?
            .unwrap_or_default();
        let mut key = b"ICREF1".to_vec();
        key.extend_from_slice(scope.as_bytes());
        key.extend_from_slice(id.as_bytes());
        return Ok(key);
    }
    Ok(canonical_json_bytes(&parts)?)
}
pub fn posting(
    map: &mut BTreeMap<Vec<u8>, BTreeSet<String>>,
    parts: Value,
    node: &Node,
) -> Result<()> {
    map.entry(key(parts)?).or_default().insert(node.key());
    Ok(())
}
fn properties(
    map: &mut BTreeMap<Vec<u8>, BTreeSet<String>>,
    value: &Value,
    path: &str,
    node: &Node,
) -> Result<()> {
    match value {
        Value::Object(v) => {
            for (k, v) in v {
                properties(map, v, &format!("{path}/{}", escape_pointer_segment(k)), node)?;
            }
        }
        Value::Array(v) => {
            for (i, v) in v.iter().enumerate() {
                if !v.is_object() && !v.is_array() {
                    posting(map, json!(["member", path, v]), node)?;
                }
                properties(map, v, &format!("{path}/{i}"), node)?;
            }
        }
        _ => posting(map, json!(["property", path, value]), node)?,
    }
    Ok(())
}
pub fn postings(records: &BTreeMap<String, Record>) -> Result<BTreeMap<Vec<u8>, Vec<u8>>> {
    let mut map = BTreeMap::new();
    for record in records.values() {
        for n in &record.nodes {
            posting(&mut map, json!(["document", n.reference.document.id]), n)?;
            posting(&mut map, json!(["type", n.kind]), n)?;
            properties(&mut map, &n.properties, "", n)?;
            for r in n.relations.values() {
                if let Reference::Tree { content, .. } | Reference::Content { content, .. } =
                    &r.target
                {
                    posting(&mut map, json!(["target_content", content.id]), n)?;
                }
                match &r.target {
                    Reference::Object { .. } => {}
                    Reference::Tree {
                        content,
                        node,
                        uuid,
                        ..
                    } => {
                        posting(&mut map, json!(["target", content.id, node]), n)?;
                        let _ = uuid;
                    }
                    Reference::Local { node } => {
                        posting(&mut map, json!(["target", record.document.id, node]), n)?
                    }
                    _ => {}
                }
            }
        }
    }
    map.into_iter()
        .map(|(k, v)| Ok((k, canonical_json_bytes(&v)?)))
        .collect()
}

pub fn changes(
    old: &BTreeMap<Vec<u8>, Vec<u8>>,
    new: &BTreeMap<Vec<u8>, Vec<u8>>,
) -> Vec<ValueChange> {
    let mut changes = vec![];
    for (k, v) in new {
        if old.get(k) != Some(v) {
            changes.push(ValueChange::Put(ValueRecord {
                locator: ObjectId::for_bytes(k),
                key: k.clone(),
                value: v.clone(),
            }));
        }
    }
    for k in old.keys() {
        if !new.contains_key(k) {
            changes.push(ValueChange::Remove {
                locator: ObjectId::for_bytes(k),
                key: k.clone(),
            });
        }
    }
    changes
}
/// Existing index admission budgets, counted without revisiting old bodies.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub documents: usize,
    pub nodes: usize,
    pub input_bytes: u64,
}
impl Usage {
    pub fn add(self, other: Self) -> Result<Self> {
        let total = Self {
            documents: self
                .documents
                .checked_add(other.documents)
                .ok_or(Error::Limit)?,
            nodes: self.nodes.checked_add(other.nodes).ok_or(Error::Limit)?,
            input_bytes: self
                .input_bytes
                .checked_add(other.input_bytes)
                .ok_or(Error::Limit)?,
        };
        if total.documents > MAX_DOCUMENTS
            || total.nodes > MAX_NODES
            || total.input_bytes > MAX_INPUT_BYTES
        {
            return Err(Error::Limit);
        }
        Ok(total)
    }
    pub fn record(record: &Record) -> Self {
        Self {
            documents: 1,
            nodes: record.nodes.len(),
            input_bytes: record.document.size_bytes,
        }
    }
}
pub fn validate<'a>(records: impl IntoIterator<Item = (&'a String, &'a Record)>) -> Result<Usage> {
    let mut usage = Usage::default();
    for (key, r) in records {
        usage = usage.add(Usage::record(r))?;
        r.document.id.require_sha256()?;
        if *key != r.document.id.to_string() {
            return Err(Error::Conflict);
        }
        if r.document.size_bytes > 8 << 20 {
            return Err(Error::Limit);
        }
        let mut keys = BTreeSet::new();
        for n in &r.nodes {
            if n.reference.document != r.document || !keys.insert(&n.reference.node) {
                return Err(Error::Conflict);
            }
        }
    }
    Ok(usage)
}
