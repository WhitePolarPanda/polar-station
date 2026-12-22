//! Content projection in the existing scoped UUID row, not a second UUID index.
use super::*;

pub(super) use polar_ideacave_index::rows::{content_page, contents, encode_subject};

pub(super) fn include_state(out: &mut BTreeMap<Vec<u8>, ObjectId>, state: &RevisionState) {
    if let RevisionState::Content { content } = state {
        out.insert(identity(&content.id), content.id.clone());
    }
}

impl VersionSnapshot {
    /// Explicit content bindings from accepted versions and typed tree facts.
    /// None means an unknown UUID; ordinary references never become bindings.
    /// A zero limit returns the count. Reads one UUID row, never revision rows.
    pub fn contents(
        &self,
        subject: Uuid,
        offset: usize,
        limit: usize,
    ) -> Result<Option<(usize, Vec<ObjectId>)>> {
        if limit > 1024 {
            return Err(Error::Limit);
        }
        self.get(&key(self.scope, b'U', subject.as_bytes()))?
            .map(|b| content_page(&b, offset, limit))
            .transpose()
            .map_err(Into::into)
    }

    pub(super) fn contents_for_write(&self, subject: Uuid) -> Result<BTreeMap<Vec<u8>, ObjectId>> {
        let Some(bytes) = self.get(&key(self.scope, b'U', subject.as_bytes()))? else {
            return Ok(BTreeMap::new());
        };
        if bytes.starts_with(b"ICUID001") || bytes.starts_with(b"ICUID002") {
            return Ok(contents(&bytes)?);
        }
        // Compatibility upgrade is confined to this UUID and only on a write.
        let (_, refs) = list_page(&bytes, 0, usize::MAX)?;
        let mut out = BTreeMap::new();
        for (height, reference) in refs {
            let row = self.row(&reference)?;
            if row.subject != subject || row.height != height {
                return Err(Error::Conflict);
            }
            include_state(&mut out, &row.state);
        }
        Ok(out)
    }
}
