//! Bounded request and authenticated opaque cursor for the mobile catalog.

use crate::crypto::{hmac_sha256, verify_proof};
use crate::{validate_stable_identifier, SessionKeyV1};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use std::{fmt, ops::RangeInclusive};

pub(crate) const PAGE_LIMIT: u16 = 20;
const CURSOR_LIMIT: usize = 2048;
const CURSOR_DOMAIN: &[u8] = b"polar-station-mobile/sessions-cursor/v1\0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MobileSessionCatalogReadV1 {
    pub page_cursor: Option<String>,
    pub since_cursor: Option<String>,
    pub limit: u16,
    pub status_filter: Option<String>,
    pub view: Option<MobileCatalogViewV1>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MobileCatalogViewV1 {
    pub query: String,
    pub kind: String,
    pub project: String,
    pub sort: MobileCatalogSortV1,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileCatalogSortV1 {
    #[default]
    Default,
    Ascending,
    Descending,
    Completed,
}

impl Default for MobileSessionCatalogReadV1 {
    fn default() -> Self {
        Self {
            page_cursor: None,
            since_cursor: None,
            limit: PAGE_LIMIT,
            status_filter: None,
            view: None,
        }
    }
}

/// Trusted values derived from the current Host, grant and catalog. Never
/// decode these fields from the cursor or accept them in a request.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct MobileSessionReadScope<'a> {
    pub host_node_id: &'a str,
    pub grant_id: &'a str,
    pub grant_revision: u64,
    pub host_epoch: &'a str,
    pub status_filter: Option<&'a str>,
    pub view: Option<&'a MobileCatalogViewV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileSessionCursorV1 {
    Page {
        base_revision: Option<u64>,
        read_revision: u64,
        after: SessionKeyV1,
    },
    Since {
        revision: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileSessionCursorError {
    InvalidRequest,
    CursorExpired,
}

impl fmt::Display for MobileSessionCursorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidRequest => "invalid Station Session catalog request",
            Self::CursorExpired => "the Station Session catalog must be read again",
        })
    }
}

impl std::error::Error for MobileSessionCursorError {}

impl MobileSessionCatalogReadV1 {
    /// The caller has already checked the current grant. Its retained range
    /// covers every readable feed revision, including both endpoints.
    pub fn resume(
        &self,
        key: &[u8; 32],
        scope: &MobileSessionReadScope<'_>,
        retained: RangeInclusive<u64>,
    ) -> Result<Option<MobileSessionCursorV1>, MobileSessionCursorError> {
        use MobileSessionCursorError::{CursorExpired, InvalidRequest};
        if !(1..=PAGE_LIMIT).contains(&self.limit)
            || self.status_filter.as_deref() != scope.status_filter
            || self.view.as_ref() != scope.view
            || self.view.as_ref().is_some_and(|view| {
                view.query.len() > 256 || view.kind.len() > 64 || view.project.len() > 32
            })
            || self.status_filter.as_ref().is_some_and(|filter| {
                filter.len() > 64 || validate_stable_identifier(filter, "status filter").is_err()
            })
        {
            return Err(InvalidRequest);
        }
        let (token, expect_page) = match (&self.page_cursor, &self.since_cursor) {
            (Some(token), None) => (token, true),
            (None, Some(token)) => (token, false),
            (None, None) => return Ok(None),
            (Some(_), Some(_)) => return Err(InvalidRequest),
        };
        let position = MobileSessionCursorV1::decode(token, key, scope)?;
        if matches!(position, MobileSessionCursorV1::Page { .. }) != expect_page
            || !position.is_retained(&retained)
        {
            return Err(CursorExpired);
        }
        Ok(Some(position))
    }
}

impl MobileSessionCursorV1 {
    /// The Host uses a dedicated random key for one runtime incarnation.
    pub fn encode(
        &self,
        key: &[u8; 32],
        scope: &MobileSessionReadScope<'_>,
    ) -> Result<String, MobileSessionCursorError> {
        use MobileSessionCursorError::InvalidRequest;
        if !self.is_retained(&(1..=u64::MAX)) {
            return Err(InvalidRequest);
        }
        let body = serde_json::to_vec(self).map_err(|_| InvalidRequest)?;
        let authenticated = cursor_payload(scope, &body).map_err(|_| InvalidRequest)?;
        let token = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(body),
            URL_SAFE_NO_PAD.encode(hmac_sha256(key, &authenticated))
        );
        if token.len() > CURSOR_LIMIT {
            return Err(InvalidRequest);
        }
        Ok(token)
    }

    fn decode(
        token: &str,
        key: &[u8; 32],
        scope: &MobileSessionReadScope<'_>,
    ) -> Result<Self, MobileSessionCursorError> {
        use MobileSessionCursorError::CursorExpired;
        if token.len() > CURSOR_LIMIT {
            return Err(CursorExpired);
        }
        let (body, tag) = token.split_once('.').ok_or(CursorExpired)?;
        let body = URL_SAFE_NO_PAD.decode(body).map_err(|_| CursorExpired)?;
        let tag = URL_SAFE_NO_PAD.decode(tag).map_err(|_| CursorExpired)?;
        let authenticated = cursor_payload(scope, &body).map_err(|_| CursorExpired)?;
        verify_proof(key, &authenticated, &tag).map_err(|_| CursorExpired)?;
        serde_json::from_slice(&body).map_err(|_| CursorExpired)
    }

    fn is_retained(&self, retained: &RangeInclusive<u64>) -> bool {
        match self {
            Self::Page {
                base_revision,
                read_revision,
                after,
            } => {
                *read_revision > 0
                    && retained.contains(read_revision)
                    && base_revision.is_none_or(|base| {
                        base > 0 && base <= *read_revision && retained.contains(&base)
                    })
                    && after.validate().is_ok()
            }
            Self::Since { revision } => *revision > 0 && retained.contains(revision),
        }
    }
}

fn cursor_payload(
    scope: &MobileSessionReadScope<'_>,
    body: &[u8],
) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = CURSOR_DOMAIN.to_vec();
    serde_json::to_writer(&mut bytes, scope)?;
    bytes.push(0);
    bytes.extend_from_slice(body);
    Ok(bytes)
}
