//! Domain closure and restore adapter for the original Shared Catalog backup.
//! Rebuild from selected originals; never deserialize a transported epserde index.
use super::*;
use polar_cas_local::catalog_index::backup::ProjectionBackupProvider;

impl IdeaIndex {
    fn projection_backup_objects(&self, projection: &CatalogProjection) -> Result<Vec<ContentRef>> {
        let selection = self.load_selection(&projection.selection)?;
        let generation = self.load(&projection.query, Some(&selection))?;
        let originals = self.backup_records(&selection)?;
        if generation.versions.as_ref().map(|v| v.reference()) != selection.versions.as_ref()
            || generation.records.len() != originals.len()
            || originals
                .iter()
                .any(|(key, record)| generation.records.get(key).map(Arc::as_ref) != Some(record))
        {
            return Err(Error::Conflict);
        }
        let mut files = BTreeMap::new();
        for reference in std::iter::once(&projection.query)
            .chain(std::iter::once(&projection.selection))
            .chain(std::iter::once(generation.exact.reference()))
            .chain(
                generation
                    .exact
                    .partition_refs()
                    .values()
                    .map(|p| p.portable_file()),
            )
            .chain(generation.files.values())
            .chain(selection.documents.iter())
        {
            if files
                .insert(reference.id.to_string(), reference.clone())
                .is_some_and(|old| old != *reference)
            {
                return Err(Error::Conflict);
            }
        }
        for reference in retention::objects(&self.store)? {
            if files
                .insert(reference.id.to_string(), reference.clone())
                .is_some_and(|old| old != reference)
            {
                return Err(Error::Conflict);
            }
        }
        if let Some(versions) = &generation.versions {
            files.insert(
                versions.reference().id.to_string(),
                versions.reference().clone(),
            );
            for part in versions.partition_refs().values() {
                let r = part.portable_file();
                files.insert(r.id.to_string(), r.clone());
            }
            for r in super::versions::backup_contents(versions)? {
                files.insert(r.id.to_string(), r);
            }
        }
        Ok(files.into_values().collect())
    }
    fn backup_records(&self, selection: &IndexManifest) -> Result<BTreeMap<String, Record>> {
        let mut rows = BTreeMap::new();
        for document in &selection.documents {
            let bytes = self.read_object(document)?;
            let value: Value = serde_json::from_slice(&bytes)?;
            let record = match value.get("schema").and_then(Value::as_str) {
                Some(s) if s.starts_with("polar.ideacave.itree.") => records::idea(
                    document,
                    &polar_ideacave::decode_cas(
                        &bytes,
                        document,
                        &polar_ideacave::Limits::default(),
                    )?,
                )?,
                Some(s) if s.starts_with("polar.ideacave.etree.") => records::entity(
                    document,
                    &EntityTree::decode_cas(&bytes, document, &polar_ideacave::Limits::default())?,
                ),
                _ => return Err(Error::Invalid("unsupported selected original")),
            };
            rows.insert(document.id.to_string(), record);
        }
        // The selection must include every composition target, not merely
        // decode as individually valid I/E-trees.
        for record in rows.values() {
            for node in &record.nodes {
                for relation in node
                    .relations
                    .values()
                    .filter(|r| r.relation == "polar.contains.v1")
                {
                    if let polar_ideacave::Reference::Tree {
                        format,
                        content,
                        node,
                        uuid,
                    } = &relation.target
                    {
                        let target = rows.get(&content.id.to_string()).ok_or(Error::Conflict)?;
                        if target.format != *format
                            || target.document != *content
                            || !target.nodes.iter().any(|n| {
                                n.reference.node == *node
                                    && uuid.is_none_or(|u| n.reference.expected_uuid == Some(u))
                            })
                        {
                            return Err(Error::Conflict);
                        }
                    }
                }
            }
        }
        Ok(rows)
    }
    fn rebuild_backup_projection(
        &self,
        projection: &CatalogProjection,
        backed: &[ContentRef],
    ) -> Result<CatalogProjection> {
        if backed.len() > 100_000 {
            return Err(Error::Limit);
        }
        // Old backups have no reliable reverse-relation projection. Require an
        // explicit source-side rebuild instead of publishing incomplete answers.
        let source: Manifest = serde_json::from_slice(&self.read_object(&projection.query)?)?;
        if source.relations_version != 1 {
            return Err(Error::RebuildRequired(
                "backup relations require source rebuild".into(),
            ));
        }
        let selection = self.load_selection(&projection.selection)?;
        let protected: BTreeMap<_, _> = backed.iter().map(|c| (c.id.to_string(), c)).collect();
        if selection
            .documents
            .iter()
            .any(|c| protected.get(&c.id.to_string()).copied() != Some(c))
        {
            return Err(Error::Conflict);
        }
        let rows = self.backup_records(&selection)?;
        // Restored payloads outlive the transported generation. Enroll the
        // verified declaration so the next backup also retains historical bytes.
        retention::enroll(&self.store, backed)?;
        // build() writes only immutable artifacts. No private/group head changes.
        let mut generation = self.build(rows, None)?;
        let mut selection = selection;
        if let Some(versions) = &selection.versions {
            if protected.get(&versions.id.to_string()).copied() != Some(versions) {
                return Err(Error::Conflict);
            }
            let rebuilt = Arc::new(ValueSnapshot::rebuild_portable(&self.store, versions)?);
            selection.versions = Some(rebuilt.reference().clone());
            generation.versions = Some(rebuilt);
            self.publish_version_manifest(&mut generation)?;
        }
        self.rebuild_reference_projection(&mut generation)?;
        self.publish_version_manifest(&mut generation)?;
        Ok(CatalogProjection {
            query: generation.reference.clone(),
            selection: self.publish_bytes(&canonical_json_bytes(&selection)?)?,
        })
    }
}
impl ProjectionBackupProvider for IdeaIndex {
    fn objects(
        &self,
        storage: &LocalCas,
        name: &str,
        projection: &CatalogProjection,
    ) -> polar_cas::Result<Vec<ContentRef>> {
        if name != "ideacave.trees" || storage.root() != self.store.root() {
            return Err(polar_cas::Error::UnsupportedCapability);
        }
        self.projection_backup_objects(projection)
            .map_err(|e| polar_cas::Error::Backend(format!("IDEA-CAVE backup closure: {e}")))
    }
    fn rebuild(
        &self,
        storage: &LocalCas,
        name: &str,
        projection: &CatalogProjection,
        backed: &[ContentRef],
    ) -> polar_cas::Result<CatalogProjection> {
        if name != "ideacave.trees" || storage.root() != self.store.root() {
            return Err(polar_cas::Error::UnsupportedCapability);
        }
        self.rebuild_backup_projection(projection, backed)
            .map_err(|e| polar_cas::Error::Backend(format!("IDEA-CAVE restore projection: {e}")))
    }
}




