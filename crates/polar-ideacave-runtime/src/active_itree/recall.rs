//! Resolve only text-matched topic subtrees and exact confirmed keyword postings.
use super::{
    objects::SELECTED,
    store::{Tree, BY_TOPIC, CHILDREN, TREES},
    ActiveTreeSnapshot, TopicSearchSnapshot,
};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Default, Debug)]
pub struct ClassificationHit {
    pub best_topic_rank: Option<usize>,
    pub topics: BTreeSet<(Uuid, Uuid)>,
    pub keywords: BTreeSet<String>,
}
#[derive(Debug, Clone)]
pub struct TreeSummary {
    pub id: Uuid,
    pub title: String,
    pub perspective: String,
    pub sequence: u64,
}
impl ActiveTreeSnapshot {
    pub fn trees(&self) -> Result<Vec<TreeSummary>> {
        self.0
            .open_table(TREES)?
            .range(0..=u128::MAX)?
            .map(|row| {
                let (id, v) = row?;
                let t: Tree = serde_json::from_slice(v.value())?;
                Ok(TreeSummary {
                    id: Uuid::from_u128(id.value()),
                    title: t.title,
                    perspective: t.perspective,
                    sequence: t.sequence,
                })
            })
            .collect()
    }
    pub fn tree(&self, id: Uuid) -> Result<TreeSummary> {
        let table = self.0.open_table(TREES)?;
        let row = table
            .get(id.as_u128())?
            .context("Missing classification tree")?;
        let t: Tree = serde_json::from_slice(row.value())?;
        Ok(TreeSummary {
            id,
            title: t.title,
            perspective: t.perspective,
            sequence: t.sequence,
        })
    }
    pub fn topic_path(&self, tree: Uuid, topic: Uuid) -> Result<Vec<String>> {
        let mut path = Vec::new();
        let mut next = (tree != topic).then_some(topic);
        while let Some(id) = next {
            let node = self.topic(tree, id)?;
            next = node.location.parent;
            path.push(node.title);
        }
        path.push(self.tree(tree)?.title);
        path.reverse();
        Ok(path)
    }
}
impl TopicSearchSnapshot {
    pub fn recall(
        &self,
        query: &str,
        keywords: &[String],
    ) -> Result<BTreeMap<Uuid, ClassificationHit>> {
        let mut results = BTreeMap::<Uuid, ClassificationHit>::new();
        for word in keywords {
            for object in self.relations.keyword_objects(word)? {
                results
                    .entry(object)
                    .or_default()
                    .keywords
                    .insert(word.clone());
            }
        }
        let mut visited = BTreeSet::new();
        let count = usize::try_from(self.document_count())?;
        let mut stack = Vec::new();
        let selected = self.relations.0.open_table(SELECTED)?;
        let members = self.relations.0.open_table(BY_TOPIC)?;
        let children = self.relations.0.open_table(CHILDREN)?;
        for (rank, (tree, topic, _)) in self.find(query, 0, count)?.into_iter().enumerate() {
            let t = tree.as_u128();
            stack.push(topic);
            while let Some(id) = stack.pop() {
                if !visited.insert((tree, id)) {
                    continue;
                }
                let mut record = |object| {
                    let hit = results.entry(Uuid::from_u128(object)).or_default();
                    hit.best_topic_rank.get_or_insert(rank);
                    hit.topics.insert((tree, id));
                };
                if tree == id {
                    for row in selected.range((t, 0)..=(t, u128::MAX))? {
                        record(row?.0.value().1);
                    }
                } else {
                    let p = id.as_u128();
                    for row in members.range((t, p, 0, 0)..=(t, p, u64::MAX, u128::MAX))? {
                        record(row?.0.value().3);
                    }
                }
                let p = id.as_u128();
                for row in children.range((t, p, 0, 0)..=(t, p, u64::MAX, u128::MAX))? {
                    stack.push(Uuid::from_u128(row?.0.value().3));
                }
            }
        }
        Ok(results)
    }
}
