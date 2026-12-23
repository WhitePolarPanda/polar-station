use super::*;
use polar_tmux_core::TmuxCommandRestore;

fn command_for<'a>(
    record: &'a ManagedSessionRecord,
    marker: &'a str,
) -> Option<TmuxCommandRestore<'a>> {
    let ProcessRestoreSpec::Command {
        command,
        auto_restart: true,
    } = &record.launch.process
    else {
        return None;
    };
    Some(TmuxCommandRestore {
        name: &record.launch.session_name,
        directory: record.launch.working_directory.as_deref(),
        command,
        marker,
    })
}

impl TargetObservation {
    // Only missing, explicitly permitted Commands enter the launch plan.
    // Two registrations claiming the same name cannot choose a winner by order.
    fn planned_commands<'a>(
        &self,
        records: impl Iterator<Item = &'a ManagedSessionRecord>,
    ) -> Vec<ManagedSessionRecord> {
        let mut names = BTreeMap::new();
        for record in records {
            if self.decision(record) == SessionRecoveryDecision::Restore {
                names
                    .entry(record.launch.session_name.as_str())
                    .and_modify(|item| *item = None)
                    .or_insert(Some(record));
            }
        }
        names
            .into_values()
            .flatten()
            .filter(|r| {
                command_for(r, &r.id.to_string())
                    .is_some_and(|command| command.fits_restore_queue())
            })
            .cloned()
            .collect()
    }

    fn reconciled(&self, original: &ManagedSessionRecord) -> Result<Option<ManagedSessionRecord>> {
        use SessionRecoveryDecision::*;
        let status = match self.decision(original) {
            KeepEnded => return Ok(None),
            Adopt => {
                if let Ok(Some(session)) = self.resolve_saved(original) {
                    let generation = self
                        .generation
                        .as_deref()
                        .context("observed server disappeared")?;
                    if original.status == SessionRecoveryStatus::Ready
                        && original.runtime_tmux_session_id.as_str() == session.id
                        && original.server_generation == generation
                        && original.launch.session_name == session.name
                        && original.created_unix_seconds == session.created_unix_seconds
                    {
                        return Ok(None);
                    }
                    let mut next = original.clone();
                    next.runtime_tmux_session_id = StableTmuxSessionId::new(&session.id)?;
                    next.server_generation = generation.to_owned();
                    next.launch.session_name = session.name.clone();
                    next.created_unix_seconds = session.created_unix_seconds;
                    next.status = SessionRecoveryStatus::Ready;
                    return Ok(Some(next));
                }
                SessionRecoveryStatus::Conflict
            }
            Conflict => SessionRecoveryStatus::Conflict,
            End => SessionRecoveryStatus::Ended,
            // Still absent after admission. Preserve the last server as the
            // durable operation key, including when its reply was lost.
            Manual | Restore => SessionRecoveryStatus::Manual,
        };
        if original.status == status && original.created_unix_seconds.is_none() {
            return Ok(None);
        }
        let mut next = original.clone();
        if status == SessionRecoveryStatus::Ended
            && original.status == SessionRecoveryStatus::Ready
            && self.generation.as_deref() == Some(original.server_generation.as_str())
            && original.created_unix_seconds.is_some()
            && SessionKind::from_restore_spec(&original.launch.process) == SessionKind::CodexPlane
        {
            next.process_completed = true;
        }
        next.status = status;
        next.created_unix_seconds = None;
        Ok(Some(next))
    }
}

impl SessionLifecycle {
    pub(super) async fn restore_planned_commands(
        &self,
        client: &TmuxClient,
        target: &str,
        observation: TargetObservation,
    ) -> Result<TargetObservation> {
        let plan = {
            let state = self.state.lock().await;
            observation.planned_commands(
                state
                    .runtime
                    .sessions
                    .iter()
                    .filter(|r| r.execution_target_id.as_str() == target),
            )
        };
        if plan.is_empty() {
            return Ok(observation);
        }
        let admitted = self.store.admit_restores(&plan)?;
        let launches: Vec<_> = plan
            .iter()
            .zip(admitted)
            .filter(|(_, allowed)| *allowed)
            .map(|(r, _)| (r, r.id.to_string()))
            .collect();
        if launches.is_empty() {
            return Ok(observation);
        }
        let inputs: Vec<_> = launches
            .iter()
            .filter_map(|(r, marker)| command_for(r, marker))
            .collect();
        let replies = client
            .restore_commands(&inputs, observation.generation.as_deref())
            .await;
        // Even a failed tmux command may have executed a prefix. Its marker is
        // set only after respawn. A read failure leaves all intents outstanding.
        let verified = TargetObservation::read(client).await?;
        anyhow::ensure!(
            observation.generation.is_none() || observation.generation == verified.generation,
            "tmux changed during restore"
        );
        match replies {
            Ok(bindings) => {
                for ((record, _), expected) in launches.iter().zip(bindings) {
                    let actual = Self::binding_from_snapshot(&verified, None, &record.reference())?;
                    anyhow::ensure!(
                        actual.as_ref() == Some(&expected),
                        "restored terminal changed before verification"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(target: "polar_station_operation", component="Sessions", event="restore_reply_uncertain", count=launches.len(), kind=?error.kind())
            }
        }
        Ok(verified)
    }

    #[tracing::instrument(
        target = "polar_station_operation",
        name = "session_observation_reconcile",
        skip_all,
        fields(component = "Sessions")
    )]
    pub(super) async fn reconcile_observation(
        &self,
        target: &str,
        observation: &TargetObservation,
    ) -> Result<()> {
        let mut state = self.state.lock().await;
        let mut changes = Vec::new();
        for (i, record) in state.runtime.sessions.iter().enumerate() {
            if record.execution_target_id.as_str() == target {
                if let Some(updated) = observation.reconciled(record)? {
                    changes.push((i, updated));
                }
            }
        }
        if !changes.is_empty() {
            let mut next = state.runtime.clone();
            for (i, updated) in changes {
                next.sessions[i] = updated;
            }
            self.commit_runtime(&mut state, next)?;
        }
        Ok(())
    }
}
