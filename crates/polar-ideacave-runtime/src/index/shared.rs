//! Group head integration; domain extraction stays in IdeaIndex, publication in Catalog.
use super::*;
use polar_ideacave_index::projection::{self, NAME as PROJECTION};

impl IdeaIndex {
    /// A query generation and writer facts must be selected by the same group
    /// head. If another publisher moves the projection between captures, fail
    /// rather than combine independently selected generations.
    pub(crate) fn check_writer_generation(
        &self,
        generation: &Generation,
        facts: &polar_cas_local::catalog_index::CatalogSnapshot,
    ) -> Result<()> {
        if self.catalog.is_some() {
            let selected = facts.projection(PROJECTION)?.ok_or(Error::Conflict)?;
            if selected.query != generation.reference {
                return Err(Error::Conflict);
            }
        }
        Ok(())
    }

    /// Caller holds the instance writer lock (or has not exposed the new index yet).
    pub(super) fn refresh_shared(&self) -> Result<()> {
        let Some(catalog) = &self.catalog else {
            return Ok(());
        };
        catalog.refresh()?;
        let selected = catalog.snapshot()?.projection(PROJECTION)?.cloned();
        self.select_shared_projection(selected)
    }

    fn select_shared_projection(&self, selected: Option<CatalogProjection>) -> Result<()> {
        if self.state.lock().map_err(|_| Error::Conflict)?.projection == selected {
            return Ok(());
        }
        let loaded = selected.as_ref().map(|p| {
            let selection = self.load_selection(&p.selection)?;
            self.load(&p.query, Some(&selection))
        });
        let mut state = self.state.lock().map_err(|_| Error::Conflict)?;
        state.projection = selected;
        match loaded {
            Some(Ok(generation)) => {
                state.current = Some(Arc::new(generation));
                state.rebuild = None;
            }
            Some(Err(error)) => {
                state.current = None;
                state.rebuild = Some(error.to_string());
            }
            None => {
                state.current = None;
                state.rebuild = Some("group query head absent".into());
            }
        }
        Ok(())
    }

    /// First-open admission is separate from an explicit expected-head rebuild.
    /// Prepare the empty immutable generation outside the Catalog head lock,
    /// then retain whichever projection the shared owner atomically selects.
    pub(super) fn initialize_shared(&self) -> Result<()> {
        let _writer = self.writer.lock().map_err(|_| Error::Conflict)?;
        self.refresh_shared()?;
        if self
            .state
            .lock()
            .map_err(|_| Error::Conflict)?
            .projection
            .is_some()
        {
            return Ok(());
        }
        let generation = self.build(BTreeMap::new(), None)?;
        let initial = self.prepare_projection(&generation, None)?;
        let selected = self
            .catalog
            .as_ref()
            .ok_or(Error::Conflict)?
            .initialize_projection(PROJECTION, initial.clone())?;
        if selected == initial {
            let mut state = self.state.lock().map_err(|_| Error::Conflict)?;
            state.projection = Some(selected);
            state.current = Some(Arc::new(generation));
            state.rebuild = None;
            Ok(())
        } else {
            // An established nonempty or damaged query is never replaced by
            // our empty candidate. Preserve the existing explicit-repair path.
            self.select_shared_projection(Some(selected))
        }
    }

    fn selected_manifest(&self) -> Result<Option<IndexManifest>> {
        let selection = self
            .state
            .lock()
            .map_err(|_| Error::Conflict)?
            .projection
            .as_ref()
            .map(|p| p.selection.clone());
        let Some(selection) = selection else {
            return Ok(None);
        };
        let manifest: IndexManifest = serde_json::from_slice(&self.read_object(&selection)?)?;
        if manifest.schema != "polar.ideacave.index-input.v1" {
            return Err(Error::Invalid("group selection manifest schema"));
        }
        if manifest.documents.len() > records::MAX_DOCUMENTS {
            return Err(Error::Limit);
        }
        let mut seen = BTreeSet::new();
        let mut bytes = 0u64;
        for document in &manifest.documents {
            document.id.require_sha256()?;
            bytes = bytes.checked_add(document.size_bytes).ok_or(Error::Limit)?;
            if bytes > records::MAX_INPUT_BYTES || !seen.insert(document.id.to_string()) {
                return Err(Error::Limit);
            }
        }
        Ok(Some(manifest))
    }

    pub(super) fn selected_originals(&self) -> Result<Vec<ContentRef>> {
        Ok(self
            .selected_manifest()?
            .map(|manifest| manifest.documents)
            .unwrap_or_default())
    }

    pub(super) fn selected_versions(&self) -> Result<Option<ContentRef>> {
        let state = self.state.lock().map_err(|_| Error::Conflict)?;
        if let Some(projection) = &state.projection {
            let manifest: IndexManifest =
                serde_json::from_slice(&self.read_object(&projection.selection)?)?;
            if manifest.schema != "polar.ideacave.index-input.v1" {
                return Err(Error::Conflict);
            }
            Ok(manifest.versions)
        } else {
            Ok(state
                .current
                .as_ref()
                .and_then(|g| g.versions.as_ref().map(|v| v.reference().clone())))
        }
    }

    /// Select the expected head and original inputs under one instance lock.
    pub(crate) fn rebuild_inputs(&self) -> Result<(Option<ContentRef>, Vec<ContentRef>)> {
        let _writer = self.writer.lock().map_err(|_| Error::Conflict)?;
        self.refresh_shared()?;
        Ok((self.generation_reference()?, self.selected_originals()?))
    }

    pub(super) fn activate_shared(&self, mut generation: Generation) -> Result<Arc<Generation>> {
        let extensions = std::mem::take(&mut generation.extensions);
        let projection =
            self.prepare_projection(&generation, self.selected_manifest()?.as_ref())?;
        ;
        // Acquire all fallible instance state before changing the durable head.
        let mut state = self.state.lock().map_err(|_| Error::Conflict)?;
        projection::publish(
            self.catalog.as_ref().ok_or(Error::Conflict)?,
            state.projection.as_ref(),
            projection.clone(),
            &extensions,
        )?;
        let generation = Arc::new(generation);
        state.projection = Some(projection);
        state.current = Some(generation.clone());
        state.rebuild = None;
        Ok(generation)
    }

    fn prepare_projection(
        &self,
        generation: &Generation,
        previous: Option<&IndexManifest>,
    ) -> Result<CatalogProjection> {
        let selection = projection::retained_selection(
            previous,
            &generation.records,
            |record| &record.document,
            generation.versions.as_ref().map(|v| v.reference().clone()),
        )
        .ok_or(Error::Invalid(
            "publication must retain group selected originals",
        ))?;
        let projection = CatalogProjection {
            query: generation.reference.clone(),
            selection: self.publish_bytes(&canonical_json_bytes(&selection)?)?,
        };
        ;
        Ok(projection)
    }
}
