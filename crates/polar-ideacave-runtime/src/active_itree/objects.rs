//! Explicit selections and user-confirmed, cross-tree session keywords.
use super::{store::RECEIPTS, ActiveTreeSnapshot};
use anyhow::{ensure, Context, Result};
use redb::{MultimapTableDefinition, ReadableTable, TableDefinition, WriteTransaction};
use uuid::Uuid;

pub(super) const SELECTED: TableDefinition<(u128, u128), (u64, u128)> =
    TableDefinition::new("selected");
pub(super) const LABELS: TableDefinition<(u128, &str), (&str, u128)> =
    TableDefinition::new("keywords");
pub(super) const BY_LABEL: MultimapTableDefinition<&str, u128> =
    MultimapTableDefinition::new("by_keyword");

pub(super) const SELECTED_BY_OBJECT: TableDefinition<(u128, u128), ()> =
    TableDefinition::new("selected_by_object");
fn normalize(display: &str) -> String {
    display
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
pub(super) fn select(
    tx: &WriteTransaction,
    tree: u128,
    object: u128,
    order: u64,
    request: u128,
) -> Result<()> {
    ensure!(
        tree != object
            && tx
                .open_table(super::store::TOPICS)?
                .get((tree, object))?
                .is_none(),
        "Object collides with a topic"
    );
    let mut table = tx.open_table(SELECTED)?;
    if table.get((tree, object))?.is_none() {
        table.insert((tree, object), (order, request))?;
        tx.open_table(SELECTED_BY_OBJECT)?
            .insert((object, tree), ())?;
    }
    Ok(())
}
pub(super) fn confirm(
    tx: &WriteTransaction,
    object: u128,
    display: &str,
    request: u128,
) -> Result<()> {
    let key = normalize(display);
    ensure!(!key.is_empty(), "Missing keyword");
    let mut table = tx.open_table(LABELS)?;
    if table.get((object, key.as_str()))?.is_none() {
        table.insert((object, key.as_str()), (display.trim(), request))?;
        tx.open_multimap_table(BY_LABEL)?
            .insert(key.as_str(), object)?;
    }
    Ok(())
}
impl ActiveTreeSnapshot {
    /// Enumerate explicit selections when opening a saved tree, including keyword-only objects.
    pub fn selected_objects(&self, tree: Uuid) -> Result<Vec<Uuid>> {
        let t = tree.as_u128();
        let rows = self.0.open_table(SELECTED)?;
        let mut objects = rows
            .range((t, 0)..=(t, u128::MAX))?
            .map(|row| {
                let (key, value) = row?;
                Ok((value.value().0, Uuid::from_u128(key.value().1)))
            })
            .collect::<Result<Vec<_>>>()?;
        objects.sort_unstable();
        Ok(objects.into_iter().map(|(_, id)| id).collect())
    }

    pub fn selected(&self, tree: Uuid, object: Uuid) -> Result<bool> {
        Ok(self
            .0
            .open_table(SELECTED)?
            .get((tree.as_u128(), object.as_u128()))?
            .is_some())
    }
    pub fn keyword_objects(&self, keyword: &str) -> Result<Vec<Uuid>> {
        self.0
            .open_multimap_table(BY_LABEL)?
            .get(normalize(keyword).as_str())?
            .map(|v| Ok(Uuid::from_u128(v?.value())))
            .collect()
    }
    pub fn keywords(&self, object: Uuid) -> Result<Vec<(String, Uuid)>> {
        let o = object.as_u128();
        let rows = self.0.open_table(LABELS)?;
        let mut values = Vec::new();
        for row in rows.range((o, "")..)? {
            let (key, value) = row?;
            if key.value().0 != o {
                break;
            }
            let (display, request) = value.value();
            values.push((display.to_owned(), Uuid::from_u128(request)));
        }
        Ok(values)
    }
    pub fn receipt(&self, request: Uuid) -> Result<Option<(Uuid, u64, serde_json::Value)>> {
        let rows = self.0.open_table(RECEIPTS)?;
        let Some(row) = rows.get(request.as_u128())? else {
            return Ok(None);
        };
        let receipt: super::store::Receipt = serde_json::from_slice(row.value())?;
        Ok(Some((receipt.tree, receipt.sequence, receipt.origin)))
    }

    pub fn origin(&self, request: Uuid) -> Result<serde_json::Value> {
        self.receipt(request)?
            .map(|(_, _, origin)| origin)
            .context("Missing confirmation")
    }
}
