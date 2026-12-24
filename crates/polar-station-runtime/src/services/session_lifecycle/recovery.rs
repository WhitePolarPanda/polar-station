//! Resolve work before choosing a physical terminal. The caller scopes records
//! to one execution target. Neither a tmux number nor a CLI name identifies work.
use super::pane_recovery::check;
use super::*;
use polar_station_protocol::TmuxSession;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Original<'a> {
    Codex(&'a str, &'a str, &'a str),
    LegacyCodex(&'a str),
    Claude(&'a str),
}

impl<'a> Original<'a> {
    pub(super) fn of(process: &'a ProcessRestoreSpec) -> Option<Self> {
        match process {
            ProcessRestoreSpec::CodexAppServer {
                owner_host_id,
                endpoint_id,
                thread_id,
                ..
            }
            | ProcessRestoreSpec::CodexForwardedCli {
                owner_host_id,
                endpoint_id,
                thread_id,
                ..
            } => Some(Self::Codex(owner_host_id, endpoint_id, thread_id)),
            ProcessRestoreSpec::Codex { session_id, .. } => Some(Self::LegacyCodex(session_id)),
            ProcessRestoreSpec::Claude { session_id } => Some(Self::Claude(session_id)),
            ProcessRestoreSpec::Shell | ProcessRestoreSpec::Command { .. } => None,
        }
    }
}

impl TargetObservation {
    pub(super) fn named(&self, name: &str) -> Result<Option<&TmuxSession>> {
        let mut hits = self.by_name.get(name).into_iter().flatten().map(|&i| &self.sessions[i]);
        let first = hits.next();
        if hits.next().is_some() {
            return Err(check("Multiple terminals match this Session").into());
        }
        Ok(first)
    }

    pub(super) fn marker_hits(&self, marker: &str) -> impl Iterator<Item = &TmuxSession> + '_ {
        self.by_marker.get(marker).into_iter().flatten().map(|&i| &self.sessions[i])
    }

    pub(super) fn resolve_saved(
        &self,
        record: &ManagedSessionRecord,
    ) -> Result<Option<&TmuxSession>> {
        let marker = record.id.to_string();
        let mut marked = self.marker_hits(&marker);
        let first = marked.next();
        if marked.next().is_some() {
            return Err(check("Multiple terminals share this Session marker").into());
        }
        let launch = &record.launch;
        if let Some(session) = first {
            // A friendly label is allowed. A different explicit conversation
            // ID cannot be reconciled by trusting the marker or the CLI name.
            if let (Some(id), Some(public)) = (
                launch.process.original_agent_id(),
                SessionKind::from_terminal_name(&session.name),
            ) {
                if public != (SessionKind::from_restore_spec(&launch.process), id) {
                    return Err(check("The terminal identifies a different conversation").into());
                }
            }
            return Ok(Some(session));
        }
        let public = launch
            .process
            .original_agent_id()
            .and_then(|id| SessionKind::from_restore_spec(&launch.process).terminal_name(id));
        self.named(public.as_deref().unwrap_or(&launch.session_name))
    }

    pub(super) fn resolve_public(
        &self,
        runtime: &SessionRuntimeState,
        target: &str,
        kind: SessionKind,
        original: &str,
        name: &str,
    ) -> Result<Option<String>> {
        // Prefer the registered conversation even if an unrelated Shell now
        // uses its public name. A public name alone can only locate a candidate.
        let mut live = None;
        for record in runtime.sessions.iter().filter(|record| {
            record.execution_target_id.as_str() == target
                && SessionKind::from_restore_spec(&record.launch.process) == kind
                && record.launch.process.original_agent_id() == Some(original)
        }) {
            if let Some(session) = self.resolve_saved(record)? {
                if self.markers.get(&session.id).and_then(Option::as_deref)
                    == Some(&record.id.to_string())
                    && live.replace(session.id.clone()).is_some()
                {
                    return Err(check("Multiple terminals match the original conversation").into());
                }
            }
        }
        if live.is_some() {
            return Ok(live);
        }
        let hit = self.named(name)?;
        if let Some(marker) = hit
            .and_then(|s| self.markers.get(&s.id))
            .and_then(Option::as_deref)
        {
            if runtime.sessions.iter().any(|record| {
                record.execution_target_id.as_str() == target && record.id.to_string() == marker
            }) {
                return Err(check("A different registered Session already uses this name").into());
            }
        }
        Ok(hit.map(|s| s.id.clone()))
    }
}

impl SessionLifecycle {
    pub(super) async fn check_shell_repair(
        &self,
        record: &ManagedSessionRecord,
        generation: &str,
    ) -> Result<()> {
        let name = &record.launch.session_name;
        if !matches!(record.launch.process, ProcessRestoreSpec::Shell)
            || record.server_generation == generation
            || record.process_completed
            || matches!(
                record.status,
                SessionRecoveryStatus::Ending | SessionRecoveryStatus::Ended
            )
            || SessionKind::from_terminal_name(name).is_some()
        {
            return Err(check("Another Session uses this name").into());
        }
        let state = self.state.lock().await;
        if state.runtime.sessions.iter().any(|other| {
            other.execution_target_id == record.execution_target_id
                && other.id != record.id
                && other.launch.session_name == *name
                && other.status != SessionRecoveryStatus::Ended
        }) {
            return Err(check("Multiple saved Sessions use this name").into());
        }
        Ok(())
    }
}

/// Process names describe activity only after identity resolution.
#[derive(PartialEq, Eq)]
pub(super) enum Foreground {
    Running,
    VerifyClaude,
    IdleShell,
    Exited,
}

pub(super) fn foreground(kind: SessionKind, command: &str, dead: bool) -> Result<Foreground> {
    if dead {
        return Ok(Foreground::Exited);
    }
    if matches!(kind, SessionKind::Terminal | SessionKind::Command)
        || pane_recovery::running(kind, command)
    {
        return Ok(Foreground::Running);
    }
    if native_claude::candidate(kind, command) {
        return Ok(Foreground::VerifyClaude);
    }
    if pane_recovery::shell(command) {
        return Ok(Foreground::IdleShell);
    }
    Err(check("Another program is using this terminal").into())
}
