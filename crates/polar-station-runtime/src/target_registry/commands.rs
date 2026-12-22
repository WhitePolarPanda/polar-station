//! Explicit management requests. The Host owns authorization and replay.
use super::{protocol_error, ssh_protocol_error, RegisteredTarget};
use crate::{
    services::session_lifecycle::SessionLifecycle, ssh_connection_manager::SshConnectionManager,
};
use anyhow::{Context, Result};
use polar_station_protocol::{
    ClientCommand, FrontendCommand, HostResult, MobileTmuxPane, MobileTmuxSession,
    MobileTmuxSnapshot, MobileTmuxWindow, ProtocolError, TmuxAttachPlan, TmuxTopologySnapshot,
};
use polar_tmux_core::{TmuxError, TmuxResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPolicy {
    DesktopFull,
    DesktopSanitized,
    Mobile,
    NotificationSender,
    ExecutionController,
}

#[derive(Debug, Clone)]
pub struct DispatchOutcome {
    pub result: HostResult,
    pub revision: u64,
}

pub fn protocol_failure(code: &str, message: &str, retryable: bool) -> HostResult {
    HostResult::Error {
        error: ProtocolError::new(code, message, retryable),
    }
}

impl RegisteredTarget {
    pub async fn management_topology(
        &self,
        ssh: &SshConnectionManager,
    ) -> Result<TmuxTopologySnapshot, ProtocolError> {
        self.managed_client(ssh)
            .await
            .map_err(ssh_protocol_error)?
            .topology_snapshot()
            .await
            .map_err(protocol_error)
    }

    pub async fn prepare_frontend(
        &self,
        ssh: &SshConnectionManager,
        lifecycle: &SessionLifecycle,
        action: &FrontendCommand,
    ) -> Result<(Option<TmuxAttachPlan>, Option<TmuxTopologySnapshot>, u64), ProtocolError> {
        match action {
            FrontendCommand::OpenSession { session } => {
                let client = self.managed_client(ssh).await.map_err(ssh_protocol_error)?;
                let runtime_session = lifecycle
                    .resolve(&client, self.id(), session)
                    .await
                    .map_err(|error| {
                        ProtocolError::new("session_unavailable", error.to_string(), true)
                    })?;
                let plan = client
                    .prepare_attach_known_session(&runtime_session)
                    .map_err(protocol_error)?;
                Ok((Some(plan), None, self.revision()))
            }
            FrontendCommand::FocusPane { pane } => {
                let client = self.managed_client(ssh).await.map_err(ssh_protocol_error)?;
                client.select_pane(pane).await.map_err(protocol_error)?;
                let topology = client.topology_snapshot().await.ok();
                let revision = self.record_mutation(topology.clone());
                Ok((None, topology, revision))
            }
            _ => Ok((None, None, self.revision())),
        }
    }

    pub async fn dispatch_management(
        &self,
        ssh: &SshConnectionManager,
        lifecycle: &SessionLifecycle,
        policy: ClientPolicy,
        command: ClientCommand,
    ) -> DispatchOutcome {
        let target = self;
        if matches!(
            command,
            ClientCommand::CapturePane { .. } | ClientCommand::Frontend { .. }
        ) {
            return DispatchOutcome {
                result: if matches!(command, ClientCommand::CapturePane { .. }) {
                    protocol_failure(
                        "terminal_capture_unavailable",
                        "terminal capture is available only through the local operator CLI",
                        false,
                    )
                } else {
                    protocol_failure(
                        "command_not_allowed",
                        "Frontend commands are handled by the Host",
                        false,
                    )
                },
                revision: self.revision(),
            };
        }
        if let ClientCommand::PrepareAttach { session }
        | ClientCommand::AwaitAttachRecovery { session, .. } = &command
        {
            let generation = if let ClientCommand::AwaitAttachRecovery {
                after_transport_generation,
                ..
            } = &command
            {
                let Some(destination) = self.ssh_destination() else {
                    return DispatchOutcome {
                        result: protocol_failure(
                            "ssh_recovery_unavailable",
                            "Only an SSH target can await transport recovery.",
                            false,
                        ),
                        revision: self.revision(),
                    };
                };
                match self
                    .wait_for_connected_after(
                        ssh,
                        destination,
                        Some(after_transport_generation.clone()),
                    )
                    .await
                {
                    Ok(generation) => Some(generation),
                    Err(error) => {
                        return DispatchOutcome {
                            result: HostResult::Error {
                                error: ssh_protocol_error(error),
                            },
                            revision: self.revision(),
                        }
                    }
                }
            } else {
                None
            };
            let attach = match target.managed_client_for_attach(ssh).await {
                Ok(client) => client,
                Err(error) => {
                    return DispatchOutcome {
                        result: HostResult::Error {
                            error: ssh_protocol_error(error),
                        },
                        revision: target.revision(),
                    };
                }
            };
            let runtime_session = match lifecycle
                .resolve(&attach.client, target.id(), session)
                .await
            {
                Ok(session) => session,
                Err(error) => {
                    return DispatchOutcome {
                        result: protocol_failure("session_unavailable", &error.to_string(), true),
                        revision: target.revision(),
                    }
                }
            };
            let plan = match attach.client.prepare_attach_known_session(&runtime_session) {
                Ok(plan) => plan,
                Err(error) => {
                    return DispatchOutcome {
                        result: HostResult::Error {
                            error: protocol_error(error),
                        },
                        revision: target.revision(),
                    };
                }
            };
            return DispatchOutcome {
                result: HostResult::AttachPlan {
                    plan,
                    transport_generation: attach.transport_generation.or(generation),
                },
                revision: target.revision(),
            };
        }
        let client = match target.managed_client(ssh).await {
            Ok(client) => client,
            Err(error) => {
                return DispatchOutcome {
                    result: HostResult::Error {
                        error: ssh_protocol_error(error),
                    },
                    revision: target.revision(),
                };
            }
        };

        if let ClientCommand::CreateSession {
            name,
            working_directory,
            command: process,
        } = &command
        {
            let result: Result<HostResult> = async {
                let mut launch = polar_station_workspace::SessionLaunchSpec::shell(
                    name,
                    working_directory.as_deref(),
                );
                if let Some(command) = process {
                    launch.process = polar_station_workspace::ProcessRestoreSpec::Command {
                        command: command.clone(),
                        auto_restart: false,
                    };
                }
                let record = lifecycle
                    .create(
                        &client,
                        polar_station_workspace::ExecutionTargetId::new(target.id())?,
                        launch,
                    )
                    .await?;
                let session = lifecycle
                    .created_terminal(&record)
                    .await
                    .context("created Session disappeared")?;
                Ok(match policy {
                    ClientPolicy::Mobile => HostResult::MobileSessionCreated {
                        session: MobileTmuxSession::from(&session),
                    },
                    ClientPolicy::DesktopSanitized => HostResult::SanitizedSessionCreated {
                        session: MobileTmuxSession::from(&session),
                    },
                    _ => HostResult::SessionCreated { session },
                })
            }
            .await;
            return DispatchOutcome {
                result: result.unwrap_or_else(|error| {
                    error.downcast_ref::<TmuxError>().map_or_else(
                        || {
                            protocol_failure(
                                "session_create_failed",
                                "The tmux Session could not be created.",
                                false,
                            )
                        },
                        |error| HostResult::Error {
                            error: protocol_error(error.clone()),
                        },
                    )
                }),
                revision: target.revision(),
            };
        }
        if let ClientCommand::KillSession { target: reference } = &command {
            let result: Result<()> = async {
                let target_id = polar_station_workspace::ExecutionTargetId::new(target.id())?;
                let reference = lifecycle
                    .managed_reference(&client, target.id(), reference)
                    .await?;
                lifecycle.end_session(&client, &target_id, &reference).await
            }
            .await;
            return DispatchOutcome {
                result: result
                    .map(|_| HostResult::Accepted)
                    .unwrap_or_else(|error| {
                        error.downcast_ref::<TmuxError>().map_or_else(
                            || {
                                protocol_failure(
                                    "session_end_failed",
                                    "The tmux Session could not be ended.",
                                    false,
                                )
                            },
                            |error| HostResult::Error {
                                error: protocol_error(error.clone()),
                            },
                        )
                    }),
                revision: target.revision(),
            };
        }
        let mutation = command.is_tmux_mutation();
        let result: TmuxResult<HostResult> = async {
            Ok(match command {
                ClientCommand::Ping
                | ClientCommand::GetHost
                | ClientCommand::GetCompanionPairing
                | ClientCommand::ListExecutionTargets => protocol_failure(
                    "command_not_allowed",
                    "System commands are handled by the Host",
                    false,
                ),
                ClientCommand::GetSnapshot => {
                    if policy == ClientPolicy::DesktopFull {
                        let snapshot = client.snapshot().await?;
                        target.record_topology_observation(TmuxTopologySnapshot::from(&snapshot));
                        HostResult::Snapshot { snapshot }
                    } else {
                        let topology = client.topology_snapshot().await?;
                        let snapshot = MobileTmuxSnapshot::from(&topology);
                        target.record_topology_observation(topology);
                        if policy == ClientPolicy::Mobile {
                            HostResult::MobileSnapshot { snapshot }
                        } else {
                            HostResult::SanitizedSnapshot { snapshot }
                        }
                    }
                }
                ClientCommand::ListSessions => {
                    let topology = client.topology_snapshot().await?;
                    let sessions = topology.sessions.clone();
                    target.record_topology_observation(topology);
                    if policy == ClientPolicy::Mobile {
                        HostResult::MobileSessions {
                            sessions: sessions.iter().map(MobileTmuxSession::from).collect(),
                        }
                    } else if policy == ClientPolicy::DesktopSanitized {
                        HostResult::SanitizedSessions {
                            sessions: sessions.iter().map(MobileTmuxSession::from).collect(),
                        }
                    } else {
                        HostResult::Sessions { sessions }
                    }
                }
                ClientCommand::ListWindows { session } => {
                    let windows = client.list_windows(&session).await?;
                    if policy == ClientPolicy::Mobile {
                        HostResult::MobileWindows {
                            windows: windows.iter().map(MobileTmuxWindow::from).collect(),
                        }
                    } else if policy == ClientPolicy::DesktopSanitized {
                        HostResult::SanitizedWindows {
                            windows: windows.iter().map(MobileTmuxWindow::from).collect(),
                        }
                    } else {
                        HostResult::Windows { windows }
                    }
                }
                ClientCommand::ListPanes { target } => {
                    if policy == ClientPolicy::DesktopFull {
                        HostResult::Panes {
                            panes: client.list_panes(&target).await?,
                        }
                    } else if policy == ClientPolicy::Mobile {
                        let panes = client.list_topology_panes(&target).await?;
                        HostResult::MobilePanes {
                            panes: panes.iter().map(MobileTmuxPane::from).collect(),
                        }
                    } else {
                        let panes = client.list_topology_panes(&target).await?;
                        HostResult::SanitizedPanes {
                            panes: panes.iter().map(MobileTmuxPane::from).collect(),
                        }
                    }
                }
                ClientCommand::ListClients => HostResult::Clients {
                    clients: client.list_clients().await?,
                },
                ClientCommand::CreateSession { .. } | ClientCommand::KillSession { .. } => {
                    unreachable!("Session owner handled mutation")
                }
                ClientCommand::CreateWindow {
                    session,
                    name,
                    working_directory,
                    command,
                } => HostResult::WindowCreated {
                    window: client
                        .create_window(
                            &session,
                            name.as_deref(),
                            working_directory.as_deref(),
                            command.as_deref(),
                        )
                        .await?,
                },
                ClientCommand::KillWindow { target } => {
                    client.kill_window(&target).await?;
                    HostResult::Accepted
                }
                ClientCommand::RenameWindow { target, name } => HostResult::WindowRenamed {
                    window: client.rename_window(&target, &name).await?,
                },
                ClientCommand::SplitPane {
                    target,
                    horizontal,
                    working_directory,
                    command,
                } => HostResult::PaneCreated {
                    pane: client
                        .split_pane(
                            &target,
                            horizontal,
                            working_directory.as_deref(),
                            command.as_deref(),
                        )
                        .await?,
                },
                ClientCommand::KillPane { target } => {
                    client.kill_pane(&target).await?;
                    HostResult::Accepted
                }
                ClientCommand::SelectPane { target } => {
                    client.select_pane(&target).await?;
                    HostResult::Accepted
                }
                ClientCommand::ResizePane {
                    target,
                    direction,
                    amount,
                } => {
                    client.resize_pane(&target, direction, amount).await?;
                    HostResult::Accepted
                }
                ClientCommand::SendKeys { target, keys } => {
                    client.send_keys(&target, &keys).await?;
                    HostResult::Accepted
                }
                ClientCommand::SendText {
                    target,
                    text,
                    press_enter,
                } => {
                    client.send_text(&target, &text, press_enter).await?;
                    HostResult::Accepted
                }
                ClientCommand::SwitchClient {
                    client: name,
                    session,
                } => {
                    client.switch_client(&name, &session).await?;
                    HostResult::Accepted
                }
                ClientCommand::CapturePane { .. }
                | ClientCommand::PrepareAttach { .. }
                | ClientCommand::AwaitAttachRecovery { .. }
                | ClientCommand::Frontend { .. } => {
                    unreachable!("handled before acquiring the management client")
                }
            })
        }
        .await;

        if mutation && result.is_ok() {
            if let Ok(target) = polar_station_workspace::ExecutionTargetId::new(target.id()) {
                lifecycle.request_refresh(target);
            }
        }

        match result {
            Ok(result) => DispatchOutcome {
                result,
                revision: target.revision(),
            },
            Err(error) => DispatchOutcome {
                result: HostResult::Error {
                    error: protocol_error(error),
                },
                revision: target.revision(),
            },
        }
    }
}
