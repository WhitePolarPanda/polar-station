//! UUID definition selectors in the same identity row as history and content.
use super::*;
use polar_ideacave::NodeRef;

pub(super) use polar_ideacave_index::rows::{
    definition_page as page, encode_definitions as encode,
};

impl VersionSnapshot {
    pub fn definitions(
        &self,
        subject: Uuid,
        offset: usize,
        limit: usize,
    ) -> Result<(usize, Vec<NodeRef>)> {
        if limit > 1024 {
            return Err(Error::Limit);
        }
        self.get(&key(self.scope, b'U', subject.as_bytes()))?
            .map(|b| page(&b, subject, offset, limit))
            .transpose()
            .map(|v| v.unwrap_or_default())
            .map_err(Into::into)
    }
    pub(super) fn definition_map(&self, subject: Uuid) -> Result<BTreeMap<String, NodeRef>> {
        Ok(self
            .get(&key(self.scope, b'U', subject.as_bytes()))?
            .map(|b| page(&b, subject, 0, usize::MAX))
            .transpose()?
            .unwrap_or_default()
            .1
            .into_iter()
            .map(|n| (super::super::records::node_key(&n), n))
            .collect())
    }
    pub(super) fn encode_subject(
        &self,
        subject: Uuid,
        history: &[(u64, ContentRef)],
        contents: &BTreeMap<Vec<u8>, ObjectId>,
    ) -> Result<Vec<u8>> {
        Ok(encode(
            &subjects::encode_subject(history, contents)?,
            &self.definition_map(subject)?,
        )?)
    }
    pub(crate) fn record_batch_changes<'a>(
        &self,
        records: impl IntoIterator<Item = &'a super::super::Record>,
    ) -> Result<Vec<ValueChange>> {
        self.record_directory_changes(records, None)
    }
    pub(crate) fn record_directory_changes<'a>(
        &self,
        records: impl IntoIterator<Item = &'a super::super::Record>,
        edit: Option<&polar_ideacave::ledger_directory::DirectoryEdit>,
    ) -> Result<Vec<ValueChange>> {
        use polar_ideacave_index::bindings::apply_directory_edit;
        let mut by_uuid: BTreeMap<Uuid, Vec<(&super::super::Record, &super::super::Node)>> =
            BTreeMap::new();
        for record in records {
            for node in &record.nodes {
                if let Some(id) = node.reference.expected_uuid {
                    by_uuid.entry(id).or_default().push((record, node));
                }
            }
        }
        if edit.is_some_and(|e| !by_uuid.contains_key(&e.file())) {
            return Err(Error::Invalid(
                "directory does not define the specified file",
            ));
        }
        let mut out = vec![];
        for (id, nodes) in by_uuid {
            let k = key(self.scope, b'U', id.as_bytes());
            let prior = self.get(&k)?;
            let history = prior
                .as_deref()
                .map(|b| list_page(b, 0, usize::MAX))
                .transpose()?
                .unwrap_or_default()
                .1;
            let mut contents = self.contents_for_write(id)?;
            let mut defs = self.definition_map(id)?;
            if let Some(edit) = edit.filter(|edit| edit.file() == id) {
                apply_directory_edit(edit, prior.is_some(), !defs.is_empty(), &mut contents)?;
            }
            for (record, node) in nodes {
                defs.insert(
                    super::super::records::node_key(&node.reference),
                    node.reference.clone(),
                );
                if node.reference.node == record.root {
                    contents.insert(identity(&record.document.id), record.document.id.clone());
                }
                if record.format == polar_ideacave::TreeFormat::Etree {
                    let entity: polar_ideacave::etree::NativeEntity = serde_json::from_value(
                        node.properties
                            .get("value")
                            .cloned()
                            .ok_or(Error::Conflict)?,
                    )?;
                    use polar_ideacave::etree::NativeEntity::*;
                    let content = match &entity {
                        File { content } => Some(content),
                        Directory { tree } => Some(tree),
                        ErofsPack { image, .. } => Some(image),
                        TarPack { archive, .. } => Some(archive),
                        Composition
                        | Symlink { .. }
                        | ActiveDirectory { .. }
                        | Observation { .. } => None,
                    };
                    if let Some(content) = content {
                        contents.insert(identity(&content.id), content.id.clone());
                    }
                }
            }
            let value = encode(&subjects::encode_subject(&history, &contents)?, &defs)?;
            if prior.as_deref() == Some(value.as_slice()) {
                continue;
            }
            out.push(ValueChange::Put(ValueRecord {
                locator: ObjectId::for_bytes(&k),
                key: k,
                value,
            }));
        }
        Ok(out)
    }
}
