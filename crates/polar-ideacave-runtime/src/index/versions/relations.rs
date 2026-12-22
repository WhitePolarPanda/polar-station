//! Both directions pinned to one selected Catalog generation.
use super::*;
use polar_cas_local::catalog_index::{extensions::ExtensionUpdate, CatalogSnapshot};

use polar_ideacave_index::bindings::{BindingError, BindingUpdates};
use polar_ideacave_index::identity::{content_binding_context, member_page};

pub struct RelationSnapshot {
    generation: ContentRef,
    versions: VersionSnapshot,
    physical: Option<CatalogSnapshot>,
    exact: Arc<ValueSnapshot>,
}
impl RelationSnapshot {
    pub fn generation(&self) -> &ContentRef {
        &self.generation
    }
    pub fn contents(
        &self,
        uuid: Uuid,
        offset: usize,
        limit: usize,
    ) -> Result<Option<(usize, Vec<ObjectId>)>> {
        self.versions.contents(uuid, offset, limit)
    }
    pub fn definitions(
        &self,
        uuid: Uuid,
        offset: usize,
        limit: usize,
    ) -> Result<(usize, Vec<polar_ideacave::NodeRef>)> {
        self.versions.definitions(uuid, offset, limit)
    }
    /// Inbound references locate the containing tree and node. They do not
    /// register the referenced UUID or claim any content ownership.
    pub fn references(
        &self,
        uuid: Uuid,
        offset: usize,
        limit: usize,
    ) -> Result<(usize, Vec<polar_ideacave::NodeRef>)> {
        if limit > 1024 {
            return Err(Error::Limit);
        }
        let key = super::super::records::key(serde_json::json!([
            "target_uuid",
            uuid,
            self.versions.scope
        ]))?;
        self.exact
            .get(&ObjectId::for_bytes(&key), &key)?
            .map(|b| super::super::references::page(&b, offset, limit))
            .transpose()
            .map(|v| v.unwrap_or_default())
    }
    pub fn objects(
        &self,
        hash: &ObjectId,
        offset: usize,
        limit: usize,
    ) -> Result<(usize, Vec<Uuid>)> {
        if limit > 1024 {
            return Err(Error::Limit);
        }
        let physical = self
            .physical
            .as_ref()
            .ok_or(Error::Invalid("reverse relations require a shared Catalog"))?;
        let Some(bytes) =
            physical.content_extension(hash, &content_binding_context(self.versions.scope))?
        else {
            return Ok((0, vec![]));
        };
        member_page(&bytes, offset, limit).ok_or(Error::Conflict)
    }
}
impl VersionSnapshot {
    pub(super) fn extension_updates(
        &self,
        changes: &[ValueChange],
        physical: &CatalogSnapshot,
        repair: bool,
    ) -> Result<Vec<ExtensionUpdate>> {
        let prefix = key(self.scope, b'U', b"");
        let mut updates = BindingUpdates::new(physical, self.scope);
        for change in changes {
            let ValueChange::Put(row) = change else {
                continue;
            };
            let Some(suffix) = row.key.strip_prefix(prefix.as_slice()) else {
                continue;
            };
            let id = Uuid::from_slice(suffix).map_err(|_| Error::Conflict)?;
            let old = self.contents_for_write(id)?;
            let new = subjects::contents(&row.value)?;
            let legacy = self
                .get(&row.key)?
                .is_some_and(|b| !b.starts_with(b"ICUID002"));
            updates
                .update_subject(id, &old, &new, repair || legacy)
                .map_err(|error| match error {
                    BindingError::InvalidMembers => Error::Conflict,
                    BindingError::Catalog(error) => Error::Cas(error),
                })?;
        }
        Ok(updates.into_extensions())
    }
}
impl super::super::IdeaIndex {
    pub fn relation_snapshot(&self, scope: Uuid) -> Result<RelationSnapshot> {
        // Only immutable roots are captured here. Domain preparation must not
        // block readers; each cached generation is checked against that root.
        let Some(catalog) = &self.catalog else {
            let local = self.local_snapshot()?;
            if local.relations_version != 1 {
                return Err(Error::RebuildRequired(
                    "UUID relations upgrade required".into(),
                ));
            }
            return Ok(RelationSnapshot {
                generation: local.reference.clone(),
                exact: local.exact.clone(),
                versions: VersionSnapshot {
                    values: local.versions.clone(),
                    scope,
                },
                physical: Some(
                    local
                        .private_relations
                        .as_ref()
                        .map(|p| p.as_ref().clone())
                        .unwrap_or(
                            super::super::UnifiedCatalogIndex::with_storage(self.store.clone())
                                .snapshot()?,
                        ),
                ),
            });
        };
        catalog.refresh()?;
        let physical = catalog.snapshot()?;
        let projection = physical
            .projection("ideacave.trees")?
            .ok_or(Error::Conflict)?;
        let query: super::super::Manifest = serde_json::from_slice(
            &self
                .read_object(&projection.query)
                .map_err(|e| Error::RebuildRequired(e.to_string()))?,
        )
        .map_err(|e| Error::RebuildRequired(e.to_string()))?;
        if query.schema != super::super::SCHEMA || query.relations_version != 1 {
            return Err(Error::RebuildRequired("query schema".into()));
        }
        let selection: polar_ideacave::search::IndexManifest =
            serde_json::from_slice(&self.read_object(&projection.selection)?)?;
        if selection.schema != "polar.ideacave.index-input.v1" {
            return Err(Error::Conflict);
        }
        if query.versions != selection.versions {
            return Err(Error::Conflict);
        }
        // Reuse the already-open immutable generation only after matching the
        // captured shared root. A changed peer generation takes the cold path.
        let cached = self
            .local_snapshot()
            .ok()
            .filter(|g| g.reference == projection.query);
        let (values, exact) = if let Some(generation) = cached {
            (generation.versions.clone(), generation.exact.clone())
        } else {
            (
                selection
                    .versions
                    .map(|r| ValueSnapshot::open_local(&self.store, &r).map(Arc::new))
                    .transpose()?,
                Arc::new(ValueSnapshot::open_local(&self.store, &query.exact)?),
            )
        };
        Ok(RelationSnapshot {
            generation: projection.query.clone(),
            exact,
            versions: VersionSnapshot { values, scope },
            physical: Some(physical),
        })
    }
    pub(crate) fn prepare_relation_updates(
        &self,
        previous: &super::super::Generation,
        scope: Uuid,
        changes: &[ValueChange],
    ) -> Result<Vec<ExtensionUpdate>> {
        let physical = if let Some(catalog) = &self.catalog {
            catalog.snapshot()?
        } else {
            previous
                .private_relations
                .as_ref()
                .map(|p| p.as_ref().clone())
                .unwrap_or(
                    super::super::UnifiedCatalogIndex::with_storage(self.store.clone())
                        .snapshot()?,
                )
        };
        self.check_writer_generation(previous, &physical)?;
        VersionSnapshot {
            values: previous.versions.clone(),
            scope,
        }
        .extension_updates(changes, &physical, false)
    }
}

impl super::super::IdeaIndex {
    /// Explicit rebuild may enumerate identity rows. Normal writes never do.
    pub(crate) fn rebuild_relation_projection(
        &self,
        generation: &mut super::super::Generation,
    ) -> Result<()> {
        let mut scoped: BTreeMap<Uuid, Vec<ValueChange>> = BTreeMap::new();
        let mut failure = None;
        if let Some(values) = &generation.versions {
            values.visit_records(|row| {
                if row.key.starts_with(b"ICVK1") && row.key.get(21) == Some(&b'U') {
                    if row.key.len() != 38 {
                        failure = Some(Error::Conflict);
                        return Ok(());
                    }
                    let scope = Uuid::from_slice(&row.key[5..21])
                        .map_err(|_| polar_cas::Error::Integrity)?;
                    scoped.entry(scope).or_default().push(ValueChange::Put(row));
                }
                Ok(())
            })?;
        }
        if let Some(error) = failure {
            return Err(error);
        }
        // Old records carry no scope attribution. Only the historical default
        // scope can be reconstructed without guessing. New scoped rows retain
        // their exact definition selectors through portable restoration.
        let default = VersionSnapshot {
            values: generation.versions.clone(),
            scope: Uuid::nil(),
        };
        let mut changes_by_key = BTreeMap::new();
        for (scope, rows) in &scoped {
            let snapshot = VersionSnapshot {
                values: generation.versions.clone(),
                scope: *scope,
            };
            for change in rows {
                let ValueChange::Put(row) = change else {
                    return Err(Error::Conflict);
                };
                if row.value.starts_with(b"ICUID002") {
                    continue;
                }
                if !scope.is_nil() {
                    return Err(Error::Invalid(
                        "legacy scoped UUID definitions require explicit source attribution",
                    ));
                }
                let id = Uuid::from_slice(&row.key[22..]).map_err(|_| Error::Conflict)?;
                let history = list_page(&row.value, 0, usize::MAX)?.1;
                let contents = snapshot.contents_for_write(id)?;
                let mut row = row.clone();
                row.value = snapshot.encode_subject(id, &history, &contents)?;
                changes_by_key.insert(row.key.clone(), row);
            }
        }
        // Preserve established scoped attribution: only add old unscoped tree
        // definitions when no modern scoped definition already names the tree.
        let mut attributed = BTreeSet::new();
        for (scope, rows) in &scoped {
            if scope.is_nil() {
                continue;
            }
            for change in rows {
                let ValueChange::Put(row) = change else {
                    continue;
                };
                let id = Uuid::from_slice(&row.key[22..]).map_err(|_| Error::Conflict)?;
                for node in definitions::page(&row.value, id, 0, usize::MAX)?.1 {
                    attributed.insert(node.document.id.to_string());
                }
            }
        }
        for change in default.record_batch_changes(
            generation
                .records
                .values()
                .filter(|r| !attributed.contains(&r.document.id.to_string()))
                .map(Arc::as_ref),
        )? {
            let ValueChange::Put(row) = change else {
                return Err(Error::Conflict);
            };
            changes_by_key.insert(row.key.clone(), row);
        }
        let updates: Vec<_> = changes_by_key.into_values().map(ValueChange::Put).collect();
        if !updates.is_empty() {
            generation.versions = Some(Arc::new(ValueSnapshot::publish_deferred(
                &self.store,
                generation.versions.as_deref(),
                &updates,
                serde_json::json!({"owner":"polar.ideacave.versions.v1"}),
            )?));
        }
        {
            let physical = if let Some(catalog) = &self.catalog {
                catalog.snapshot()?
            } else {
                generation
                    .private_relations
                    .as_ref()
                    .map(|p| p.as_ref().clone())
                    .unwrap_or(
                        super::super::UnifiedCatalogIndex::with_storage(self.store.clone())
                            .snapshot()?,
                    )
            };
            scoped.clear();
            if let Some(values) = &generation.versions {
                values.visit_records(|row| {
                    if row.key.starts_with(b"ICVK1") && row.key.get(21) == Some(&b'U') {
                        if row.key.len() != 38 {
                            return Err(polar_cas::Error::Integrity);
                        }
                        let scope = Uuid::from_slice(&row.key[5..21])
                            .map_err(|_| polar_cas::Error::Integrity)?;
                        scoped.entry(scope).or_default().push(ValueChange::Put(row));
                    }
                    Ok(())
                })?;
            }
            generation.extensions.clear();
            for (scope, rows) in scoped {
                let snapshot = VersionSnapshot {
                    values: generation.versions.clone(),
                    scope,
                };
                generation
                    .extensions
                    .extend(snapshot.extension_updates(&rows, &physical, true)?);
            }
        }
        generation.relations_version = 1;
        self.rebuild_reference_projection(generation)?;
        self.publish_version_manifest(generation)
    }
}
