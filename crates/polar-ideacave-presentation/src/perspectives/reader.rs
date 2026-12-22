//! Read-only graph access for the perspective interpreter. A host can retain
//! its own records and supply just the fields needed for each operation.
use serde_json::Value;
use std::borrow::Cow;

pub struct ReaderEdge<'a> {
    pub from: Cow<'a, str>,
    pub to: Cow<'a, str>,
    pub slot: Cow<'a, str>,
    pub kind: Option<Cow<'a, str>>,
    pub resolved: Option<bool>,
    pub composition: bool,
}

pub trait PerspectiveReader {
    fn ids(&self) -> Vec<String>;
    fn roots(&self) -> Vec<String>;
    fn text<'a>(&'a self, id: &str, field: &str) -> Option<Cow<'a, str>>;
    fn edge_count(&self) -> usize;
    fn edge(&self, index: usize) -> Option<ReaderEdge<'_>>;
    fn properties_contain(&self, id: &str, lowercase_query: &str) -> bool;
}

impl PerspectiveReader for Value {
    fn ids(&self) -> Vec<String> {
        self["records"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, _)| k.clone())
            .collect()
    }
    fn roots(&self) -> Vec<String> {
        self["roots"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    }
    fn text<'a>(&'a self, id: &str, field: &str) -> Option<Cow<'a, str>> {
        self["records"][id][field].as_str().map(Cow::Borrowed)
    }
    fn edge_count(&self) -> usize {
        self["relations"].as_array().map_or(0, Vec::len)
    }
    fn edge(&self, index: usize) -> Option<ReaderEdge<'_>> {
        let e = self["relations"].get(index)?;
        Some(ReaderEdge {
            from: e["from"].as_str()?.into(),
            to: e["to"].as_str()?.into(),
            kind: e["type"].as_str().map(Cow::Borrowed),
            slot: e["slot"].as_str().unwrap_or_default().into(),
            resolved: e["resolved"].as_bool(),
            composition: e["composition"] == true,
        })
    }
    fn properties_contain(&self, id: &str, query: &str) -> bool {
        self["records"][id]["properties"]
            .to_string()
            .to_lowercase()
            .contains(query)
    }
}
