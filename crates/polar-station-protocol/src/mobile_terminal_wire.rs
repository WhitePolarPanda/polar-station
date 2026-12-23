//! Compact terminal messages on the authenticated Station mobile socket.
use crate::{
    mobile_wire::{MobileTerminalHistoryCursorV1, MOBILE_MAX_MESSAGE_BYTES, MOBILE_TERMINAL_CHUNK},
    ExecutionTarget, MobileObservedSessionV1, MobileSessionLocatorV1, MobileSessionProjectV1,
    MobileStationSessionV1, ProtocolError, SessionKeyV1, SessionLifecycleV1,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_bytes::ByteBuf;
use serde_json::Value;
use std::io;

pub const DETAIL: u8 = 1;
pub const HISTORY: u8 = 2;
pub const DETAIL_CLOSE: u8 = 3;
pub const DETAIL_AUTO: u8 = 4;
pub const HISTORY_BATCH: u8 = 5;
pub const DETAIL_REPLY: u8 = 0x81;
pub const HISTORY_REPLY: u8 = 0x82;
pub const TERMINAL_OUTPUT: u8 = 0x83;
pub const SCROLL_APPLIED: u8 = 0x84;
pub const SCROLL_HISTORY: u8 = 0x85;
pub const DETAIL_CLOSED: u8 = 0x86;
pub const HISTORY_UNCHANGED: u8 = 0x87;
pub const SCROLL_MODE: u8 = 0x88;
pub const HISTORY_BATCH_REPLY: u8 = 0x89;
pub const ERROR: u8 = 0x8f;
const COMPRESSED: u8 = 1;
const HAS_MORE: u8 = 2;
const SCROLL: u8 = 0x10;
const SCROLL_PAGE: u8 = 0x20;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Station mobile terminal frame",
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observed(String, u64, ByteBuf, i64);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackedDetail(
    ExecutionTarget,
    String,
    Option<Observed>,
    Option<ByteBuf>,
    Option<ByteBuf>,
);

pub struct DetailRequest {
    pub conversation_first: bool,
    pub locator: MobileSessionLocatorV1,
    pub if_revision: Option<String>,
    pub resume: Option<uuid::Uuid>,
}

fn hex_bytes<const N: usize>(hex: &str) -> io::Result<ByteBuf> {
    if hex.len() != N * 2 || !hex.is_ascii() {
        return Err(invalid());
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| invalid()))
        .collect::<io::Result<Vec<_>>>()
        .map(ByteBuf::from)
}

fn hex_string<const N: usize>(bytes: &[u8]) -> io::Result<String> {
    if bytes.len() != N {
        return Err(invalid());
    }
    Ok(bytes.iter().map(|value| format!("{value:02x}")).collect())
}

fn encoded<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    serde_cbor::ser::to_vec_packed(value).map_err(io::Error::other)
}

fn decoded<T: DeserializeOwned>(data: &[u8]) -> io::Result<T> {
    serde_cbor::from_slice(data).map_err(io::Error::other)
}

impl DetailRequest {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let observed = self
            .locator
            .observed
            .as_ref()
            .map(|observed| {
                Ok::<_, io::Error>(Observed(
                    observed.host_epoch.clone(),
                    observed.target_revision,
                    hex_bytes::<32>(&observed.server_generation)?,
                    observed.session_created,
                ))
            })
            .transpose()?;
        let mut wire = vec![if self.conversation_first { DETAIL_AUTO } else { DETAIL }];
        wire.extend(encoded(&PackedDetail(
            self.locator.session_key.execution_target.clone(),
            self.locator.session_key.tmux_session_id.clone(),
            observed,
            self.if_revision
                .as_deref()
                .map(hex_bytes::<16>)
                .transpose()?,
            self.resume
                .map(|token| ByteBuf::from(token.as_bytes().to_vec())),
        ))?);
        Ok(wire)
    }

    pub fn decode(data: &[u8], host_node_id: &str, conversation_first: bool) -> io::Result<Self> {
        let PackedDetail(target, id, observed, revision, resume) = decoded(data)?;
        let observed = observed
            .map(
                |Observed(host_epoch, target_revision, generation, session_created)| {
                    Ok::<_, io::Error>(MobileObservedSessionV1 {
                        host_epoch,
                        target_revision,
                        server_generation: hex_string::<32>(&generation)?,
                        session_created,
                    })
                },
            )
            .transpose()?;
        let locator = MobileSessionLocatorV1 {
            host_node_id: host_node_id.to_owned(),
            session_key: SessionKeyV1 {
                execution_target: target,
                tmux_session_id: id,
            },
            observed,
        };
        locator.validate().map_err(io::Error::other)?;
        Ok(Self {
            conversation_first,
            locator,
            if_revision: revision.as_ref().map(|bytes| hex_string::<16>(bytes)).transpose()?,
            resume: resume
                .map(|value| uuid::Uuid::from_slice(&value).map_err(|_| invalid()))
                .transpose()?,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct PackedDetailReply {
    title: String,
    kind: String,
    status: String,
    lifecycle: SessionLifecycleV1,
    updated: Option<u64>,
    completed: Option<u64>,
    project: Option<MobileSessionProjectV1>,
    preview: Option<String>,
    capabilities: u8,
    screen: Option<PackedScreen>,
    screen_error: Option<String>,
    resume: ByteBuf,
    expired: bool,
    history_scope: Option<String>,
    conversation_revision: Option<String>,
    target_label: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct PackedScreen {
    #[serde(default)]
    scroll_mode: Option<crate::mobile_wire::MobileScrollMode>,
    text: String,
    captured_at_ms: u64,
    truncated: bool,
    revision: String,
}

pub fn encode_detail_reply(value: Value) -> io::Result<Vec<u8>> {
    let row: MobileStationSessionV1 =
        serde_json::from_value(value["session"].clone()).map_err(io::Error::other)?;
    let terminal = u8::from(value["capabilities"]["terminal"] == true);
    let reply = u8::from(value["capabilities"]["reply"] == true);
    let conversation = u8::from(value["capabilities"]["conversation"] == true);
    let resume: uuid::Uuid =
        serde_json::from_value(value["history_resume"].clone()).map_err(io::Error::other)?;
    let data = PackedDetailReply {
        target_label: row.target_label,
        title: row.title,
        kind: row.kind,
        status: row.status,
        lifecycle: row.lifecycle,
        updated: row.updated_at_ms,
        completed: row.completed_at_ms,
        project: row.project,
        preview: row.preview,
        capabilities: terminal | (reply << 1) | (conversation << 2)
            | ((match value["scroll_mode"].as_str() { Some("sgr_mouse") => 1, Some("page_keys") => 2, _ => 0 }) << 3),
        screen: serde_json::from_value(value["screen"].clone()).map_err(io::Error::other)?,
        screen_error: serde_json::from_value(value["screen_error"].clone())
            .map_err(io::Error::other)?,
        resume: ByteBuf::from(resume.as_bytes().to_vec()),
        expired: value["history_expired"] == true,
        history_scope: serde_json::from_value(value["history_scope"].clone()).map_err(io::Error::other)?,
        conversation_revision: serde_json::from_value(value["conversation_revision"].clone()).map_err(io::Error::other)?,
    };
    let mut wire = vec![DETAIL_REPLY];
    append_body(&mut wire, 0, &encoded(&data)?)?;
    Ok(wire)
}

pub fn decode_detail_reply(data: &[u8], locator: &MobileSessionLocatorV1) -> io::Result<Value> {
    let (&flags, rest) = data.split_first().ok_or_else(invalid)?;
    let reply: PackedDetailReply = decoded(&decode_body(flags, rest, MOBILE_MAX_MESSAGE_BYTES)?)?;
    let row = MobileStationSessionV1 {
        target_label: reply.target_label,
        locator: locator.clone(),
        kind: reply.kind,
        title: reply.title,
        preview: reply.preview,
        lifecycle: reply.lifecycle,
        status: reply.status,
        updated_at_ms: reply.updated,
        project: reply.project,
        completed_at_ms: reply.completed,
    };
    let resume = uuid::Uuid::from_slice(&reply.resume).map_err(|_| invalid())?;
    let mut result = serde_json::json!({
        "session":row, "capabilities":{"terminal":reply.capabilities & 1 != 0,"reply":reply.capabilities & 2 != 0,"conversation":reply.capabilities & 4 != 0},
        "scroll_mode":crate::mobile_wire::MobileScrollMode::from_byte(reply.capabilities >> 3),
        "history_resume":resume, "history_expired":reply.expired,"history_scope":reply.history_scope,"conversation_revision":reply.conversation_revision
    });
    if let Some(screen) = reply.screen {
        result["screen"] = serde_json::to_value(screen).map_err(io::Error::other)?;
    }
    if let Some(error) = reply.screen_error {
        result["screen_error"] = Value::String(error);
    }
    Ok(result)
}

pub fn encode_error(error: &ProtocolError) -> io::Result<Vec<u8>> {
    let mut frame = vec![ERROR];
    frame.extend(encoded(error)?);
    Ok(frame)
}

pub fn decode_error(data: &[u8]) -> io::Result<ProtocolError> {
    decoded(data)
}

pub fn history_request(page: u32, digest: Option<[u8; 16]>) -> Vec<u8> {
    let mut wire = vec![HISTORY];
    write_varint(&mut wire, u64::from(page));
    if let Some(digest) = digest { wire.extend(digest); }
    wire
}

pub fn decode_history_request(mut data: &[u8]) -> io::Result<(u32, Option<[u8; 16]>)> {
    let page = read_varint(&mut data)?.try_into().map_err(|_| invalid())?;
    let digest = if data.is_empty() { None } else { Some(data.try_into().map_err(|_| invalid())?) };
    Ok((page, digest))
}

pub const MAX_HISTORY_BATCH_PAGES: u8 = 3;

#[derive(Clone, PartialEq, Eq)]
pub struct HistoryBatchRequest {
    pub page: u32,
    pub count: u8,
    pub checkpoint: Option<MobileTerminalHistoryCursorV1>,
}

pub fn history_batch_request(page: u32, count: u8, checkpoint: Option<&MobileTerminalHistoryCursorV1>) -> io::Result<Vec<u8>> {
    if !(1..=MAX_HISTORY_BATCH_PAGES).contains(&count) || page.checked_add(u32::from(count - 1)).is_none() {
        return Err(invalid());
    }
    let mut wire = vec![HISTORY_BATCH, count];
    write_varint(&mut wire, u64::from(page));
    append_history_checkpoint(&mut wire, checkpoint)?;
    Ok(wire)
}

pub fn decode_history_batch_request(data: &[u8]) -> io::Result<HistoryBatchRequest> {
    let (&count, mut body) = data.split_first().ok_or_else(invalid)?;
    let page = u32::try_from(read_varint(&mut body)?).map_err(|_| invalid())?;
    if !(1..=MAX_HISTORY_BATCH_PAGES).contains(&count)
        || page.checked_add(u32::from(count - 1)).is_none() {
        return Err(invalid());
    }
    let checkpoint = decode_history_checkpoint(body)?;
    if page == 0 && checkpoint.is_some() { return Err(invalid()); }
    Ok(HistoryBatchRequest { page, count, checkpoint })
}

fn append_history_checkpoint(wire: &mut Vec<u8>, checkpoint: Option<&MobileTerminalHistoryCursorV1>) -> io::Result<()> {
    if let Some(checkpoint) = checkpoint {
        if checkpoint.offset == 0 { return Err(invalid()); }
        write_varint(wire, u64::from(checkpoint.offset));
        wire.extend_from_slice(hex_bytes::<32>(&checkpoint.anchor)?.as_ref());
    }
    Ok(())
}

fn decode_history_checkpoint(mut body: &[u8]) -> io::Result<Option<MobileTerminalHistoryCursorV1>> {
    if body.is_empty() { return Ok(None); }
    let offset = u32::try_from(read_varint(&mut body)?).map_err(|_| invalid())?;
    if offset == 0 || body.len() != 32 { return Err(invalid()); }
    Ok(Some(MobileTerminalHistoryCursorV1 { offset, anchor: hex_string::<32>(body)? }))
}

pub fn encode_history_batch(pages: &[Vec<u8>], checkpoint: Option<&MobileTerminalHistoryCursorV1>) -> io::Result<Vec<u8>> {
    let count = u8::try_from(pages.len()).map_err(|_| invalid())?;
    let mut wire = vec![HISTORY_BATCH_REPLY, count];
    for page in pages {
        write_varint(&mut wire, page.len() as u64);
        wire.extend_from_slice(page);
    }
    append_history_checkpoint(&mut wire, checkpoint)?;
    decode_history_batch(&wire[1..])?;
    Ok(wire)
}

pub struct HistoryBatchReply<'a> {
    pub pages: Vec<&'a [u8]>,
    pub checkpoint: Option<MobileTerminalHistoryCursorV1>,
}

pub fn decode_history_batch(data: &[u8]) -> io::Result<HistoryBatchReply<'_>> {
    let (&count, mut body) = data.split_first().ok_or_else(invalid)?;
    if data.len() >= MOBILE_MAX_MESSAGE_BYTES || !(1..=MAX_HISTORY_BATCH_PAGES).contains(&count) {
        return Err(invalid());
    }
    let mut previous: Option<u64> = None;
    let mut pages = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let length = usize::try_from(read_varint(&mut body)?).map_err(|_| invalid())?;
        if length > MOBILE_TERMINAL_CHUNK + 16 { return Err(invalid()); }
        let (page, rest) = body.split_at_checked(length).ok_or_else(invalid)?;
        let (tag, mut payload) = page.split_first().ok_or_else(invalid)?;
        let number = read_varint(&mut payload)?;
        if *tag != HISTORY_REPLY || previous.is_some_and(|value| value + 1 != number) || number > u32::MAX.into() {
            return Err(invalid());
        }
        previous = Some(number);
        pages.push(page);
        body = rest;
    }
    Ok(HistoryBatchReply { pages, checkpoint: decode_history_checkpoint(body)? })
}

pub fn history_digest(wire: &[u8]) -> [u8; 16] {
    use sha2::{Digest, Sha256};
    Sha256::digest(wire)[..16].try_into().expect("fixed history fingerprint")
}

pub fn pack_terminal_cache(data: &[u8]) -> io::Result<Vec<u8>> {
    if data.len() > 1024 * 1024 { return Err(invalid()); }
    let mut output = Vec::new();
    append_body(&mut output, 0, data)?;
    Ok(output)
}

pub fn unpack_terminal_cache(data: &[u8]) -> io::Result<Vec<u8>> {
    let (&flags, body) = data.split_first().ok_or_else(invalid)?;
    decode_body(flags, body, 1024 * 1024)
}

pub struct HistoryReply {
    pub page: u32,
    pub more: bool,
    pub text: String,
}

impl HistoryReply {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut wire = vec![HISTORY_REPLY];
        write_varint(&mut wire, u64::from(self.page));
        append_body(
            &mut wire,
            if self.more { HAS_MORE } else { 0 },
            self.text.as_bytes(),
        )?;
        Ok(wire)
    }

    pub fn decode(mut data: &[u8]) -> io::Result<Self> {
        let page = read_varint(&mut data)?.try_into().map_err(|_| invalid())?;
        let (&flags, body) = data.split_first().ok_or_else(invalid)?;
        if flags & !(COMPRESSED | HAS_MORE) != 0 {
            return Err(invalid());
        }
        Ok(Self {
            page,
            more: flags & HAS_MORE != 0,
            text: String::from_utf8(decode_body(
                flags & COMPRESSED,
                body,
                MOBILE_TERMINAL_CHUNK,
            )?)
            .map_err(io::Error::other)?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScrollRequest {
    pub steps: i8,
    pub column: u16,
    pub row: u16,
    pub page: Option<u32>,
    pub mode: Option<crate::mobile_wire::MobileScrollMode>,
}

impl ScrollRequest {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let base = if self.page.is_some() {
            SCROLL_PAGE
        } else {
            SCROLL
        };
        let direction = if self.steps > 0 { 0 } else { 6 };
        let mut wire = vec![base + direction + self.steps.unsigned_abs() - 1];
        write_varint(&mut wire, u64::from(self.column));
        write_varint(&mut wire, u64::from(self.row));
        if let Some(page) = self.page {
            write_varint(&mut wire, u64::from(page));
        }
        if let Some(mode) = self.mode { wire.push(mode as u8); }
        Ok(wire)
    }

    pub fn decode(tag: u8, mut data: &[u8]) -> io::Result<Self> {
        let (offset, includes_page) = match tag {
            SCROLL..=0x1b => (tag - SCROLL, false),
            SCROLL_PAGE..=0x2b => (tag - SCROLL_PAGE, true),
            _ => return Err(invalid()),
        };
        let steps = if offset < 6 {
            (offset + 1) as i8
        } else {
            -((offset - 5) as i8)
        };
        let column = read_varint(&mut data)?.try_into().map_err(|_| invalid())?;
        let row = read_varint(&mut data)?.try_into().map_err(|_| invalid())?;
        let page = if includes_page {
            Some(read_varint(&mut data)?.try_into().map_err(|_| invalid())?)
        } else {
            None
        };
        let mode = match data {
            [] => None,
            [value] => Some(crate::mobile_wire::MobileScrollMode::from_byte(*value).ok_or_else(invalid)?),
            _ => return Err(invalid()),
        };
        let event = Self { steps, column, row, page, mode };
        event.validate()?;
        Ok(event)
    }

    fn validate(&self) -> io::Result<()> {
        if !(1..=6).contains(&self.steps.unsigned_abs())
            || !(1..=500).contains(&self.column)
            || !(1..=300).contains(&self.row)
            || (self.page.is_some() && self.steps < 0)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

pub fn encode_output(id: u64, generation: u64, offset: u64, bytes: &[u8]) -> io::Result<Vec<u8>> {
    if id == 0 || generation == 0 || bytes.is_empty() || bytes.len() > MOBILE_TERMINAL_CHUNK {
        return Err(invalid());
    }
    let mut wire = vec![TERMINAL_OUTPUT];
    for value in [id, generation, offset] {
        write_varint(&mut wire, value);
    }
    append_body(&mut wire, 0, bytes)?;
    Ok(wire)
}

pub fn decode_output(mut data: &[u8]) -> io::Result<crate::mobile_wire::MobileTerminalOutput> {
    let subscription_id = read_varint(&mut data)?;
    let generation = read_varint(&mut data)?;
    let byte_offset = read_varint(&mut data)?;
    let (&flags, body) = data.split_first().ok_or_else(invalid)?;
    let bytes = decode_body(flags, body, MOBILE_TERMINAL_CHUNK)?;
    if subscription_id == 0 || generation == 0 || bytes.is_empty() {
        return Err(invalid());
    }
    Ok(crate::mobile_wire::MobileTerminalOutput {
        subscription_id,
        generation,
        byte_offset,
        bytes,
    })
}

fn append_body(out: &mut Vec<u8>, flags: u8, contents: &[u8]) -> io::Result<()> {
    if contents.len() >= 1024 {
        let compressed = zstd::bulk::compress(contents, 1)?;
        if compressed.len() + 32 <= contents.len() {
            out.push(flags | COMPRESSED);
            out.extend(compressed);
            return Ok(());
        }
    }
    out.push(flags);
    out.extend_from_slice(contents);
    Ok(())
}

fn decode_body(flags: u8, contents: &[u8], limit: usize) -> io::Result<Vec<u8>> {
    match flags {
        0 if contents.len() <= limit => Ok(contents.to_vec()),
        COMPRESSED if contents.len() <= limit => {
            if zstd::zstd_safe::find_frame_compressed_size(contents).ok() != Some(contents.len()) {
                return Err(invalid());
            }
            let mut decoder = zstd::bulk::Decompressor::new()?;
            decoder.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(if limit > 65536 { 20 } else { 16 }))?;
            decoder.decompress(contents, limit)
        }
        _ => Err(invalid()),
    }
}

fn write_varint(data: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        data.push(value as u8 | 128);
        value >>= 7;
    }
    data.push(value as u8);
}

fn read_varint(data: &mut &[u8]) -> io::Result<u64> {
    let mut value = 0;
    for shift in (0..=63).step_by(7) {
        let (&byte, rest) = data.split_first().ok_or_else(invalid)?;
        *data = rest;
        if (shift == 63 && byte > 1) || (shift > 0 && byte == 0) {
            return Err(invalid());
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    Err(invalid())
}


