use super::{objects, search::TopicIndex, ActiveTreeSnapshot, Edit, EditBatch, Topic};
use anyhow::{ensure, Context, Result};
use polar_cas::{canonical::canonical_json_bytes, ObjectId};
use polar_ideacave_ledger::{BatchPosition, DurableStream, Entry};
use redb::{Database, ReadableTable, TableDefinition, WriteTransaction};
use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

pub(super) const TREES: TableDefinition<u128, &[u8]> = TableDefinition::new("trees");
pub(super) const TOPICS: TableDefinition<(u128, u128), &[u8]> = TableDefinition::new("topics");
const RETIRED: TableDefinition<(u128, u128), ()> = TableDefinition::new("retired_topic_ids");
pub(super) const CHILDREN: TableDefinition<(u128, u128, u64, u128), ()> =
    TableDefinition::new("children");
pub(super) const EDGES: TableDefinition<(u128, u128, u128), (u64, u64)> =
    TableDefinition::new("membership");
pub(super) const BY_TOPIC: TableDefinition<(u128, u128, u64, u128), ()> =
    TableDefinition::new("by_topic");
pub(super) const BY_OBJECT: TableDefinition<(u128, u128, u128), ()> =
    TableDefinition::new("by_object");
pub(super) const PROOFS: TableDefinition<(u128, u128, u128, u128), &[u8]> =
    TableDefinition::new("evidence");
pub(super) const SELECTIONS: TableDefinition<(u64, u128), (&str, u64)> =
    TableDefinition::new("saved_selections");
pub(super) const RECEIPTS: TableDefinition<u128, &[u8]> = TableDefinition::new("receipts");
pub(super) const CHECKPOINT: TableDefinition<u8, (u128, u64)> =
    TableDefinition::new("relation_checkpoint");

#[derive(Serialize, Deserialize)]
pub(super) struct Tree {
    pub title: String,
    pub perspective: String,
    pub sequence: u64,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Receipt {
    pub tree: Uuid,
    pub sequence: u64,
    fingerprint: ObjectId,
    pub origin: serde_json::Value,
}

pub struct ActiveTreeStore {
    pub(super) db: Database,
    pub(super) search: Option<TopicIndex>,
    pub(super) root: std::path::PathBuf,
    pub(super) log: DurableStream,
    needs_reopen: bool,
}
impl ActiveTreeStore {
    pub fn open(root: &Path, stream: Uuid) -> Result<Self> {
        polar_ideacave_ledger::prepare_directory(root)?;
        let db = Database::create(root.join("active.redb"))?;
        if db.begin_read()?.list_tables()?.next().is_none() {
            let tx = db.begin_write()?;
            tx.open_table(objects::SELECTED)?;
            tx.open_table(objects::SELECTED_BY_OBJECT)?;
            tx.open_table(objects::LABELS)?;
            tx.open_multimap_table(objects::BY_LABEL)?;
            tx.open_table(TREES)?;
            tx.open_table(RETIRED)?;
            tx.open_table(TOPICS)?;
            tx.open_table(CHILDREN)?;
            tx.open_table(EDGES)?;
            tx.open_table(BY_TOPIC)?;
            tx.open_table(BY_OBJECT)?;
            tx.open_table(PROOFS)?;
            tx.open_table(RECEIPTS)?;
            tx.open_table(CHECKPOINT)?;
            tx.commit()?;
        }
        let checkpoint = db.begin_read()?.open_table(CHECKPOINT)?.get(0)?.map(|r| {
            let (file, end) = r.value();
            BatchPosition {
                file: Uuid::from_u128(file),
                end,
            }
        });
        let log = DurableStream::open(
            &root.join("operations"),
            stream,
            checkpoint,
            |position, entries| {
                let tx = db.begin_write()?;
                let mut text_changed = false;
                for e in entries {
                    let batch: EditBatch = EditBatch::deserialize(&e.value)?;
                    ensure!(
                        e.key == batch.request.to_string(),
                        "Invalid edit request key"
                    );
                    apply_batch(&tx, &batch)?;
                    text_changed |= batch.edits.iter().any(Edit::affects_topic_text);
                }
                finish(tx, position, text_changed)
            },
        )?;
        Ok(Self {
            db,
            log,
            needs_reopen: false,
            search: None,
            root: root.to_owned(),
        })
    }
    pub fn needs_reopen(&self) -> bool {
        self.needs_reopen
    }
    pub fn snapshot(&self) -> Result<ActiveTreeSnapshot> {
        ensure!(
            !self.needs_reopen,
            "Reopen active tree after a commit failure"
        );
        Ok(ActiveTreeSnapshot(self.db.begin_read()?))
    }
    pub fn apply(&mut self, batch: &EditBatch) -> Result<u64> {
        ensure!(
            !self.needs_reopen,
            "Reopen active tree after a commit failure"
        );
        let tx = self.db.begin_write()?;
        let fingerprint = ObjectId::for_bytes(&canonical_json_bytes(batch)?);
        if let Some(previous) = tx.open_table(RECEIPTS)?.get(batch.request.as_u128())? {
            let receipt: Receipt = serde_json::from_slice(previous.value())?;
            ensure!(
                receipt.fingerprint == fingerprint,
                "Request key already used for different edits"
            );
            return Ok(receipt.sequence);
        }
        let sequence = project(&tx, batch, fingerprint)?;
        let entry = Entry {
            key: batch.request.to_string(),
            value: serde_json::to_value(batch)?,
        };
        // All validation and the local delta are staged. Only the append is
        // authoritative. An interrupted second commit is repaired from its suffix.
        self.needs_reopen = true;
        let position = self.log.append(&[entry])?;
        finish(
            tx,
            position,
            batch.edits.iter().any(Edit::affects_topic_text),
        )?;
        self.needs_reopen = false;
        Ok(sequence)
    }
}
fn finish(tx: WriteTransaction, position: BatchPosition, text_changed: bool) -> Result<()> {
    if text_changed {
        tx.open_table(CHECKPOINT)?
            .insert(1, (position.file.as_u128(), position.end))?;
    }
    tx.open_table(CHECKPOINT)?
        .insert(0, (position.file.as_u128(), position.end))?;
    tx.commit()?;
    Ok(())
}
fn apply_batch(tx: &WriteTransaction, batch: &EditBatch) -> Result<()> {
    let fingerprint = ObjectId::for_bytes(&canonical_json_bytes(batch)?);
    ensure!(
        tx.open_table(RECEIPTS)?
            .get(batch.request.as_u128())?
            .is_none(),
        "Duplicate request in committed log"
    );
    project(tx, batch, fingerprint)?;
    Ok(())
}
fn project(tx: &WriteTransaction, batch: &EditBatch, fingerprint: ObjectId) -> Result<u64> {
    ensure!(!batch.edits.is_empty(), "Missing edits");
    let tree = batch.tree.as_u128();
    let mut trees = tx.open_table(TREES)?;
    let mut metadata: Option<Tree> = trees
        .get(tree)?
        .map(|r| serde_json::from_slice(r.value()))
        .transpose()?;
    ensure!(
        batch.base <= metadata.as_ref().map_or(0, |t| t.sequence),
        "Tree base is ahead of confirmed edits"
    );
    for edit in &batch.edits {
        match edit {
            Edit::CreateTree { title, perspective } => {
                ensure!(
                    metadata.is_none()
                        && !title.trim().is_empty()
                        && !perspective.trim().is_empty(),
                    "Invalid tree creation"
                );
                metadata = Some(Tree {
                    title: title.clone(),
                    perspective: perspective.clone(),
                    sequence: 0,
                });
            }
            edit => {
                let current = metadata.as_ref().context("Missing tree")?;
                project_edit(
                    tx,
                    batch,
                    current
                        .sequence
                        .checked_add(1)
                        .context("Tree sequence overflow")?,
                    edit,
                )?;
            }
        }
    }
    let mut metadata = metadata.context("Missing tree")?;
    if batch
        .edits
        .iter()
        .any(|edit| !matches!(edit, Edit::SaveSelection { .. }))
    {
        metadata.sequence = metadata
            .sequence
            .checked_add(1)
            .context("Tree sequence overflow")?;
        trees.insert(tree, serde_json::to_vec(&metadata)?.as_slice())?;
    }
    let sequence = metadata.sequence;
    tx.open_table(RECEIPTS)?.insert(
        batch.request.as_u128(),
        serde_json::to_vec(&Receipt {
            tree: batch.tree,
            sequence,
            fingerprint,
            origin: batch.origin.clone(),
        })?
        .as_slice(),
    )?;
    Ok(sequence)
}
fn topic(tx: &WriteTransaction, tree: u128, id: Uuid) -> Result<Topic> {
    let rows = tx.open_table(TOPICS)?;
    let row = rows.get((tree, id.as_u128()))?.context("Missing topic")?;
    Ok(serde_json::from_slice(row.value())?)
}
fn parent_key(tree: u128, id: Option<Uuid>) -> u128 {
    id.map_or(tree, |u| u.as_u128())
}

fn project_edit(
    tx: &WriteTransaction,
    batch: &EditBatch,
    sequence: u64,
    edit: &Edit,
) -> Result<()> {
    let tree = batch.tree.as_u128();
    let request = batch.request.as_u128();
    match edit {
        Edit::SaveSelection {
            title,
            saved_ms,
            count,
        } => {
            ensure!(
                *count > 0 && !title.trim().is_empty(),
                "Invalid saved selection"
            );
            tx.open_table(SELECTIONS)?
                .insert((*saved_ms, request), (title.as_str(), *count))?;
        }
        Edit::CreateTree { .. } => unreachable!("handled with tree metadata"),
        Edit::CreateTopic { topic: t } => {
            let id = t.id.as_u128();
            ensure!(tree != id && !t.title.trim().is_empty(), "Invalid topic");
            ensure!(
                tx.open_table(RETIRED)?.get((tree, id))?.is_none()
                    && tx.open_table(objects::SELECTED)?.get((tree, id))?.is_none(),
                "Topic identity is already in use"
            );
            if let Some(parent) = t.location.parent {
                topic(tx, tree, parent)?;
            }
            let mut rows = tx.open_table(TOPICS)?;
            ensure!(rows.get((tree, id))?.is_none(), "Topic already exists");
            rows.insert((tree, id), serde_json::to_vec(t)?.as_slice())?;
            tx.open_table(CHILDREN)?.insert(
                (
                    tree,
                    parent_key(tree, t.location.parent),
                    t.location.order,
                    id,
                ),
                (),
            )?;
        }
        Edit::SelectObject { object, order } => {
            objects::select(tx, tree, object.as_u128(), *order, request)?
        }
        Edit::ConfirmKeyword { object, display } => {
            objects::select(tx, tree, object.as_u128(), u64::MAX, request)?;
            objects::confirm(tx, object.as_u128(), display, request)?;
        }
        Edit::DeleteTopic { previous } => {
            let id = previous.id.as_u128();
            ensure!(
                topic(tx, tree, previous.id)? == *previous,
                "Topic changed since the draft"
            );
            ensure!(
                tx.open_table(CHILDREN)?
                    .range((tree, id, 0, 0)..=(tree, id, u64::MAX, u128::MAX))?
                    .next()
                    .transpose()?
                    .is_none(),
                "Topic has children"
            );
            let members: Vec<_> = tx
                .open_table(BY_TOPIC)?
                .range((tree, id, 0, 0)..=(tree, id, u64::MAX, u128::MAX))?
                .map(|r| r.map(|(k, _)| k.value().3))
                .collect::<Result<_, _>>()?;
            for object in members {
                remove_member(tx, tree, id, object, batch.base, sequence)?;
            }
            tx.open_table(TOPICS)?.remove((tree, id))?;
            tx.open_table(RETIRED)?.insert((tree, id), ())?;
            tx.open_table(CHILDREN)?.remove((
                tree,
                parent_key(tree, previous.location.parent),
                previous.location.order,
                id,
            ))?;
        }
        Edit::SetTopicText {
            id,
            previous_title,
            previous_description,
            title,
            description,
        } => {
            let mut t = topic(tx, tree, *id)?;
            ensure!(
                t.title == *previous_title && t.description == *previous_description,
                "Topic text changed"
            );
            ensure!(!title.trim().is_empty(), "Missing topic title");
            t.title.clone_from(title);
            t.description.clone_from(description);
            tx.open_table(TOPICS)?
                .insert((tree, id.as_u128()), serde_json::to_vec(&t)?.as_slice())?;
        }
        Edit::MoveTopic { id, from, to } => {
            let mut t = topic(tx, tree, *id)?;
            ensure!(t.location == *from, "Topic moved since the draft");
            let mut ancestor = to.parent;
            while let Some(parent) = ancestor {
                ensure!(parent != *id, "Destination is inside the moved topic");
                ancestor = topic(tx, tree, parent)?.location.parent;
            }
            let mut children = tx.open_table(CHILDREN)?;
            children.remove((
                tree,
                parent_key(tree, from.parent),
                from.order,
                id.as_u128(),
            ))?;
            children.insert(
                (tree, parent_key(tree, to.parent), to.order, id.as_u128()),
                (),
            )?;
            t.location = to.clone();
            tx.open_table(TOPICS)?
                .insert((tree, id.as_u128()), serde_json::to_vec(&t)?.as_slice())?;
        }
        Edit::AddMember {
            topic: id,
            object,
            order,
            reason,
            evidence,
        } => {
            let id = id.as_u128();
            let object = object.as_u128();
            ensure!(
                tx.open_table(TOPICS)?.get((tree, id))?.is_some(),
                "Membership target was deleted"
            );
            objects::select(tx, tree, object, *order, request)?;
            let mut edges = tx.open_table(EDGES)?;
            if edges.get((tree, id, object))?.is_none() {
                edges.insert((tree, id, object), (*order, sequence))?;
                tx.open_table(BY_TOPIC)?
                    .insert((tree, id, *order, object), ())?;
                tx.open_table(BY_OBJECT)?.insert((object, tree, id), ())?;
            }
            let mut proofs = tx.open_table(PROOFS)?;
            let key = (tree, id, object, request);
            let proof = serde_json::to_vec(&(reason, evidence))?;
            if let Some(old) = proofs.get(key)? {
                ensure!(
                    old.value() == proof,
                    "Conflicting evidence for the same membership in one request"
                );
            }
            proofs.insert(key, proof.as_slice())?;
        }
        Edit::RemoveMember { topic, object } => remove_member(
            tx,
            tree,
            topic.as_u128(),
            object.as_u128(),
            batch.base,
            sequence,
        )?,
    }
    Ok(())
}
fn remove_member(
    tx: &WriteTransaction,
    tree: u128,
    id: u128,
    object: u128,
    base: u64,
    sequence: u64,
) -> Result<()> {
    if let Some((order, created)) = tx
        .open_table(EDGES)?
        .remove((tree, id, object))?
        .map(|r| r.value())
    {
        ensure!(
            created <= base || created == sequence,
            "Membership was added after the draft"
        );
        tx.open_table(BY_TOPIC)?.remove((tree, id, order, object))?;
        tx.open_table(BY_OBJECT)?.remove((object, tree, id))?;
        tx.open_table(PROOFS)?.retain_in(
            (tree, id, object, 0)..=(tree, id, object, u128::MAX),
            |_, _| false,
        )?;
    }
    Ok(())
}
