//! Rebuildable, scoped copies of authorized terminal content.

use anyhow::{ensure, Result};
use polar_station_protocol::{
    mobile_terminal_wire as wire,
    mobile_wire::{saved_snapshot_scope, MobileSavedSnapshotRead},
    MobileSessionLocatorV1,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const ACTIVE_PAGES: i64 = 230_912; // 902 MiB, plus a bounded write and rollback journal.
const RETENTION_SECONDS: i64 = 7 * 24 * 60 * 60;

pub struct TerminalCache {
    path: PathBuf,
}

impl TerminalCache {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn open(&self) -> Result<Connection> {
        let db = Connection::open(&self.path)?;
        db.busy_timeout(Duration::from_secs(1))?;
        db.execute_batch(
            "PRAGMA page_size=4096;
             PRAGMA journal_mode=DELETE;
             PRAGMA auto_vacuum=INCREMENTAL;
             PRAGMA foreign_keys=ON;
             PRAGMA max_page_count=239104;
             PRAGMA temp_store=MEMORY;
             CREATE TABLE IF NOT EXISTS scope (
                host TEXT NOT NULL, locator TEXT NOT NULL, identity TEXT NOT NULL,
                PRIMARY KEY (host, locator)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS content (
                id INTEGER PRIMARY KEY, host TEXT NOT NULL, locator TEXT NOT NULL,
                kind INTEGER NOT NULL, page INTEGER NOT NULL, value BLOB NOT NULL, touched INTEGER NOT NULL, captured INTEGER NOT NULL
             ) STRICT;
             CREATE INDEX IF NOT EXISTS scope_content ON content (host, locator, kind, page, id);
             CREATE INDEX IF NOT EXISTS least_recently_read ON content (touched, id);
             CREATE TABLE IF NOT EXISTS snapshot_ref (
                host TEXT NOT NULL, scope TEXT NOT NULL, capture_id TEXT NOT NULL,
                at_ms INTEGER NOT NULL, notice TEXT, content_id INTEGER NOT NULL
                    REFERENCES content(id) ON DELETE CASCADE,
                PRIMARY KEY(host,capture_id)
             ) STRICT;
             CREATE INDEX IF NOT EXISTS snapshot_order ON snapshot_ref(host,scope,at_ms,capture_id);
             CREATE INDEX IF NOT EXISTS snapshot_notice ON snapshot_ref(host,notice);
             CREATE TABLE IF NOT EXISTS snapshot_position (
                host TEXT NOT NULL, scope TEXT NOT NULL,
                content_id INTEGER NOT NULL REFERENCES content(id) ON DELETE CASCADE,
                PRIMARY KEY(host,scope)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS snapshot_edge (
                source INTEGER NOT NULL REFERENCES content(id) ON DELETE CASCADE,
                older INTEGER NOT NULL,
                destination INTEGER NOT NULL REFERENCES content(id) ON DELETE CASCADE,
                PRIMARY KEY(source,older)
             ) STRICT;"
        )?;
        Ok(db)
    }

    pub fn bind(&self, locator: &MobileSessionLocatorV1, identity: &str) -> Result<()> {
        ensure!(
            identity.len() == 64 && identity.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid terminal cache scope"
        );
        let (host, key) = key(locator)?;
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: Option<String> = tx
            .query_row(
                "SELECT identity FROM scope WHERE host=?1 AND locator=?2",
                params![host, key],
                |row| row.get(0),
            )
            .optional()?;
        if previous.as_deref() != Some(identity) {
            tx.execute(
                "INSERT INTO scope (host,locator,identity) VALUES (?1,?2,?3)
                ON CONFLICT(host,locator) DO UPDATE SET identity=excluded.identity",
                params![host, key, identity],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn history(&self, locator: &MobileSessionLocatorV1, page: u32) -> Result<Option<Value>> {
        self.read(locator, 0, i64::from(page))
    }

    fn read(
        &self,
        locator: &MobileSessionLocatorV1,
        kind: i64,
        page: i64,
    ) -> Result<Option<Value>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let (host, key) = key(locator)?;
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let identity: Option<String> = tx
            .query_row(
                "SELECT identity FROM scope WHERE host=?1 AND locator=?2",
                params![host, key],
                |row| row.get(0),
            )
            .optional()?;
        let Some(identity) = identity else {
            return Ok(None);
        };
        let scoped = format!("{key}:{identity}");
        let entry: Option<(i64, Vec<u8>)> = tx
            .query_row(
                "SELECT id,value FROM content WHERE host=?1 AND locator=?2 AND kind=?3 AND page=?4 AND touched>=?5 ORDER BY id DESC LIMIT 1",
                params![host, scoped, kind, page, now() - RETENTION_SECONDS],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((id, bytes)) = entry else {
            return Ok(None);
        };
        let value = wire::unpack_terminal_cache(&bytes)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        if value.is_some() {
            tx.execute(
                "UPDATE content SET touched=?1 WHERE id=?2",
                params![now(), id],
            )?;
        }
        tx.commit()?;
        Ok(value)
    }

    pub fn store_history(&self, locator: &MobileSessionLocatorV1, scope: &str, page: u32, value: &Value) -> Result<()> {
        self.store_kind(locator, scope, 0, i64::from(page), value)
    }

    pub fn store_snapshot(&self, host: &str, value: &Value) -> Result<()> {
        use anyhow::Context;
        let locator: MobileSessionLocatorV1 = serde_json::from_value(value["locator"].clone())?;
        locator.validate()?;
        ensure!(host == locator.host_node_id, "Mismatched saved screen Host");
        let scope = saved_snapshot_scope(&locator)?;
        let id = value["capture_id"].as_str().context("Missing saved screen identity")?
            .parse::<uuid::Uuid>()?.to_string();
        let at = value["captured_at_ms"].as_i64().context("Missing saved screen time")?;
        let notice = value["notice_id"].as_str();
        let bytes = wire::pack_terminal_cache(&serde_json::to_vec(value)?)?;
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.query_row("SELECT 1 FROM snapshot_ref WHERE host=?1 AND capture_id=?2",
            params![host, id], |_| Ok(())).optional()?.is_some() {
            return Ok(());
        }
        let has_room = trim(&tx, &self.path)?;
        if has_room {
            tx.execute("INSERT INTO content (host,locator,kind,page,value,touched,captured)
                VALUES (?1,?2,1,0,?3,?4,?4)", params![host, scope, bytes, now()])?;
            tx.execute("INSERT INTO snapshot_ref VALUES (?1,?2,?3,?4,?5,?6)",
                params![host, scope, id, at, notice, tx.last_insert_rowid()])?;
        }
        tx.commit()?;
        if !has_room { db.execute_batch("PRAGMA incremental_vacuum(1024);")?; }
        Ok(())
    }

    pub fn focus_snapshot(&self, host: &str, id: &uuid::Uuid) -> Result<()> {
        if !self.path.exists() { return Ok(()); }
        self.open()?.execute("INSERT INTO snapshot_position
            SELECT host,scope,content_id FROM snapshot_ref WHERE host=?1 AND capture_id=?2
            ON CONFLICT(host,scope) DO UPDATE SET content_id=excluded.content_id",
            params![host,id.to_string()])?;
        Ok(())
    }

    pub fn link_snapshot(&self, host: &str, read: &MobileSavedSnapshotRead, value: &Value) -> Result<()> {
        let MobileSavedSnapshotRead::Adjacent { cursor, older, .. } = read else { return Ok(()) };
        let Some(destination) = value["capture_id"].as_str() else { return Ok(()) };
        let db = self.open()?;
        db.execute("INSERT INTO snapshot_edge
            SELECT a.content_id, ?4, b.content_id FROM snapshot_ref a JOIN snapshot_ref b
                ON a.host=b.host AND a.scope=b.scope
            WHERE a.host=?1 AND a.capture_id=?2 AND b.capture_id=?3
            ON CONFLICT(source,older) DO UPDATE SET destination=excluded.destination",
            params![host,cursor.capture_id.to_string(),destination,older])?;
        Ok(())
    }

    pub fn saved_snapshot(&self, host: &str, read: &MobileSavedSnapshotRead, confirmed: bool) -> Result<Option<Value>> {
        if !self.path.exists() { return Ok(None); }
        let db = self.open()?;
        let result: Option<(i64, Vec<u8>)> = match read {
            MobileSavedSnapshotRead::Capture { .. } => return Ok(None),
            MobileSavedSnapshotRead::Notice { id } => {
                ensure!(id.split_once('/').is_some_and(|(owner,_)| owner == host), "Mismatched saved notice Host");
                db.query_row(
                    "SELECT c.id,c.value FROM snapshot_ref s JOIN content c ON c.id=s.content_id
                     WHERE s.host=?1 AND s.notice=?2 AND c.touched>=?3 ORDER BY s.at_ms DESC LIMIT 1",
                    params![host,id,now()-RETENTION_SECONDS], |r| Ok((r.get(0)?,r.get(1)?)),
                ).optional()?
            }
            MobileSavedSnapshotRead::Latest { locator } | MobileSavedSnapshotRead::Open { locator } => {
                ensure!(locator.host_node_id == host, "Mismatched saved screen Host");
                db.query_row(
                    "SELECT c.id,c.value FROM snapshot_ref s JOIN content c ON c.id=s.content_id
                     LEFT JOIN snapshot_position p ON p.host=s.host AND p.scope=s.scope AND p.content_id=c.id
                     WHERE s.host=?1 AND s.scope=?2 AND c.touched>=?3
                     ORDER BY (p.content_id IS NOT NULL) DESC,s.at_ms DESC,s.capture_id DESC LIMIT 1",
                    params![host,saved_snapshot_scope(locator)?,now()-RETENTION_SECONDS],
                    |r| Ok((r.get(0)?,r.get(1)?)),
                ).optional()?
            }
            MobileSavedSnapshotRead::Adjacent { locator, cursor, older } => {
                ensure!(locator.host_node_id == host, "Mismatched saved screen Host");
                if confirmed && db.query_row(
                    "SELECT 1 FROM snapshot_ref s JOIN snapshot_edge e ON e.source=s.content_id
                     WHERE s.host=?1 AND s.capture_id=?2 AND e.older=?3",
                    params![host,cursor.capture_id.to_string(),older], |_| Ok(()),
                ).optional()?.is_none() {
                    return Ok(None);
                }
                let (comparison, direction) = if *older { ("<","DESC") } else { (">","ASC") };
                let sql = format!("SELECT c.id,c.value FROM snapshot_ref s JOIN content c ON c.id=s.content_id
                    WHERE s.host=?1 AND s.scope=?2 AND c.touched>=?3 AND (s.at_ms,s.capture_id){comparison}(?4,?5)
                    ORDER BY s.at_ms {direction},s.capture_id {direction} LIMIT 1");
                db.query_row(&sql, params![host,saved_snapshot_scope(locator)?,now()-RETENTION_SECONDS,
                    cursor.captured_at_ms,cursor.capture_id.to_string()], |r| Ok((r.get(0)?,r.get(1)?))).optional()?
            }
        };
        let Some((id, packed)) = result else { return Ok(None) };
        let value = serde_json::from_slice(&wire::unpack_terminal_cache(&packed)?)?;
        db.execute("UPDATE content SET touched=?1 WHERE id=?2", params![now(), id])?;
        Ok(Some(value))
    }

    fn store_kind(&self, locator: &MobileSessionLocatorV1, scope: &str, kind: i64, page: i64, value: &Value) -> Result<()> {
        let (host, key) = key(locator)?;
        let scoped = format!("{key}:{scope}");
        let bytes = wire::pack_terminal_cache(&serde_json::to_vec(value)?)?;
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let known: Option<String> = tx
            .query_row(
                "SELECT identity FROM scope WHERE host=?1 AND locator=?2",
                params![host, key],
                |row| row.get(0),
            )
            .optional()?;
        if known.as_deref() != Some(scope) {
            return Ok(());
        }
        let previous: Option<(i64, Vec<u8>)> = tx.query_row(
            "SELECT id,value FROM content WHERE host=?1 AND locator=?2 AND kind=?3 AND page=?4 ORDER BY id DESC LIMIT 1",
            params![host, scoped, kind, page], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        if let Some((id, existing)) = previous {
            if existing == bytes {
                tx.execute(
                    "UPDATE content SET touched=?1 WHERE id=?2",
                    params![now(), id],
                )?;
                tx.commit()?;
                return Ok(());
            }
            tx.execute("DELETE FROM content WHERE id=?1", [id])?;
        }
        if !trim(&tx, &self.path)? {
            tx.commit()?;
            db.execute_batch("PRAGMA incremental_vacuum(1024);")?;
            return Ok(());
        }
        tx.execute("INSERT INTO content (host,locator,kind,page,value,touched,captured) VALUES (?1,?2,?3,?4,?5,?6,?6)",
            params![host, scoped, kind, page, bytes, now()])?;
        tx.commit()?;
        Ok(())
    }

    pub fn purge(&self, host: &str) -> Result<()> {
        if !self.path.exists() {
            return Ok(());
        }
        let db = self.open()?;
        db.execute("DELETE FROM scope WHERE host=?1", [host])?;
        // Never write a rollback journal proportional to the entire cache.
        while db.execute(
            "DELETE FROM content WHERE id IN (
            SELECT id FROM content WHERE host=?1 LIMIT 16)",
            [host],
        )? != 0
        {}
        Ok(())
    }
}

fn trim(tx: &Transaction<'_>, path: &std::path::Path) -> Result<bool> {
    tx.execute("DELETE FROM content WHERE id IN (
        SELECT id FROM content WHERE touched<?1 ORDER BY touched,id LIMIT 16)",
        [now() - RETENTION_SECONDS])?;
    let used: i64 = tx.pragma_query_value(None, "page_count", |row| row.get(0))?;
    let free: i64 = tx.pragma_query_value(None, "freelist_count", |row| row.get(0))?;
    let low_space = low_disk_space(path);
    if !low_space && used - free < ACTIVE_PAGES {
        return Ok(true);
    }
    tx.execute("DELETE FROM content WHERE id IN (
        SELECT id FROM content ORDER BY touched,id LIMIT 16)", [])?;
    let free: i64 = tx.pragma_query_value(None, "freelist_count", |row| row.get(0))?;
    Ok(!low_space && used - free < ACTIVE_PAGES)
}

fn key(locator: &MobileSessionLocatorV1) -> Result<(&str, String)> {
    locator.validate()?;
    Ok((&locator.host_node_id, serde_json::to_string(locator)?))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(unix)]
fn low_disk_space(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut usage = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // statvfs initializes the result only when the call succeeds.
    if unsafe { libc::statvfs(path.as_ptr(), usage.as_mut_ptr()) } != 0 {
        return false;
    }
    let usage = unsafe { usage.assume_init() };
    u128::from(usage.f_bavail) * u128::from(usage.f_frsize) < 64 * 1024 * 1024
}

#[cfg(not(unix))]
fn low_disk_space(_: &std::path::Path) -> bool {
    false
}
