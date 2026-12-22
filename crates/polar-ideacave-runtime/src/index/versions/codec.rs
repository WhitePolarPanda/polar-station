//! Version-domain records using the existing bounded portable binary codec.
use super::*;
use polar_cas_local::shared_index::binary::{Decoder, Encoder};

use polar_ideacave_index::rows;

pub(super) use rows::{identity, key, list_page, LIMIT};
const MAGIC: &[u8] = b"ICVER001";

pub(super) fn head_key(scope: Uuid, subject: Uuid, branch: &str) -> Vec<u8> {
    let mut suffix = subject.as_bytes().to_vec();
    suffix.extend_from_slice(branch.as_bytes());
    key(scope, b'H', &suffix)
}
fn uuid(r: &mut Decoder<'_>) -> Result<Uuid> {
    Uuid::from_slice(r.raw(16)?).map_err(|_| Error::Invalid("version UUID"))
}
fn state_write(w: &mut Encoder, state: &RevisionState) -> Result<()> {
    match state {
        RevisionState::Content { content } => {
            w.byte(0)?;
            w.content(content)?;
        }
        RevisionState::Entity { entity } => {
            w.byte(1)?;
            w.content(&entity.document)?;
            w.string(&entity.node)?;
            w.byte(u8::from(entity.expected_uuid.is_some()))?;
            if let Some(id) = entity.expected_uuid {
                w.raw(id.as_bytes())?;
            }
        }
    }
    Ok(())
}
fn state_read(r: &mut Decoder<'_>) -> Result<RevisionState> {
    let state = match r.byte()? {
        0 => RevisionState::Content {
            content: r.content()?,
        },
        1 => RevisionState::Entity {
            entity: polar_ideacave::NodeRef {
                document: r.content()?,
                node: r.string()?.to_owned(),
                expected_uuid: match r.byte()? {
                    0 => None,
                    1 => Some(uuid(r)?),
                    _ => return Err(Error::Conflict),
                },
            },
        },
        _ => return Err(Error::Conflict),
    };
    state.validate()?;
    Ok(state)
}
fn optional_write(w: &mut Encoder, content: Option<&ContentRef>) -> Result<()> {
    w.byte(u8::from(content.is_some()))?;
    if let Some(content) = content {
        w.content(content)?;
    }
    Ok(())
}
fn optional_read(r: &mut Decoder<'_>) -> Result<Option<ContentRef>> {
    match r.byte()? {
        0 => Ok(None),
        1 => Ok(Some(r.content()?)),
        _ => Err(Error::Conflict),
    }
}
pub(super) fn encode_row(row: &VersionRow) -> Result<Vec<u8>> {
    let mut w = Encoder::new(MAGIC, LIMIT)?;
    w.raw(row.subject.as_bytes())?;
    w.content(&row.revision)?;
    w.u64(row.height)?;
    state_write(&mut w, &row.state)?;
    w.count(row.parents.len())?;
    for p in &row.parents {
        w.content(p)?;
    }
    Ok(w.finish())
}
pub(super) fn decode_row(bytes: &[u8]) -> Result<VersionRow> {
    ;
    let mut r = Decoder::new(bytes, MAGIC, LIMIT)?;
    let subject = uuid(&mut r)?;
    let revision = r.content()?;
    let height = r.u64()?;
    let state = state_read(&mut r)?;
    let n = r.count()?;
    if subject.is_nil() || n > polar_ideacave::history::MAX_PARENTS {
        return Err(Error::Conflict);
    }
    let parents = (0..n)
        .map(|_| r.content())
        .collect::<polar_cas::Result<Vec<_>>>()?;
    r.finish()?;
    Ok(VersionRow {
        subject,
        revision,
        height,
        state,
        parents,
    })
}
pub(super) fn encode_refs(refs: &[ContentRef]) -> Result<Vec<u8>> {
    let mut w = Encoder::new(b"ICREF001", LIMIT)?;
    w.u64(refs.len() as u64)?;
    for reference in refs {
        w.content(reference)?;
    }
    Ok(w.finish())
}
pub(super) fn decode_refs(bytes: &[u8]) -> Result<Vec<ContentRef>> {
    let mut r = Decoder::new(bytes, b"ICREF001", LIMIT)?;
    let n = usize::try_from(r.u64()?).map_err(|_| Error::Limit)?;
    if n.checked_mul(41) != Some(r.remaining()) {
        return Err(Error::Conflict);
    }
    let out = (0..n)
        .map(|_| r.content())
        .collect::<polar_cas::Result<Vec<_>>>()?;
    r.finish()?;
    Ok(out)
}

pub(super) fn union_lists(tag: u8, a: &[u8], b: &[u8]) -> Result<Vec<u8>> {
    match tag {
        b'U' => {
            let mut rows = list_page(a, 0, usize::MAX)?.1;
            rows.extend(list_page(b, 0, usize::MAX)?.1);
            rows.sort_by_key(|(h, r)| (std::cmp::Reverse(*h), identity(&r.id)));
            rows.dedup();
            let mut contents = subjects::contents(a)?;
            contents.extend(subjects::contents(b)?);
            let mut defs = BTreeMap::new();
            for bytes in [a, b] {
                for node in definitions::page(bytes, Uuid::nil(), 0, usize::MAX)?.1 {
                    defs.insert(super::super::records::node_key(&node), node);
                }
            }
            Ok(definitions::encode(
                &subjects::encode_subject(&rows, &contents)?,
                &defs,
            )?)
        }
        b'B' => {
            let mut branches = BTreeSet::new();
            for bytes in [a, b] {
                let mut r = Decoder::new(bytes, b"ICBRN001", LIMIT)?;
                let n = r.count()?;
                for _ in 0..n {
                    branches.insert(r.string()?.to_owned());
                }
                r.finish()?;
            }
            let mut w = Encoder::new(b"ICBRN001", LIMIT)?;
            w.count(branches.len())?;
            for branch in branches {
                w.string(&branch)?;
            }
            Ok(w.finish())
        }
        _ if a == b => Ok(a.to_vec()),
        _ => Err(Error::Conflict),
    }
}
pub(super) fn spec_bytes(spec: &AppendRevision) -> Result<Vec<u8>> {
    let mut w = Encoder::new(b"ICSPEC01", 8 << 20)?;
    w.string(spec.request.as_str())?;
    w.raw(spec.subject.as_bytes())?;
    w.string(&spec.branch)?;
    optional_write(&mut w, spec.expected_head.as_ref())?;
    state_write(&mut w, &spec.state)?;
    w.count(spec.parents.len())?;
    for p in &spec.parents {
        w.content(p)?;
    }
    w.string(spec.destination.as_str())?;
    Ok(w.finish())
}
pub(super) fn encode_receipt(spec: &AppendRevision, receipt: &RevisionReceipt) -> Result<Vec<u8>> {
    let mut w = Encoder::new(b"ICREQ001", 8 << 20)?;
    let spec = spec_bytes(spec)?;
    w.count(spec.len())?;
    w.raw(&spec)?;
    w.raw(receipt.subject.as_bytes())?;
    w.string(&receipt.branch)?;
    w.content(&receipt.revision)?;
    optional_write(&mut w, receipt.previous.as_ref())?;
    state_write(&mut w, &receipt.state)?;
    w.u64(receipt.height)?;
    Ok(w.finish())
}
pub(super) fn decode_receipt(spec: &AppendRevision, bytes: &[u8]) -> Result<RevisionReceipt> {
    let mut r = Decoder::new(bytes, b"ICREQ001", 8 << 20)?;
    let n = r.count()?;
    if r.raw(n)? != spec_bytes(spec)? {
        return Err(Error::Conflict);
    }
    let receipt = RevisionReceipt {
        subject: uuid(&mut r)?,
        branch: r.string()?.to_owned(),
        revision: r.content()?,
        previous: optional_read(&mut r)?,
        state: state_read(&mut r)?,
        height: r.u64()?,
    };
    r.finish()?;
    Ok(receipt)
}

impl From<rows::RowError> for Error {
    fn from(error: rows::RowError) -> Self {
        match error {
            rows::RowError::Conflict => Self::Conflict,
            rows::RowError::Limit => Self::Limit,
            rows::RowError::Invalid(reason) => Self::Invalid(reason),
            rows::RowError::Cas(error) => Self::Cas(error),
        }
    }
}
