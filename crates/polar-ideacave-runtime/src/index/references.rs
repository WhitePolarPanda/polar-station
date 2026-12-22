//! Direct binary inbound UUID-reference selectors; not object existence facts.
use super::*;
use polar_cas_local::shared_index::binary::{Decoder, Encoder};
pub(super) fn is_key(key: &[u8]) -> bool {
    key.starts_with(b"ICREF1") && key.len() == 38
}
pub(super) fn encode(nodes: impl IntoIterator<Item = NodeRef>) -> Result<Vec<u8>> {
    let nodes: BTreeMap<_, _> = nodes
        .into_iter()
        .map(|n| (records::node_key(&n), n))
        .collect();
    let mut values = Encoder::new(b"", MAX_BYTES as usize)?;
    let mut offsets = vec![0u64];
    for node in nodes.values() {
        values.content(&node.document)?;
        values.string(&node.node)?;
        values.byte(u8::from(node.expected_uuid.is_some()))?;
        if let Some(id) = node.expected_uuid {
            values.raw(id.as_bytes())?;
        }
        offsets.push(
            offsets.last().copied().unwrap()
                + 46
                + node.node.len() as u64
                + if node.expected_uuid.is_some() { 16 } else { 0 },
        );
    }
    let mut w = Encoder::new(b"ICRFN001", MAX_BYTES as usize)?;
    w.u64(nodes.len() as u64)?;
    for offset in offsets {
        w.u64(offset)?;
    }
    w.raw(&values.finish())?;
    Ok(w.finish())
}
pub(super) fn page(bytes: &[u8], offset: usize, limit: usize) -> Result<(usize, Vec<NodeRef>)> {
    let mut r = Decoder::new(bytes, b"ICRFN001", MAX_BYTES as usize)?;
    let count = usize::try_from(r.u64()?).map_err(|_| Error::Limit)?;
    let n = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(8))
        .ok_or(Error::Limit)?;
    let table = r.raw(n)?;
    let values = r.raw(r.remaining())?;
    let at = |n: usize| -> Result<usize> {
        usize::try_from(u64::from_le_bytes(
            table[n * 8..n * 8 + 8]
                .try_into()
                .map_err(|_| Error::Conflict)?,
        ))
        .map_err(|_| Error::Limit)
    };
    if at(0)? != 0 || at(count)? != values.len() {
        return Err(Error::Conflict);
    }
    let start = offset.min(count);
    let mut out = vec![];
    for i in start..start.saturating_add(limit).min(count) {
        let row = values.get(at(i)?..at(i + 1)?).ok_or(Error::Conflict)?;
        let mut r = Decoder::new(row, b"", MAX_BYTES as usize)?;
        let document = r.content()?;
        let node = r.string()?.into();
        let expected_uuid = match r.byte()? {
            0 => None,
            1 => Some(Uuid::from_slice(r.raw(16)?).map_err(|_| Error::Conflict)?),
            _ => return Err(Error::Conflict),
        };
        r.finish()?;
        out.push(NodeRef {
            document,
            node,
            expected_uuid,
        });
    }
    Ok((count, out))
}
pub(super) fn merge(a: &[u8], b: &[u8]) -> Result<Vec<u8>> {
    encode(
        page(a, 0, usize::MAX)?
            .1
            .into_iter()
            .chain(page(b, 0, usize::MAX)?.1),
    )
}

impl IdeaIndex {
    pub(super) fn append_reference_projection<'a>(
        &self,
        generation: &mut Generation,
        records: impl IntoIterator<Item = &'a Record>,
        scope: Uuid,
    ) -> Result<()> {
        let mut postings: BTreeMap<Vec<u8>, Vec<NodeRef>> = BTreeMap::new();
        for record in records {
            for node in &record.nodes {
                for relation in node.relations.values() {
                    let id = match &relation.target {
                        polar_ideacave::Reference::Object { uuid } => Some(*uuid),
                        polar_ideacave::Reference::Tree { uuid, .. } => *uuid,
                        _ => None,
                    };
                    if let Some(id) = id {
                        postings
                            .entry(records::key(json!(["target_uuid", id, scope]))?)
                            .or_default()
                            .push(node.reference.clone());
                    }
                }
            }
        }
        let mut changes = vec![];
        for (key, nodes) in postings {
            let mut value = encode(nodes)?;
            if let Some(old) = generation.exact.get(&ObjectId::for_bytes(&key), &key)? {
                value = merge(&old, &value)?;
            }
            changes.push(polar_cas_local::shared_index::partitions::ValueChange::Put(
                polar_cas_local::shared_index::values::ValueRecord {
                    locator: ObjectId::for_bytes(&key),
                    key,
                    value,
                },
            ));
        }
        if !changes.is_empty() {
            generation.exact = Arc::new(ValueSnapshot::publish_deferred(
                &self.store,
                Some(&generation.exact),
                &changes,
                json!({"owner":SCHEMA}),
            )?);
        }
        Ok(())
    }
    pub(super) fn rebuild_reference_projection(&self, generation: &mut Generation) -> Result<()> {
        let mut by_scope: BTreeMap<Uuid, BTreeSet<String>> = BTreeMap::new();
        if let Some(values) = &generation.versions {
            let mut rows = vec![];
            values.visit_records(|row| {
                if row.key.starts_with(b"ICVK1") && row.key.get(21) == Some(&b'U') {
                    rows.push(row);
                }
                Ok(())
            })?;
            for row in rows {
                if row.key.len() != 38 {
                    return Err(Error::Conflict);
                }
                let scope = Uuid::from_slice(&row.key[5..21]).map_err(|_| Error::Conflict)?;
                let id = Uuid::from_slice(&row.key[22..]).map_err(|_| Error::Conflict)?;
                let snapshot = versions::VersionSnapshot {
                    values: generation.versions.clone(),
                    scope,
                };
                let mut offset = 0;
                loop {
                    let (count, nodes) = snapshot.definitions(id, offset, 1024)?;
                    offset += nodes.len();
                    for node in nodes {
                        by_scope
                            .entry(scope)
                            .or_default()
                            .insert(node.document.id.to_string());
                    }
                    if offset >= count {
                        break;
                    }
                }
            }
        }
        let assigned: BTreeSet<_> = by_scope.values().flat_map(|v| v.iter().cloned()).collect();
        by_scope.entry(Uuid::nil()).or_default().extend(
            generation
                .records
                .keys()
                .filter(|k| !assigned.contains(*k))
                .cloned(),
        );
        for (scope, keys) in by_scope {
            let records: Vec<_> = keys
                .into_iter()
                .filter_map(|k| generation.records.get(&k).cloned())
                .collect();
            self.append_reference_projection(generation, records.iter().map(Arc::as_ref), scope)?;
        }
        Ok(())
    }
}
