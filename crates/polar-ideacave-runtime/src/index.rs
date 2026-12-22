//! Rebuildable IDEA-CAVE index. Immutable exact + fulltext generations in the
//! Host's existing CAS; one local atomic head, no legacy record interpretation.
pub mod backup;
mod fulltext;

pub(crate) mod records;
mod references;
mod roots;
mod retention;
mod shared;
pub mod versions;
use crate::{Error, Result};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use polar_cas::{canonical::canonical_json_bytes, ContentRef, ObjectId};
use polar_cas_local::catalog_index::{CatalogProjection, UnifiedCatalogIndex};
use polar_cas_local::{shared_index::partitions::ValueSnapshot, LocalCas};
use polar_ideacave::{etree::EntityTree, search::*, IdeaTree, NodeRef};
use records::{Node, Record};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;
const SCHEMA: &str = "polar.ideacave.search-index.v3";
const MAX_BYTES: u64 = 256 << 20;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    extraction: String,
    #[serde(default)]
    relations_version: u8,
    usage: records::Usage,
    exact: ContentRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    versions: Option<ContentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    private_relations: Option<ContentRef>,
    files: BTreeMap<String, ContentRef>,
}
#[derive(Clone)]
pub(crate) struct Generation {
    pub reference: ContentRef,
    relations_version: u8,
    extensions: Vec<polar_cas_local::catalog_index::extensions::ExtensionUpdate>,
    pub records: Arc<BTreeMap<String, Arc<Record>>>,
    pub nodes: Arc<BTreeMap<String, Arc<Node>>>,
    usage: records::Usage,
    exact: Arc<ValueSnapshot>,
    versions: Option<Arc<ValueSnapshot>>,
    private_relations: Option<Arc<polar_cas_local::catalog_index::CatalogSnapshot>>,
    text: Arc<fulltext::Fulltext>,
    files: BTreeMap<String, ContentRef>,
    _cache: Arc<tempfile::TempDir>,
}
impl Generation {
    pub(crate) fn version_snapshot(&self, scope: Uuid) -> versions::VersionSnapshot {
        versions::VersionSnapshot { values: self.versions.clone(), scope }
    }

    pub fn posting(&self, parts: Value) -> Result<BTreeSet<String>> {
        if parts.get(0).and_then(Value::as_str) == Some("uuid") {
            let id: Uuid = parts
                .get(1)
                .and_then(Value::as_str)
                .ok_or(Error::Conflict)?
                .parse()
                .map_err(|_| Error::Conflict)?;
            let snapshot = versions::VersionSnapshot {
                values: self.versions.clone(),
                scope: parts
                    .get(2)
                    .and_then(Value::as_str)
                    .map(str::parse)
                    .transpose()
                    .map_err(|_| Error::Conflict)?
                    .unwrap_or_default(),
            };
            let mut keys = BTreeSet::new();
            let mut offset = 0;
            loop {
                let (count, nodes) = snapshot.definitions(id, offset, 1024)?;
                keys.extend(nodes.iter().map(records::node_key));
                offset += nodes.len();
                if offset >= count {
                    break;
                }
            }
            return Ok(keys);
        }
        let key = records::key(parts)?;
        match self.exact.get(&ObjectId::for_bytes(&key), &key)? {
            Some(b) if references::is_key(&key) => Ok(references::page(&b, 0, usize::MAX)?
                .1
                .iter()
                .map(records::node_key)
                .collect()),
            Some(b) => Ok(serde_json::from_slice(&b)?),
            None => Ok(BTreeSet::new()),
        }
    }
}
#[derive(Clone)]
pub(crate) struct WriterSelection {
    pub writer: polar_cas::catalog::writers::WriterId,
    pub snapshot: polar_cas_local::catalog_index::CatalogSnapshot,
    pub documents: Arc<BTreeSet<String>>,
}
struct Cursor {
    version_scope: Uuid,
    id: String,
    input: FindInput,
    generation: Arc<Generation>,
    current: Arc<BTreeSet<String>>,
    coverage: Arc<Coverage>,
    offset: usize,
    writer: Option<WriterSelection>,
    ordered: Option<Arc<Vec<String>>>,
}
struct State {
    current: Option<Arc<Generation>>,
    projection: Option<CatalogProjection>,
    rebuild: Option<String>,
    cursors: VecDeque<Cursor>,
}
pub struct IdeaIndex {
    root: Dir,
    path: PathBuf,
    store: LocalCas,
    catalog: Option<Arc<UnifiedCatalogIndex>>,
    _lock: File,
    writer: Mutex<()>,
    version_cache: Mutex<Option<(CatalogProjection, Option<Arc<ValueSnapshot>>)>>,
    state: Mutex<State>,
}
impl IdeaIndex {
    pub fn open(path: &Path, store: LocalCas) -> Result<Self> {
        Self::open_inner(path, store, None, true)
    }
    /// Ordinary group index; explicit private indexes continue using `open`.
    pub fn open_shared(path: &Path, store: LocalCas) -> Result<Self> {
        let catalog = UnifiedCatalogIndex::open_shared(store.clone())?;
        Self::open_inner(path, store, Some(catalog), true)
    }
    /// Bind the original projection backup adapter without creating an empty
    /// generation or selecting a shared head. Its workspace is Host-owned.
    pub fn open_backup(path: &Path, store: LocalCas) -> Result<Self> {
        Self::open_inner(path, store, None, false)
    }
    fn open_inner(
        path: &Path,
        store: LocalCas,
        catalog: Option<Arc<UnifiedCatalogIndex>>,
        initialize: bool,
    ) -> Result<Self> {
        if !path.is_absolute() {
            return Err(Error::Invalid("absolute private index directory required"));
        }
        std::fs::create_dir_all(path)?;
        let root = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
        let mut opts = OpenOptions::new();
        opts.read(true)
            .write(true)
            .create(true)
            .follow(FollowSymlinks::No);
        let lock = root.open_with("writer.lock", &opts)?.into_std();
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive)
            .map_err(|e| Error::Io(e.into()))?;
        let index = Self {
            root,
            path: path.into(),
            store,
            catalog,
            _lock: lock,
            writer: Mutex::new(()),
            version_cache: Mutex::new(None),
            state: Mutex::new(State {
                current: None,
                projection: None,
                rebuild: None,
                cursors: VecDeque::new(),
            }),
        };
        if !initialize {
            return Ok(index);
        }
        if index.catalog.is_some() {
            index.refresh_shared()?;
            if index
                .state
                .lock()
                .map_err(|_| Error::Conflict)?
                .projection
                .is_none()
            {
                index.initialize_shared()?;
            }
            return Ok(index);
        }
        match index.root.symlink_metadata("current.json") {
            Ok(_) => match index.read_head().and_then(|r| index.load(&r, None)) {
                Ok(g) => {
                    index.state.lock().map_err(|_| Error::Conflict)?.current = Some(Arc::new(g))
                }
                Err(e) => {
                    index.state.lock().map_err(|_| Error::Conflict)?.rebuild = Some(e.to_string())
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let legacy = index
                    .root
                    .entries()?
                    .any(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".json")));
                if legacy {
                    index.state.lock().map_err(|_| Error::Conflict)?.rebuild = Some(
                        "unsupported index format; provide original documents to rebuild".into(),
                    );
                } else {
                    index.rebuild_records(BTreeMap::new(), None)?;
                }
            }
            Err(e) => return Err(e.into()),
        }
        Ok(index)
    }
    fn read_head(&self) -> Result<ContentRef> {
        let mut opts = OpenOptions::new();
        opts.read(true).follow(FollowSymlinks::No);
        let f = self.root.open_with("current.json", &opts)?;
        if !f.metadata()?.is_file() || f.metadata()?.len() > 4096 {
            return Err(Error::Limit);
        }
        let mut bytes = vec![];
        f.take(4097).read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
    pub(crate) fn generation_reference(&self) -> Result<Option<ContentRef>> {
        if self.catalog.is_some() {
            return Ok(self
                .state
                .lock()
                .map_err(|_| Error::Conflict)?
                .projection
                .as_ref()
                .map(|p| p.query.clone()));
        }
        Ok(self
            .state
            .lock()
            .map_err(|_| Error::Conflict)?
            .current
            .as_ref()
            .map(|g| g.reference.clone()))
    }
    pub(crate) fn snapshot(&self) -> Result<Arc<Generation>> {
        let _writer = self.writer.lock().map_err(|_| Error::Conflict)?;
        self.refresh_shared()?;
        self.local_snapshot()
    }
    fn local_snapshot(&self) -> Result<Arc<Generation>> {
        let state = self.state.lock().map_err(|_| Error::Conflict)?;
        state
            .current
            .clone()
            .ok_or_else(|| Error::RebuildRequired(state.rebuild.clone().unwrap_or_default()))
    }
    fn publish_bytes(&self, bytes: &[u8]) -> Result<ContentRef> {
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::Limit);
        }
        retention::publish(&self.store, bytes)
    }
    fn read_object(&self, reference: &ContentRef) -> Result<Vec<u8>> {
        let bytes = self.store.read_shared_bounded(reference, MAX_BYTES)?;
        if ObjectId::for_bytes(&bytes) != reference.id {
            return Err(Error::Conflict);
        }
        Ok(bytes)
    }
    fn load_selection(&self, reference: &ContentRef) -> Result<IndexManifest> {
        let selection: IndexManifest = serde_json::from_slice(&self.read_object(reference)?)?;
        if selection.schema != "polar.ideacave.index-input.v1"
            || selection.documents.len() > records::MAX_DOCUMENTS
        {
            return Err(Error::Limit);
        }
        let mut seen = BTreeSet::new();
        let mut bytes = 0u64;
        for document in &selection.documents {
            document.id.require_sha256()?;
            if !seen.insert(document.id.to_string()) {
                return Err(Error::Conflict);
            }
            bytes = bytes.checked_add(document.size_bytes).ok_or(Error::Limit)?;
            if bytes > records::MAX_INPUT_BYTES {
                return Err(Error::Limit);
            }
        }
        Ok(selection)
    }
    fn load(&self, reference: &ContentRef, selected: Option<&IndexManifest>) -> Result<Generation> {
        let manifest: Manifest = serde_json::from_slice(&self.read_object(reference)?)?;
        if manifest.schema != SCHEMA || manifest.extraction != fulltext::FORMAT {
            return Err(Error::RebuildRequired(
                "index extraction/format changed".into(),
            ));
        }
        if selected.is_some_and(|selection| selection.versions != manifest.versions) {
            return Err(Error::Conflict);
        }
        let exact = ValueSnapshot::open_local(&self.store, &manifest.exact);
        let exact = exact?;
        let mut records = BTreeMap::new();
        let mut usage = records::Usage::default();
        let mut accept = |row_key: &[u8],
                          locator: &ObjectId,
                          value: &[u8],
                          expected: Option<&ContentRef>|
         -> polar_cas::Result<()> {
            if !row_key.starts_with(b"[\"record\",") {
                return Ok(());
            }
            let record: Record =
                serde_json::from_slice(value).map_err(|_| polar_cas::Error::Integrity)?;
            let key = canonical_json_bytes(&json!(["record", record.document.id]))
                .map_err(|_| polar_cas::Error::Integrity)?;
            if row_key != key
                || *locator != ObjectId::for_bytes(&key)
                || expected.is_some_and(|document| record.document != *document)
            {
                return Err(polar_cas::Error::Integrity);
            }
            usage = usage
                .add(records::Usage::record(&record))
                .map_err(|_| polar_cas::Error::TooLarge)?;
            if records
                .insert(record.document.id.to_string(), Arc::new(record))
                .is_some()
            {
                return Err(polar_cas::Error::Conflict);
            }
            Ok(())
        };
        if let Some(selection) = selected {
            for document in &selection.documents {
                let key = records::key(json!(["record", document.id]))?;
                let locator = ObjectId::for_bytes(&key);
                let value = exact.get(&locator, &key)?.ok_or(Error::Conflict)?;
                accept(&key, &locator, &value, Some(document))?;
            }
        } else {
            exact.visit_records(|row| accept(&row.key, &row.locator, &row.value, None))?;
        }
        let checked = records::validate(records.iter().map(|(k, r)| (k, r.as_ref())))?;
        if checked != manifest.usage {
            return Err(Error::Conflict);
        }
        let nodes = records
            .values()
            .flat_map(|r| r.nodes.iter().map(|n| (n.key(), n.clone())))
            .collect();
        let cache = tempfile::Builder::new()
            .prefix("generation-")
            .tempdir_in(&self.path)?;
        for (name, r) in &manifest.files {
            if name.is_empty()
                || name.contains("..")
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
            {
                return Err(Error::Conflict);
            }
            std::fs::write(cache.path().join(name), self.read_object(r)?)?;
        }
        let text = fulltext::Fulltext::open(cache.path())?;
        let versions = manifest
            .versions
            .as_ref()
            .map(|r| ValueSnapshot::open_local(&self.store, r).map(Arc::new))
            .transpose()?;
        let private_relations = manifest
            .private_relations
            .as_ref()
            .map(|r| {
                UnifiedCatalogIndex::open_local(self.store.clone(), r)?
                    .snapshot()
                    .map(Arc::new)
            })
            .transpose()?;
        Ok(Generation {
            extensions: vec![],
            relations_version: manifest.relations_version,
            reference: reference.clone(),
            records: Arc::new(records),
            nodes: Arc::new(nodes),
            usage,
            exact: Arc::new(exact),
            versions,
            private_relations,
            text: Arc::new(text),
            files: manifest.files,
            _cache: Arc::new(cache),
        })
    }
    fn build(
        &self,
        records: BTreeMap<String, Record>,
        previous: Option<&Generation>,
    ) -> Result<Generation> {
        // `records` is only this admission batch. Rebuild passes all selected
        // originals with no previous generation; normal save passes one record.
        let added = records;
        let usage = previous
            .map(|p| p.usage)
            .unwrap_or_default()
            .add(records::validate(&added)?)?;
        if previous.is_some_and(|p| added.keys().any(|key| p.records.contains_key(key))) {
            return Err(Error::Conflict);
        }
        let mut updates = records::postings(&added)?;
        if let Some(previous) = previous {
            for (key, bytes) in &mut updates {
                if let Some(old) = previous.exact.get(&ObjectId::for_bytes(key), key)? {
                    if references::is_key(key) {
                        *bytes = references::merge(&old, bytes)?;
                        continue;
                    }
                    let mut members: BTreeSet<String> = serde_json::from_slice(&old)?;
                    members.extend(serde_json::from_slice::<BTreeSet<String>>(bytes)?);
                    *bytes = canonical_json_bytes(&members)?;
                }
            }
        }
        for record in added.values() {
            let key = records::key(json!(["record", record.document.id]))?;
            updates.insert(key, canonical_json_bytes(record)?);
        }
        let exact = ValueSnapshot::publish(
            &self.store,
            previous.map(|p| p.exact.as_ref()),
            &records::changes(&BTreeMap::new(), &updates),
            json!({"owner": SCHEMA}),
        )?;
        let added_nodes: BTreeMap<_, _> = added
            .values()
            .flat_map(|r| r.nodes.iter().map(|n| (n.key(), n.clone())))
            .collect();
        let mut records = previous
            .map(|p| p.records.as_ref().clone())
            .unwrap_or_default();
        records.extend(
            added
                .into_iter()
                .map(|(key, record)| (key, Arc::new(record))),
        );
        let mut nodes = previous
            .map(|p| p.nodes.as_ref().clone())
            .unwrap_or_default();
        nodes.extend(
            added_nodes
                .iter()
                .map(|(key, node)| (key.clone(), node.clone())),
        );
        let cache = tempfile::Builder::new()
            .prefix("generation-")
            .tempdir_in(&self.path)?;
        let text = if let Some(previous) = previous {
            for name in previous.files.keys() {
                let source = previous._cache.path().join(name);
                let destination = cache.path().join(name);
                if mutable_fulltext_file(name) {
                    std::fs::copy(source, destination)?;
                } else {
                    std::fs::hard_link(source, destination)?;
                }
            }
            fulltext::Fulltext::append(cache.path(), &added_nodes)?
        } else {
            fulltext::Fulltext::build(cache.path(), &added_nodes)?
        };
        let mut files = BTreeMap::new();
        for entry in std::fs::read_dir(cache.path())? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| Error::Conflict)?;
            if name.ends_with(".lock") {
                continue;
            }
            if !entry.file_type()?.is_file() || entry.metadata()?.len() > MAX_BYTES {
                return Err(Error::Limit);
            }
            let reused = previous
                .and_then(|p| p.files.get(&name))
                .filter(|_| !mutable_fulltext_file(&name));
            let reference = match reused {
                Some(reference) => reference.clone(),
                None => self.publish_bytes(&std::fs::read(entry.path())?)?,
            };
            files.insert(name, reference);
        }
        let rebuilt_versions = if previous.is_none() {
            let snapshot = versions::VersionSnapshot {
                values: None,
                scope: Uuid::nil(),
            };
            let changes = snapshot.record_batch_changes(records.values().map(Arc::as_ref))?;
            if changes.is_empty() {
                None
            } else {
                Some(Arc::new(ValueSnapshot::publish_deferred(
                    &self.store,
                    None,
                    &changes,
                    json!({"owner":"polar.ideacave.versions.v1"}),
                )?))
            }
        } else {
            previous.and_then(|p| p.versions.clone())
        };
        let manifest = Manifest {
            schema: SCHEMA.into(),
            extraction: fulltext::FORMAT.into(),
            relations_version: 1,
            usage,
            exact: exact.reference().clone(),
            versions: rebuilt_versions.as_ref().map(|v| v.reference().clone()),
            private_relations: previous
                .and_then(|p| p.private_relations.as_ref())
                .and_then(|p| p.root().cloned()),
            files,
        };
        let reference = self.publish_bytes(&canonical_json_bytes(&manifest)?)?;
        Ok(Generation {
            extensions: vec![],
            relations_version: 1,
            reference,
            records: Arc::new(records),
            nodes: Arc::new(nodes),
            usage,
            exact: Arc::new(exact),
            versions: rebuilt_versions,
            private_relations: previous.and_then(|p| p.private_relations.clone()),
            text: Arc::new(text),
            files: manifest.files,
            _cache: Arc::new(cache),
        })
    }
    fn activate(&self, mut generation: Generation) -> Result<Arc<Generation>> {
        if self.catalog.is_some() {
            return self.activate_shared(generation);
        }
        if !generation.extensions.is_empty() {
            let physical = generation
                .private_relations
                .as_ref()
                .map(|p| p.as_ref().clone())
                .unwrap_or(UnifiedCatalogIndex::with_storage(self.store.clone()).snapshot()?);
            generation.private_relations = Some(Arc::new(
                physical.prepare_extensions(&self.store, &generation.extensions)?,
            ));
            generation.extensions.clear();
            self.publish_version_manifest(&mut generation)?;
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.path)?;
        tmp.write_all(&canonical_json_bytes(&generation.reference)?)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.path.join("current.json"))
            .map_err(|e| Error::Io(e.error))?;
        File::open(&self.path)?.sync_all()?;
        let generation = Arc::new(generation);
        let mut state = self.state.lock().map_err(|_| Error::Conflict)?;
        state.current = Some(generation.clone());
        state.rebuild = None;
        Ok(generation)
    }
    pub(crate) fn rebuild_records(
        &self,
        records: BTreeMap<String, Record>,
        expected: Option<&ContentRef>,
    ) -> Result<RebuildReport> {
        let _writer = self.writer.lock().map_err(|_| Error::Conflict)?;
        self.refresh_shared()?;
        if self.generation_reference()?.as_ref() != expected {
            return Err(Error::Conflict);
        }
        for reference in self.selected_originals()? {
            if records.get(&reference.id.to_string()).map(|r| &r.document) != Some(&reference) {
                return Err(Error::Invalid(
                    "rebuild must retain group selected originals",
                ));
            }
        }
        // No old-generation read is necessary for rebuild, including corruption.
        let versions = self.selected_versions()?;
        let mut rebuilt = self.build(records, None)?;
        if let Some(reference) = versions {
            rebuilt.versions = Some(Arc::new(ValueSnapshot::open_local(
                &self.store,
                &reference,
            )?));
            self.publish_version_manifest(&mut rebuilt)?;
        }
        self.rebuild_relation_projection(&mut rebuilt)?;
        let generation = self.activate(rebuilt)?;
        Ok(RebuildReport {
            snapshot: generation.reference.clone(),
            documents: generation.records.len(),
            nodes: generation.nodes.len(),
        })
    }
    
    fn record_scoped(&self, record: Record, scope: Uuid) -> Result<()> {
        let _writer = self.writer.lock().map_err(|_| Error::Conflict)?;
        self.refresh_shared()?;
        let previous = self.local_snapshot()?;
        let key = record.document.id.to_string();
        if previous.relations_version != 1 {
            return Err(Error::RebuildRequired(
                "upgrade UUID relations before writing".into(),
            ));
        }
        let known = previous.records.get(&key);
        if known.is_some_and(|old| old.as_ref() != &record) {
            return Err(Error::Conflict);
        }
        let snapshot = versions::VersionSnapshot {
            values: previous.versions.clone(),
            scope,
        };
        let registrations = snapshot.record_batch_changes(std::iter::once(&record))?;
        let extensions = self.prepare_relation_updates(&previous, scope, &registrations)?;
        if known.is_some() && registrations.is_empty() {
            return Ok(());
        }
        let reference_record = record.clone();
        let mut generation = if known.is_some() {
            (*previous).clone()
        } else {
            self.build(BTreeMap::from([(key, record)]), Some(&previous))?
        };
        if !registrations.is_empty() {
            generation.versions = Some(Arc::new(ValueSnapshot::publish_deferred(
                &self.store,
                previous.versions.as_deref(),
                &registrations,
                json!({"owner":"polar.ideacave.versions.v1"}),
            )?));
            self.publish_version_manifest(&mut generation)?;
        }
        self.append_reference_projection(&mut generation, [&reference_record], scope)?;
        self.publish_version_manifest(&mut generation)?;
        generation.extensions = extensions;
        self.activate(generation)?;
        Ok(())
    }
    
    
    pub(crate) fn record_idea_scoped(
        &self,
        document: &ContentRef,
        tree: &IdeaTree,
        scope: Uuid,
    ) -> Result<()> {
        self.record_scoped(records::idea(document, tree)?, scope)
    }
    pub(crate) fn record_entity_scoped(
        &self,
        document: &ContentRef,
        tree: &EntityTree,
        scope: Uuid,
    ) -> Result<()> {
        self.record_scoped(records::entity(document, tree), scope)
    }
    pub fn definitions(&self, uuid: Uuid) -> Result<Vec<NodeRef>> {
        let snapshot = self.relation_snapshot(Uuid::nil())?;
        let mut out = vec![];
        loop {
            let (count, nodes) = snapshot.definitions(uuid, out.len(), 1024)?;
            out.extend(nodes);
            if out.len() >= count {
                return Ok(out);
            }
        }
    }
    pub fn document_count(&self) -> Result<usize> {
        Ok(self.snapshot()?.records.len())
    }
    pub(crate) fn validate_find_input(input: &FindInput) -> Result<()> {
        if let Some(branch) = &input.root_branch {
            crate::history::validate_branch(branch)?;
            if input.node_type.as_ref().is_none_or(String::is_empty)
                || input.scope != SearchScope::Current
                || input.within_revision.is_some()
            {
                return Err(Error::Invalid("root branch requires a type and current scope, without a fixed revision"));
            }
        }
        if input.limit == 0
            || input.limit > 100
            || input.text.len() > 4096
            || input.properties.len() > 32
            || input.select.len() > 64
            || input.uuids.len() > 100
        {
            return Err(Error::Limit);
        }
        if input.uuid.is_some() && !input.uuids.is_empty() {
            return Err(Error::Invalid("choose one UUID selector"));
        }
        if input
            .select
            .iter()
            .any(|path| path.len() > 1024 || !path.starts_with('/'))
            || input.order.as_ref().is_some_and(|order| {
                order.path.len() > 1024 || !order.path.starts_with('/') || !input.text.is_empty()
            })
        {
            return Err(Error::Invalid(
                "projection/order require JSON Pointers; text uses relevance order",
            ));
        }
        if canonical_json_bytes(input)?.len() > 64 << 10 {
            return Err(Error::Limit);
        }
        if input.properties.iter().any(|f| {
            f.path.len() > 1024
                || (!f.path.is_empty() && !f.path.starts_with('/'))
                || f.value.is_array()
                || f.value.is_object()
        }) {
            return Err(Error::Invalid(
                "property filters require a JSON Pointer and scalar value",
            ));
        }
        Ok(())
    }

    /// Resolve only an opaque cursor created by this index; no arbitrary
    /// native index roots can enter through user input.
    pub(crate) fn query_context(
        &self,
        input: &FindInput,
        version_scope: Uuid,
    ) -> Result<(Arc<Generation>, Option<WriterSelection>)> {
        Self::validate_find_input(input)?;
        if let Some(id) = &input.cursor {
            let state = self.state.lock().map_err(|_| Error::Conflict)?;
            let cursor = state
                .cursors
                .iter()
                .find(|c| &c.id == id)
                .ok_or(Error::Invalid("cursor expired; restart search"))?;
            let mut canonical = input.clone();
            canonical.cursor = None;
            if cursor.version_scope != version_scope
                || canonical_json_bytes(&canonical)? != canonical_json_bytes(&cursor.input)?
            {
                return Err(Error::Conflict);
            }
            return Ok((cursor.generation.clone(), cursor.writer.clone()));
        }
        Ok((self.snapshot()?, None))
    }

    pub(crate) fn find(
        &self,
        version_scope: Uuid,
        input: FindInput,
        generation: Arc<Generation>,
        current: BTreeSet<String>,
        coverage: Coverage,
        writer: Option<WriterSelection>,
    ) -> Result<FindReport> {
        Self::validate_find_input(&input)?;
        let mut canonical = input.clone();
        canonical.cursor = None;
        let (generation, current, coverage, offset, mut ordered) = if let Some(id) = &input.cursor {
            let state = self.state.lock().map_err(|_| Error::Conflict)?;
            let c = state
                .cursors
                .iter()
                .find(|c| c.id == *id)
                .ok_or(Error::Invalid("cursor expired; restart search"))?;
            if c.version_scope != version_scope
                || canonical_json_bytes(&canonical)? != canonical_json_bytes(&c.input)?
            {
                return Err(Error::Conflict);
            }
            (
                c.generation.clone(),
                c.current.clone(),
                c.coverage.clone(),
                c.offset,
                c.ordered.clone(),
            )
        } else {
            (generation, Arc::new(current), Arc::new(coverage), 0, None)
        };
        if input.writer.as_deref() != writer.as_ref().map(|w| w.writer.as_str()) {
            return Err(Error::Conflict);
        }
        let coverage = if let Some(selection) = &writer {
            let mut limited = (*coverage).clone();
            limited.documents = selection.documents.len();
            limited.nodes = generation
                .nodes
                .values()
                .filter(|n| {
                    selection
                        .documents
                        .contains(&n.reference.document.id.to_string())
                })
                .count();
            limited
                .heads
                .retain(|h| selection.documents.contains(&h.document.id.to_string()));
            limited
                .unresolved
                .retain(|n| selection.documents.contains(&n.document.id.to_string()));
            Arc::new(limited)
        } else {
            coverage
        };
        let mut eligible: Option<BTreeSet<String>> = None;
        if !input.uuids.is_empty() {
            let mut selected = BTreeSet::new();
            for value in &input.uuids {
                let uuid: Uuid = value.parse().map_err(|_| Error::Invalid("UUID"))?;
                selected.extend(generation.posting(json!(["uuid", uuid, version_scope]))?);
            }
            eligible = Some(selected);
        }
        let mut filters = vec![];
        if let Some(uuid) = &input.uuid {
            let uuid: Uuid = uuid.parse().map_err(|_| Error::Invalid("UUID"))?;
            filters.push(json!(["uuid", uuid, version_scope]));
        }
        if let Some(t) = &input.node_type {
            filters.push(json!(["type", t]));
        }
        if let Some(d) = &input.document {
            let id = ObjectId::try_from(d.clone())?;
            filters.push(json!(["document", id]));
        }
        for f in &input.properties {
            filters.push(json!([
                if f.member { "member" } else { "property" },
                f.path,
                f.value
            ]));
        }
        for filter in filters {
            let found = generation.posting(filter)?;
            eligible = Some(match eligible {
                None => found,
                Some(e) => e.intersection(&found).cloned().collect(),
            });
        }
        let mut eligible = eligible.unwrap_or_else(|| generation.nodes.keys().cloned().collect());
        if input.scope == SearchScope::Current {
            eligible.retain(|k| current.contains(k));
        }
        if let Some(selection) = &writer {
            eligible.retain(|key| {
                generation.nodes.get(key).is_some_and(|node| {
                    selection
                        .documents
                        .contains(&node.reference.document.id.to_string())
                })
            });
        }
        let mut found = if let Some(order) = &input.order {
            if ordered.is_none() {
                // Order indexed scalar values once for this query cursor. No
                // source documents are read and all pages share the same set.
                let mut keys: Vec<_> = eligible.into_iter().collect();
                keys.sort_by(|a, b| {
                    let left = generation.nodes[a].properties.pointer(&order.path);
                    let right = generation.nodes[b].properties.pointer(&order.path);
                    let compared = compare_property(left, right);
                    (if order.descending {
                        compared.reverse()
                    } else {
                        compared
                    })
                    .then_with(|| a.cmp(b))
                });
                ordered = Some(Arc::new(keys));
            }
            ordered
                .as_ref()
                .expect("ordered query")
                .iter()
                .skip(offset)
                .take(input.limit + 1)
                .map(|key| (key.clone(), 0.0))
                .collect()
        } else {
            generation
                .text
                .find(&input.text, &eligible, input.limit + 1, offset)?
        };
        let more = found.len() > input.limit;
        found.truncate(input.limit);
        let terms = fulltext::terms(&input.text);
        let matches = found
            .into_iter()
            .map(|(k, score)| {
                let n = generation.nodes.get(&k).ok_or(Error::Conflict)?;
                let fields: Vec<_> = if terms.is_empty() {
                    Vec::new()
                } else {
                    n.strings
                        .iter()
                        .filter(|(_, s)| !fulltext::terms(s).is_disjoint(&terms))
                        .map(|(p, _)| p.clone())
                        .collect()
                };
                let value = fields
                    .first()
                    .and_then(|p| n.strings.get(p))
                    .map(String::as_str)
                    .unwrap_or_else(|| n.title());
                Ok(NodeMatch {
                    projection: input
                        .select
                        .iter()
                        .filter_map(|path| {
                            n.properties
                                .pointer(path)
                                .map(|value| (path.clone(), value.clone()))
                        })
                        .collect(),
                    reference: n.reference.clone(),
                    title: n.title().into(),
                    snippet: snippet(value, &terms),
                    matched_fields: fields,
                    current: current.contains(&k),
                    score,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let next_cursor = if more {
            let id = polar_identity::generation::new_uuid_v7().to_string();
            let mut state = self.state.lock().map_err(|_| Error::Conflict)?;
            if state.cursors.len() >= 128 {
                state.cursors.pop_front();
            }
            state.cursors.push_back(Cursor {
                version_scope,
                id: id.clone(),
                input: canonical,
                generation: generation.clone(),
                current,
                coverage: coverage.clone(),
                offset: offset + input.limit,
                writer,
                ordered,
            });
            while state
                .cursors
                .iter()
                .map(|c| c.generation.reference.id.to_string())
                .collect::<BTreeSet<_>>()
                .len()
                > 4
            {
                state.cursors.pop_front();
            }
            Some(id)
        } else {
            None
        };
        Ok(FindReport {
            snapshot: generation.reference.clone(),
            coverage: (*coverage).clone(),
            matches,
            next_cursor,
        })
    }
}
fn compare_property(left: Option<&Value>, right: Option<&Value>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let integer = |value: &Value| {
        value
            .as_i64()
            .map(i128::from)
            .or_else(|| value.as_u64().map(i128::from))
    };
    match (left, right) {
        (Some(Value::String(a)), Some(Value::String(b))) => a.cmp(b),
        (Some(Value::Bool(a)), Some(Value::Bool(b))) => a.cmp(b),
        (Some(a), Some(b)) if integer(a).is_some() && integer(b).is_some() => {
            integer(a).cmp(&integer(b))
        }
        (None | Some(Value::Null), None | Some(Value::Null)) => Ordering::Equal,
        (None | Some(Value::Null), _) => Ordering::Greater,
        (_, None | Some(Value::Null)) => Ordering::Less,
        (Some(a), Some(b)) => a.to_string().cmp(&b.to_string()),
    }
}

fn mutable_fulltext_file(name: &str) -> bool {
    matches!(name, "meta.json" | ".managed.json")
}

fn snippet(text: &str, terms: &BTreeSet<String>) -> String {
    if terms.is_empty() {
        return text.chars().take(200).collect();
    }
    let hit = fulltext::tokens(text)
        .into_iter()
        .find(|t| terms.contains(&t.text))
        .map(|t| t.offset_from)
        .unwrap_or(0);
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let center = chars.partition_point(|(i, _)| *i < hit);
    let start = center.saturating_sub(40);
    chars
        .into_iter()
        .skip(start)
        .take(200)
        .map(|(_, c)| c)
        .collect()
}




