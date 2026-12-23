use polar_station_protocol::mobile_file_wire::MobileFileSourceV1;
use polar_station_resources::ResolvedFile;
use polar_station_store_sqlite::ActiveMobileGrant;
use std::{
    num::NonZeroUsize,
    time::{Duration, Instant},
};
use uuid::Uuid;

// One entry per paired occurrence. Cross-connection receipts are intentionally
// short lived. Only accepted corrections use the desktop's durable store.
pub(super) struct Previews(lru::LruCache<[u8; 32], Pending>);

struct Pending {
    grant_id: String,
    device: String,
    revision: u64,
    prepared: MobileFileSourceV1,
    resolved: ResolvedFile,
    issued: Instant,
    token: Option<Uuid>,
}

impl Default for Previews {
    fn default() -> Self {
        Self(lru::LruCache::new(NonZeroUsize::new(128).unwrap()))
    }
}

impl Previews {
    pub(super) fn stage(
        &mut self,
        key: [u8; 32],
        grant: &ActiveMobileGrant,
        prepared: MobileFileSourceV1,
        resolved: ResolvedFile,
    ) {
        self.0.put(
            key,
            Pending {
                grant_id: grant.grant_id.clone(),
                device: grant.device_node_id.clone(),
                revision: grant.revision,
                prepared,
                resolved,
                issued: Instant::now(),
                token: None,
            },
        );
    }

    pub(super) fn issue(
        &mut self,
        grant: &ActiveMobileGrant,
        source: &MobileFileSourceV1,
    ) -> Option<Uuid> {
        let (_, pending) = self.0.iter_mut().find(|(_, p)| {
            p.grant_id == grant.grant_id
                && p.device == grant.device_node_id
                && p.revision == grant.revision
                && p.prepared == *source
                && p.fresh()
        })?;
        let token = polar_identity::generation::new_uuid_v4();
        pending.token = Some(token);
        Some(token)
    }

    pub(super) fn accept(&mut self, key: &[u8; 32], token: Uuid, file: &ResolvedFile) -> bool {
        if !self
            .0
            .peek(key)
            .is_some_and(|p| p.fresh() && p.token == Some(token) && &p.resolved == file)
        {
            return false;
        }
        self.0.pop(key);
        true
    }
}

impl Pending {
    fn fresh(&self) -> bool {
        self.issued.elapsed() < Duration::from_secs(300)
    }
}
