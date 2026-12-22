//! Loads a page on a worker. The scene holds the mapping for as long as it
//! displays this snapshot. Heavy properties are read for a single record.
use godot::classes::RefCounted;
use godot::prelude::*;
use polar_ideacave_presentation::result_page::{read, ArchivedResultPage};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

type Graph<'a> = &'a ArchivedResultPage;
self_cell::self_cell!(
    struct Mapping {
        owner: memmap2::Mmap,
        #[covariant]
        dependent: Graph,
    }
);
type Ready = Result<Mapping, String>;
#[derive(GodotClass)]
#[class(base=RefCounted,init)]
pub(super) struct PolarResultPage {
    mapping: Option<Arc<Mapping>>,
    digest: String,
    pending: Option<Arc<Mutex<Option<Ready>>>>,
    godot_base: Base<RefCounted>,
}
#[godot_api]
impl PolarResultPage {
    #[func]
    fn start(&mut self, socket: GString, ticket: GString, size: i64, digest: GString, notify: i64) {
        let path = socket.to_string();
        let ticket = ticket.to_string();
        let digest = digest.to_string();
        self.digest = digest.clone();
        let result = Arc::new(Mutex::new(None));
        self.pending = Some(result.clone());
        std::thread::spawn(move || {
            let page = (|| {
                let len = usize::try_from(size).map_err(|e| e.to_string())?;
                let bytes = polar_local_access_runtime::readonly_page::fetch(
                    path.as_ref(),
                    "polar.station.explorer-page",
                    &ticket,
                    len,
                )
                .map_err(|e| e.to_string())?;
                if format!("{:x}", Sha256::digest(&bytes)) != digest {
                    return Err("Result page fingerprint mismatch".into());
                }
                Mapping::try_new(bytes, |b| read(b))
            })();
            *result.lock().expect("result page") = Some(page);
            crate::events::post(notify);
        });
    }
    #[func]
    fn finish(&mut self) -> GString {
        let Some(result) = self.pending.take().and_then(|p| p.lock().ok()?.take()) else {
            return "Result page is unavailable".into();
        };
        match result {
            Ok(page) => {
                self.mapping = Some(Arc::new(page));
                GString::new()
            }
            Err(e) => e.as_str().into(),
        }
    }
    fn graph(&self) -> &ArchivedResultPage {
        self.mapping
            .as_ref()
            .expect("ready result page")
            .borrow_dependent()
    }
    #[func]
    fn configuration(&self) -> GString {
        self.graph().configuration.as_str().into()
    }
    #[func]
    fn matches(&self) -> PackedStringArray {
        self.graph()
            .matches
            .iter()
            .map(|s| GString::from(s.as_str()))
            .collect()
    }
    #[func]
    fn root_key(&self) -> GString {
        self.graph().root.as_str().into()
    }
    #[func]
    fn node_count(&self) -> i64 {
        self.graph().nodes.len() as i64
    }
    #[func]
    fn properties(&self, key: GString) -> GString {
        self.graph()
            .lookup(&key.to_string())
            .map(|n| n.properties.as_str())
            .unwrap_or("{}")
            .into()
    }
    pub(super) fn reader(&self) -> Option<Box<dyn PerspectiveReader>> {
        let mapping = self.mapping.clone()?;
        let mut end = 0;
        let ends = mapping
            .borrow_dependent()
            .nodes
            .iter()
            .map(|n| {
                end += n.edges.len();
                end
            })
            .collect();
        Some(Box::new(ArchiveReader {
            mapping,
            ends,
            digest: self.digest.clone(),
        }))
    }
    /// Only the fields the Godot layout adapter needs to build visible geometry.
    #[func]
    fn layout_node(&self, index: i64) -> VarDictionary {
        let mut record = VarDictionary::new();
        let Some(node) = usize::try_from(index)
            .ok()
            .and_then(|i| self.graph().nodes.get(i))
        else {
            return record;
        };
        record.set("key", node.key.as_str());
        record.set("uuid", node.uuid.as_str());
        record.set("type", node.kind.as_str());
        record.set("title", node.title.as_str());
        let mut relations = VarDictionary::new();
        for e in node.edges.iter() {
            let mut r = VarDictionary::new();
            let mut target = VarDictionary::new();
            target.set("kind", "local");
            target.set("node", e.target.as_str());
            r.set("target", target);
            r.set("relation", e.kind.as_str());
            // Columbus result membership edges carry no application payload.
            if e.properties.as_str() != "{}" {
                r.set("properties_json", e.properties.as_str());
            }
            r.set("properties", VarDictionary::new());
            relations.set(e.slot.as_str(), r);
        }
        record.set("relations", relations);
        record
    }
}

use polar_ideacave_presentation::perspectives::{PerspectiveReader, ReaderEdge};
use std::borrow::Cow;
struct ArchiveReader {
    mapping: Arc<Mapping>,
    ends: Vec<usize>,
    digest: String,
}
impl PerspectiveReader for ArchiveReader {
    fn ids(&self) -> Vec<String> {
        self.mapping
            .borrow_dependent()
            .nodes
            .iter()
            .map(|n| n.key.to_string())
            .collect()
    }
    fn roots(&self) -> Vec<String> {
        vec![self.mapping.borrow_dependent().root.to_string()]
    }
    fn text<'a>(&'a self, id: &str, field: &str) -> Option<Cow<'a, str>> {
        let n = self.mapping.borrow_dependent().lookup(id)?;
        Some(Cow::Borrowed(match field {
            "key" => n.key.as_str(),
            "type" => n.kind.as_str(),
            "title" => n.title.as_str(),
            "uuid" => n.uuid.as_str(),
            "source" => "memory://explorer/results",
            "source_sha256" => &self.digest,
            _ => return None,
        }))
    }
    fn edge_count(&self) -> usize {
        self.ends.last().copied().unwrap_or(0)
    }
    fn edge(&self, index: usize) -> Option<ReaderEdge<'_>> {
        let i = self.ends.partition_point(|end| *end <= index);
        let node = self.mapping.borrow_dependent().nodes.get(i)?;
        let e = &node.edges[index - if i == 0 { 0 } else { self.ends[i - 1] }];
        let kind = e.kind.as_str();
        Some(ReaderEdge {
            from: node.key.as_str().into(),
            to: e.target.as_str().into(),
            slot: e.slot.as_str().into(),
            kind: Some(kind.into()),
            resolved: Some(true),
            composition: matches!(kind, "polar.contains.v1" | "polar.fs.entry.v1"),
        })
    }
    fn properties_contain(&self, id: &str, query: &str) -> bool {
        self.mapping
            .borrow_dependent()
            .lookup(id)
            .is_some_and(|n| n.properties.to_lowercase().contains(query))
    }
}
