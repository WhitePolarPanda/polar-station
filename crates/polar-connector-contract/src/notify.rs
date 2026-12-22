//! A provider acknowledgement is distinct from accepting work into a queue.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyReceiptV1 {
    pub delivery_id: String,
    pub status: NotifyStatusV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_message_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyStatusV1 {
    Accepted,
    Sent,
    Rejected,
    RateLimited,
    Unknown,
}
