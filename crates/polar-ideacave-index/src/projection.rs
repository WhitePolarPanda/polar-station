//! Publish IDEA-CAVE's document selection and UUID extensions at the same Catalog head.
use polar_cas::ContentRef;
use polar_cas_local::catalog_index::{
    extensions::ExtensionUpdate, CatalogProjection, UnifiedCatalogIndex,
    WRITER_PUBLICATION_LOCK_TIMEOUT,
};
use polar_ideacave::search::IndexManifest;
use std::{collections::BTreeMap, sync::atomic::AtomicBool, time::Instant};

pub const NAME: &str = "ideacave.trees";

/// All previously selected originals must remain reachable. The caller supplies
/// the complete next selection in the same key order as the existing document index.
pub fn retained_selection<T>(
    previous: Option<&IndexManifest>,
    next: &BTreeMap<String, T>,
    document: impl Fn(&T) -> &ContentRef,
    versions: Option<ContentRef>,
) -> Option<IndexManifest> {
    if let Some(previous) = previous {
        if (previous.versions.is_some() && versions.is_none())
            || previous
                .documents
                .iter()
                .any(|old| next.get(&old.id.to_string()).map(&document) != Some(old))
        {
            return None;
        }
    }
    Some(IndexManifest {
        schema: "polar.ideacave.index-input.v1".into(),
        documents: next.values().map(document).cloned().collect(),
        versions,
    })
}

pub fn publish(
    catalog: &UnifiedCatalogIndex,
    expected: Option<&CatalogProjection>,
    next: CatalogProjection,
    extensions: &[ExtensionUpdate],
) -> polar_cas::Result<()> {
    catalog.publish_active_projection_with_extensions(
        NAME,
        expected,
        next,
        extensions,
        &AtomicBool::new(false),
        Instant::now() + WRITER_PUBLICATION_LOCK_TIMEOUT,
    )
}


