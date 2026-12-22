//! Holds Godot's reference-counted graph collections for one view. Queries
//! read scalar navigation fields; only an explicit text search visits properties.
use godot::prelude::*;
use polar_ideacave_presentation::perspectives::{PerspectiveReader, ReaderEdge};
use std::borrow::Cow;

pub(crate) struct GodotReader {
    pub records: VarDictionary,
    pub edges: Array<VarDictionary>,
    pub roots: Array<GString>,
    pub property_text: Callable,
}
fn text(dict: &VarDictionary, key: &str) -> Option<String> {
    dict.get(key)?
        .try_to::<GString>()
        .ok()
        .map(|s| s.to_string())
}
impl PerspectiveReader for GodotReader {
    fn ids(&self) -> Vec<String> {
        self.records
            .keys_array()
            .iter_shared()
            .filter_map(|id| id.try_to::<GString>().ok().map(|s| s.to_string()))
            .collect()
    }
    fn roots(&self) -> Vec<String> {
        self.roots.iter_shared().map(|s| s.to_string()).collect()
    }
    fn text<'a>(&'a self, id: &str, field: &str) -> Option<Cow<'a, str>> {
        let record = self.records.get(id)?.try_to::<VarDictionary>().ok()?;
        text(&record, field).map(Cow::Owned)
    }
    fn edge_count(&self) -> usize {
        self.edges.len()
    }
    fn edge(&self, index: usize) -> Option<ReaderEdge<'_>> {
        let e = self.edges.get(index)?;
        Some(ReaderEdge {
            from: text(&e, "from")?.into(),
            to: text(&e, "to")?.into(),
            kind: text(&e, "type").map(Cow::Owned),
            slot: text(&e, "slot").unwrap_or_default().into(),
            resolved: e.get("resolved").and_then(|v| v.try_to::<bool>().ok()),
            composition: e
                .get("composition")
                .and_then(|v| v.try_to::<bool>().ok())
                .unwrap_or(false),
        })
    }
    fn properties_contain(&self, id: &str, lowercase_query: &str) -> bool {
        let Some(record) = self
            .records
            .get(id)
            .and_then(|v| v.try_to::<VarDictionary>().ok())
        else {
            return false;
        };
        let properties = record.get_or_nil("properties");
        self.property_text
            .callv(&varray![properties])
            .try_to::<GString>()
            .is_ok_and(|s| s.to_string().to_lowercase().contains(lowercase_query))
    }
}
