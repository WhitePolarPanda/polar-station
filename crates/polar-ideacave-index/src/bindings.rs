//! Maintain the reverse payload bindings in an existing Catalog snapshot.
use crate::identity::{content_binding_context, decode_members};
use polar_cas::ObjectId;
use polar_cas_local::catalog_index::{extensions::ExtensionUpdate, CatalogSnapshot};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Add the explicitly admitted file payload to its registered UUID row.
pub fn apply_directory_edit(
    edit: &polar_ideacave::ledger_directory::DirectoryEdit,
    registered: bool,
    has_definition: bool,
    contents: &mut BTreeMap<Vec<u8>, ObjectId>,
) -> Result<(), crate::rows::RowError> {
    use polar_ideacave::ledger_directory::DirectoryEdit;
    match edit {
        DirectoryEdit::Register { .. } if !registered => Ok(()),
        DirectoryEdit::RegisterSealed { content, .. }
            if !registered && !has_definition && contents.is_empty() =>
        {
            contents.insert(crate::rows::identity(&content.id), content.id.clone());
            Ok(())
        }
        DirectoryEdit::Seal { content, .. }
            if registered && has_definition && contents.is_empty() =>
        {
            contents.insert(crate::rows::identity(&content.id), content.id.clone());
            Ok(())
        }
        _ => Err(crate::rows::RowError::Conflict),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BindingError {
    #[error("invalid reverse binding row")]
    InvalidMembers,
    #[error(transparent)]
    Catalog(#[from] polar_cas::Error),
}

/// Multiple changed subjects may share a payload. Read each affected row once
/// from the writer's snapshot and publish its final membership in one update.
pub struct BindingUpdates<'a> {
    snapshot: &'a CatalogSnapshot,
    context: [u8; 32],
    rows: BTreeMap<Vec<u8>, (ObjectId, BTreeSet<Uuid>)>,
}

impl<'a> BindingUpdates<'a> {
    pub fn new(snapshot: &'a CatalogSnapshot, scope: Uuid) -> Self {
        Self {
            snapshot,
            context: content_binding_context(scope),
            rows: BTreeMap::new(),
        }
    }

    pub fn update_subject(
        &mut self,
        subject: Uuid,
        old: &BTreeMap<Vec<u8>, ObjectId>,
        new: &BTreeMap<Vec<u8>, ObjectId>,
        repair: bool,
    ) -> Result<(), BindingError> {
        for (key, hash) in old.iter().chain(new.iter()) {
            let present = new.contains_key(key);
            if !repair && old.contains_key(key) == present {
                continue;
            }
            let row = if let Some(row) = self.rows.get_mut(key) {
                row
            } else {
                let members = self
                    .snapshot
                    .content_extension(hash, &self.context)?
                    .map(|bytes| decode_members(&bytes).ok_or(BindingError::InvalidMembers))
                    .transpose()?
                    .unwrap_or_default();
                self.rows
                    .entry(key.clone())
                    .or_insert_with(|| (hash.clone(), members))
            };
            if present {
                row.1.insert(subject);
            } else {
                row.1.remove(&subject);
            }
        }
        Ok(())
    }

    pub fn into_extensions(self) -> Vec<ExtensionUpdate> {
        self.rows
            .into_values()
            .map(|(content, members)| ExtensionUpdate {
                content,
                context: self.context,
                value: (!members.is_empty())
                    .then(|| members.into_iter().flat_map(|u| *u.as_bytes()).collect()),
            })
            .collect()
    }
}
