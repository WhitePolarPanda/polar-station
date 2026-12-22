//! Accepted version facts in the existing immutable binary value index.
//! The containing IDEA-CAVE publication selects these facts atomically.
mod codec;
mod definitions;
mod migration;
mod relations;
mod subjects;
pub use relations::RelationSnapshot;

use crate::{
    Error, Result,
    history::{AppendRevision, RevisionReceipt},
};
use codec::*;


fn fault(_stage: &str) -> Result<()> {
    
    Ok(())
}
use polar_cas::{ContentRef, ObjectId};
use polar_cas_local::shared_index::{
    partitions::{ValueChange, ValueSnapshot},
    values::ValueRecord,
};
use polar_ideacave::{
    history::{RevisionState, VerifiedRevision},
    search::{HistoryEntry, HistoryReport, ObservedHead},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VersionRow {
    pub subject: Uuid,
    pub revision: ContentRef,
    pub state: RevisionState,
    pub parents: Vec<ContentRef>,
    pub height: u64,
}
impl VersionRow {
    fn verified(record: &VerifiedRevision) -> Self {
        Self {
            subject: record.revision().subject(),
            revision: record.content().clone(),
            state: record.revision().state().clone(),
            parents: record.revision().parents().to_vec(),
            height: record.revision().height(),
        }
    }
}

/// Scope is explicit; nil denotes the pre-existing default IDEA-CAVE root scope.
#[derive(Clone)]
pub struct VersionSnapshot {
    pub(crate) values: Option<Arc<ValueSnapshot>>,
    pub(crate) scope: Uuid,
}
impl VersionSnapshot {
    
    pub fn has_object(&self, subject: Uuid) -> Result<bool> {
        match self.get(&key(self.scope, b'U', subject.as_bytes()))? {
            None => Ok(false),
            Some(bytes) => {
                list_page(&bytes, 0, 0)?;
                Ok(true)
            }
        }
    }
    fn get(&self, key: &[u8]) -> Result<Option<Cow<'_, [u8]>>> {
        ;
        self.values
            .as_ref()
            .map(|v| v.get(&ObjectId::for_bytes(key), key))
            .transpose()
            .map(Option::flatten)
            .map_err(Into::into)
    }
    fn row(&self, reference: &ContentRef) -> Result<VersionRow> {
        let key = key(self.scope, b'R', &identity(&reference.id));
        let bytes = self.get(&key)?.ok_or(Error::Conflict)?;
        let row = decode_row(&bytes)?;
        if row.revision != *reference {
            return Err(Error::Conflict);
        }
        Ok(row)
    }
    pub(crate) fn accepted(&self, record: &VerifiedRevision) -> Result<bool> {
        let key = key(self.scope, b'R', &identity(&record.content().id));
        match self.get(&key)? {
            None => Ok(false),
            Some(bytes) if decode_row(&bytes)? == VersionRow::verified(record) => Ok(true),
            Some(_) => Err(Error::Conflict),
        }
    }
    pub(crate) fn replay(&self, spec: &AppendRevision) -> Result<Option<RevisionReceipt>> {
        self.get(&key(self.scope, b'Q', spec.request.as_str().as_bytes()))?
            .map(|bytes| decode_receipt(spec, &bytes))
            .transpose()
    }
    pub fn current_versions(&self, subject: Uuid, branch: &str) -> Result<Vec<HistoryEntry>> {
        crate::history::validate_branch(branch)?;
        let references = self
            .get(&head_key(self.scope, subject, branch))?
            .map(|bytes| decode_refs(&bytes))
            .transpose()?
            .unwrap_or_default();
        references
            .iter()
            .map(|r| {
                let row = self.row(r)?;
                if row.subject != subject {
                    return Err(Error::Conflict);
                }
                Ok(entry(row, vec![branch.to_owned()]))
            })
            .collect()
    }
    pub(crate) fn head(&self, subject: Uuid, branch: &str) -> Result<Option<ContentRef>> {
        let rows = self.current_versions(subject, branch)?;
        match rows.len() {
            0 => Ok(None),
            1 => Ok(Some(rows[0].revision.clone())),
            _ => Err(Error::Conflict),
        }
    }
    pub(crate) fn heads(&self) -> Result<Vec<ObservedHead>> {
        let mut selected = Vec::new();
        let prefix = key(self.scope, b'H', b"");
        if let Some(values) = &self.values {
            // Reuse immutable H rows. Retain only head keys, not all historical
            // row values, and decode only the revisions selected by these heads.
            values.visit_records(|row| {
                if row.key.starts_with(&prefix) {
                    selected.push(row.key);
                }
                Ok(())
            })?;
        }
        let mut heads = Vec::new();
        for key in selected {
            let suffix = &key[prefix.len()..];
            if suffix.len() < 16 {
                return Err(Error::Conflict);
            }
            let subject = Uuid::from_slice(&suffix[..16]).map_err(|_| Error::Conflict)?;
            let branch = std::str::from_utf8(&suffix[16..]).map_err(|_| Error::Conflict)?;
            for version in self.current_versions(subject, branch)? {
                heads.push(observed(&version, branch));
            }
        }
        Ok(heads)
    }
    pub(crate) fn all(&self) -> Result<(Vec<HistoryEntry>, Vec<ObservedHead>)> {
        let mut rows = vec![];
        let mut heads = vec![];
        if let Some(values) = &self.values {
            let prefix = key(self.scope, b'R', b"");
            let head_prefix = key(self.scope, b'H', b"");
            let mut selected = vec![];
            values.visit_records(|row| {
                selected.push(row);
                Ok(())
            })?;
            for row in selected {
                if row.key.starts_with(&prefix) {
                    rows.push(entry(decode_row(&row.value)?, vec![]));
                }
                if let Some(suffix) = row.key.strip_prefix(head_prefix.as_slice()) {
                    if suffix.len() < 16 {
                        return Err(Error::Conflict);
                    }
                    let subject = Uuid::from_slice(&suffix[..16]).map_err(|_| Error::Conflict)?;
                    let branch = std::str::from_utf8(&suffix[16..]).map_err(|_| Error::Conflict)?;
                    for version in self.current_versions(subject, branch)? {
                        heads.push(observed(&version, branch));
                    }
                }
            }
        }
        for row in &mut rows {
            row.head_branches = heads
                .iter()
                .filter(|h| h.revision == row.revision)
                .map(|h| h.branch.clone())
                .collect();
        }
        Ok((rows, heads))
    }
    pub fn versions(
        &self,
        subject: Uuid,
        branch: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<HistoryReport> {
        if limit == 0 || limit > 100 || offset > 10_000 {
            return Err(Error::Limit);
        }
        let branches = self.branches(subject)?;
        let mut heads = vec![];
        for name in branches
            .iter()
            .filter(|name| branch.is_none_or(|b| b == name.as_str()))
        {
            for version in self.current_versions(subject, name)? {
                heads.push(observed(&version, name));
            }
        }
        let mut entries = vec![];
        let truncated;
        if let Some(branch) = branch {
            crate::history::validate_branch(branch)?;
            let mut pending = BTreeMap::new();
            for head in &heads {
                let row = self.row(&head.revision)?;
                pending.insert(
                    (std::cmp::Reverse(row.height), identity(&row.revision.id)),
                    row,
                );
            }
            let mut seen = BTreeSet::new();
            let end = offset.checked_add(limit).ok_or(Error::Limit)?;
            while let Some((_, row)) = pending.pop_first() {
                if !seen.insert(identity(&row.revision.id)) {
                    continue;
                }
                if row.subject != subject {
                    return Err(Error::Conflict);
                }
                if seen.len() > offset {
                    entries.push(entry(row.clone(), vec![]));
                }
                if seen.len() > end {
                    break;
                }
                for parent in &row.parents {
                    let p = self.row(parent)?;
                    if p.subject != subject || p.height >= row.height {
                        return Err(Error::Conflict);
                    }
                    pending.insert((std::cmp::Reverse(p.height), identity(&p.revision.id)), p);
                }
            }
            truncated = entries.len() > limit;
            entries.truncate(limit);
        } else if let Some(bytes) = self.get(&key(self.scope, b'U', subject.as_bytes()))? {
            let (count, references) = list_page(&bytes, offset, limit)?;
            truncated = offset.saturating_add(limit) < count;
            for (height, reference) in references {
                let row = self.row(&reference)?;
                if row.subject != subject || row.height != height {
                    return Err(Error::Conflict);
                }
                entries.push(entry(row, vec![]));
            }
        } else {
            truncated = false;
        }
        for row in &mut entries {
            row.head_branches = heads
                .iter()
                .filter(|h| h.revision == row.revision)
                .map(|h| h.branch.clone())
                .collect();
        }
        Ok(HistoryReport {
            entries,
            heads,
            truncated,
        })
    }
    fn branches(&self, subject: Uuid) -> Result<Vec<String>> {
        use polar_cas_local::shared_index::binary::Decoder;
        let Some(bytes) = self.get(&key(self.scope, b'B', subject.as_bytes()))? else {
            return Ok(vec![]);
        };
        let mut r = Decoder::new(&bytes, b"ICBRN001", LIMIT)?;
        let n = r.count()?;
        let mut out = vec![];
        for _ in 0..n {
            out.push(r.string()?.to_owned());
        }
        r.finish()?;
        Ok(out)
    }
    
    fn prepare_batch(
        &self,
        writes: &[&crate::history::PreparedRevision],
    ) -> Result<Vec<ValueChange>> {
        let mut by_subject: BTreeMap<Uuid, Vec<&crate::history::PreparedRevision>> =
            BTreeMap::new();
        for write in writes {
            by_subject
                .entry(write.spec.subject)
                .or_default()
                .push(write);
        }
        let mut changes = BTreeMap::new();
        for (subject, writes) in by_subject {
            let mut refs = self
                .get(&key(self.scope, b'U', subject.as_bytes()))?
                .map(|b| list_page(&b, 0, usize::MAX))
                .transpose()?
                .unwrap_or_default()
                .1;
            let mut contents = self.contents_for_write(subject)?;
            let mut ids: BTreeSet<_> = refs.iter().map(|(_, r)| identity(&r.id)).collect();
            let mut branches: BTreeSet<_> = self.branches(subject)?.into_iter().collect();
            let before_branches = branches.len();
            for write in writes {
                let spec = &write.spec;
                if self.head(subject, &spec.branch)? != spec.expected_head {
                    return Err(Error::Conflict);
                }
                for record in write.ancestors.iter().chain(std::iter::once(&write.record)) {
                    if record.revision().subject() != subject {
                        return Err(Error::Conflict);
                    }
                    subjects::include_state(&mut contents, record.revision().state());
                    if self.accepted(record)? {
                        continue;
                    }
                    insert_change(
                        &mut changes,
                        key(self.scope, b'R', &identity(&record.content().id)),
                        encode_row(&VersionRow::verified(record))?,
                    )?;
                    if ids.insert(identity(&record.content().id)) {
                        refs.push((record.revision().height(), record.content().clone()));
                    }
                }
                insert_change(
                    &mut changes,
                    head_key(self.scope, subject, &spec.branch),
                    encode_refs(std::slice::from_ref(write.record.content()))?,
                )?;
                insert_change(
                    &mut changes,
                    key(self.scope, b'Q', spec.request.as_str().as_bytes()),
                    encode_receipt(spec, &write.receipt)?,
                )?;
                branches.insert(spec.branch.clone());
            }
            refs.sort_by_key(|(height, r)| (std::cmp::Reverse(*height), identity(&r.id)));
            changes.insert(
                key(self.scope, b'U', subject.as_bytes()),
                self.encode_subject(subject, &refs, &contents)?,
            );
            if before_branches != branches.len() {
                let mut w =
                    polar_cas_local::shared_index::binary::Encoder::new(b"ICBRN001", LIMIT)?;
                w.count(branches.len())?;
                for branch in branches {
                    w.string(&branch)?;
                }
                changes.insert(key(self.scope, b'B', subject.as_bytes()), w.finish());
            }
        }
        Ok(changes
            .into_iter()
            .map(|(key, value)| {
                ValueChange::Put(ValueRecord {
                    locator: ObjectId::for_bytes(&key),
                    key,
                    value,
                })
            })
            .collect())
    }
}
fn insert_change(
    changes: &mut BTreeMap<Vec<u8>, Vec<u8>>,
    key: Vec<u8>,
    value: Vec<u8>,
) -> Result<()> {
    if changes
        .insert(key, value.clone())
        .is_some_and(|old| old != value)
    {
        return Err(Error::Conflict);
    }
    Ok(())
}
fn entry(row: VersionRow, head_branches: Vec<String>) -> HistoryEntry {
    HistoryEntry {
        subject: row.subject.to_string(),
        revision: row.revision,
        state: row.state,
        parents: row.parents,
        height: row.height,
        head_branches,
    }
}
fn observed(row: &HistoryEntry, branch: &str) -> ObservedHead {
    ObservedHead {
        subject: row.subject.clone(),
        branch: branch.into(),
        revision: row.revision.clone(),
        document: row.state.content().clone(),
    }
}

pub(super) fn backup_contents(values: &ValueSnapshot) -> Result<Vec<ContentRef>> {
    let mut output = BTreeMap::new();
    let mut error = None;
    values.visit_records(|record| {
        if record.key.starts_with(b"ICVK1") && record.key.get(21) == Some(&b'R') {
            match decode_row(&record.value) {
                Ok(row) => {
                    for content in std::iter::once(row.revision)
                        .chain(std::iter::once(row.state.content().clone()))
                        .chain(row.parents)
                    {
                        output.insert(identity(&content.id), content);
                    }
                }
                Err(e) => error = Some(e),
            }
        }
        Ok(())
    })?;
    if let Some(error) = error {
        return Err(error);
    }
    Ok(output.into_values().collect())
}

impl super::IdeaIndex {
    pub fn version_snapshot(&self, scope: Uuid) -> Result<VersionSnapshot> {
        let _writer = self.writer.lock().map_err(|_| Error::Conflict)?;
        // Read version authority without loading tree records or fulltext.
        let reference = if let Some(catalog) = &self.catalog {
            catalog.refresh()?;
            let selected = catalog.snapshot()?.projection("ideacave.trees")?.cloned();
            if let Some((projection, values)) = self
                .version_cache
                .lock()
                .map_err(|_| Error::Conflict)?
                .as_ref()
            {
                if Some(projection) == selected.as_ref() {
                    return Ok(VersionSnapshot {
                        values: values.clone(),
                        scope,
                    });
                }
            }
            let state = self.state.lock().map_err(|_| Error::Conflict)?;
            if state.projection == selected {
                if let Some(current) = &state.current {
                    return Ok(VersionSnapshot {
                        values: current.versions.clone(),
                        scope,
                    });
                }
            }
            selected
        } else {
            let state = self.state.lock().map_err(|_| Error::Conflict)?;
            if let Some(current) = &state.current {
                return Ok(VersionSnapshot {
                    values: current.versions.clone(),
                    scope,
                });
            }
            None
        };
        let versions = if let Some(projection) = reference {
            let manifest: polar_ideacave::search::IndexManifest =
                serde_json::from_slice(&self.read_object(&projection.selection)?)?;
            if manifest.schema != "polar.ideacave.index-input.v1" {
                return Err(Error::Invalid("group selection manifest schema"));
            }
            let values = manifest
                .versions
                .map(|r| ValueSnapshot::open_local(&self.store, &r).map(Arc::new))
                .transpose()?;
            *self.version_cache.lock().map_err(|_| Error::Conflict)? =
                Some((projection, values.clone()));
            values
        } else {
            None
        };
        Ok(VersionSnapshot {
            values: versions,
            scope,
        })
    }

    
    
    pub(crate) fn commit_versions_with_records(
        &self,
        scope: Uuid,
        writes: &[crate::history::PreparedRevision],
        documents: &[super::Record],
    ) -> Result<Vec<RevisionReceipt>> {
        self.commit_versions_with_directory_edit(scope, writes, documents, None)
    }

    pub(crate) fn commit_versions_with_directory_edit(
        &self,
        scope: Uuid,
        writes: &[crate::history::PreparedRevision],
        documents: &[super::Record],
        edit: Option<&polar_ideacave::ledger_directory::DirectoryEdit>,
    ) -> Result<Vec<RevisionReceipt>> {
        let _writer = self.writer.lock().map_err(|_| Error::Conflict)?;
        self.refresh_shared()?;
        let previous = self.local_snapshot()?;
        if previous.relations_version != 1 {
            return Err(Error::RebuildRequired(
                "upgrade UUID relations before writing".into(),
            ));
        }
        let snapshot = VersionSnapshot {
            values: previous.versions.clone(),
            scope,
        };
        if edit.is_some() {
            if let Some(write) = writes.first() {
                if write.spec.expected_head.is_none() && snapshot.has_object(write.spec.subject)? {
                    return Err(Error::Conflict);
                }
            }
        }
        let mut records = BTreeMap::<Vec<u8>, ValueRecord>::new();
        let mut receipts = vec![];
        let mut active = vec![];
        for write in writes {
            if let Some(prior) = snapshot.replay(&write.spec)? {
                receipts.push(prior);
            } else {
                active.push(write);
                receipts.push(write.receipt.clone());
            }
        }
        for change in snapshot.prepare_batch(&active)? {
            let ValueChange::Put(row) = change else {
                return Err(Error::Conflict);
            };
            records.insert(row.key.clone(), row);
        }
        let mut added = BTreeMap::new();
        for document in documents {
            let key = document.document.id.to_string();
            if let Some(old) = previous.records.get(&key) {
                if old.as_ref() != document {
                    return Err(Error::Conflict);
                }
            } else {
                added.insert(key, document.clone());
            }
        }
        for change in snapshot.record_directory_changes(documents, edit)? {
            let ValueChange::Put(mut row) = change else {
                return Err(Error::Conflict);
            };
            if let Some(old) = records.get(&row.key) {
                row.value = union_lists(b'U', &old.value, &row.value)?;
            }
            records.insert(row.key.clone(), row);
        }
        if records.is_empty() && added.is_empty() {
            return Ok(receipts);
        }
        let bytes = records.values().try_fold(0usize, |sum, r| {
            sum.checked_add(r.key.len())
                .and_then(|s| s.checked_add(r.value.len()))
                .ok_or(Error::Limit)
        })?;
        if bytes > 8 << 20 {
            return Err(Error::Limit);
        }
        let changes: Vec<_> = records.into_values().map(ValueChange::Put).collect();
        let extensions = self.prepare_relation_updates(&previous, scope, &changes)?;
        fault("before-values")?;
        let values = Arc::new(ValueSnapshot::publish_deferred(
            &self.store,
            previous.versions.as_deref(),
            &changes,
            serde_json::json!({"owner":"polar.ideacave.versions.v1"}),
        )?);
        let mut generation = if added.is_empty() {
            (*previous).clone()
        } else {
            self.build(added, Some(&previous))?
        };
        fault("after-values")?;
        generation.versions = Some(values);
        generation.extensions = extensions;
        self.append_reference_projection(&mut generation, documents, scope)?;
        self.publish_version_manifest(&mut generation)?;
        fault("before-head")?;
        self.activate(generation)?;
        Ok(receipts)
    }
    pub(super) fn publish_version_manifest(
        &self,
        generation: &mut super::Generation,
    ) -> Result<()> {
        let manifest = super::Manifest {
            schema: super::SCHEMA.into(),
            extraction: super::fulltext::FORMAT.into(),
            relations_version: generation.relations_version,
            usage: generation.usage,
            exact: generation.exact.reference().clone(),
            versions: generation.versions.as_ref().map(|v| v.reference().clone()),
            private_relations: generation
                .private_relations
                .as_ref()
                .and_then(|p| p.root().cloned()),
            files: generation.files.clone(),
        };
        generation.reference =
            self.publish_bytes(&polar_cas::canonical::canonical_json_bytes(&manifest)?)?;
        Ok(())
    }
}

impl super::IdeaIndex {
    pub(crate) fn accept_versions(
        &self,
        scope: Uuid,
        branch: &str,
        records: &[VerifiedRevision],
        heads: &[(Uuid, ContentRef)],
        documents: &[super::Record],
    ) -> Result<()> {
        let _writer = self.writer.lock().map_err(|_| Error::Conflict)?;
        self.refresh_shared()?;
        let previous = self.local_snapshot()?;
        if previous.relations_version != 1 {
            return Err(Error::RebuildRequired(
                "upgrade UUID relations before writing".into(),
            ));
        }
        let mut snapshot = VersionSnapshot {
            values: previous.versions.clone(),
            scope,
        };
        snapshot.merge_rows(
            &self.store,
            &records.iter().map(VersionRow::verified).collect::<Vec<_>>(),
        )?;
        snapshot.merge_heads(&self.store, branch, heads)?;
        let doc_changes = snapshot.record_batch_changes(documents)?;
        let mut rows = BTreeMap::new();
        for change in doc_changes {
            let ValueChange::Put(row) = change else {
                return Err(Error::Conflict);
            };
            rows.insert(row.key, row.value);
        }
        snapshot.put_page(&self.store, rows)?;
        let mut added = BTreeMap::new();
        for document in documents {
            let key = document.document.id.to_string();
            if let Some(old) = previous.records.get(&key) {
                if old.as_ref() != document {
                    return Err(Error::Conflict);
                }
            } else {
                added.insert(key, document.clone());
            }
        }
        if snapshot.values.as_ref().map(|v| v.reference())
            == previous.versions.as_ref().map(|v| v.reference())
            && added.is_empty()
        {
            return Ok(());
        }
        let subjects: BTreeSet<_> = records
            .iter()
            .map(|r| r.revision().subject())
            .chain(
                documents
                    .iter()
                    .flat_map(|r| r.nodes.iter().filter_map(|n| n.reference.expected_uuid)),
            )
            .collect();
        let mut changes = vec![];
        for subject in subjects {
            let key = key(scope, b'U', subject.as_bytes());
            let value = snapshot.get(&key)?.ok_or(Error::Conflict)?.into_owned();
            changes.push(ValueChange::Put(ValueRecord {
                locator: ObjectId::for_bytes(&key),
                key,
                value,
            }));
        }
        let extensions = self.prepare_relation_updates(&previous, scope, &changes)?;
        let mut generation = if added.is_empty() {
            (*previous).clone()
        } else {
            self.build(added, Some(&previous))?
        };
        generation.versions = snapshot.values;
        generation.extensions = extensions;
        self.append_reference_projection(&mut generation, documents, scope)?;
        self.publish_version_manifest(&mut generation)?;
        self.activate(generation)?;
        Ok(())
    }
}
