use anyhow::{ensure, Context, Result};
use polar_station_session::{ConversationCursor, ConversationPart};
use rusqlite::{params, Connection, Transaction};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS conversation_body (
        host TEXT NOT NULL, locator TEXT NOT NULL, turn TEXT NOT NULL, binding TEXT NOT NULL,
        message TEXT NOT NULL, start INTEGER NOT NULL, end INTEGER NOT NULL, text TEXT NOT NULL,
        PRIMARY KEY(host,locator,turn,binding,message,start)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS conversation_anchor (
        host TEXT NOT NULL, locator TEXT NOT NULL, cursor TEXT NOT NULL,
        message TEXT NOT NULL, start INTEGER NOT NULL, end INTEGER NOT NULL, tail INTEGER NOT NULL,
        PRIMARY KEY(host,locator,cursor,message,start)
    ) STRICT;
    CREATE INDEX IF NOT EXISTS conversation_anchor_lookup
        ON conversation_anchor(host,locator,message,start,end);
    CREATE INDEX IF NOT EXISTS conversation_legacy_lookup
        ON conversation_page(host,locator,read_at)
        WHERE value->'cache_binding' IS NULL;
    CREATE TRIGGER IF NOT EXISTS conversation_remove_anchors AFTER DELETE ON conversation_page
    BEGIN
        DELETE FROM conversation_anchor WHERE host=old.host AND locator=old.locator AND cursor=old.cursor;
    END;";

pub(super) struct Scope<'a> {
    pub host: &'a str,
    pub locator: &'a str,
    pub turn: Option<&'a str>,
    pub cutoff: i64,
}

pub(super) fn storage_full(error: &anyhow::Error) -> bool {
    matches!(error.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(error, _)) if error.code == rusqlite::ErrorCode::DiskFull)
}

struct Page {
    key: String,
    binding: String,
    value: Value,
    read_at: i64,
}

impl Page {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String, i64)> {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    }

    fn load(row: (String, String, String, i64)) -> Result<Self> {
        Ok(Self {
            key: row.0,
            binding: row.1,
            value: serde_json::from_str(&row.2)?,
            read_at: row.3,
        })
    }
}

#[derive(Debug)]
struct ConflictingBody;
impl std::fmt::Display for ConflictingBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Conflicting text in cached conversation message")
    }
}
impl std::error::Error for ConflictingBody {}

fn fragment_end(part: &ConversationPart) -> Result<u32> {
    part.offset
        .checked_add(part.text.len().try_into()?)
        .context("Invalid conversation fragment")
}

fn write_body(
    db: &Connection,
    scope: &Scope<'_>,
    binding: &str,
    part: &ConversationPart,
) -> Result<u32> {
    let end = fragment_end(part)?;
    let turn = scope.turn.unwrap_or("");
    let mut query = db.prepare_cached(
        "SELECT start,end,text FROM conversation_body
         WHERE host=?1 AND locator=?2 AND turn=?3 AND binding=?4 AND message=?5 AND start<=?6 AND end>=?7
         ORDER BY start",
    )?;
    let rows = query
        .query_map(
            params![
                scope.host,
                scope.locator,
                turn,
                binding,
                part.id,
                end,
                part.offset
            ],
            |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (from, to, existing) in &rows {
        let begin = part.offset.max(*from);
        let finish = end.min(*to);
        if begin < finish
            && existing.as_bytes()[(begin - *from) as usize..(finish - *from) as usize]
                != part.text.as_bytes()
                    [(begin - part.offset) as usize..(finish - part.offset) as usize]
        {
            return Err(ConflictingBody.into());
        }
        if *from <= part.offset && end <= *to {
            return Ok(end);
        }
    }
    let first = rows
        .first()
        .map_or(part.offset, |row| part.offset.min(row.0));
    let last = rows.last().map_or(end, |row| end.max(row.1));
    let mut merged = vec![0; (last - first) as usize];
    for (from, to, text) in &rows {
        merged[(*from - first) as usize..(*to - first) as usize].copy_from_slice(text.as_bytes());
    }
    merged[(part.offset - first) as usize..(end - first) as usize]
        .copy_from_slice(part.text.as_bytes());
    let merged = String::from_utf8(merged)?;
    db.execute(
        "DELETE FROM conversation_body
         WHERE host=?1 AND locator=?2 AND turn=?3 AND binding=?4 AND message=?5 AND start<=?6 AND end>=?7",
        params![scope.host,scope.locator,turn,binding,part.id,end,part.offset],
    )?;
    db.execute(
        "INSERT INTO conversation_body VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            scope.host,
            scope.locator,
            turn,
            binding,
            part.id,
            first,
            last,
            merged
        ],
    )?;
    Ok(end)
}

pub(super) fn restore(db: &Connection, scope: &Scope<'_>, mut value: Value) -> Result<Value> {
    let Some(binding) = value
        .as_object_mut()
        .and_then(|v| v.remove("cache_binding"))
    else {
        return Ok(value);
    };
    let binding = binding
        .as_str()
        .context("Invalid cached conversation binding")?;
    if let Some(parts) = value["parts"].as_array_mut() {
        for part in parts {
            let start = part["offset"]
                .as_u64()
                .and_then(|offset| u32::try_from(offset).ok())
                .context("Invalid cached conversation offset")?;
            let end = part
                .as_object_mut()
                .and_then(|p| p.remove("cache_end"))
                .and_then(|end| end.as_u64())
                .and_then(|end| u32::try_from(end).ok())
                .context("Invalid cached conversation span")?;
            ensure!(start <= end, "Invalid cached conversation span");
            let (base, text): (u32, String) = db.query_row(
                "SELECT start,text FROM conversation_body
                 WHERE host=?1 AND locator=?2 AND turn=?3 AND binding=?4 AND message=?5 AND start<=?6 AND end>=?7
                 ORDER BY start DESC LIMIT 1",
                params![scope.host,scope.locator,scope.turn.unwrap_or(""),binding,part["id"].as_str(),start,end],
                |row| Ok((row.get(0)?,row.get(1)?)),
            )?;
            part["text"] = json!(text
                .get((start - base) as usize..(end - base) as usize)
                .context("Invalid UTF-8 in cached conversation span")?);
        }
    }
    Ok(value)
}

fn save(db: &Connection, scope: &Scope<'_>, page: &Page) -> Result<Vec<ConversationPart>> {
    let parts: Vec<ConversationPart> = serde_json::from_value(page.value["parts"].clone())?;
    let mut value = page.value.clone();
    value["cache_binding"] = json!(page.binding);
    db.execute(
        "DELETE FROM conversation_anchor WHERE host=?1 AND locator=?2 AND cursor=?3",
        params![scope.host, scope.locator, page.key],
    )?;
    for (index, part) in parts.iter().enumerate() {
        let end = write_body(db, scope, &page.binding, part)?;
        let entry = value["parts"][index]
            .as_object_mut()
            .context("Invalid conversation part")?;
        entry.remove("text");
        entry.insert("cache_end".into(), json!(end));
        db.execute(
            "INSERT OR REPLACE INTO conversation_anchor VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                scope.host,
                scope.locator,
                page.key,
                part.id,
                part.offset,
                end,
                index + 1 == parts.len()
            ],
        )?;
    }
    db.execute(
        "INSERT INTO conversation_page VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT(host,locator,cursor) DO UPDATE SET revision=excluded.revision,
             value=excluded.value,read_at=excluded.read_at",
        params![
            scope.host,
            scope.locator,
            page.key,
            page.binding,
            value.to_string(),
            page.read_at
        ],
    )?;
    Ok(parts)
}

fn belongs(key: &str, turn: Option<&str>) -> bool {
    match turn {
        None => !key.starts_with("turn:") && !key.starts_with('['),
        Some(turn) => {
            key.strip_prefix("turn:") == Some(turn)
                || (key.starts_with('[')
                    && serde_json::from_str::<(String, ConversationCursor)>(key)
                        .is_ok_and(|(id, _)| id == turn))
        }
    }
}

// A page orders parts newest first. Find the oldest known byte of the newer
// page within an older page, then copy only the portion preceding that byte.
fn older_suffix(
    anchor: &ConversationPart,
    candidate: &[ConversationPart],
) -> Result<Option<Vec<ConversationPart>>> {
    for (index, part) in candidate.iter().enumerate() {
        if part.id != anchor.id
            || part.role != anchor.role
            || part.offset > anchor.offset
            || fragment_end(part)? <= anchor.offset
        {
            continue;
        }
        let start = (anchor.offset - part.offset) as usize;
        let overlap = (part.text.len() - start).min(anchor.text.len());
        if overlap == 0
            || part.text.as_bytes()[start..start + overlap] != anchor.text.as_bytes()[..overlap]
        {
            continue;
        }
        let mut older = candidate[index + 1..].to_vec();
        if start > 0 {
            let mut prefix = part.clone();
            prefix.text.truncate(start);
            older.insert(0, prefix);
        }
        return Ok(Some(older));
    }
    Ok(None)
}

fn stitch_after(
    db: &Connection,
    scope: &Scope<'_>,
    page: &Page,
    parts: &[ConversationPart],
) -> Result<()> {
    let Some(anchor) = parts.last().filter(|part| !part.text.is_empty()) else {
        return Ok(());
    };
    let next = page.value.get("next").filter(|cursor| !cursor.is_null());
    let Some(next) = next else { return Ok(()) };
    let key = super::conversation_cache_cursor(Some(next), scope.turn)?;
    let exists = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversation_page
         WHERE host=?1 AND locator=?2 AND cursor=?3 AND read_at>=?4)",
        params![scope.host, scope.locator, key, scope.cutoff],
        |row| row.get::<_, bool>(0),
    )?;
    if exists {
        return Ok(());
    }

    let mut query = db.prepare_cached(
        "SELECT DISTINCT p.cursor,p.revision,p.value,p.read_at FROM conversation_anchor a
         JOIN conversation_page p ON p.host=a.host AND p.locator=a.locator AND p.cursor=a.cursor
         WHERE a.host=?1 AND a.locator=?2 AND a.message=?3 AND a.start<=?4 AND a.end>?4
           AND p.revision=?5 AND p.read_at>=?6 AND p.cursor<>?7
         ORDER BY p.read_at DESC LIMIT 64",
    )?;
    let rows = query
        .query_map(
            params![
                scope.host,
                scope.locator,
                anchor.id,
                anchor.offset,
                page.binding,
                scope.cutoff,
                page.key
            ],
            Page::from_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for row in rows {
        if !belongs(&row.0, scope.turn) {
            continue;
        }
        let candidate = Page::load(row)?;
        let value = restore(db, scope, candidate.value)?;
        let candidate_next = &value["next"];
        if value["revision"] != page.value["revision"] || candidate_next == next {
            continue;
        }
        if !candidate_next.is_null()
            && super::conversation_cache_cursor(Some(candidate_next), scope.turn)? == page.key
        {
            continue;
        }
        let parts = serde_json::from_value::<Vec<ConversationPart>>(value["parts"].clone())?;
        let Some(older) = older_suffix(anchor, &parts)? else {
            continue;
        };
        if older.is_empty() && !candidate_next.is_null() {
            continue;
        }
        let mut joined = json!({"revision":value["revision"],"parts":older,"next":candidate_next});
        if scope.turn.is_some() {
            joined["binding_revision"] = json!(page.binding);
        }
        save(
            db,
            scope,
            &Page {
                key,
                binding: page.binding.clone(),
                value: joined,
                read_at: page.read_at.min(candidate.read_at),
            },
        )?;
        break;
    }
    Ok(())
}

fn stitch_predecessors(
    db: &Connection,
    scope: &Scope<'_>,
    page: &Page,
    parts: &[ConversationPart],
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for part in parts {
        let end = fragment_end(part)?;
        let mut query = db.prepare_cached(
            "SELECT p.cursor,p.revision,p.value,p.read_at FROM conversation_anchor a
             JOIN conversation_page p ON p.host=a.host AND p.locator=a.locator AND p.cursor=a.cursor
             WHERE a.host=?1 AND a.locator=?2 AND a.message=?3 AND a.start>=?4 AND a.start<?5 AND a.tail=1
               AND p.revision=?6 AND p.read_at>=?7 AND p.cursor<>?8 LIMIT 64",
        )?;
        let rows = query
            .query_map(
                params![
                    scope.host,
                    scope.locator,
                    part.id,
                    part.offset,
                    end,
                    page.binding,
                    scope.cutoff,
                    page.key
                ],
                Page::from_row,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for row in rows {
            if !belongs(&row.0, scope.turn) || !seen.insert(row.0.clone()) {
                continue;
            }
            let mut predecessor = Page::load(row)?;
            predecessor.value = restore(db, scope, predecessor.value)?;
            let parts = serde_json::from_value::<Vec<ConversationPart>>(
                predecessor.value["parts"].clone(),
            )?;
            stitch_after(db, scope, &predecessor, &parts)?;
        }
    }
    Ok(())
}

pub(super) fn upgrade(tx: &mut Transaction<'_>, scope: &Scope<'_>) -> Result<()> {
    loop {
        let rows = {
            let mut query = tx.prepare_cached(
                "SELECT cursor,revision,value,read_at FROM conversation_page
                 WHERE host=?1 AND locator=?2 AND read_at>=?3 AND value->'cache_binding' IS NULL
                   AND CASE
                     WHEN ?4 IS NULL THEN cursor NOT LIKE 'turn:%' AND substr(cursor,1,1)<>'['
                     WHEN cursor='turn:'||?4 THEN 1
                     WHEN substr(cursor,1,1)='[' THEN json_extract(cursor,'$[0]')=?4
                     ELSE 0 END
                 ORDER BY read_at DESC LIMIT 32",
            )?;
            let rows = query
                .query_map(
                    params![scope.host, scope.locator, scope.cutoff, scope.turn],
                    Page::from_row,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            let page = Page::load(row)?;
            let checkpoint = tx.savepoint()?;
            match save(&checkpoint, scope, &page) {
                Ok(parts) => {
                    checkpoint.commit()?;
                    stitch_after(tx, scope, &page, &parts)?;
                    stitch_predecessors(tx, scope, &page, &parts)?;
                }
                Err(error) if error.is::<ConflictingBody>() => {
                    checkpoint.finish()?;
                    tx.execute(
                        "DELETE FROM conversation_page WHERE host=?1 AND locator=?2 AND cursor=?3",
                        params![scope.host, scope.locator, page.key],
                    )?;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

pub(super) fn store(
    tx: &mut Transaction<'_>,
    scope: &Scope<'_>,
    key: String,
    binding: &str,
    value: &Value,
    now: i64,
) -> Result<()> {
    let page = Page {
        key,
        binding: binding.into(),
        value: value.clone(),
        read_at: now,
    };
    let checkpoint = tx.savepoint()?;
    let parts = match save(&checkpoint, scope, &page) {
        Ok(parts) => {
            checkpoint.commit()?;
            parts
        }
        Err(error) if error.is::<ConflictingBody>() => {
            checkpoint.finish()?;
            remove_scope(tx, scope)?;
            save(tx, scope, &page)?
        }
        Err(error) => return Err(error),
    };
    stitch_after(tx, scope, &page, &parts)?;
    stitch_predecessors(tx, scope, &page, &parts)
}

fn remove_scope(db: &Connection, scope: &Scope<'_>) -> Result<()> {
    let mut query =
        db.prepare_cached("SELECT cursor FROM conversation_page WHERE host=?1 AND locator=?2")?;
    let keys = query
        .query_map(params![scope.host, scope.locator], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for key in keys.into_iter().filter(|key| belongs(key, scope.turn)) {
        db.execute(
            "DELETE FROM conversation_page WHERE host=?1 AND locator=?2 AND cursor=?3",
            params![scope.host, scope.locator, key],
        )?;
    }
    db.execute(
        "DELETE FROM conversation_body WHERE host=?1 AND locator=?2 AND turn=?3",
        params![scope.host, scope.locator, scope.turn.unwrap_or("")],
    )?;
    Ok(())
}
