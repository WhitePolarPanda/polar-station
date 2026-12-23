//! A single-Pane terminal capability. The transport cannot obtain a command client.
use super::{validate_pane_reference, SessionLifecycle};
use crate::{
    ssh_connection_manager::SshConnectionManager,
    target_registry::{
        protocol_error, ssh_protocol_error, RegisteredTarget, StationExecutionResources,
    },
};
use polar_station_protocol::{ProtocolError, TmuxPane};
use polar_station_session::SessionReference;
use polar_tmux_core::{TmuxClient, TmuxSessionBinding};

pub struct PaneAccess<'a> {
    session_lifecycle: &'a SessionLifecycle,
    targets: &'a StationExecutionResources,
    ssh_connections: &'a SshConnectionManager,
}

impl SessionLifecycle {
    pub fn pane_access<'a>(
        &'a self,
        targets: &'a StationExecutionResources,
        ssh_connections: &'a SshConnectionManager,
    ) -> PaneAccess<'a> {
        PaneAccess {
            session_lifecycle: self,
            targets,
            ssh_connections,
        }
    }
}
async fn inspect_pane(
    state: &PaneAccess<'_>,
    target: &RegisteredTarget,
    reference: &SessionReference,
    terminal: bool,
) -> Result<
    (
        TmuxClient,
        polar_tmux_core::TmuxSessionBinding,
        polar_station_protocol::TmuxPane,
        String,
    ),
    ProtocolError,
> {
    let client = reference_client(state, target, reference).await?;
    let (binding, pane, generation) = client
        .observe_session_pane(&reference.session_id, Some(&reference.pane_id))
        .await
        .map_err(|_| pane_unavailable())?;
    validate_pane_reference(reference, &binding, &pane, &generation, terminal)?;
    Ok((client, binding, pane, generation))
}

async fn reference_client(
    state: &PaneAccess<'_>,
    target: &RegisteredTarget,
    reference: &SessionReference,
) -> Result<TmuxClient, ProtocolError> {
    if target.configuration_revision() != reference.target_revision
        || state
            .targets
            .get(&reference.target_id)
            .is_none_or(|current| current.configuration_revision() != reference.target_revision)
    {
        return Err(ProtocolError {
            code: "input_target_changed_before_write".into(),
            message: "original target configuration changed".into(),
            retryable: false,
        });
    }
    target
        .managed_client(state.ssh_connections)
        .await
        .map_err(ssh_protocol_error)
}

fn pane_unavailable() -> ProtocolError {
    ProtocolError::new(
        "input_reference_changed_no_retry",
        "Original Pane unavailable",
        false,
    )
}

impl PaneAccess<'_> {
    pub async fn inspect_live(
        &self,
        target: &RegisteredTarget,
        reference: &SessionReference,
    ) -> Result<(TmuxSessionBinding, TmuxPane), ProtocolError> {
        let (_, binding, pane, _) = inspect_pane(self, target, reference, false).await?;
        Ok((binding, pane))
    }
    pub async fn active_pane(
        &self,
        target: &RegisteredTarget,
        expected: &TmuxSessionBinding,
    ) -> Result<(TmuxSessionBinding, TmuxPane, String), ProtocolError> {
        let client = target
            .managed_client(self.ssh_connections)
            .await
            .map_err(ssh_protocol_error)?;
        client
            .observe_session_pane(&expected.session_id, None)
            .await
            .map_err(protocol_error)
    }
    /// Read the plain text and working directory only for the still-bound Live Pane.
    pub async fn mobile_file_screen(
        &self, reference: &SessionReference,
    ) -> Result<(String, String), ProtocolError> {
        let target = self.targets.get(&reference.target_id).ok_or_else(pane_unavailable)?;
        let gate = target.operation_gate();
        let _guard = gate.read().await;
        let (client, binding, pane, _) = inspect_pane(self, &target, reference, true).await?;
        let text = client.capture_bound_pane(&binding, &pane).await
            .map_err(protocol_error)?.ok_or_else(pane_unavailable)?;
        let (_, _, current, _) = inspect_pane(self, &target, reference, true).await?;
        if current.current_path != pane.current_path { return Err(pane_unavailable()); }
        Ok((text, pane.current_path))
    }

    pub async fn mobile_screen(
        &self,
        reference: &SessionReference,
        terminal: bool,
    ) -> Result<
        (
            String,
            polar_station_protocol::mobile_wire::MobileScrollMode,
        ),
        ProtocolError,
    > {
        let target = self.targets.get(&reference.target_id).ok_or_else(|| {
            ProtocolError::new("target_changed", "Original target unavailable", false)
        })?;
        let gate = target.operation_gate();
        let _guard = gate.read().await;
        let (client, binding, pane, _) = inspect_pane(self, &target, reference, terminal).await?;
        let (screen, mode) = tokio::try_join!(
            client.capture_bound_pane(&binding, &pane),
            client.pane_scroll_mode(&pane)
        )
        .map_err(protocol_error)?;
        Ok((
            screen.ok_or_else(|| {
                ProtocolError::new("target_changed", "Original Pane changed", false)
            })?,
            mobile_scroll_mode(mode),
        ))
    }

    pub async fn mobile_history(
        &self,
        reference: &SessionReference,
        before: u32,
    ) -> Result<(u32, String), ProtocolError> {
        let target = self.targets.get(&reference.target_id).ok_or_else(|| {
            ProtocolError::new("target_changed", "Original target unavailable", false)
        })?;
        let gate = target.operation_gate();
        let _guard = gate.read().await;
        let (client, binding, pane, _) = inspect_pane(self, &target, reference, true).await?;
        client
            .capture_bound_history(&binding, &pane, before)
            .await
            .map_err(protocol_error)?
            .ok_or_else(|| ProtocolError::new("target_changed", "Original Pane changed", false))
    }

    pub async fn capture_mobile_snapshot(
        &self,
        reference: &SessionReference,
    ) -> Result<(u16, u16, String), ProtocolError> {
        let target = self.targets.get(&reference.target_id).ok_or_else(|| {
            ProtocolError::new("target_changed", "Original target unavailable", false)
        })?;
        let gate = target.operation_gate();
        let _guard = gate.read().await;
        let (client, binding, pane, _) = inspect_pane(self, &target, reference, true).await?;
        client
            .capture_bound_screen(&binding, &pane)
            .await
            .map_err(protocol_error)?
            .ok_or_else(|| ProtocolError::new("target_changed", "Original Pane changed", false))
    }

    pub async fn validate_mobile_terminal(
        &self,
        reference: &SessionReference,
    ) -> Result<(), ProtocolError> {
        let target = self.targets.get(&reference.target_id).ok_or_else(|| {
            ProtocolError::new("target_changed", "Original target unavailable", false)
        })?;
        inspect_pane(self, &target, reference, true).await?;
        Ok(())
    }

    pub async fn mobile_terminal_scroll_mode(
        &self,
        reference: &SessionReference,
    ) -> Result<polar_station_protocol::mobile_wire::MobileScrollMode, ProtocolError> {
        let target = self.targets.get(&reference.target_id).ok_or_else(|| {
            ProtocolError::new("target_changed", "Original target unavailable", false)
        })?;
        let gate = target.operation_gate();
        let _guard = gate.write().await;
        let (client, _, pane, _) = inspect_pane(self, &target, reference, true).await?;
        client
            .pane_scroll_mode(&pane)
            .await
            .map(mobile_scroll_mode)
            .map_err(protocol_error)
    }

    pub async fn mobile_terminal_input(
        &self,
        reference: &SessionReference,
        event: polar_station_protocol::mobile_wire::MobileTerminalEventV1,
    ) -> Result<polar_station_protocol::mobile_wire::MobileTerminalInputResultV1, ProtocolError>
    {
        use polar_station_protocol::mobile_wire::{
            MobileTerminalEventV1, MobileTerminalInputResultV1,
        };
        if let MobileTerminalEventV1::Scroll {
            steps,
            column,
            row,
            mode,
        } = event
        {
            return self
                .mobile_terminal_scroll(reference, steps, Some((column, row)), mode)
                .await;
        }
        let target = self.targets.get(&reference.target_id).ok_or_else(|| {
            ProtocolError::new("target_changed", "Original target unavailable", false)
        })?;
        let gate = target.operation_gate();
        let _guard = gate.write().await;
        let (client, binding, pane, generation) =
            inspect_pane(self, &target, reference, true).await?;
        let written = match event {
            MobileTerminalEventV1::Text(text)
                if !text.is_empty() && text.len() <= 4096 && !text.contains('\0') =>
            {
                client
                    .send_bound_text(&binding, &pane, &generation, &text, false)
                    .await
            }
            MobileTerminalEventV1::Click { column, row, right, drag_to } => {
                client.send_bound_click(&binding, &pane, &generation, (column, row), right, drag_to).await
            }
            MobileTerminalEventV1::Key(key) => {
                let key = key.tmux_name().ok_or_else(|| {
                    ProtocolError::new("invalid_input", "Unsupported terminal key", false)
                })?;
                client
                    .send_bound_key(&binding, &pane, &generation, &key)
                    .await
            }
            _ => {
                return Err(ProtocolError::new(
                    "invalid_input",
                    "Invalid terminal input",
                    false,
                ))
            }
        }
        .map_err(protocol_error)?;
        if !written {
            return Err(ProtocolError::new(
                "target_changed",
                "The original Pane changed",
                false,
            ));
        }
        self.session_lifecycle
            .confirm_pane_input(reference, &binding, &pane, &generation)
            .await;
        Ok(MobileTerminalInputResultV1::Accepted)
    }

    pub async fn mobile_terminal_scroll(
        &self,
        reference: &SessionReference,
        steps: i8,
        pointer: Option<(u16, u16)>,
        expected_mode: Option<polar_station_protocol::mobile_wire::MobileScrollMode>,
    ) -> Result<polar_station_protocol::mobile_wire::MobileTerminalInputResultV1, ProtocolError>
    {
        use polar_station_protocol::mobile_wire::MobileTerminalInputResultV1;
        use polar_tmux_core::TmuxPaneScrollMode;
        let target = self.targets.get(&reference.target_id).ok_or_else(|| {
            ProtocolError::new("target_changed", "Original target unavailable", false)
        })?;
        let client = reference_client(self, &target, reference).await?;
        let (binding, pane, generation, viewport) = client
            .observe_session_pane_scroll(&reference.session_id, &reference.pane_id)
            .await
            .map_err(|_| pane_unavailable())?;
        validate_pane_reference(reference, &binding, &pane, &generation, true)?;
        let mode = mobile_scroll_mode(viewport.mode);
        if expected_mode.is_some_and(|expected| expected != mode) {
            return Ok(MobileTerminalInputResultV1::ModeChanged(mode));
        }
        let written = match viewport.mode {
            TmuxPaneScrollMode::History => return Ok(MobileTerminalInputResultV1::History),
            TmuxPaneScrollMode::SgrMouse => {
                let (column, row) = pointer.unwrap_or_else(|| viewport.center_cell());
                client
                    .send_bound_wheel(&binding, &pane, &generation, steps, column, row)
                    .await
            }
            TmuxPaneScrollMode::PageKeys => {
                let key = if steps > 0 { "PPage" } else { "NPage" };
                client
                    .send_bound_key(&binding, &pane, &generation, key)
                    .await
            }
        }
        .map_err(protocol_error)?;
        if !written {
            return Err(ProtocolError::new(
                "target_changed",
                "The original Pane changed",
                false,
            ));
        }
        self.session_lifecycle
            .confirm_pane_input(reference, &binding, &pane, &generation)
            .await;
        Ok(MobileTerminalInputResultV1::Application)
    }
}

fn mobile_scroll_mode(
    mode: polar_tmux_core::TmuxPaneScrollMode,
) -> polar_station_protocol::mobile_wire::MobileScrollMode {
    use polar_station_protocol::mobile_wire::MobileScrollMode;
    use polar_tmux_core::TmuxPaneScrollMode;
    match mode {
        TmuxPaneScrollMode::History => MobileScrollMode::History,
        TmuxPaneScrollMode::SgrMouse => MobileScrollMode::SgrMouse,
        TmuxPaneScrollMode::PageKeys => MobileScrollMode::PageKeys,
    }
}
