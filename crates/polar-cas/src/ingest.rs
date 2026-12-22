use crate::{ContentRef, hybrid_fs::HybridProjection, operation::CopyReceipt, source::{OperationId, SourceId}};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeIngestStorageReceipt {
    pub loose: Vec<CopyReceipt>,
    pub new_packs: Vec<CopyReceipt>,
    pub reused_packs: Vec<ContentRef>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeIngestStatistics {
    pub input_file_references: u64,
    pub input_logical_file_bytes: u64,
    pub target_file_references: u64,
    pub target_logical_file_bytes: u64,
    pub new_loose_payload_files: u64,
    pub new_pack_images: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeIngestReceipt {
    pub operation_id: OperationId,
    pub source: SourceId,
    pub input_tree: ContentRef,
    pub target_tree: ContentRef,
    pub storage: TreeIngestStorageReceipt,
    pub projection: HybridProjection,
    pub compilation_key: String,
    pub meta_copy: CopyReceipt,
    pub statistics: TreeIngestStatistics,
    pub completed_at_ms: u64,
}
