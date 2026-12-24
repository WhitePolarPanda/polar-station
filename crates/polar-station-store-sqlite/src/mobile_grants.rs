//! Physical enrollment records. The Host verifies the identities and consent
//! before saving a record and supplies the verified TLS certificate fingerprint.

use crate::{HostDatabase, StoreError};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

#[derive(Clone, PartialEq, Eq)]
pub struct MobileGrantRecord {
    pub offer_id: String,
    pub device_node_id: String,
    pub certificate_fingerprint: String,
    pub authorization: String,
    pub consent: String,
    pub activate_by_ms: i64,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMobileGrant {
    pub grant_id: String,
    pub device_name: Option<String>,
    pub device_node_id: String,
    pub authorization: String,
    pub revision: u64,
    pub expires_at_ms: i64,
}

#[derive(Clone)]
pub struct SqliteMobileGrants {
    database: HostDatabase,
}

impl SqliteMobileGrants {
    pub fn new(database: HostDatabase) -> Self {
        Self { database }
    }

    pub fn prepare(&self, record: MobileGrantRecord, now_ms: i64) -> Result<bool, StoreError> {
        if record.activate_by_ms <= now_ms || record.expires_at_ms <= record.activate_by_ms {
            return Ok(false);
        }
        Ok(self.database.runtime()?.write_blocking(move |db| {
            let count = db.execute(
                "INSERT INTO station_mobile_grant
                    (offer_id, device_node_id, certificate_fingerprint, authorization,
                     consent, activate_by_ms, expires_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT DO NOTHING",
                params![
                    record.offer_id,
                    record.device_node_id,
                    record.certificate_fingerprint,
                    record.authorization,
                    record.consent,
                    record.activate_by_ms,
                    record.expires_at_ms,
                ],
            )?;
            Ok(count == 1)
        })?)
    }

    pub fn activate(
        &self,
        offer_id: &str,
        certificate: &str,
        now_ms: i64,
    ) -> Result<Option<ActiveMobileGrant>, StoreError> {
        let offer_id = offer_id.to_owned();
        let certificate = certificate.to_owned();
        Ok(self.database.runtime()?.write_blocking(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE station_mobile_grant SET activated_at_ms=?3
                 WHERE offer_id=?1 AND certificate_fingerprint=?2
                   AND activated_at_ms IS NULL AND revoked=0
                   AND activate_by_ms>?3 AND expires_at_ms>?3",
                params![offer_id, certificate, now_ms],
            )?;
            let grant =
                lookup(&tx, &certificate, now_ms)?.filter(|grant| grant.grant_id == offer_id);
            tx.commit()?;
            Ok(grant)
        })?)
    }

    pub fn lookup(
        &self,
        certificate: &str,
        now_ms: i64,
    ) -> Result<Option<ActiveMobileGrant>, StoreError> {
        let certificate = certificate.to_owned();
        Ok(self
            .database
            .runtime()?
            .read_blocking(move |db| lookup(db, &certificate, now_ms))?)
    }

    /// Resolve only a currently activated device. TLS activation still
    /// rechecks the actual leaf certificate and revision for each channel.
    pub fn active_certificate(&self, offer: String, device: String, now_ms: i64) -> Result<Option<String>, StoreError> {
        Ok(self.database.runtime()?.read_blocking(move |db| {
            db.query_row("SELECT certificate_fingerprint FROM station_mobile_grant
               WHERE offer_id=?1 AND device_node_id=?2 AND activated_at_ms IS NOT NULL
                 AND revoked=0 AND expires_at_ms>?3",params![offer,device,now_ms],|row|row.get(0)).optional()
        })?)
    }

    pub fn revoke(&self, grant_id: &str) -> Result<bool, StoreError> {
        let grant_id = grant_id.to_owned();
        Ok(self.database.runtime()?.write_blocking(move |db| {
            let count = db.execute(
                "UPDATE station_mobile_grant SET revoked=1, revision=revision+1
                 WHERE offer_id=?1 AND revoked=0",
                [grant_id],
            )?;
            Ok(count == 1)
        })?)
    }

    pub fn cancel_pending(&self, offer_id: &str) -> Result<bool, StoreError> {
        let offer_id = offer_id.to_owned();
        Ok(self.database.runtime()?.write_blocking(move |db| {
            Ok(db.execute(
                "UPDATE station_mobile_grant SET revoked=1, revision=revision+1
                           WHERE offer_id=?1 AND revoked=0 AND activated_at_ms IS NULL",
                [offer_id],
            )? == 1)
        })?)
    }
}

fn lookup(
    db: &Connection,
    certificate: &str,
    now_ms: i64,
) -> rusqlite::Result<Option<ActiveMobileGrant>> {
    db.query_row(
        "SELECT offer_id, device_node_id, authorization, revision,
                CASE WHEN json_valid(consent) THEN json_extract(consent, '$.device_name') END, expires_at_ms
         FROM station_mobile_grant
         WHERE certificate_fingerprint=?1 AND revoked=0
           AND activated_at_ms IS NOT NULL AND expires_at_ms>?2",
        params![certificate, now_ms],
        |row| {
            Ok(ActiveMobileGrant {
                grant_id: row.get(0)?,
                device_name: row.get(4)?,
                expires_at_ms: row.get(5)?,
                device_node_id: row.get(1)?,
                authorization: row.get(2)?,
                revision: row.get::<_, i64>(3)? as u64,
            })
        },
    )
    .optional()
}
