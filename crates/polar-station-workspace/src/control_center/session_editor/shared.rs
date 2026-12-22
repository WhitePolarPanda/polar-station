//! Manual, target-scoped recovery inside the existing New/Resume editor.
use super::*;
use polar_station_protocol::{
    RecoveryCandidateV1, RecoveryOutcomeV1, SessionEditorRequestV1 as Request,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecoveryPanel {
    pub items: Vec<RecoveryCandidateV1>,
    pub selected: BTreeSet<usize>,
    pub busy: bool,
    pub next_cursor: Option<String>,
    pub message: Option<String>,
    pub operation_id: Option<String>,
    pub ready: Vec<SessionIdentityV1>,
    #[serde(skip)]
    pub(super) token: Option<u64>,
}

impl SessionEditorEngine {
    pub(super) fn recovery_action(
        &mut self,
        input: SessionEditorInput,
    ) -> Vec<SessionEditorEffect> {
        use SessionEditorInput::*;
        if !self.open
            || self.pending.is_some()
            || self.review_request.is_some()
            || self.draft.bind_only
            || self.draft.rename.is_some()
            || self.draft.target.is_empty()
            || self.recovery.busy
        {
            return vec![];
        }
        let execution_target_id = self.draft.target.clone();
        let token = self.token();
        let panel = &mut self.recovery;
        let request = match input {
            ChooseRecovery { index } => {
                if !panel.items.get(index).is_some_and(|i| i.selectable) {
                    return vec![];
                }
                if !panel.selected.remove(&index) {
                    if panel.selected.len() < 9 {
                        panel.selected.insert(index);
                    } else {
                        panel.message = Some("Select up to nine terminals per operation.".into());
                    }
                }
                return vec![];
            }
            LoadRecovery | NextRecovery => {
                let cursor = if matches!(input, NextRecovery) {
                    let Some(cursor) = panel.next_cursor.clone() else {
                        return vec![];
                    };
                    Some(cursor)
                } else {
                    None
                };
                *panel = Default::default();
                Request::ListRecoverable {
                    execution_target_id,
                    cursor,
                }
            }
            ResumeSelected if !panel.selected.is_empty() && panel.operation_id.is_none() => {
                let operation_id = polar_identity::generation::new_uuid_v4().to_string();
                let selections = panel
                    .selected
                    .iter()
                    .map(|i| panel.items[*i].selection.clone())
                    .collect();
                panel.operation_id = Some(operation_id.clone());
                panel.next_cursor = None;
                panel.selected.clear();
                for item in &mut panel.items {
                    item.selectable = false;
                }
                Request::ResumeSelected {
                    execution_target_id,
                    selections,
                    operation_id,
                }
            }
            CheckRecovery => {
                let Some(operation_id) = panel.operation_id.clone() else {
                    return vec![];
                };
                Request::ReadRecoveryReceipt {
                    execution_target_id,
                    operation_id,
                }
            }
            PlaceRecovered if !panel.ready.is_empty() => {
                self.pending = Some(token);
                return vec![SessionEditorEffect::PlaceRecovered {
                    token,
                    sessions: panel.ready.clone(),
                }];
            }
            _ => return vec![],
        };
        panel.busy = true;
        panel.token = Some(token);
        panel.message = None;
        if matches!(request, Request::ResumeSelected { .. }) {
            vec![SessionEditorEffect::Recover { token, request }]
        } else {
            vec![SessionEditorEffect::Read { token, request }]
        }
    }
}

impl RecoveryPanel {
    pub(super) fn complete(
        &mut self,
        result: Option<SessionEditorResultV1>,
        error: Option<String>,
    ) {
        self.busy = false;
        self.token = None;
        match result {
            Some(SessionEditorResultV1::RecoverablePage { items, next_cursor })
                if self.operation_id.is_none() =>
            {
                self.items = items;
                self.next_cursor = next_cursor;
                self.message = Some(
                    if self.items.is_empty() {
                        "No registered agent terminals on this machine."
                    } else {
                        "Select up to nine. Only the original conversation will be used."
                    }
                    .into(),
                );
            }
            Some(SessionEditorResultV1::RecoveryReceipt {
                operation_id,
                items,
            }) if self.operation_id.as_ref() == Some(&operation_id) => {
                self.ready.clear();
                self.items.retain_mut(|candidate| {
                    let Some(result) = items
                        .iter()
                        .find(|i| i.reference == candidate.selection.reference)
                    else {
                        return false;
                    };
                    candidate.selectable = false;
                    candidate.state = match result.outcome {
                        RecoveryOutcomeV1::Reused => "Reconnected",
                        RecoveryOutcomeV1::Restored => "Restored",
                        RecoveryOutcomeV1::InProgress => "Another recovery is in progress",
                        RecoveryOutcomeV1::Stale => "Selection changed",
                        RecoveryOutcomeV1::Conflict => "Conflicting terminal",
                        RecoveryOutcomeV1::Unavailable => "Original source unavailable",
                        RecoveryOutcomeV1::Unknown => "Outcome unknown. Check before retrying.",
                    }
                    .into();
                    if let Some(session) = &result.session {
                        self.ready.push(session.clone());
                    }
                    true
                });
                self.message = Some(format!(
                    "{} of {} verified. Adding to a tab does not restart the agent.",
                    self.ready.len(),
                    items.len()
                ));
            }
            _ => {
                self.message = Some(error.unwrap_or_else(|| {
                    "Recovery unavailable. Check the receipt before retrying.".into()
                }))
            }
        }
    }
}
