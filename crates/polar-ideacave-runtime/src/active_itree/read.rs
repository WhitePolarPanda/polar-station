use super::{
    store::{BY_OBJECT, BY_TOPIC, CHILDREN, TOPICS},
    Topic,
};
use anyhow::{Context, Result};
use redb::ReadTransaction;
use std::{
    collections::BTreeMap,
    ops::Bound::{Excluded, Included},
};
use uuid::Uuid;

/// All ranges, reverse lookups and ancestor walks use one stable relation snapshot.
pub struct ActiveTreeSnapshot(pub(super) ReadTransaction);
pub struct SelectionSummary {
    pub id: Uuid,
    pub title: String,
    pub saved_ms: u64,
    pub count: u64,
}

impl ActiveTreeSnapshot {
    pub fn saved_selections(
        &self,
        before: Option<(u64, Uuid)>,
        limit: usize,
    ) -> Result<Vec<SelectionSummary>> {
        let rows = match self.0.open_table(super::store::SELECTIONS) {
            Ok(rows) => rows,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let end = before.map_or(std::ops::Bound::Unbounded, |(ms, id)| {
            Excluded((ms, id.as_u128()))
        });
        rows.range((std::ops::Bound::Unbounded, end))?
            .rev()
            .take(limit)
            .map(|row| {
                let (key, value) = row?;
                let (saved_ms, id) = key.value();
                let (title, count) = value.value();
                Ok(SelectionSummary {
                    id: Uuid::from_u128(id),
                    saved_ms,
                    title: title.to_owned(),
                    count,
                })
            })
            .collect()
    }

    pub fn topic(&self, tree: Uuid, id: Uuid) -> Result<Topic> {
        let rows = self.0.open_table(TOPICS)?;
        let row = rows
            .get((tree.as_u128(), id.as_u128()))?
            .context("Missing topic")?;
        Ok(serde_json::from_slice(row.value())?)
    }
    pub fn children(
        &self,
        tree: Uuid,
        parent: Option<Uuid>,
        after: Option<(u64, Uuid)>,
        limit: usize,
    ) -> Result<Vec<Topic>> {
        let t = tree.as_u128();
        let p = parent.unwrap_or(tree).as_u128();
        let start = after.map_or(Included((t, p, 0, 0)), |(o, u)| {
            Excluded((t, p, o, u.as_u128()))
        });
        let rows = self.0.open_table(CHILDREN)?;
        rows.range((start, Included((t, p, u64::MAX, u128::MAX))))?
            .take(limit)
            .map(|row| self.topic(tree, Uuid::from_u128(row?.0.value().3)))
            .collect()
    }
    pub fn members(
        &self,
        tree: Uuid,
        topic: Uuid,
        after: Option<(u64, Uuid)>,
        limit: usize,
    ) -> Result<Vec<Uuid>> {
        let t = tree.as_u128();
        let p = topic.as_u128();
        let start = after.map_or(Included((t, p, 0, 0)), |(o, u)| {
            Excluded((t, p, o, u.as_u128()))
        });
        let rows = self.0.open_table(BY_TOPIC)?;
        rows.range((start, Included((t, p, u64::MAX, u128::MAX))))?
            .take(limit)
            .map(|row| Ok(Uuid::from_u128(row?.0.value().3)))
            .collect()
    }
    pub fn memberships(&self, object: Uuid) -> Result<Vec<(Uuid, Uuid)>> {
        let o = object.as_u128();
        self.0
            .open_table(BY_OBJECT)?
            .range((o, 0, 0)..=(o, u128::MAX, u128::MAX))?
            .map(|r| {
                let (_, tree, topic) = r?.0.value();
                Ok((Uuid::from_u128(tree), Uuid::from_u128(topic)))
            })
            .collect()
    }
    pub fn ancestor_outline(&self, tree: Uuid, topics: &[Uuid]) -> Result<BTreeMap<Uuid, Topic>> {
        let mut outline = BTreeMap::new();
        for id in topics {
            let mut next = Some(*id);
            while let Some(id) = next {
                if outline.contains_key(&id) {
                    break;
                }
                let t = self.topic(tree, id)?;
                next = t.location.parent;
                outline.insert(id, t);
            }
        }
        Ok(outline)
    }
}
impl ActiveTreeSnapshot {
    pub fn evidence(
        &self,
        tree: Uuid,
        topic: Uuid,
        object: Uuid,
    ) -> Result<Vec<(Uuid, String, serde_json::Value)>> {
        let (tree, topic, object) = (tree.as_u128(), topic.as_u128(), object.as_u128());
        self.0
            .open_table(super::store::PROOFS)?
            .range((tree, topic, object, 0)..=(tree, topic, object, u128::MAX))?
            .map(|r| {
                let (k, v) = r?;
                let (reason, evidence) = serde_json::from_slice(v.value())?;
                Ok((Uuid::from_u128(k.value().3), reason, evidence))
            })
            .collect()
    }
    /// Child-before-parent order lets a single confirmed batch record every deletion.
    pub fn deletion_edits(&self, tree: Uuid, root: Uuid) -> Result<Vec<super::Edit>> {
        let mut stack = vec![self.topic(tree, root)?];
        let mut edits = Vec::new();
        while let Some(node) = stack.pop() {
            stack.extend(self.children(tree, Some(node.id), None, usize::MAX)?);
            edits.push(super::Edit::DeleteTopic { previous: node });
        }
        edits.reverse();
        Ok(edits)
    }
}

impl ActiveTreeSnapshot {
    /// Resolve memberships for exactly these objects and the distinct ancestors they need.
    pub fn member_ancestry(
        &self,
        members: &[Uuid],
    ) -> Result<BTreeMap<Uuid, crate::compact_documents::MemberAncestry>> {
        use super::{
            objects::SELECTED_BY_OBJECT,
            store::{Tree, EDGES, TREES},
        };
        use crate::compact_documents::MemberAncestry;
        let mut result = BTreeMap::<Uuid, MemberAncestry>::new();
        let selected = self.0.open_table(SELECTED_BY_OBJECT)?;
        let edges = self.0.open_table(EDGES)?;
        let trees = self.0.open_table(TREES)?;
        for &object in members {
            let o = object.as_u128();
            let memberships = self.memberships(object)?;
            for row in selected.range((o, 0)..=(o, u128::MAX))? {
                let t = row?.0.value().1;
                let tree = Uuid::from_u128(t);
                let branch = match result.entry(tree) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        let meta: Tree =
                            serde_json::from_slice(trees.get(t)?.context("Missing tree")?.value())?;
                        e.insert(MemberAncestry {
                            title: meta.title.clone(),
                            groups: BTreeMap::from([(tree, meta.title)]),
                            ..Default::default()
                        })
                    }
                };
                let range = memberships.partition_point(|(id, _)| *id < tree)
                    ..memberships.partition_point(|(id, _)| *id <= tree);
                if range.is_empty() {
                    branch
                        .edges
                        .insert((tree, format!("session-{object}"), object));
                }
                for &(_, topic) in &memberships[range] {
                    let order = edges
                        .get((t, topic.as_u128(), o))?
                        .context("Missing membership")?
                        .value()
                        .0;
                    branch.edges.insert((
                        topic,
                        format!("session-{order:016x}-{}", object.simple()),
                        object,
                    ));
                    let mut child = topic;
                    while !branch.groups.contains_key(&child) {
                        let node = self.topic(tree, child)?;
                        let parent = node.location.parent.unwrap_or(tree);
                        branch.groups.insert(child, node.title);
                        branch.edges.insert((
                            parent,
                            format!("topic-{:016x}-{}", node.location.order, child.simple()),
                            child,
                        ));
                        child = parent;
                    }
                }
            }
        }
        Ok(result)
    }
}
