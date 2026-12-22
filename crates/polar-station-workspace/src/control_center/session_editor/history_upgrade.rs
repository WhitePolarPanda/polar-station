//! History upgrade is independent of the checked rows and the Resume action.
use super::*;
use polar_station_protocol::HistoryUpgradeV1 as State;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpgradeNotice {
    pub title: String,
    pub message: String,
    pub action: Option<String>,
    pub check_only: bool,
    pub accessibility: String,
    pub state: String,
}

impl SessionEditorEngine {
    pub(super) fn is_upgrading(&self, id: &str) -> bool {
        matches!(self.upgrade_request.as_ref().map(|r| &r.request),
            Some(SessionEditorRequestV1::UpgradeHistory {execution_target_id,endpoint_id,thread_id,..})
                if execution_target_id == &self.draft.target && endpoint_id == &self.draft.endpoint && thread_id == id)
    }

    pub(super) fn upgrade_conflicts(&self) -> bool {
        self.browsing()
            && if self.selected.is_empty() {
                self.is_upgrading(&self.draft.original_id)
            } else {
                self.selected.iter().any(|id| self.is_upgrading(id))
            }
    }

    fn inspected_history(&self) -> Option<&CodexHistoryDetailV1> {
        if !self.browsing() || self.draft.bind_only || self.before_fork.is_some() {
            return None;
        }
        self.detail
            .as_ref()
            .filter(|d| d.thread.thread_id == self.draft.original_id)
    }

    pub(super) fn upgrade_notice(&self) -> Option<UpgradeNotice> {
        let detail = self.inspected_history()?;
        let id = &detail.thread.thread_id;
        let (state, title, message, action) = if self.is_upgrading(id) {
            (
                "pending",
                "Opening Command Pane…",
                "Confirm stop and migration separately in the terminal. Restart is automatic.",
                None,
            )
        } else {
            match detail.upgrade? {
                State::Ready => (
                    "ready",
                    "Upgrade conversation history",
                    "Load long histories faster with less memory. Enable mobile access. Runs the official Codex upgrade command in a Command Pane. All clients of this shared server will disconnect. Confirm stop and migration separately there. Restart is automatic.",
                    Some("Upgrade history"),
                ),
                State::Busy => (
                    "busy",
                    "History in use",
                    "Codex is working or waiting for your input. Checking again won’t interrupt work or start an upgrade.",
                    Some("Check again"),
                ),
                State::Unsupported => (
                    "unsupported",
                    "Upgrade unavailable",
                    "This endpoint needs a supported Codex CLI and a verified history location. Upgrade this thread on its host.",
                    None,
                ),
                State::Upgraded => (
                    "success",
                    "History upgraded",
                    "Paginated history is ready for desktop and mobile. Your thread ID is unchanged.",
                    None,
                ),
                State::Failed => (
                    "failed",
                    "Upgrade failed",
                    "Codex could not upgrade this history. Check disk space and permissions on the host.",
                    Some("Retry upgrade"),
                ),
                State::Unknown => (
                    "unknown",
                    "Upgrade not confirmed",
                    "Check the original history format before trying again.",
                    Some("Check again"),
                ),
            }
        };
        let action = action
            .filter(|_| {
                self.upgrade_request.is_none()
                    && self.pending.is_none()
                    && self.detail_read.is_none()
            })
            .map(str::to_owned);
        Some(UpgradeNotice {
            title: title.into(),
            message: message.into(),
            accessibility: format!(
                "{} for {}",
                action.as_deref().unwrap_or(title),
                detail.thread.display_name
            ),
            action,
            check_only: matches!(detail.upgrade, Some(State::Busy | State::Unknown)),
            state: state.into(),
        })
    }

    pub(super) fn begin_history_upgrade(&mut self) -> Vec<SessionEditorEffect> {
        if self.pending.is_some() || self.upgrade_request.is_some() || self.detail_read.is_some() {
            return vec![];
        }
        let Some(detail) = self.inspected_history() else {
            return vec![];
        };
        match detail.upgrade {
            Some(State::Ready | State::Failed)
                if detail.thread.history_mode.as_deref() == Some("legacy") => {}
            _ => return vec![],
        }
        let Some(expected_revision) = detail.upgrade_revision.clone() else {
            return vec![];
        };
        let request = SessionEditorRequestV1::UpgradeHistory {
            execution_target_id: self.draft.target.clone(),
            endpoint_id: self.draft.endpoint.clone(),
            thread_id: detail.thread.thread_id.clone(),
            expected_revision,
        };
        let token = self.token();
        self.upgrade_request = Some(Read {
            token,
            epoch: self.detail_epoch,
            request: request.clone(),
        });
        vec![SessionEditorEffect::UpgradeHistory { token, request }]
    }

    pub(super) fn set_history_detail(&mut self, detail: CodexHistoryDetailV1) {
        if let Some(row) = self
            .history
            .iter_mut()
            .find(|r| r.thread_id == detail.thread.thread_id)
        {
            row.history_mode.clone_from(&detail.thread.history_mode);
        }
        self.detail = Some(detail);
    }

    pub(super) fn finish_history_upgrade(&mut self, result: Option<SessionEditorResultV1>) {
        let Some(read) = self.upgrade_request.take() else {
            return;
        };
        let SessionEditorRequestV1::UpgradeHistory {
            execution_target_id,
            endpoint_id,
            thread_id,
            ..
        } = read.request
        else {
            return;
        };
        if !self.browsing()
            || self.draft.target != execution_target_id
            || self.draft.endpoint != endpoint_id
        {
            return;
        }
        let current = self.draft.original_id == thread_id;
        let detail = match result {
            Some(SessionEditorResultV1::HistoryDetail { detail })
                if detail.thread.thread_id == thread_id =>
            {
                Some(detail)
            }
            _ => None,
        };
        if let Some(detail) = detail {
            if current {
                self.detail_epoch += 1;
                self.detail_error = None;
                self.set_history_detail(detail);
            } else if let Some(row) = self.history.iter_mut().find(|r| r.thread_id == thread_id) {
                row.history_mode = detail.thread.history_mode;
            }
        } else if let Some(detail) = self.detail.as_mut().filter(|_| current) {
            detail.upgrade = Some(State::Unknown);
        }
    }
}


