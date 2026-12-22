//! Scoped reverse bindings stored in the existing CAS content-row extension.
use std::collections::BTreeSet;
use uuid::Uuid;

pub fn content_binding_context(scope: Uuid) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[..16].copy_from_slice(b"IDEACAVE-HASH-v1");
    bytes[16..].copy_from_slice(scope.as_bytes());
    bytes
}
pub fn decode_members(bytes: &[u8]) -> Option<BTreeSet<Uuid>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(16) {
        return None;
    }
    let mut out = BTreeSet::new();
    let mut previous = None;
    for chunk in bytes.as_chunks::<16>().0 {
        let id = Uuid::from_bytes(*chunk);
        if id.is_nil() || previous.is_some_and(|p| p >= id) {
            return None;
        }
        previous = Some(id);
        out.insert(id);
    }
    Some(out)
}

pub fn member_page(bytes: &[u8], offset: usize, limit: usize) -> Option<(usize, Vec<Uuid>)> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(16) {
        return None;
    }
    let count = bytes.len() / 16;
    let start = offset.min(count);
    let end = start.saturating_add(limit).min(count);
    let (chunks, _) = bytes[start * 16..end * 16].as_chunks::<16>();
    let values = chunks.iter().copied().map(Uuid::from_bytes).collect::<Vec<_>>();
    if values.iter().any(Uuid::is_nil) {
        return None;
    }
    Some((count, values))
}
