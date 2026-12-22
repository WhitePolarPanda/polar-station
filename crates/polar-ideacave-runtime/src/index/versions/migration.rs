//! Prepare bounded legacy pages without selecting partial migrated state.
use super::*;
use polar_cas_local::shared_index::binary::Encoder;

impl VersionSnapshot {
    fn migrated(&self, source: &ObjectId) -> Result<bool> {
        Ok(self
            .get(&key(self.scope, b'M', &identity(source)))?
            .is_some())
    }
    pub(super) fn put_page(
        &mut self,
        store: &polar_cas_local::LocalCas,
        rows: BTreeMap<Vec<u8>, Vec<u8>>,
    ) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let changes: Vec<_> = rows
            .into_iter()
            .map(|(key, value)| {
                ValueChange::Put(ValueRecord {
                    locator: ObjectId::for_bytes(&key),
                    key,
                    value,
                })
            })
            .collect();
        self.values = Some(Arc::new(ValueSnapshot::publish_deferred(
            store,
            self.values.as_deref(),
            &changes,
            serde_json::json!({"owner":"polar.ideacave.versions.v1"}),
        )?));
        Ok(())
    }
    pub(super) fn merge_rows(
        &mut self,
        store: &polar_cas_local::LocalCas,
        versions: &[VersionRow],
    ) -> Result<()> {
        let mut changes = BTreeMap::new();
        let mut contents = BTreeMap::new();
        let mut subjects = BTreeMap::<Uuid, BTreeMap<Vec<u8>, (u64, ContentRef)>>::new();
        for row in versions {
            let k = key(self.scope, b'R', &identity(&row.revision.id));
            let encoded = encode_row(row)?;
            if let Some(old) = self.get(&k)? {
                if old.as_ref() != encoded {
                    return Err(Error::Conflict);
                }
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = subjects.entry(row.subject) {
                let refs = self
                    .get(&key(self.scope, b'U', row.subject.as_bytes()))?
                    .map(|b| list_page(&b, 0, usize::MAX))
                    .transpose()?
                    .map(|v| v.1)
                    .unwrap_or_default();
                contents.insert(row.subject, self.contents_for_write(row.subject)?);
                entry.insert(refs.into_iter().map(|v| (identity(&v.1.id), v)).collect());
            }
            subjects
                .get_mut(&row.subject)
                .ok_or(Error::Conflict)?
                .insert(
                    identity(&row.revision.id),
                    (row.height, row.revision.clone()),
                );
            subjects::include_state(
                contents.get_mut(&row.subject).ok_or(Error::Conflict)?,
                &row.state,
            );
            changes.insert(k, encoded);
        }
        for (subject, refs) in subjects {
            let mut refs: Vec<_> = refs.into_values().collect();
            refs.sort_by_key(|(h, r)| (std::cmp::Reverse(*h), identity(&r.id)));
            changes.insert(
                key(self.scope, b'U', subject.as_bytes()),
                self.encode_subject(
                    subject,
                    &refs,
                    contents.get(&subject).ok_or(Error::Conflict)?,
                )?,
            );
        }
        self.put_page(store, changes)
    }
    pub(super) fn merge_head(
        &mut self,
        store: &polar_cas_local::LocalCas,
        subject: Uuid,
        branch: &str,
        revision: ContentRef,
    ) -> Result<()> {
        self.merge_heads(store, branch, &[(subject, revision)])
    }
    pub(super) fn merge_heads(
        &mut self,
        store: &polar_cas_local::LocalCas,
        branch: &str,
        heads: &[(Uuid, ContentRef)],
    ) -> Result<()> {
        crate::history::validate_branch(branch)?;
        let mut grouped = BTreeMap::<Uuid, BTreeMap<Vec<u8>, ContentRef>>::new();
        for (subject, revision) in heads {
            if self.row(revision)?.subject != *subject {
                return Err(Error::Conflict);
            }
            grouped
                .entry(*subject)
                .or_default()
                .insert(identity(&revision.id), revision.clone());
        }
        let mut changes = BTreeMap::new();
        for (subject, mut candidates) in grouped {
            let k = head_key(self.scope, subject, branch);
            if let Some(bytes) = self.get(&k)? {
                for previous in decode_refs(&bytes)? {
                    candidates.insert(identity(&previous.id), previous);
                }
            }
            let mut ancestors = BTreeSet::new();
            let mut pending = vec![];
            for candidate in candidates.values() {
                pending.extend(self.row(candidate)?.parents);
            }
            while let Some(reference) = pending.pop() {
                if !ancestors.insert(identity(&reference.id)) {
                    continue;
                }
                let row = self.row(&reference)?;
                if row.subject != subject {
                    return Err(Error::Conflict);
                }
                pending.extend(row.parents);
            }
            candidates.retain(|id, _| !ancestors.contains(id));
            let mut branches = self.branches(subject)?;
            if !branches.iter().any(|b| b == branch) {
                branches.push(branch.into());
                branches.sort();
            }
            let mut w = Encoder::new(b"ICBRN001", LIMIT)?;
            w.count(branches.len())?;
            for b in branches {
                w.string(&b)?;
            }
            changes.insert(
                k,
                encode_refs(&candidates.into_values().collect::<Vec<_>>())?,
            );
            changes.insert(key(self.scope, b'B', subject.as_bytes()), w.finish());
        }
        self.put_page(store, changes)
    }
}


