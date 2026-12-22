//! The Session write path owns the target gate and never consumes a topology.
use super::SessionLifecycle;
use crate::{
    ssh_connection_manager::SshConnectionManager,
    target_registry::{
        protocol_error, ssh_protocol_error, RegisteredTarget, StationExecutionResources,
    },
};
use polar_station_protocol::ProtocolError;
use polar_station_session::SessionReference;

pub fn validate_pane_reference(
    reference: &SessionReference,
    binding: &polar_tmux_core::TmuxSessionBinding,
    pane: &polar_station_protocol::TmuxPane,
    generation: &str,
    terminal: bool,
) -> Result<(), ProtocolError> {
    if SessionReference::server_fingerprint(&binding.server_generation)
        != reference.server_generation
        || binding.created_unix_seconds != reference.session_created
    {
        return Err(ProtocolError::new(
            "input_target_changed_before_write",
            "Original Session changed",
            false,
        ));
    }
    let fingerprint = if terminal {
        SessionReference::pane_fingerprint(&pane.id, pane.pid, "")
    } else {
        SessionReference::input_fingerprint(
            &pane.id,
            pane.pid,
            generation,
            pane.active,
            binding.managed_marker.as_deref(),
        )
    };
    if pane.id != reference.pane_id
        || binding.session_id != reference.session_id
        || pane.pid.is_none_or(|pid| pid == 0)
        || pane.dead
        || (terminal && !pane.active)
        || fingerprint != reference.pane_incarnation
    {
        return Err(ProtocolError::new(
            "input_reference_changed_no_retry",
            "Original Pane changed",
            false,
        ));
    }
    Ok(())
}

impl SessionLifecycle {
    /// The stable registration, independent of the last observed terminal
    /// incarnation. Even a disconnected CLI can have a live original thread.
    #[cfg(feature = "codex-control")]
    pub async fn original_input_thread(
        &self,
        target: &str,
        reference: &str,
    ) -> Option<polar_station_session::discovery::SessionSource> {
        let marker = reference.strip_prefix("station-session-")?;
        let state = self.state.lock().await;
        let record = state.by_marker(target, marker)?;
        let (owner, endpoint, thread) = super::codex_key(&record.launch.process)?;
        Some(polar_station_session::discovery::SessionSource { owner, endpoint, thread })
    }

    pub async fn send_bound_text(
        &self,
        targets: &StationExecutionResources,
        target: &RegisteredTarget,
        ssh: &SshConnectionManager,
        reference: &SessionReference,
        text: &str,
        press_enter: bool,
    ) -> Result<(), ProtocolError> {
        let gate = target.operation_gate();
        let _write = gate.write().await;
        let configured = || {
            target.id() == reference.target_id
                && target.configuration_revision() == reference.target_revision
                && targets.get(&reference.target_id).is_some_and(|current| {
                    current.configuration_revision() == reference.target_revision
                })
        };
        let changed = || {
            ProtocolError::new(
                "input_target_changed_before_write",
                "Original target configuration changed",
                false,
            )
        };
        let unavailable = || {
            ProtocolError::new(
                "input_reference_changed_no_retry",
                "Original Pane changed",
                false,
            )
        };
        if !configured() {
            return Err(changed());
        }
        let client = target
            .managed_client(ssh)
            .await
            .map_err(ssh_protocol_error)?;
        let observation = client
            .observe_session_pane(&reference.session_id, Some(&reference.pane_id))
            .await;
        let Ok((binding, pane, generation)) = observation else {
            self.withdraw_input_proof(reference).await;
            return Err(unavailable());
        };
        if let Err(error) = validate_pane_reference(reference, &binding, &pane, &generation, false)
        {
            self.withdraw_input_proof(reference).await;
            return Err(error);
        }
        if !configured() {
            return Err(changed());
        }
        let written = client
            .send_bound_text(&binding, &pane, &generation, text, press_enter)
            .await;
        // Input generation is outside the topology projection. Keep the last
        // real observation for the next management comparison.
        if !matches!(written, Ok(false)) {
            target.advance_revision();
        }
        match written {
            Ok(true) => {
                self.confirm_pane_input(reference, &binding, &pane, &generation)
                    .await;
                Ok(())
            }
            other => {
                self.withdraw_input_proof(reference).await;
                Err(other.err().map_or_else(unavailable, protocol_error))
            }
        }
    }

    /// Retire only the failed proof. A late failure cannot revoke a newer
    /// generation. The next visibility check will see the missing PID.
    async fn withdraw_input_proof(&self, reference: &SessionReference) {
        let mut targets = self.observations.lock().await;
        let Some(published) = targets
            .get_mut(&reference.target_id)
            .filter(|t| t.target_revision == Some(reference.target_revision))
        else {
            return;
        };
        let snapshot = &mut published.snapshot;
        if snapshot
            .generation
            .as_deref()
            .map(SessionReference::server_fingerprint)
            .as_ref()
            != Some(&reference.server_generation)
            || snapshot
                .session(&reference.session_id)
                .and_then(|s| s.created_unix_seconds)
                != Some(reference.session_created)
        {
            return;
        }
        let marker = snapshot
            .markers
            .get(&reference.session_id)
            .and_then(Option::as_deref);
        if let Some(pane) = snapshot
            .panes
            .get_mut(&reference.session_id)
            .and_then(|panes| panes.iter_mut().find(|pane| pane.id == reference.pane_id))
        {
            if SessionReference::input_fingerprint(
                &pane.id,
                pane.pid,
                &pane.input_generation,
                pane.active,
                marker,
            ) == reference.pane_incarnation
            {
                pane.pid = None;
            }
        }
    }
}
