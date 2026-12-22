use crate::{Error, Result};
use polar_cas::{
    source::{LocationId, RequestKey},
    ContentRef,
};
use polar_ideacave::history::{RevisionState, VerifiedRevision};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppendRevision {
    pub request: RequestKey,
    pub subject: Uuid,
    pub branch: String,
    pub expected_head: Option<ContentRef>,
    pub state: RevisionState,
    pub parents: Vec<ContentRef>,
    pub destination: LocationId,
}
pub use polar_ideacave::history::RevisionReceipt;

pub(crate) struct PreparedRevision {
    pub spec: AppendRevision,
    pub record: VerifiedRevision,
    pub ancestors: Vec<VerifiedRevision>,
    pub receipt: RevisionReceipt,
}
pub(crate) fn validate_branch(branch: &str) -> Result<()> {
    if branch.is_empty()
        || branch.len() > 128
        || !branch
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
        || branch
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(Error::Invalid("history branch"));
    }
    Ok(())
}
