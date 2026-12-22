//! Stable topic identities and confirmed object memberships in a mutable Idea Tree.
mod objects;
mod outline;
pub use outline::TopicOutline;
mod read;
mod recall;
pub use recall::{ClassificationHit, TreeSummary};
mod search;
mod store;
pub use read::{ActiveTreeSnapshot, SelectionSummary};
pub use search::TopicSearchSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use store::ActiveTreeStore;
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Location {
    pub parent: Option<Uuid>,
    pub order: u64,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Topic {
    pub id: Uuid,
    pub location: Location,
    pub title: String,
    pub description: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EditBatch {
    pub tree: Uuid,
    pub request: Uuid,
    pub base: u64,
    pub origin: Value,
    pub edits: Vec<Edit>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum Edit {
    /// Publish this receipt in the chronological directory in the same commit.
    SaveSelection {
        title: String,
        saved_ms: u64,
        count: u64,
    },
    CreateTree {
        title: String,
        perspective: String,
    },
    CreateTopic {
        topic: Topic,
    },
    DeleteTopic {
        previous: Topic,
    },
    SelectObject {
        object: Uuid,
        order: u64,
    },
    ConfirmKeyword {
        object: Uuid,
        display: String,
    },
    SetTopicText {
        id: Uuid,
        previous_title: String,
        previous_description: String,
        title: String,
        description: String,
    },
    MoveTopic {
        id: Uuid,
        from: Location,
        to: Location,
    },
    AddMember {
        topic: Uuid,
        object: Uuid,
        order: u64,
        reason: String,
        evidence: Value,
    },
    RemoveMember {
        topic: Uuid,
        object: Uuid,
    },
}

impl Edit {
    fn affects_topic_text(&self) -> bool {
        matches!(
            self,
            Self::CreateTree { .. }
                | Self::CreateTopic { .. }
                | Self::SetTopicText { .. }
                | Self::DeleteTopic { .. }
        )
    }
}
