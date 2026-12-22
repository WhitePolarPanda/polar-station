use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferPhase {
    Copying,
    Verifying,
    Paused,
    Waiting,
    Attention,
    Publishing,
    CheckResult,
}

impl TransferPhase {
    pub fn can_resume(self) -> bool {
        matches!(self, Self::Paused | Self::Waiting | Self::Attention)
    }
    pub fn can_pause(self) -> bool {
        matches!(self, Self::Copying | Self::Verifying | Self::Waiting)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TransferRow {
    pub id: String,
    pub target_id: String,
    pub path: String,
    pub upload: bool,
    pub phase: TransferPhase,
    pub bytes: u64,
    pub total: Option<u64>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TransferView {
    #[serde(flatten)]
    pub row: TransferRow,
    pub pause: bool,
    pub resume: bool,
    pub cancel: bool,
    pub check: bool,
}

impl From<TransferRow> for TransferView {
    fn from(row: TransferRow) -> Self {
        let phase = row.phase;
        Self {
            row,
            pause: phase.can_pause(),
            resume: phase.can_resume(),
            cancel: phase.can_pause() || phase.can_resume(),
            check: phase == TransferPhase::CheckResult,
        }
    }
}


