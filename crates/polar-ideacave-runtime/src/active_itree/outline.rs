//! Budgeted depth-first traversal. Each open child range belongs to one read snapshot.
use super::{store::CHILDREN, ActiveTreeSnapshot, Topic};
use anyhow::Result;
use redb::Range;
use uuid::Uuid;

type ChildRange = Range<'static, (u128, u128, u64, u128), ()>;
pub struct TopicOutline<'a> {
    snapshot: &'a ActiveTreeSnapshot,
    tree: Uuid,
    root: Option<Uuid>,
    stack: Vec<ChildRange>,
    depth: usize,
}
impl ActiveTreeSnapshot {
    /// Root is depth zero. A cursor may be resumed for another page on this snapshot.
    pub fn outline(&self, tree: Uuid, root: Uuid, depth: usize) -> TopicOutline<'_> {
        TopicOutline {
            snapshot: self,
            tree,
            root: Some(root),
            stack: Vec::new(),
            depth,
        }
    }
}
impl TopicOutline<'_> {
    pub fn next_page(&mut self, limit: usize) -> Result<Vec<Topic>> {
        let mut topics = Vec::new();
        while topics.len() < limit {
            let id = if let Some(root) = self.root.take() {
                root
            } else if let Some(children) = self.stack.last_mut() {
                if let Some(edge) = children.next() {
                    Uuid::from_u128(edge?.0.value().3)
                } else {
                    self.stack.pop();
                    continue;
                }
            } else {
                break;
            };
            let topic = self.snapshot.topic(self.tree, id)?;
            if self.stack.len() < self.depth {
                let tree = self.tree.as_u128();
                let parent = topic.id.as_u128();
                self.stack.push(
                    self.snapshot
                        .0
                        .open_table(CHILDREN)?
                        .range((tree, parent, 0, 0)..=(tree, parent, u64::MAX, u128::MAX))?,
                );
            }
            topics.push(topic);
        }
        Ok(topics)
    }
}
