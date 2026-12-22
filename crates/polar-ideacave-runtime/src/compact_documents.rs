//! Local document publication using the same accepted head, replay and index
//! transaction as DocumentService. Compact only writes linear content revisions.
mod ledger;
pub use ledger::CompactLedgerPublisher;

use crate::{
    history::{AppendRevision, PreparedRevision, RevisionReceipt},
    index::IdeaIndex,
    Error, Result,
};
use polar_cas::{
    source::{LocationId, RequestKey},
    ContentRef, ObjectId,
};
use polar_cas_local::LocalCas;
use polar_ideacave::{
    history::{Revision, RevisionDraft, RevisionState, VerifiedRevision},
    Limits,
};
use std::{collections::{BTreeMap, BTreeSet}, path::Path};
use uuid::Uuid;

pub struct CompactDocuments {
    cas: LocalCas,
    index: IdeaIndex,
    scope: Uuid,
}

/// Only the parts of one current document connecting the requested members to its root.
#[derive(Default)]
pub struct MemberAncestry {
    pub title: String,
    pub groups: BTreeMap<Uuid, String>,
    pub edges: BTreeSet<(Uuid, String, Uuid)>,
}

impl CompactDocuments {
    pub fn open(root: &Path, scope: Uuid) -> Result<Self> {
        let cas = LocalCas::open_shared(root.join("cas"))?;
        let index = IdeaIndex::open_shared(&root.join("group-index"), cas.clone())?;
        Ok(Self { cas, index, scope })
    }

    pub fn save(
        &self,
        bytes: &[u8],
        base: Option<ContentRef>,
        request: RequestKey,
    ) -> Result<RevisionReceipt> {
        self.save_with_edit(bytes, base, request, None)
    }

    fn save_with_edit(
        &self,
        bytes: &[u8],
        base: Option<ContentRef>,
        request: RequestKey,
        edit: Option<&polar_ideacave::ledger_directory::DirectoryEdit>,
    ) -> Result<RevisionReceipt> {
        let limits = Limits::default();
        let tree = polar_ideacave::parse_idea(bytes, &limits)?;
        let subject = tree
            .root_node()
            .uuid()
            .ok_or(Error::Invalid("root UUID required"))?;
        let encoded = polar_ideacave::encode_idea(&tree, &limits)?;
        let content = encoded.candidate_ref().clone();
        let state = RevisionState::Content {
            content: content.clone(),
        };
        let spec = AppendRevision {
            subject,
            request,
            state: state.clone(),
            branch: "main".into(),
            parents: base.iter().cloned().collect(),
            expected_head: base.clone(),
            destination: LocationId::new("local")?,
        };
        let snapshot = self.index.version_snapshot(self.scope)?;
        if let Some(prior) = snapshot.replay(&spec)? {
            return Ok(prior);
        }
        if snapshot.head(subject, "main")? != base {
            return Err(Error::Conflict);
        }
        let parents = base
            .as_ref()
            .map(|r| self.revision(r))
            .transpose()?
            .into_iter()
            .collect::<Vec<_>>();
        if let Some(parent) = parents.first() {
            if parent.revision().state() == &state {
                return Ok(RevisionReceipt {
                    subject,
                    branch: "main".into(),
                    revision: parent.content().clone(),
                    previous: parent.revision().parents().first().cloned(),
                    state,
                    height: parent.revision().height(),
                });
            }
        }
        let document = self.cas.publish_shared_bytes(encoded.bytes())?;
        if document != content {
            return Err(Error::Conflict);
        }
        let revision = Revision::new(
            RevisionDraft {
                subject,
                parents: spec.parents.clone(),
                state: state.clone(),
                occurrence: format!(
                    "revision-{}",
                    ObjectId::for_bytes(spec.request.as_str().as_bytes()).hex()
                ),
            },
            &parents,
        )?;
        let bytes = revision.canonical_bytes(&limits)?;
        let reference = self.cas.publish_shared_bytes(&bytes)?;
        let record = Revision::decode_cas(&bytes, &reference, &limits)?;
        let receipt = RevisionReceipt {
            subject,
            branch: spec.branch.clone(),
            revision: reference,
            previous: base,
            state,
            height: revision.height(),
        };
        let prepared = PreparedRevision {
            spec,
            record,
            ancestors: parents,
            receipt,
        };
        let records = [crate::index::records::idea(&document, &tree)?];
        let mut receipts = match edit {
            Some(edit) => self.index.commit_versions_with_directory_edit(
                self.scope, &[prepared], &records, Some(edit),
            )?,
            None => self.index.commit_versions_with_records(self.scope, &[prepared], &records)?,
        };
        receipts.pop()
            .ok_or(Error::Conflict)
    }

    fn revision(&self, reference: &ContentRef) -> Result<VerifiedRevision> {
        let limits = Limits::default();
        let bytes = self
            .cas
            .read_shared_bounded(reference, limits.max_bytes as u64)?;
        Ok(Revision::decode_cas(&bytes, reference, &limits)?)
    }

    pub fn load(&self, reference: &ContentRef) -> Result<Vec<u8>> {
        let revision = self.revision(reference)?;
        if !self
            .index
            .version_snapshot(self.scope)?
            .accepted(&revision)?
        {
            return Err(Error::Conflict);
        }
        let content = revision.revision().state().content();
        let bytes = self
            .cas
            .read_shared_bounded(content, Limits::default().max_bytes as u64)?;
        if ObjectId::for_bytes(&bytes) != content.id {
            return Err(Error::Conflict);
        }
        Ok(bytes)
    }

    /// Resolve only current documents containing this UUID through existing scoped definition rows.
    pub fn current_definitions(&self, subject: Uuid) -> Result<Vec<(String, serde_json::Value)>> {
        let snapshot = self.index.version_snapshot(self.scope)?;
        let generation = self.index.snapshot()?;
        let mut matches = Vec::new();
        let mut offset = 0;
        loop {
            let (total, refs) = snapshot.definitions(subject, offset, 128)?;
            offset += refs.len();
            for reference in refs {
                let doc = generation
                    .records
                    .get(&reference.document.id.to_string())
                    .ok_or(Error::Conflict)?;
                let root = generation
                    .nodes
                    .get(&crate::index::records::node_key(&polar_ideacave::NodeRef {
                        document: reference.document.clone(),
                        node: doc.root.clone(),
                        expected_uuid: None,
                    }))
                    .ok_or(Error::Conflict)?;
                let tree = root.reference.expected_uuid.ok_or(Error::Conflict)?;
                if snapshot
                    .current_versions(tree, "main")?
                    .iter()
                    .any(|v| v.state.content() == &reference.document)
                {
                    let node = generation
                        .nodes
                        .get(&crate::index::records::node_key(&reference))
                        .ok_or(Error::Conflict)?;
                    matches.push((root.title().to_owned(), node.properties.clone()));
                }
            }
            if offset >= total {
                return Ok(matches);
            }
        }
    }

    /// Resolve local containment using definition and inbound-target postings from one generation.
    pub fn member_ancestry(
        &self,
        members: &[Uuid],
        group_type: &str,
        member_type: &str,
        relation: &str,
    ) -> Result<BTreeMap<Uuid, MemberAncestry>> {
        use serde_json::json;

        let generation = self.index.snapshot()?;
        let versions = generation.version_snapshot(self.scope);
        let mut trees = BTreeMap::new();
        let mut current = BTreeMap::new();
        let mut frontier = BTreeMap::new();
        for id in members {
            for key in generation.posting(json!(["uuid", id, self.scope]))? {
                let member = generation.nodes.get(&key).ok_or(Error::Conflict)?;
                if member.kind != member_type {
                    continue;
                }
                let doc = &member.reference.document;
                let record = generation
                    .records
                    .get(&doc.id.to_string())
                    .ok_or(Error::Conflict)?;
                let root = generation
                    .nodes
                    .get(&format!("{}/{}", doc.id, record.root))
                    .ok_or(Error::Conflict)?;
                let tree_id = root.reference.expected_uuid.ok_or(Error::Conflict)?;
                if let std::collections::btree_map::Entry::Vacant(entry) = current.entry(tree_id) {
                    let heads = versions.current_versions(tree_id, "main")?;
                    entry.insert(
                        heads
                            .into_iter()
                            .map(|h| h.state.content().id.to_string())
                            .collect::<BTreeSet<_>>(),
                    );
                }
                if root.kind != group_type || !current[&tree_id].contains(&doc.id.to_string()) {
                    continue;
                }
                trees.entry(tree_id).or_insert_with(|| MemberAncestry {
                    title: root.title().to_owned(),
                    ..MemberAncestry::default()
                });
                frontier.insert(key, tree_id);
            }
        }
        let mut visited = BTreeSet::new();
        while !frontier.is_empty() {
            let mut requested = BTreeMap::new();
            for (key, tree_id) in std::mem::take(&mut frontier) {
                if !visited.insert(key.clone()) {
                    continue;
                }
                let child = generation.nodes.get(&key).ok_or(Error::Conflict)?;
                let child_id = child.reference.expected_uuid.ok_or(Error::Conflict)?;
                if child_id == tree_id {
                    continue;
                }
                let doc = &child.reference.document;
                for key in generation.posting(json!(["target", doc.id, child.reference.node]))? {
                    let parent = generation.nodes.get(&key).ok_or(Error::Conflict)?;
                    if parent.kind == group_type && parent.reference.document == *doc {
                        requested
                            .entry((tree_id, key))
                            .or_insert_with(BTreeMap::new)
                            .insert(child.reference.node.as_str(), child_id);
                    }
                }
            }
            // Check a parent's typed slots once for the entire frontier, even for a wide group.
            for ((tree_id, key), children) in requested {
                let tree = trees.get_mut(&tree_id).ok_or(Error::Conflict)?;
                let parent = generation.nodes.get(&key).ok_or(Error::Conflict)?;
                let parent_id = parent.reference.expected_uuid.ok_or(Error::Conflict)?;
                for (slot, edge) in &parent.relations {
                    let polar_ideacave::Reference::Local { node } = &edge.target else {
                        continue;
                    };
                    if edge.relation != relation {
                        continue;
                    }
                    if let Some(&child_id) = children.get(node.as_str()) {
                        tree.edges.insert((parent_id, slot.clone(), child_id));
                        tree.groups
                            .entry(parent_id)
                            .or_insert_with(|| parent.title().to_owned());
                        frontier.insert(key.clone(), tree_id);
                    }
                }
            }
        }
        Ok(trees)
    }

    /// Search the published group text and follow local membership edges in the same generation.
    pub fn current_members_matching(
        &self, text: &str, group_type: &str, member_type: &str, relation: &str,
    ) -> Result<Vec<(String, std::sync::Arc<polar_ideacave_index::documents::Node>)>> {
        self.current_members_matching_except(text,group_type,member_type,relation,&BTreeSet::new())
    }

    pub fn current_members_matching_except(&self,text:&str,group_type:&str,member_type:&str,relation:&str,excluded:&BTreeSet<Uuid>) -> Result<Vec<(String,std::sync::Arc<polar_ideacave_index::documents::Node>)>> {
        if self.heads()?.is_empty() { return Ok(Vec::new()); }
        self.index.snapshot()?.current_members_matching(self.scope, text, group_type, member_type, relation,excluded)
    }

    pub fn heads(&self) -> Result<Vec<polar_ideacave::search::ObservedHead>> {
        self.index.version_snapshot(self.scope)?.heads()
    }

    pub fn versions(
        &self,
        subject: Uuid,
        offset: usize,
    ) -> Result<polar_ideacave::search::HistoryReport> {
        self.index
            .version_snapshot(self.scope)?
            .versions(subject, Some("main"), offset, 100)
    }
}
