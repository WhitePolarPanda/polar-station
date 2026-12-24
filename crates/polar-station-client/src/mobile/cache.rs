//! Mobile-private SQLite projections and durable compose state.

use anyhow::{ensure, Context, Result};
use polar_station_protocol::mobile_wire::{
    MobileAddressV1, MobileInboxItemV1, MobileInboxPageV1, MOBILE_ADDRESS_LIMIT, MOBILE_INBOX_PAGE_SIZE,
};
use polar_station_protocol::{
    MobileCatalogChangeV1, MobileSessionLocatorV1, MobileStationSessionV1,
};
use polar_station_session::session_list::{
    project_session_list, SessionListEntry, SessionListInput, SessionListSort,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod conversation;
pub(super) mod previews;

enum ReaderTable { Notice, Conversation }

fn conversation_cutoff() -> i64 {
    now_ms().saturating_sub(7 * 24 * 60 * 60 * 1000)
}

pub struct MobileCache {
    cache: Connection,
    durable: Connection,
    pub terminal: super::terminal_cache::TerminalCache,
}

#[derive(Serialize)]
pub struct CachedCatalog {
    pub host_label: String,
    pub sync_cursor: Option<String>,
    pub updated_at_ms: i64,
    pub sessions: Vec<MobileStationSessionV1>,
}

#[derive(Deserialize)]
pub struct CatalogQuery {
    pub hosts: Vec<String>,
    #[serde(default)]
    pub rows: Option<Vec<MobileStationSessionV1>>,
    #[serde(default)]
    pub excluding: HashSet<MobileSessionLocatorV1>,
    pub query: String,
    pub kind: String,
    pub host: String,
    pub project: String,
    pub status: String,
    pub sort: SessionListSort,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DraftAttachment {
    pub name: String,
    pub source: polar_station_protocol::mobile_file_wire::MobileFileSourceV1,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SavedDraft {
    pub text: String,
    pub pending: Option<String>,
    pub attachment_offer: Option<uuid::Uuid>,
    pub attachments: Vec<DraftAttachment>,
    pub pending_files: Vec<polar_station_protocol::mobile_file_wire::HistoryUpload>,
}

impl MobileCache {
    pub fn open(directory: &Path) -> Result<Self> {
        ensure!(
            directory.is_absolute(),
            "Station cache requires an absolute application directory"
        );
        std::fs::create_dir_all(directory)?;
        let cache = Connection::open(directory.join("station-cache.sqlite3"))?;
        let durable = Connection::open(directory.join("station-state.sqlite3"))?;
        cache.busy_timeout(Duration::from_secs(2))?;
        durable.busy_timeout(Duration::from_secs(2))?;
        cache.execute_batch(
            "PRAGMA page_size=4096;
             PRAGMA journal_mode=DELETE;
             PRAGMA max_page_count=12288;
             PRAGMA temp_store=MEMORY;
             CREATE TABLE IF NOT EXISTS session_summary (
                 host TEXT NOT NULL, locator TEXT NOT NULL,
                 value TEXT NOT NULL, read_at INTEGER NOT NULL,
                 PRIMARY KEY(host, locator)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS file_preview (
                 host TEXT NOT NULL, id TEXT NOT NULL, entry TEXT NOT NULL, saved INTEGER NOT NULL,
                 PRIMARY KEY(host,id)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS station_rendezvous (
                host TEXT PRIMARY KEY, offer TEXT NOT NULL, revision INTEGER NOT NULL,
                expires INTEGER NOT NULL, authority TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS feed_owner (host TEXT PRIMARY KEY, offer TEXT NOT NULL, revision INTEGER) STRICT;
             CREATE TABLE IF NOT EXISTS sync_cursor (
                 host TEXT PRIMARY KEY, label TEXT NOT NULL, cursor TEXT,
                 updated_at_ms INTEGER NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS inbox_notice (
                 host TEXT PRIMARY KEY, value TEXT NOT NULL, read_at INTEGER NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS screen_snapshot (
                 host TEXT NOT NULL, locator TEXT NOT NULL, value TEXT NOT NULL,
                 read_at INTEGER NOT NULL, PRIMARY KEY(host, locator)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS browse_page (host TEXT NOT NULL, view TEXT NOT NULL, value TEXT NOT NULL, read_at INTEGER NOT NULL, PRIMARY KEY(host,view)) STRICT;
             CREATE TABLE IF NOT EXISTS notice_content (host TEXT NOT NULL, notice TEXT NOT NULL, cursor TEXT NOT NULL, value TEXT NOT NULL, read_at INTEGER NOT NULL, PRIMARY KEY(host,notice,cursor)) STRICT;
             CREATE TABLE IF NOT EXISTS conversation_page (
                 host TEXT NOT NULL, locator TEXT NOT NULL, cursor TEXT NOT NULL,
                 revision TEXT NOT NULL, value TEXT NOT NULL, read_at INTEGER NOT NULL,
                 PRIMARY KEY(host, locator, cursor)
             ) STRICT;",
        )?;
        cache.execute_batch(conversation::SCHEMA)?;
        durable.execute_batch(
            "PRAGMA page_size=4096;
             PRAGMA journal_mode=DELETE;
             PRAGMA max_page_count=512;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS input_snapshot (
                 locator TEXT PRIMARY KEY, value TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS host_addresses (
                 host TEXT PRIMARY KEY, value TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS host_known_addresses (
                 host TEXT PRIMARY KEY, value TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS host_connected_lan (
                 host TEXT PRIMARY KEY, value TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS pending_upload (
                 host TEXT NOT NULL, offer TEXT NOT NULL, receipt TEXT NOT NULL,
                 name TEXT NOT NULL, PRIMARY KEY(host, offer, receipt)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS host_alias (
                 host TEXT PRIMARY KEY, name TEXT NOT NULL
             ) STRICT;",
        )?;
        Ok(Self { cache, durable, terminal: super::terminal_cache::TerminalCache::new(directory.join("station-terminal.sqlite3")) })
    }

    /// Last observed computer names for the host picker, without decoding session rows.
    pub fn computer_names(&self) -> Result<BTreeMap<String, String>> {
        let mut query = self.cache.prepare("SELECT host,label FROM sync_cursor")?;
        let names = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    pub fn host_aliases(&self) -> Result<BTreeMap<String, String>> {
        let mut query = self.durable.prepare("SELECT host,name FROM host_alias")?;
        let aliases = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(aliases)
    }

    pub fn save_host_alias(&self, host: &str, name: &str) -> Result<Option<String>> {
        let name = name.trim();
        if name.is_empty() {
            self.durable.execute("DELETE FROM host_alias WHERE host=?1", [host])?;
            return Ok(None);
        }
        ensure!(
            name.len() <= 96 && !name.chars().any(char::is_control),
            "Enter a single-line name up to 96 UTF-8 bytes."
        );
        self.durable.execute(
            "INSERT INTO host_alias VALUES (?1,?2)
             ON CONFLICT(host) DO UPDATE SET name=excluded.name",
            params![host, name],
        )?;
        Ok(Some(name.to_owned()))
    }

    pub fn addresses(&self, host: &str) -> Result<Vec<MobileAddressV1>> {
        address_list(&self.durable, "SELECT value FROM host_addresses WHERE host=?1", host)
    }

    pub fn save_addresses(&self, host: &str, addresses: &[polar_station_protocol::mobile_wire::MobileAddressV1]) -> Result<()> {
        write_addresses(&self.durable, host, addresses)
    }

    pub fn edit_address(
        &mut self,
        host: &str,
        previous: Option<&MobileAddressV1>,
        address: MobileAddressV1,
    ) -> Result<Vec<MobileAddressV1>> {
        let transaction = self.durable.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut addresses = address_list(
            &transaction, "SELECT value FROM host_addresses WHERE host=?1", host)?;
        let replaced = previous.unwrap_or(&address).authority();
        let authority = address.authority();
        addresses.retain(|saved| {
            let saved = saved.authority();
            !saved.eq_ignore_ascii_case(&replaced) && !saved.eq_ignore_ascii_case(&authority)
        });
        addresses.push(address);
        write_addresses(&transaction, host, &addresses)?;
        transaction.commit()?;
        Ok(addresses)
    }

    pub fn known_addresses(&self, host: &str) -> Result<Vec<MobileAddressV1>> {
        address_list(&self.durable, "SELECT value FROM host_known_addresses WHERE host=?1", host)
    }

    pub fn connected_lan(&self, host: &str) -> Result<Option<MobileAddressV1>> {
        let value: Option<String> = self.durable.query_row(
            "SELECT value FROM host_connected_lan WHERE host=?1", [host], |row| row.get(0),
        ).optional()?;
        value.map(|value| serde_json::from_str(&value)).transpose().map_err(Into::into)
    }

    pub fn remember_connected_lan(&self, host: &str, address: &MobileAddressV1) -> Result<()> {
        if address.network == polar_station_protocol::mobile_wire::MobileNetworkV1::LocalNetwork {
            self.durable.execute(
                "INSERT INTO host_connected_lan VALUES (?1,?2)
                 ON CONFLICT(host) DO UPDATE SET value=excluded.value WHERE value<>excluded.value",
                params![host, serde_json::to_string(address)?],
            )?;
        }
        Ok(())
    }

    pub fn remember_addresses(&mut self, host: &str, fresh: Vec<MobileAddressV1>) -> Result<()> {
        let transaction = self.durable.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let previous = address_list(
            &transaction, "SELECT value FROM host_known_addresses WHERE host=?1", host)?;
        let mut seen = std::collections::HashSet::new();
        let addresses: Vec<_> = fresh.into_iter().chain(previous)
            .filter(|address| address.validate() && seen.insert(address.authority().to_ascii_lowercase()))
            .take(MOBILE_ADDRESS_LIMIT)
            .collect();
        transaction.execute(
            "INSERT INTO host_known_addresses VALUES (?1,?2)
             ON CONFLICT(host) DO UPDATE SET value=excluded.value",
            params![host, serde_json::to_string(&addresses)?],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn catalog(&self, host: &str) -> Result<CachedCatalog> {
        let (host_label, sync_cursor, updated_at_ms) = self
            .cache
            .query_row(
                "SELECT label,cursor,updated_at_ms FROM sync_cursor WHERE host=?1",
                [host],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .unwrap_or_default();
        let mut query = self.cache.prepare(
            "SELECT value FROM session_summary WHERE host=?1 ORDER BY locator LIMIT 1000",
        )?;
        let values = query.query_map([host], |row| row.get::<_, String>(0))?;
        let sessions = values
            .map(|data| Ok(serde_json::from_str(&data?)?))
            .collect::<Result<Vec<_>>>()?;
        Ok(CachedCatalog {
            host_label,
            sync_cursor,
            updated_at_ms,
            sessions,
        })
    }

    /// Apply the desktop Sessions ordering and filtering to already cached
    /// mobile rows. Opening list options does not request data from any Host.
    pub fn project_catalog(&self, query: CatalogQuery) -> Result<Vec<MobileSessionLocatorV1>> {
        let mut sessions = if let Some(rows) = query.rows {
            rows
        } else {
            let mut sessions = Vec::new();
            for host in query.hosts {
                sessions.extend(self.catalog(&host)?.sessions);
            }
            sessions
        };
        sessions.retain(|row| !query.excluding.contains(&row.locator));
        let rows = sessions
            .iter()
            .map(|row| SessionListEntry {
                title: row.title.as_str().into(),
                identity: "".into(),
                summary: None,
                kind: row.kind.as_str().into(),
                host: row.locator.host_node_id.as_str().into(),
                project: row.project.as_ref().map(|project| project.key.to_string().into()),
                status: Some(row.status.as_str().into()),
                activity: row.updated_at_ms.and_then(|time| i64::try_from(time).ok()),
                completed: row.completed_at_ms,
                pane_order: None,
            })
            .collect();
        let order = project_session_list(&SessionListInput {
            rows,
            query: query.query,
            kind: query.kind,
            host: query.host,
            project: query.project,
            status: query.status,
            sort: query.sort,
        });
        Ok(order.into_iter().map(|index| sessions[index].locator.clone()).collect())
    }

    pub fn apply(
        &mut self,
        host: &str,
        label: &str,
        replace: bool,
        cursor: Option<&str>,
        changes: &[MobileCatalogChangeV1],
        first_page: bool,
    ) -> Result<CachedCatalog> {
        self.commit_catalog(host, label, replace, cursor, changes, first_page)?;
        self.catalog(host)
    }

    pub(super) fn catalog_cursor(&self, host: &str) -> Result<Option<String>> {
        Ok(self.cache.query_row("SELECT cursor FROM sync_cursor WHERE host=?1",
            [host], |row| row.get(0)).optional()?.flatten())
    }

    pub(super) fn apply_network_page(
        &mut self, host: &str, result: polar_station_protocol::MobileCatalogResultV1,
        since: Option<&str>, first_page: bool,
    ) -> Result<Value> {
        if let Some(base) = since {
            let saved = self.catalog_cursor(host)?;
            ensure!(saved.as_deref() == Some(base), "cursor_expired: Reload the Sessions list");
        }
        let page = result.page;
        let unchanged = since.is_some() && page.changes.is_empty();
        self.commit_catalog(host, &result.host_label, first_page && since.is_none(),
            page.sync_cursor.as_deref(), &page.changes, first_page)?;
        let catalog = if unchanged { None } else { Some(self.catalog(host)?) };
        let cursor = if let Some(rows) = &catalog { &rows.sync_cursor } else { &page.sync_cursor };
        Ok(serde_json::json!({"catalog":catalog,"label":result.host_label,"cursor":cursor,"next":page.next_page_cursor}))
    }

    fn commit_catalog(
        &mut self,
        host: &str,
        label: &str,
        replace: bool,
        cursor: Option<&str>,
        changes: &[MobileCatalogChangeV1],
        first_page: bool,
    ) -> Result<()> {
        let now = now_ms();
        let transaction = self.cache.transaction()?;
        if replace {
            transaction.execute("DELETE FROM session_summary WHERE host=?1", [host])?;
        }
        for change in changes {
            match change {
                MobileCatalogChangeV1::Upsert { session, replaces } => {
                    ensure!(
                        session.locator.host_node_id == host,
                        "Mismatched cached Host"
                    );
                    if let Some(locator) = replaces {
                        ensure!(locator.host_node_id == host, "Mismatched replaced Host");
                        transaction.execute(
                            "DELETE FROM session_summary WHERE host=?1 AND locator=?2",
                            params![host, serde_json::to_string(locator)?],
                        )?;
                    }
                    transaction.execute(
                        "INSERT INTO session_summary VALUES (?1,?2,?3,?4)
                         ON CONFLICT(host,locator) DO UPDATE SET value=excluded.value, read_at=excluded.read_at",
                        params![host, serde_json::to_string(&session.locator)?, serde_json::to_string(session)?, now],
                    )?;
                }
                MobileCatalogChangeV1::Remove { locator } => {
                    ensure!(locator.host_node_id == host, "Mismatched removed Host");
                    transaction.execute(
                        "DELETE FROM session_summary WHERE host=?1 AND locator=?2",
                        params![host, serde_json::to_string(locator)?],
                    )?;
                }
            }
        }
        transaction.execute(
            "INSERT INTO sync_cursor VALUES (?1,?2,?3,?4)
             ON CONFLICT(host) DO UPDATE SET label=excluded.label,cursor=excluded.cursor,
             updated_at_ms=CASE WHEN excluded.updated_at_ms>0 THEN excluded.updated_at_ms ELSE sync_cursor.updated_at_ms END",
            params![host, label, cursor, if first_page { now } else { 0 }],
        )?;
        if !changes.is_empty() {
            transaction.execute(
                "UPDATE sync_cursor SET cursor=NULL WHERE host IN (
                    SELECT host FROM session_summary ORDER BY read_at DESC,rowid DESC LIMIT -1 OFFSET 1000
                 )", [],
            )?;
            transaction.execute(
                "DELETE FROM session_summary WHERE rowid IN (
                    SELECT rowid FROM session_summary ORDER BY read_at DESC,rowid DESC LIMIT -1 OFFSET 1000
                 )", [],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn inbox_state(&self, host: &str) -> Result<Value> {
        Ok(self.read_json("SELECT value FROM inbox_notice WHERE host=?1", [host])?.unwrap_or(Value::Null))
    }

    pub fn inbox_cursor(&self, host: &str) -> Result<Option<String>> {
        Ok(self.inbox_state(host)?["cursor"].as_str().map(str::to_owned))
    }

    pub fn inbox(&self, host: &str) -> Result<Value> {
        Self::inbox_items(host, self.inbox_state(host)?)
    }

    pub fn cached_inbox(&self, host: &str) -> Result<Value> {
        let row: Option<(String, i64)> = self.cache.query_row(
            "SELECT value,read_at FROM inbox_notice WHERE host=?1", [host],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let Some((value, time)) = row else {
            return Ok(serde_json::json!({"items": [], "updated_at_ms": 0}));
        };
        let mut items = Self::inbox_items(host, serde_json::from_str(&value)?)?;
        let now = now_ms().max(0) as u64;
        if let Some(rows) = items.as_array_mut() {
            rows.retain(|row| row["created_at_ms"].as_u64().is_some_and(|stamp|
                stamp.saturating_add(polar_station_protocol::mobile_wire::NOTICE_RETENTION_MS) > now));
        }
        Ok(serde_json::json!({"items": items, "updated_at_ms": time}))
    }

    fn inbox_items(host: &str, stored: Value) -> Result<Value> {
        if let Some(items) = stored.as_array() {
            // Existing installations retain records with a verified original destination.
            return Ok(Value::Array(items.iter().filter(|item| item.get("locator")
                .and_then(|locator| serde_json::from_value::<MobileSessionLocatorV1>(locator.clone()).ok())
                .is_some_and(|locator| locator.host_node_id == host && locator.validate().is_ok()))
                .cloned().collect()));
        }
        Ok(stored.get("items").cloned().unwrap_or(Value::Array(Vec::new())))
    }

    pub fn apply_inbox(&self, host: &str, page: MobileInboxPageV1) -> Result<Value> {
        ensure!(serde_json::to_vec(&page)?.len() <= 32 * 1024, "Station notification page exceeds budget");
        ensure!(page.items.len() <= MOBILE_INBOX_PAGE_SIZE && page.removed.len() <= MOBILE_INBOX_PAGE_SIZE, "Invalid Station notifications");
        for item in &page.items {
            ensure!(item.id.split_once('/').is_some_and(|(owner, id)| owner == host && !id.is_empty()),
                "Invalid Station notification ID");
            let target = polar_station_protocol::ExecutionTarget::new(item.execution_target_id.clone())
                .map_err(|_| anyhow::anyhow!("Invalid Station notification target"))?;
            ensure!(item.locator.as_ref().is_none_or(|locator| locator.host_node_id == host
                && locator.session_key.execution_target == target && locator.validate().is_ok()),
                "Invalid Station notification destination");
        }
        let Some(cursor) = page.cursor else {
            return Ok(serde_json::json!({"items":page.items,"next":page.next}));
        };
        ensure!(cursor.len() == 64, "Invalid Station Inbox cursor");
        let mut rows = if page.replace {
            Vec::new()
        } else {
            ensure!(self.inbox_cursor(host)?.is_some(), "Missing Station Inbox baseline");
            serde_json::from_value::<Vec<MobileInboxItemV1>>(self.inbox(host)?)?
        };
        rows.retain(|row| !page.removed.contains(&row.id) && !page.items.iter().any(|item| item.id == row.id));
        rows.extend(page.items);
        // The Host owns ordering. A no-change response preserves the cached
        // order, including mixed sources with identical timestamps.
        if !page.replace { rows.sort_by_key(|row| std::cmp::Reverse(row.created_at_ms)); }
        let view = serde_json::json!({"items":rows,"next":page.next,"cursor":cursor});
        let data = serde_json::to_string(&view)?;
        ensure!(rows.len() <= MOBILE_INBOX_PAGE_SIZE && data.len() <= 32 * 1024, "Station notifications exceed cache limit");
        self.cache.execute(
            "INSERT INTO inbox_notice VALUES (?1,?2,?3)
             ON CONFLICT(host) DO UPDATE SET value=excluded.value,read_at=excluded.read_at",
            params![host, data, now_ms()],
        )?;
        self.cache.execute(
            "DELETE FROM inbox_notice WHERE host IN (
                SELECT host FROM inbox_notice ORDER BY read_at DESC LIMIT -1 OFFSET 50
             )",
            [],
        )?;
        Ok(view)
    }

    pub fn screen(&self, locator: &MobileSessionLocatorV1) -> Result<Option<Value>> {
        self.read_json(
            "SELECT value FROM screen_snapshot WHERE host=?1 AND locator=?2 AND read_at>=?3",
            params![
                locator.host_node_id,
                serde_json::to_string(locator)?,
                now_ms() - 86_400_000
            ],
        )
    }

    pub fn store_screen(&self, locator: &MobileSessionLocatorV1, value: &Value) -> Result<()> {
        let data = serde_json::to_string(value)?;
        ensure!(data.len() <= 8448, "Station snapshot exceeds cache limit");
        self.cache.execute(
            "INSERT INTO screen_snapshot VALUES (?1,?2,?3,?4)
             ON CONFLICT(host,locator) DO UPDATE SET value=excluded.value,read_at=excluded.read_at",
            params![
                locator.host_node_id,
                serde_json::to_string(locator)?,
                data,
                now_ms()
            ],
        )?;
        self.cache.execute(
            "DELETE FROM screen_snapshot WHERE rowid IN (
                SELECT rowid FROM screen_snapshot ORDER BY read_at DESC,rowid DESC LIMIT -1 OFFSET 20
             )", [],
        )?;
        Ok(())
    }

    pub fn draft(&self, locator: &impl serde::Serialize) -> Result<SavedDraft> {
        let value = self
            .durable
            .query_row(
                "SELECT value FROM input_snapshot WHERE locator=?1",
                [serde_json::to_string(locator)?],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(value
            .map(|data| serde_json::from_str(&data))
            .transpose()?
            .unwrap_or_default())
    }

    pub fn save_draft(
        &mut self,
        locator: &impl serde::Serialize,
        draft: &SavedDraft,
    ) -> Result<()> {
        ensure!(
            draft.text.len() <= 16 * 1024,
            "Station draft exceeds 16 KiB"
        );
        let key = serde_json::to_string(locator)?;
        ensure!(
            draft.attachments.is_empty() == draft.attachment_offer.is_none(),
            "Attachment draft requires its original pairing"
        );
        ensure!(
            draft.pending_files.is_empty()
                || (!draft.attachments.is_empty()
                    && draft.pending_files.len() == draft.attachments.len()
                    && draft.pending.as_deref()
                        == draft.pending_files.last().map(|item| item.id.as_str())),
            "Invalid attachment receipt"
        );
        if draft.pending.is_none() && draft.text.is_empty() && draft.attachments.is_empty() {
            self.durable
                .execute("DELETE FROM input_snapshot WHERE locator=?1", [key])?;
            return Ok(());
        }
        let transaction = self.durable.transaction()?;
        let known: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM input_snapshot WHERE locator=?1)",
            [&key],
            |row| row.get(0),
        )?;
        if !known {
            let count: u16 =
                transaction
                    .query_row("SELECT COUNT(*) FROM input_snapshot", [], |row| row.get(0))?;
            ensure!(count < 64, "Station draft storage is full");
        }
        transaction.execute(
            "INSERT INTO input_snapshot VALUES (?1,?2) ON CONFLICT(locator) DO UPDATE SET value=excluded.value",
            params![key,serde_json::to_string(draft)?],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub(super) fn remember_upload(&self, host: &str, offer: uuid::Uuid, receipt: &str, name: &str) -> Result<()> {
        self.durable.execute(
            "INSERT INTO pending_upload (host,offer,receipt,name) VALUES (?1,?2,?3,?4) ON CONFLICT(host,offer,receipt) DO NOTHING",
            params![host, offer.to_string(), receipt, name],
        )?;
        Ok(())
    }

    pub(super) fn confirm_upload(&self, host: &str, offer: uuid::Uuid, receipt: &str) -> Result<()> {
        self.durable.execute(
            "DELETE FROM pending_upload WHERE host=?1 AND offer=?2 AND receipt=?3",
            params![host, offer.to_string(), receipt],
        )?;
        Ok(())
    }

    pub(super) fn pending_uploads(&self, host: &str, offer: uuid::Uuid) -> Result<Vec<Value>> {
        let mut query = self.durable.prepare(
            "SELECT receipt,name FROM pending_upload WHERE host=?1 AND offer=?2 ORDER BY receipt DESC"
        )?;
        let rows = query.query_map(params![host, offer.to_string()], |row| {
            Ok(serde_json::json!({"id":row.get::<_,String>(0)?, "name":row.get::<_,String>(1)?}))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn purge_host(&mut self, host: &str) -> Result<()> {
        self.durable.execute("DELETE FROM pending_upload WHERE host=?1", [host])?;
        self.purge_projections(host)
    }

    fn purge_projections(&mut self,host:&str)->Result<()> {
        self.terminal.purge(host)?;
        let transaction = self.cache.transaction()?;
        transaction.execute("DELETE FROM file_preview WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM session_summary WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM inbox_notice WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM screen_snapshot WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM conversation_page WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM conversation_body WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM notice_content WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM browse_page WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM sync_cursor WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM station_rendezvous WHERE host=?1", [host])?;
        transaction.execute("DELETE FROM feed_owner WHERE host=?1", [host])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn conversation(&self, locator: &MobileSessionLocatorV1, before: Option<&Value>) -> Result<Option<Value>> {
        self.conversation_in_scope(locator, before, None)
    }

    pub fn conversation_in_scope(&self, locator: &MobileSessionLocatorV1, before: Option<&Value>, turn: Option<&str>) -> Result<Option<Value>> {
        locator.validate()?;
        self.read_conversation_scope(&locator.host_node_id, &serde_json::to_string(locator)?, before, turn)
    }

    pub(super) fn read_conversation_scope(&self, host: &str, scope: &str, before: Option<&Value>, turn: Option<&str>) -> Result<Option<Value>> {
        let cursor = conversation_cache_cursor(before, turn)?;
        let scope = conversation::Scope {host, locator:scope, turn, cutoff:conversation_cutoff()};
        let mut page = self.retained_reader_page(ReaderTable::Conversation, host, scope.locator, &cursor)?;
        if page.is_none() && before.is_some() {
            let mut tx = self.cache.unchecked_transaction()?;
            if let Err(error) = conversation::upgrade(&mut tx, &scope) {
                return if conversation::storage_full(&error) { Ok(None) } else { Err(error) };
            }
            tx.commit()?;
            page = self.retained_reader_page(ReaderTable::Conversation, host, scope.locator, &cursor)?;
        }
        page.map(|value| conversation::restore(&self.cache, &scope, value)).transpose()
    }

    pub fn store_conversation(&mut self, locator: &MobileSessionLocatorV1, before: Option<&Value>, value: &Value) -> Result<()> {
        self.store_conversation_in_scope(locator, before, None, value)
    }

    pub fn store_conversation_in_scope(&mut self, locator: &MobileSessionLocatorV1, before: Option<&Value>, turn: Option<&str>, value: &Value) -> Result<()> {
        locator.validate()?;
        self.write_conversation_scope(&locator.host_node_id, &serde_json::to_string(locator)?, before, turn, value)
    }

    pub(super) fn write_conversation_scope(&mut self, host: &str, scope: &str, before: Option<&Value>, turn: Option<&str>, value: &Value) -> Result<()> {
        let page: polar_station_session::ConversationPage = serde_json::from_value(value.clone())?;
        let data = serde_json::to_string(value)?;
        ensure!(page.revision.len() == 64 && data.len() <= 56 * 1024, "Invalid Station conversation page");
        let cursor = conversation_cache_cursor(before, turn)?;
        let binding_revision = if turn.is_some() {
            value["binding_revision"].as_str().filter(|revision| revision.len() == 64).context("Missing conversation binding revision")?
        } else { &page.revision };
        let mut tx = self.cache.transaction()?;
        tx.execute("DELETE FROM conversation_page WHERE host=?1 AND locator=?2 AND revision<>?3",
            params![host, scope, binding_revision])?;
        tx.execute("DELETE FROM conversation_body WHERE host=?1 AND locator=?2 AND binding<>?3",
            params![host, scope, binding_revision])?;
        if !Self::reserve_reader_space(&tx, host, scope)? { return Ok(()); }
        let scope = conversation::Scope {host, locator:scope, turn, cutoff:conversation_cutoff()};
        let stored = conversation::upgrade(&mut tx, &scope).and_then(|()|
            conversation::store(&mut tx, &scope, cursor, binding_revision, value, now_ms()));
        if let Err(error) = stored {
            return if conversation::storage_full(&error) { Ok(()) } else { Err(error) };
        }
        tx.commit()?;
        Ok(())
    }

    // Evict complete inactive reading scopes so the retained history stays traversable.
    fn reserve_reader_space(tx: &rusqlite::Transaction<'_>, host: &str, active: &str) -> Result<bool> {
        loop {
            let used: i64 = tx.query_row("SELECT page_count-freelist_count FROM pragma_page_count(),pragma_freelist_count()", [], |r| r.get(0))?;
            if used < 11000 { return Ok(true); }
            let oldest: Option<(i64,String,String)> = tx.query_row(
                "SELECT kind,h,k FROM (SELECT 0 AS kind,host AS h,locator AS k,MAX(read_at) AS t FROM conversation_page GROUP BY host,locator
                 UNION ALL SELECT 1,host,notice,MAX(read_at) FROM notice_content GROUP BY host,notice
                 UNION ALL SELECT 2,host,view,read_at FROM browse_page)
                 WHERE h<>?1 OR k<>?2 ORDER BY t LIMIT 1", params![host,active],
                |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
            let Some((kind,h,k)) = oldest else { return Ok(false) };
            let sql = match kind {
                0 => "DELETE FROM conversation_page WHERE host=?1 AND locator=?2",
                1 => "DELETE FROM notice_content WHERE host=?1 AND notice=?2",
                _ => "DELETE FROM browse_page WHERE host=?1 AND view=?2",
            };
            tx.execute(sql, params![h,k])?;
            if kind == 0 {
                tx.execute("DELETE FROM conversation_body WHERE host=?1 AND locator=?2", params![h,k])?;
            }
        }
    }

    pub(super) fn browse_page(&self, host: &str, key: &str) -> Result<Option<Value>> {
        self.read_json("SELECT value FROM browse_page WHERE host=?1 AND view=?2 AND read_at>=?3",
            params![host, key, now_ms().saturating_sub(7*24*60*60*1000)])
    }

    pub(super) fn store_browse_page(&mut self, host: &str, key: &str, value: &Value) -> Result<()> {
        let tx = self.cache.transaction()?;
        if Self::reserve_reader_space(&tx, host, key)? {
            tx.execute("INSERT OR REPLACE INTO browse_page VALUES (?1,?2,?3,?4)",
                params![host, key, value.to_string(), now_ms()])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn notice_content(&self, host: &str, notice: &str, cursor: &Value) -> Result<Option<Value>> {
        ensure!(notice.split_once('/').is_some_and(|(h, _)| h == host), "Notification Host mismatch");
        self.retained_reader_page(ReaderTable::Notice, host, notice, &cursor.to_string())
    }

    fn retained_reader_page(&self, table: ReaderTable, host: &str, scope: &str, cursor: &str) -> Result<Option<Value>> {
        const HOUR: i64 = 60 * 60 * 1000;
        let (select, touch) = match table {
            ReaderTable::Notice => (
                "SELECT value,read_at FROM notice_content WHERE host=?1 AND notice=?2 AND cursor=?3 AND read_at>=?4",
                "UPDATE notice_content SET read_at=?3 WHERE host=?1 AND notice=?2 AND read_at BETWEEN ?4 AND ?5",
            ),
            ReaderTable::Conversation => (
                "SELECT value,read_at FROM conversation_page WHERE host=?1 AND locator=?2 AND cursor=?3 AND read_at>=?4",
                "UPDATE conversation_page SET read_at=?3 WHERE host=?1 AND locator=?2 AND read_at BETWEEN ?4 AND ?5",
            ),
        };
        let now = now_ms();
        let oldest = now.saturating_sub(7 * 24 * HOUR);
        let row = self.cache.query_row(select, params![host, scope, cursor, oldest], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        }).optional()?;
        let Some((data, read_at)) = row else { return Ok(None) };
        if read_at < now.saturating_sub(HOUR) {
            self.cache.execute(touch, params![host, scope, now, oldest, now.saturating_sub(HOUR)])?;
        }
        Ok(Some(serde_json::from_str(&data)?))
    }

    pub(super) fn store_notice_content(&mut self, host: &str, notice: &str, cursor: &Value, value: &Value) -> Result<()> {
        ensure!(notice.split_once('/').is_some_and(|(h, _)| h == host), "Notification Host mismatch");
        let tx = self.cache.transaction()?;
        if Self::reserve_reader_space(&tx,host,notice)? {
            tx.execute("INSERT OR REPLACE INTO notice_content VALUES (?1,?2,?3,?4,?5)",
                params![host,notice,cursor.to_string(),value.to_string(),now_ms()])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn forget_turn(&self, locator: &MobileSessionLocatorV1, turn: &str) -> Result<()> {
        let key = serde_json::to_string(locator)?;
        let tx = self.cache.unchecked_transaction()?;
        tx.execute("DELETE FROM conversation_page WHERE host=?1 AND locator=?2 AND (cursor=?3 OR CASE WHEN substr(cursor,1,1)='[' THEN json_extract(cursor,'$[0]')=?4 ELSE 0 END)",
            params![locator.host_node_id, key, conversation_cache_cursor(None, Some(turn))?,turn])?;
        tx.execute("DELETE FROM conversation_body WHERE host=?1 AND locator=?2 AND turn=?3",
            params![locator.host_node_id,key,turn])?;
        tx.commit()?;
        Ok(())
    }

    pub fn retain_conversation_revision(&self, locator: &MobileSessionLocatorV1, revision: Option<&str>) -> Result<()> {
        let key = serde_json::to_string(locator)?;
        let tx = self.cache.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM conversation_page WHERE host=?1 AND locator=?2 AND (?3 IS NULL OR revision<>?3)",
            params![locator.host_node_id, key, revision],
        )?;
        tx.execute("DELETE FROM conversation_body WHERE host=?1 AND locator=?2 AND (?3 IS NULL OR binding<>?3)",
            params![locator.host_node_id,key,revision])?;
        tx.commit()?;
        Ok(())
    }

    fn read_json(&self, query: &str, bind: impl rusqlite::Params) -> Result<Option<Value>> {
        let row = self
            .cache
            .query_row(query, bind, |row| row.get::<_, String>(0))
            .optional()?;
        Ok(row.map(|data| serde_json::from_str(&data)).transpose()?)
    }
}

fn conversation_cache_cursor(before: Option<&Value>, turn: Option<&str>) -> Result<String> {
    if let Some(turn) = turn {
        ensure!(!turn.is_empty() && turn.len() <= 256, "Invalid notified turn");
        if let Some(before) = before {
            let cursor: polar_station_session::ConversationCursor = serde_json::from_value(before.clone())?;
            return Ok(serde_json::to_string(&(turn,cursor))?);
        }
        return Ok(format!("turn:{turn}"));
    }
    let Some(before) = before else { return Ok(String::new()) };
    let cursor: polar_station_session::ConversationCursor = serde_json::from_value(before.clone())?;
    Ok(serde_json::to_string(&cursor)?)
}

fn address_list(db: &Connection, sql: &str, host: &str) -> Result<Vec<MobileAddressV1>> {
    let value: Option<String> = db.query_row(sql, [host], |row| row.get(0)).optional()?;
    match value {
        Some(value) => Ok(serde_json::from_str(&value)?),
        None => Ok(Vec::new()),
    }
}

fn write_addresses(db: &Connection, host: &str, addresses: &[MobileAddressV1]) -> Result<()> {
    ensure!(
        addresses.len() <= MOBILE_ADDRESS_LIMIT && addresses.iter().all(MobileAddressV1::validate),
        "Enter a valid address. Each Host supports up to eight manual addresses."
    );
    db.execute(
        "INSERT INTO host_addresses (host,value) VALUES (?1,?2)
         ON CONFLICT(host) DO UPDATE SET value=excluded.value",
        params![host, serde_json::to_string(addresses)?],
    )?;
    Ok(())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

impl MobileCache {
    /// Keep drafts and receipts independent of disposable list projections.
    pub(super) fn verify_owner(&self, host: &str, offer: &str, revision: u64) -> Result<()> {
        let current: bool = self.cache.query_row(
            "SELECT EXISTS(SELECT 1 FROM feed_owner WHERE host=?1 AND offer=?2 AND revision=?3)",
            params![host, offer, i64::try_from(revision)?], |row| row.get(0))?;
        ensure!(current, "cursor_expired: Stale grant revision");
        Ok(())
    }

    #[cfg(feature = "tunnel-rtc")]
    pub(super) fn remember_worker(&mut self, host:&str, offer:&str, revision:u64, expires:i64, authority:Option<&str>) -> Result<()> {
        let tx = self.cache.transaction()?;
        tx.execute("DELETE FROM station_rendezvous WHERE host=?1", [host])?;
        if let Some(value) = authority.filter(|s| s.len() <= 253) {
            tx.execute("INSERT INTO station_rendezvous (host,offer,revision,expires,authority)
                        SELECT host,offer,revision,?4,?5 FROM feed_owner WHERE host=?1 AND offer=?2 AND revision=?3",
                params![host, offer, i64::try_from(revision)?, expires, value])?;
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(feature = "tunnel-rtc")]
    pub(super) fn worker(&self, host:&str, offer:&str) -> Result<Option<String>> {
        Ok(self.cache.query_row(
            "SELECT authority FROM station_rendezvous JOIN feed_owner USING(host,offer,revision)
             WHERE host=?1 AND offer=?2 AND expires>?3",
            params![host,offer,now_ms()], |r| r.get(0)).optional()?)
    }

    pub(super) fn bind_feeds(&mut self, host:&str, offer:&str, revision:Option<u64>) -> Result<()> {
        let revision = revision.map(i64::try_from).transpose()?;
        let saved:Option<(String,Option<i64>)> = self.cache.query_row(
            "SELECT offer,revision FROM feed_owner WHERE host=?1", [host],
            |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
        if let Some((id,rev))=&saved {
            if id==offer && (revision.is_none() || revision==*rev) { return Ok(()); }
        }
        if let Some((id,Some(previous)))=&saved {
            ensure!(id!=offer || revision.is_none_or(|next| next>=*previous),
                "cursor_expired: Stale grant revision");
        }
        if saved.is_none_or(|(id,rev)|id!=offer || rev.is_some()) {
            self.purge_projections(host)?;
        }
        let tx=self.cache.transaction()?;
        tx.execute("INSERT OR REPLACE INTO feed_owner VALUES (?1,?2,?3)",params![host,offer,revision])?;
        tx.commit()?;
        Ok(())
    }
}






