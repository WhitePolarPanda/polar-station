use super::*;
use polar_connect_recovery::{Action, Failure, Recovery};
impl SshConnectionManager {
    pub(super) async fn run_supervisor_guard(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) {
        loop {
            let terminal_error = self.run_supervisor(target_id, destination, profile).await;
            let Some(error) = terminal_error else {
                tracing::error!(
                    execution_target_id = %target_id,
                    "SSH supervisor loop ended without a terminal error; rearming demand"
                );
                tokio::time::sleep(SUPERVISOR_REARM_DELAY).await;
                continue;
            };

            if supervisor_error_is_fail_closed(error.code()) {
                tracing::warn!(
                    execution_target_id = %target_id,
                    %error,
                    "SSH supervisor stopped with a fail-closed target error"
                );
                return;
            }

            tracing::warn!(
                execution_target_id = %target_id,
                %error,
                "SSH supervisor loop ended; rearming target demand"
            );
            tokio::time::sleep(SUPERVISOR_REARM_DELAY).await;
        }
    }

    async fn run_supervisor(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Option<SshConnectionError> {
        let mut network_events = self.inner.environment.subscribe();
        self.refresh_network_state(target_id, false).await;
        loop {
            let mut round = match self
                .recover_until_connected_internal(target_id, destination, profile)
                .await
            {
                Ok(lease) => lease,
                Err(error) if error.code().retryable() => continue,
                Err(error) => return Some(error),
            };
            let mut seen = network_events.borrow_and_update().path_revision;
            let mut lease = round.lease.clone();
            let mut exited = lease.exited.clone();
            let stable_deadline = Instant::now() + STABLE_CONNECTION_RESET;
            let mut stable = false;
            loop {
                let network_wake = tokio::select! {
                    ready = async { first_ready(round.pending.as_mut().expect("pending master race")).await }, if round.pending.is_some() => {
                        let Ok((rank, online)) = ready else {round.pending = None; continue};
                        let lan_address = lan_endpoint(&online);
                        match self.promote(&lease, round.network_revision, online, rank).await {
                            Ok(next) => {
                                round.pending.as_mut().unwrap().accept(&rank);
                                round.rank = rank;
                                round.lan_address = lan_address;
                                exited = next.exited.clone();
                                lease = next;
                            }
                            Err(error) if error.code() == SshConnectionErrorCode::GenerationStale => break,
                            Err(_) => continue,
                        }
                        continue;
                    }
                    _ = wait_for_master_exit(&mut exited) => {
                        self.record_master_exit(target_id, lease.generation).await;
                        let _ = self.retire_route_generation(&lease, lease.route() == SshRouteKind::Lan, true).await;
                        break;
                    },
                    _ = tokio::time::sleep_until(stable_deadline), if !stable => {
                        stable = true;
                        self.reset_retry_state(target_id).await;
                        continue;
                    },
                    event = network_events.changed() => {
                        if event.is_err() {return None;}
                        let current=network_events.borrow_and_update().clone();
                        if current.path_revision==seen || current.suspended {continue;}
                        seen=current.path_revision;
                        current
                    },
                };
                self.refresh_network_state(target_id, true).await;
                self.record_terminal_route_stage("network_reconciled", target_id, lease.generation);
                if network_wake.offline || !self.healthy_after_change(&lease).await {
                    let _ = self.retire_route_generation(&lease, false, false).await;
                    break;
                }
                let Some(profile) = profile else { continue };
                if let Some(address) = round.lan_address {
                    if !self
                        .inner
                        .route_backend
                        .lan_is_direct(address)
                        .unwrap_or(false)
                    {
                        let _ = self.retire_route_generation(&lease, true, false).await;
                        break;
                    }
                }

                let (revision, lan_allowed) = {
                    let entry = self.entry(target_id);
                    let entry = entry.lock().await;
                    (
                        entry.network_revision,
                        entry
                            .lan_upgrade_suppressed_until
                            .is_none_or(|until| until <= Instant::now()),
                    )
                };
                round.network_revision = revision;
                round.pending =
                    if profile.selection() == RouteSelection::PreferRank && round.rank > 0 {
                        let directory = match self.connection_target_directory(target_id) {
                            Ok(directory) => directory,
                            Err(error) => return Some(error),
                        };
                        Some(self.master_race(
                            target_id,
                            destination,
                            Some(profile),
                            lease.generation.saturating_add(1),
                            directory,
                            RouteScope {
                                lan_allowed,
                                limit: round.rank,
                            },
                        ))
                    } else {
                        None
                    };
            }
        }
    }

    async fn healthy_after_change(&self, lease: &SshConnectionLease) -> bool {
        // Take a verified handle under the target lock, never wait for a reply there.
        match self.verified_transport(lease).await {
            #[cfg(unix)]
            Ok(VerifiedTransport::Managed(connection)) => {
                tokio::time::timeout(CHECK_TIMEOUT, connection.ping())
                    .await
                    .unwrap_or(false)
            }
            // OpenSSH owns its keepalive. Do not run a command on the remote.
            Ok(VerifiedTransport::OpenSsh(_)) => true,
            Err(_) => false,
        }
    }

    /// Interrupt one scheduled wait. Does not create demand or grant access.
    pub async fn retry_now(&self, target: &str) {
        let entry = self
            .inner
            .entries
            .lock()
            .expect("SSH entry map")
            .get(target)
            .cloned();
        if let Some(entry) = entry {
            let mut entry = entry.lock().await;
            if entry.retired || matches!(entry.state, ConnectionState::Online(_)) {
                return;
            }
            // Registration spawns the supervisor. Its watch receiver may not
            // exist yet, so commit the wakeup to the same deadline it reads.
            let now = Instant::now();
            if let ConnectionState::Recovering { next_retry, .. } = &mut entry.state {
                if *next_retry > now {
                    *next_retry = now;
                } else if !self.current_status_change(target).is_some_and(|status| {
                    matches!(status.waiting_for, Some(Wait::Attention | Wait::Access))
                }) {
                    // A due or active attempt already covers this click.
                    return;
                }
            }
            entry.retry.send_replace(());
        }
    }

    pub(super) async fn recover_until_connected_internal(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Result<ConnectedRound, SshConnectionError> {
        let mut environment = self.inner.environment.subscribe();
        let entry = self.entry(target_id);
        let mut retry = entry.lock().await.retry.subscribe();
        let mut recovery = Recovery::new(Policy::Ssh);
        let mut snapshot = environment.borrow_and_update().clone();
        recovery.path_changed(!snapshot.offline);
        recovery.suspend(snapshot.suspended);
        loop {
            let now = Instant::now();
            let wait = match recovery.action(now.into_std()) {
                Action::Wait(reason) => {
                    self.record_status_with_generation_and_route(
                        target_id,
                        SshConnectionStatus::Offline,
                        None,
                        None,
                        false,
                        Some(reason),
                    );
                    None
                }
                Action::RetryAt(at) => Some(Instant::from_std(at)),
                Action::Connect => Some(self.retry_deadline(target_id).await.unwrap_or(now)),
            };
            if wait.is_some_and(|deadline| deadline <= now) {
                // A deadline and a manual wake can win the same select. Do not
                // carry the duplicate wake into the next failure's backoff.
                retry.borrow_and_update();
                let attempt = self.acquire_internal(target_id, destination, profile);
                tokio::pin!(attempt);
                let result = loop {
                    tokio::select! {
                        result = &mut attempt => break Some(result),
                        event = environment.changed() => {
                            if event.is_err() {return Err(master_unavailable());}
                            let changed = environment.borrow_and_update().clone();
                            if changed.path_revision != snapshot.path_revision || changed.suspended != snapshot.suspended {
                                break None;
                            }
                            // An access event must not cancel a healthy attempt.
                            // Reconcile its revision below if the read failed.
                        }
                    }
                };
                match result {
                    Some(Ok(round)) => return Ok(round),
                    Some(Err(error))
                        if error.code() == SshConnectionErrorCode::AccessUnavailable =>
                    {
                        recovery.failed(Failure::AccessUnavailable, now.into_std());
                        if environment.borrow().access_revision == snapshot.access_revision {
                            continue;
                        }
                    }
                    Some(Err(error)) if !error.code().retryable() => {
                        self.record_status_with_generation_and_route(
                            target_id,
                            SshConnectionStatus::Offline,
                            None,
                            None,
                            false,
                            Some(Wait::Attention),
                        );
                        return Err(error);
                    }
                    Some(Err(error))
                        if matches!(
                            error.setup_failure(),
                            Some(
                                crate::SetupProbeFailure::ChangedHostKey
                                    | crate::SetupProbeFailure::UnknownHostKey
                                    | crate::SetupProbeFailure::SelectedKeyRejected
                                    | crate::SetupProbeFailure::AuthenticationRejected
                            )
                        ) =>
                    {
                        recovery.failed(Failure::RequiresAction, now.into_std());
                        continue;
                    }
                    Some(Err(_)) => {
                        if self.retry_deadline(target_id).await.is_none() {
                            recovery.failed(Failure::Transient, Instant::now().into_std());
                        }
                        continue;
                    }
                    None => {}
                }
            } else {
                tokio::select! {
                    event=environment.changed()=>if event.is_err(){return Err(master_unavailable())},
                    _=retry.changed()=>{
                        retry.borrow_and_update();
                        recovery.retry();
                        self.expedite(target_id,"manual_retry").await;
                        continue;
                    }
                    _=async{if let Some(deadline)=wait{tokio::time::sleep_until(deadline).await}},if wait.is_some()=>continue,
                }
            }
            let next = environment.borrow_and_update().clone();
            if snapshot.path_revision != next.path_revision || snapshot.suspended != next.suspended
            {
                recovery.suspend(next.suspended);
                recovery.path_changed(!next.offline);
                self.refresh_network_state(target_id, true).await;
            }
            if snapshot.access_revision != next.access_revision
                && matches!(
                    recovery.action(now.into_std()),
                    Action::Wait(Wait::Access | Wait::Network | Wait::Suspended)
                )
            {
                recovery.access_changed();
                self.expedite(target_id, "access_wakeup").await;
            }
            snapshot = next;
        }
    }

    async fn expedite(&self, target_id: &str, stage: &'static str) {
        if let ConnectionState::Recovering { next_retry, .. } =
            &mut self.entry(target_id).lock().await.state
        {
            *next_retry = Instant::now();
            diagnostics::record_target(&self.inner, target_id, stage, None, None, None);
        }
    }
}
