use super::*;
use crate::SetupProbeFailure;

#[derive(Clone, Copy)]
pub(super) struct RouteScope {
    pub(super) lan_allowed: bool,
    pub(super) limit: usize,
}



type MasterRace = Race<'static, usize, OnlineConnection, SshConnectionError>;

pub(super) struct ConnectedRound {
    pub(super) lease: SshConnectionLease,
    pub(super) rank: usize,
    pub(super) network_revision: u64,
    pub(super) lan_address: Option<Ipv4Addr>,
    pub(super) pending: Option<MasterRace>,
}

pub(super) fn lan_endpoint(online: &OnlineConnection) -> Option<Ipv4Addr> {
    match online.spec.route {
        SshRoute::Lan { address, .. } => Some(address),
        _ => None,
    }
}

pub(super) async fn first_ready<K: Clone + Eq + std::hash::Hash, T>(
    race: &mut Race<'_, K, T, SshConnectionError>,
) -> Result<(K, T), SshConnectionError> {
    let mut last = master_unavailable();
    let mut errors = Vec::new();
    let mut changed_key: Option<SshConnectionError> = None;
    let mut ambiguous_key = false;
    while let Some((key, result)) = race.next().await {
        match result {
            Ok(value) => return Ok((key, value)),
            Err(error) if supervisor_error_is_fail_closed(error.code()) || error.code()==SshConnectionErrorCode::AccessUnavailable => return Err(error),
            Err(mut error) => {
                errors.append(&mut error.path_errors);
                if let Some(key) = error.server_key_change() {
                    if let Some(prior) = changed_key.as_ref().and_then(SshConnectionError::server_key_change) {
                        ambiguous_key |= prior.presented != key.presented;
                    } else {
                        changed_key = Some(error.clone());
                    }
                }
                // A route which reached authentication has a more actionable
                // outcome than a losing route or a subsequent network timeout.
                let authenticated_route = matches!(last.setup_failure(), Some(
                    SetupProbeFailure::SelectedKeyRejected | SetupProbeFailure::SigningFailed
                    | SetupProbeFailure::AuthenticationRejected | SetupProbeFailure::PasswordEnrollmentUnavailable
                ));
                if !authenticated_route {
                    last = error;
                }
            }
        }
    }
    if let Some(error) = changed_key {
        last = error;
        if ambiguous_key {
            last.server_key_change = None;
        }
    }
    last.path_errors = errors;
    Err(last)
}

impl SshConnectionManager {
    pub(super) fn route_race<'a, T: 'a, F, Fut>(
        &self,
        profile: Option<&SshRouteProfile>,
        lan_allowed: bool,
        limit: usize,
        attempt: F,
    ) -> Race<'a, usize, T, SshConnectionError>
    where
        F: Fn(SshRoute) -> Fut + Clone + Send + Sync + 'a,
        Fut: Future<Output = Result<T, SshConnectionError>> + Send + 'a,
    {
        let policy = match profile.map(SshRouteProfile::selection) {
            Some(RouteSelection::PreferRank) => SelectionPolicy::PreferRank,
            _ => SelectionPolicy::FirstReady,
        };
        let mut race = Race::new(StartPolicy::Concurrent, policy);
        let now = Instant::now();
        let Some(profile) = profile else {
            race.offer(0, 0, now, move || attempt(SshRoute::Opaque));
            return race;
        };
        for (rank, address) in profile.addresses().into_iter().take(limit).enumerate() {
            if address.lan_only && !lan_allowed {
                continue;
            }
            let manager = self.clone();
            let providers = profile.providers().to_vec();
            let attempt = attempt.clone();
            race.offer(rank, rank, now, move || async move {
                let result = async {
                    if let Some(route) = address.jump_route() {
                        return attempt(route).await;
                    }
                    if let Ok(ip) = address.host.parse::<Ipv4Addr>() {
                        if address.lan_only {
                            let backend = manager.inner.route_backend.clone();
                            if !tokio::task::spawn_blocking(move || backend.lan_is_direct(ip))
                                .await
                                .ok()
                                .and_then(Result::ok)
                                .unwrap_or(false)
                            {
                                return Err(path_failure("Outside the local network."));
                            }
                        }
                        return attempt(address.resolved_route(ip)).await;
                    }
                    let resolved = manager
                        .resolve_wan_cached(&address.host, &providers)
                        .await?;
                    let mut sockets =
                        Race::new(StartPolicy::Concurrent, SelectionPolicy::FirstReady);
                    for ip in resolved {
                        let route = address.resolved_route(ip);
                        let dial = &attempt;
                        sockets.offer(ip, 0, Instant::now(), move || dial(route));
                    }
                    first_ready(&mut sockets).await.map(|(_, value)| value)
                }
                .await;
                result.map_err(|mut error| {
                    let via_jump = address.jump_host_id.as_deref()
                        .map(|id| format!(" via {id}"))
                        .unwrap_or_default();
                    error.path_errors.push(format!(
                        "{}:{}{via_jump} — {}",
                        address.host, address.port, error.message
                    ));
                    error
                })
            });
        }
        race
    }

    pub(super) fn master_race(
        &self,
        target: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
        generation: u64,
        directory: PathBuf,
        scope: RouteScope,
    ) -> MasterRace {
        let manager = self.for_route_race();
        let target = target.to_owned();
        let destination = destination.to_owned();
        let config = profile.cloned();
        self.route_race(profile, scope.lan_allowed, scope.limit, move |route| {
            let (manager, target, destination, directory, config) = (
                manager.clone(),
                target.clone(),
                destination.clone(),
                directory.clone(),
                config.clone(),
            );
            async move {
                manager
                    .start_route(
                        &target,
                        &destination,
                        generation,
                        &directory,
                        config.as_ref(),
                        route,
                    )
                    .await
            }
        })
    }

    pub(super) async fn promote(
        &self,
        current: &SshConnectionLease,
        revision: u64,
        mut candidate: OnlineConnection,
        rank: usize,
    ) -> Result<SshConnectionLease, SshConnectionError> {
        candidate.rank = rank;
        candidate.spec.generation = current
            .generation
            .checked_add(1)
            .ok_or_else(master_unavailable)?;
        match (self.verified_transport(current).await?, candidate.verified_transport()) {
            (VerifiedTransport::OpenSsh(previous), VerifiedTransport::OpenSsh(next)) => {
                self.inner.backend.same_account(previous, next)
                    .await.map_err(|_| master_unavailable())?;
            }
            #[cfg(unix)]
            (VerifiedTransport::Managed(previous), VerifiedTransport::Managed(next)) => {
                let (previous, next) = tokio::try_join!(previous.execution_identity(), next.execution_identity())
                    .map_err(|_| master_unavailable())?;
                if !previous.same_account(&next) {
                    return Err(path_failure("SSH addresses do not identify the same execution account."));
                }
            }
            #[cfg(unix)]
            _ => return Err(master_unavailable()),
        }
        let directory = self.connection_target_directory(&current.target_id)?;
        let (mut candidate, receipt) = prepare_candidate_receipt(Ok(candidate), &directory).await?;
        let entry = self.entry(&current.target_id);
        let mut entry = entry.lock().await;
        let ConnectionState::Online(previous) = &entry.state else {
            return Err(master_unavailable());
        };
        if !self.owns_lease(previous, current)
            || previous.spec.destination_fingerprint != candidate.spec.destination_fingerprint
            || entry.network_revision != revision
        {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::GenerationStale,
                "the active SSH connection changed",
            ));
        }
        if previous.rank <= rank || candidate.transport.verify().is_err() {
            return Err(master_unavailable());
        }
        if let Some(receipt) = receipt {
            receipt.publish()?;
        }
        let lease = self.lease(&candidate, entry.instance_id);
        let previous = std::mem::replace(
            &mut entry.state,
            ConnectionState::Online(Box::new(candidate)),
        );
        if let ConnectionState::Online(old) = previous {
            retire_after_grace(*old);
        }
        entry.next_generation = lease.generation;
        self.record_connected_lease(&lease, true);
        Ok(lease)
    }
}
