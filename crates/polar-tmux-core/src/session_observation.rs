//! One tmux command queue for a complete Session identity observation.
use crate::{
    parser, TmuxClient, TmuxError, TmuxErrorKind, TmuxResult, MANAGED_SESSION_MARKER,
    SESSION_FORMAT,
};
use polar_tmux_types::{TmuxClientInfo, TmuxSession};
use std::collections::{BTreeMap, BTreeSet};

/// Window-local proof for the catalog. Hidden windows retain only identity and exit state.
#[derive(Debug, Clone)]
pub struct TmuxObservedPane {
    pub id: String,
    pub dead: bool,
    pub window_id: String,
    pub window_active: bool,
    pub active: bool,
    pub pid: Option<u32>,
    pub input_generation: String,
    pub current_path: String,
}

#[derive(Debug, Clone)]
pub struct TmuxSessionObservation {
    pub generation: Option<String>,
    pub sessions: Vec<(TmuxSession, Option<String>)>,
    pub clients: Vec<TmuxClientInfo>,
    pub panes: BTreeMap<String, Vec<TmuxObservedPane>>,
    /// Active foreground command and exit flag per Session, from the same server queue.
    pub foreground: std::collections::BTreeMap<String, (String, bool)>,
}

impl TmuxClient {
    /// Start an empty server only after the user has approved it. tmux normally
    /// exits immediately without a session. Leave an already running server alone.
    pub async fn start_empty_server(&self) -> TmuxResult<()> {
        self.ensure_mutation_target()?;
        if self.server_generation().await?.is_some() {
            return Ok(());
        }
        self.run_checked_batch(vec![
            vec!["start-server".into()],
            vec![
                "if-shell".into(),
                "-F".into(),
                "#{==:#{server_sessions},0}".into(),
                "set-option -s exit-empty off".into(),
            ],
        ])
        .await?;
        if self.server_generation().await?.is_none() {
            return Err(TmuxError::target_not_found(
                "tmux server did not stay running",
            ));
        }
        Ok(())
    }

    /// Repair only metadata. The identity observed before the external thread
    /// check must still be the active pane of the same unmarked session.
    pub async fn claim_unmarked_session(
        &self,
        binding: &crate::TmuxSessionBinding,
        pane: &polar_tmux_types::TmuxPane,
        name: &str,
        marker: &str,
    ) -> TmuxResult<()> {
        self.claim_session_marker(binding, pane, Some(name), true, marker).await
    }

    /// Only the physical session and active pane identify an explicitly selected
    /// Shell. Its arbitrary title and current program never enter tmux syntax.
    pub async fn claim_shell_session(
        &self,
        binding: &crate::TmuxSessionBinding,
        pane: &polar_tmux_types::TmuxPane,
        marker: &str,
    ) -> TmuxResult<()> {
        self.claim_session_marker(binding, pane, None, false, marker).await
    }

    /// A rebooted Shell must retain its exact name, independent of its foreground program.
    pub async fn claim_restored_shell(
        &self,
        binding: &crate::TmuxSessionBinding,
        pane: &polar_tmux_types::TmuxPane,
        name: &str,
        marker: &str,
    ) -> TmuxResult<()> {
        self.claim_session_marker(binding, pane, Some(name), false, marker).await
    }

    async fn claim_session_marker(
        &self,
        binding: &crate::TmuxSessionBinding,
        pane: &polar_tmux_types::TmuxPane,
        expected_name: Option<&str>,
        check_program: bool,
        marker: &str,
    ) -> TmuxResult<()> {
        self.ensure_mutation_target()?;
        let safe = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if binding.managed_marker.is_some()
            || pane.dead
            || !pane.active
            || !safe(marker)
            || expected_name.is_some_and(|name| name.is_empty() || name.contains(['#', ',', '}', '{']) || name.chars().any(char::is_control))
            // Native executable basenames may be dotted versions. Keep marker
            // validation separate and forbid tmux format metacharacters.
            || (check_program && !pane.current_command.split('.').all(safe))
            || !pane
                .id
                .strip_prefix('%')
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(TmuxError::invalid_input("invalid session repair"));
        }
        let pid = pane
            .pid
            .ok_or_else(|| TmuxError::target_not_found("pane exited"))?;
        let mut checks = vec![
            binding.condition()?,
            format!("#{{==:#{{pane_id}},{}}}", pane.id),
            format!("#{{==:#{{pane_pid}},{pid}}}"),
            "#{==:#{pane_dead},0}".into(),
        ];
        if let Some(name) = expected_name {
            checks.push(format!("#{{==:#{{session_name}},{name}}}"));
        }
        if check_program {
            checks.push(format!("#{{==:#{{pane_current_command}},{}}}", pane.current_command));
        }
        let guard = checks.into_iter()
            .reduce(|a, b| format!("#{{&&:{a},{b}}}"))
        .unwrap();
        let gate = self.mutation_gate();
        let _guard = gate.lock().await;
        let output = self
            .run_checked_owned(vec![
                "-N".into(),
                "if-shell".into(),
                "-F".into(),
                "-t".into(),
                format!("{}:", binding.session_id),
                guard,
                format!(
                    "set-option -t '{}' {MANAGED_SESSION_MARKER} {marker}",
                    binding.session_id
                ),
                "display-message -p POLAR_SESSION_CHANGED".into(),
            ])
            .await?;
        if output.contains("POLAR_SESSION_CHANGED") {
            return Err(TmuxError::target_not_found("The active terminal changed"));
        }
        Ok(())
    }

    /// Keep a restored login shell intact (including any background jobs).
    /// Only the winner of the server-side identity check opens an agent window.
    pub async fn open_agent_window(
        &self,
        binding: &crate::TmuxSessionBinding,
        pane: &polar_tmux_types::TmuxPane,
        name: &str,
        marker: &str,
        directory: &str,
        command: &str,
    ) -> TmuxResult<()> {
        self.ensure_mutation_target()?;
        if ![name, marker]
            .iter()
            .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            || !matches!(
                pane.current_command.as_str(),
                "sh" | "bash" | "dash" | "zsh" | "fish" | "ksh"
            )
            || pane.dead
            || pane.pid.is_none()
            || !directory.starts_with('/')
            || directory.chars().any(char::is_control)
            || command.trim().is_empty()
            || command.chars().any(char::is_control)
            || binding
                .managed_marker
                .as_deref()
                .is_some_and(|old| old != marker)
        {
            return Err(TmuxError::invalid_input("invalid agent terminal"));
        }
        let clauses = [
            binding.condition()?,
            format!("#{{==:#{{session_name}},{name}}}"),
            format!("#{{==:#{{pane_pid}},{}}}", pane.pid.unwrap_or_default()),
            format!("#{{==:#{{pane_current_command}},{}}}", pane.current_command),
            "#{==:#{session_windows},1}".into(),
            "#{==:#{window_panes},1}".into(),
            "#{==:#{pane_dead},0}".into(),
        ];
        let guard = clauses
            .into_iter()
            .reduce(|a, b| format!("#{{&&:{a},{b}}}"))
            .unwrap();
        let target = format!("{}:", binding.session_id);
        let args = ["new-window", "-t", &target, "-c", directory, command]
            .map(crate::target::quote_tmux_argument)
            .join(" ");
        let action = format!(
            "{args} ; set-option -t '{}' {MANAGED_SESSION_MARKER} {marker} ; set-option -w -t '{target}' remain-on-exit off",
            binding.session_id
        );
        self.run_checked_owned(vec![
            "-N".into(),
            "if-shell".into(),
            "-F".into(),
            "-t".into(),
            target,
            guard,
            action,
            "display-message -p unchanged".into(),
        ])
        .await?;
        Ok(())
    }

    /// Read the active pane of one Session (or a specific pane of its current
    /// window) and its identity in a single tmux command.
    pub async fn observe_session_pane(
        &self,
        session_id: &str,
        pane_id: Option<&str>,
    ) -> TmuxResult<(
        crate::TmuxSessionBinding,
        polar_tmux_types::TmuxPane,
        String,
    )> {
        let (binding, pane, generation, _) =
            self.observe_bound_pane(session_id, pane_id, false).await?;
        Ok((binding, pane, generation))
    }

    pub async fn observe_session_pane_scroll(
        &self,
        session_id: &str,
        pane_id: &str,
    ) -> TmuxResult<(
        crate::TmuxSessionBinding,
        polar_tmux_types::TmuxPane,
        String,
        crate::TmuxPaneScrollViewport,
    )> {
        let (binding, pane, generation, viewport) = self
            .observe_bound_pane(session_id, Some(pane_id), true)
            .await?;
        Ok((
            binding,
            pane,
            generation,
            viewport.ok_or_else(|| TmuxError::parse_failed("missing scroll viewport"))?,
        ))
    }

    async fn observe_bound_pane(
        &self,
        session_id: &str,
        pane_id: Option<&str>,
        with_viewport: bool,
    ) -> TmuxResult<(
        crate::TmuxSessionBinding,
        polar_tmux_types::TmuxPane,
        String,
        Option<crate::TmuxPaneScrollViewport>,
    )> {
        crate::validate_stable_session_id(session_id)?;
        let target = match pane_id {
            None => format!("{session_id}:"),
            Some(id)
                if id
                    .strip_prefix('%')
                    .and_then(|n| n.parse::<u64>().ok())
                    .is_some() =>
            {
                id.to_owned()
            }
            Some(_) => return Err(TmuxError::invalid_input("invalid pane identity")),
        };
        let viewport_prefix = if with_viewport {
            "#{alternate_on} #{mouse_any_flag} #{mouse_sgr_flag}\t#{pane_width}\t#{pane_height}\t"
        } else {
            ""
        };
        let format = format!(
            "#{{session_id}}\t#{{pid}}\t#{{start_time}}\t#{{socket_path}}\t#{{session_created}}\t#{{{MANAGED_SESSION_MARKER}}}\t#{{window_active}}\t#{{@polar_station_input_generation}}\t{viewport_prefix}{}",
            crate::PANE_FORMAT
        );
        let output = self
            .run_checked(["display-message", "-p", "-t", &target, &format])
            .await?;
        let mut fields = output.trim_end_matches(['\r', '\n']).splitn(9, '\t');
        let missing = || TmuxError::target_not_found("original Session or Pane changed");
        if fields.next() != Some(session_id) {
            return Err(missing());
        }
        let pid = fields.next().ok_or_else(missing)?;
        let start = fields.next().ok_or_else(missing)?;
        let socket = fields.next().ok_or_else(missing)?;
        let created = fields
            .next()
            .and_then(|n| n.parse().ok())
            .ok_or_else(missing)?;
        let marker = fields.next().filter(|m| !m.is_empty()).map(str::to_owned);
        if fields.next() != Some("1") {
            return Err(missing());
        }
        let generation = fields.next().ok_or_else(missing)?.to_owned();
        let pane_fields = fields.next().ok_or_else(missing)?;
        let (pane_fields, viewport) = if with_viewport {
            let mut parts = pane_fields.splitn(4, '\t');
            let viewport = crate::parse_pane_scroll_viewport(&mut parts)?;
            (parts.next().ok_or_else(missing)?, Some(viewport))
        } else {
            (pane_fields, None)
        };
        let pane = crate::take_exactly_one(parser::parse_panes(pane_fields)?, "original pane")?;
        if pane_id.is_some_and(|id| pane.id != id) {
            return Err(missing());
        }
        let binding = crate::TmuxSessionBinding {
            session_id: session_id.to_owned(),
            server_generation: format!("{pid}\t{start}\t{socket}"),
            created_unix_seconds: created,
            managed_marker: marker,
        };
        Ok((binding, pane, generation, viewport))
    }

    /// One child/channel; -N forbids starting a server while observing it.
    /// The leading/trailing identity delimit the same native command queue.
    pub async fn observe_sessions(&self) -> TmuxResult<TmuxSessionObservation> {
        self.observe_scope(None, false).await
    }

    /// Structural comparison only. Never use these rows as input authorization:
    /// paths, foreground processes and input generations are deliberately absent.
    pub async fn observe_session_structure(&self) -> TmuxResult<TmuxSessionObservation> {
        self.observe_scope(None, true).await
    }

    /// One command queue for named Session IDs. No list-sessions, list-clients
    /// or target-wide pane traversal. Reject a missing or redirected target.
    pub async fn observe_selected_sessions(&self, ids: &BTreeSet<String>) -> TmuxResult<TmuxSessionObservation> {
        if ids.is_empty() || ids.len() > 64 {
            return Err(TmuxError::invalid_input("invalid observation scope"));
        }
        let observed = self.observe_scope(Some(ids), false).await?;
        if !observed.panes.keys().eq(ids.iter()) {
            return Err(TmuxError::target_not_found("Session membership changed"));
        }
        Ok(observed)
    }

    async fn observe_scope(&self, ids: Option<&BTreeSet<String>>, structure: bool) -> TmuxResult<TmuxSessionObservation> {
        let count = ids.map_or_else(|| "#{server_sessions}".to_owned(), |s| s.len().to_string());
        let stamp = format!("{count}\t#{{pid}}\t#{{start_time}}\t#{{socket_path}}");
        let mut queue = vec![vec!["-N".into(), "display-message".into(), "-p".into(), format!("G\t{stamp}")]];
        let session = format!("S\t#{{window_panes}}\t{SESSION_FORMAT}\t#{{{MANAGED_SESSION_MARKER}}}");
        let fields = if structure {
            "\t#{?window_active,#{?pane_active,+,},}\t"
        } else {
            "#{?window_active,#{@polar_station_input_generation},}\t#{?window_active,#{?pane_active,+#{pane_current_command},},}\t#{?window_active,#{pane_current_path},}"
        };
        let pane = format!("P\t#{{session_id}}\t#{{window_id}}\t#{{pane_id}}\t#{{pane_dead}}\t#{{window_active}}\t#{{?window_active,#{{pane_pid}},}}\t{fields}\t.");
        if let Some(ids) = ids {
            for id in ids {
                crate::validate_stable_session_id(id)?;
                queue.push(vec!["display-message".into(), "-p".into(), "-t".into(), format!("{id}:"), session.clone()]);
                queue.push(vec!["list-panes".into(), "-s".into(), "-t".into(), format!("{id}:"), "-F".into(), pane.clone()]);
            }
        } else {
            queue.push(vec!["list-sessions".into(), "-F".into(), session]);
            let clients = "C\t#{client_name}\t#{client_tty}\t#{session_id}\t#{client_pid}\t#{client_created}\t#{client_last_session}\t#{client_readonly}\t#{client_control_mode}";
            queue.push(vec!["if-shell".into(), "-F".into(), "#{server_sessions}".into(),
                format!("list-panes -a -F '{pane}' ; list-clients -F '{clients}'")]);
        }
        queue.push(vec!["display-message".into(), "-p".into(), format!("E\t{stamp}")]);
        let output = self.run_checked_batch(queue).await;
        match output {
            Err(error) if error.kind() == TmuxErrorKind::NoServer => Ok(TmuxSessionObservation {
                generation: None,
                sessions: vec![],
                clients: vec![],
                panes: BTreeMap::new(),
                foreground: Default::default(),
            }),
            Err(error) => Err(error),
            Ok(output) => parse_observation(&output),
        }
    }
}

#[tracing::instrument(target = "polar_station_operation", name = "session_observation_parse", skip_all,
    fields(component="Tmux", bytes=output.len()))]
fn parse_observation(output: &str) -> TmuxResult<TmuxSessionObservation> {
    let mut lines = output.lines();
    let header = lines
        .next()
        .and_then(|line| line.strip_prefix("G\t"))
        .ok_or_else(|| TmuxError::parse_failed("missing observation start"))?;
    let (count, generation) = header.split_once('\t')
        .ok_or_else(|| TmuxError::parse_failed("missing Session count"))?;
    let session_count = count.parse::<usize>()
        .map_err(|_| TmuxError::parse_failed("invalid Session count"))?;
    let fields: Vec<_> = generation.split('\t').collect();
    if fields.len() != 3
        || fields[0].parse::<u64>().is_err()
        || fields[1].parse::<u64>().is_err()
        || fields[2].is_empty()
    {
        return Err(TmuxError::parse_failed("invalid observation generation"));
    }
    let mut observation = TmuxSessionObservation {
        generation: Some(generation.to_owned()),
        sessions: vec![],
        clients: vec![],
        panes: BTreeMap::new(),
        foreground: Default::default(),
    };
    let end = lines.next_back().and_then(|line| line.strip_prefix("E\t"));
    if end != Some(header) {
        return Err(TmuxError::parse_failed(
            "tmux server changed during observation",
        ));
    }
    let mut expected = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for line in lines {
        if let Some(session) = line.strip_prefix("S\t") {
            let (count, session) = session.split_once('\t')
                .ok_or_else(|| TmuxError::parse_failed("missing active window size"))?;
            let count = count.parse::<usize>().ok().filter(|n| *n > 0)
                .ok_or_else(|| TmuxError::parse_failed("invalid active window size"))?;
            let (row, marker) = session
                .rsplit_once('\t')
                .ok_or_else(|| TmuxError::parse_failed("missing Session marker"))?;
            let session = parser::parse_sessions(row)?
                .pop()
                .ok_or_else(|| TmuxError::parse_failed("missing Session"))?;
            if crate::validate_stable_session_id(&session.id).is_err()
                || expected.insert(session.id.clone(), count).is_some()
            {
                return Err(TmuxError::parse_failed("invalid or duplicate Session"));
            }
            observation.panes.insert(session.id.clone(), Vec::new());
            observation
                .sessions
                .push((session, Some(marker.to_owned()).filter(|v| !v.is_empty())));
        } else if let Some(pane) = line.strip_prefix("P\t") {
            let invalid = || TmuxError::parse_failed("invalid observed pane");
            let mut fields = pane.strip_suffix("\t.").ok_or_else(invalid)?.splitn(9, '\t');
            let session = fields.next().ok_or_else(invalid)?;
            let window_id = fields.next().filter(|id| id.strip_prefix('@')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))).ok_or_else(invalid)?;
            let id = fields.next().ok_or_else(invalid)?;
            let flag = |v| match v {
                Some("0") => Ok(false),
                Some("1") => Ok(true),
                _ => Err(invalid()),
            };
            let dead = flag(fields.next())?;
            let window_active = flag(fields.next())?;
            let pid = fields.next().ok_or_else(invalid)?;
            let generation = fields.next().ok_or_else(invalid)?;
            let command = fields.next().ok_or_else(invalid)?;
            let path = fields.next().ok_or_else(invalid)?;
            let panes = observation.panes.get_mut(session).ok_or_else(invalid)?;
            if !id.strip_prefix('%').is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
                || !seen.insert((session, id))
                || (!generation.is_empty() && generation.parse::<u64>().is_err())
                || (!window_active && !command.is_empty())
            {
                return Err(invalid());
            }
            let pid = if pid.is_empty() {
                None
            } else {
                Some(pid.parse::<u32>().map_err(|_| invalid())?)
            };
            if window_active && !dead && pid.unwrap_or(0) == 0 {
                return Err(invalid());
            }
            if let Some(name) = command.strip_prefix('+') {
                if observation.foreground.insert(session.into(), (name.into(), dead)).is_some() {
                    return Err(TmuxError::parse_failed("ambiguous active pane"));
                }
            } else if !command.is_empty() {
                return Err(invalid());
            }
            panes.push(TmuxObservedPane {
                id: id.into(),
                window_id: window_id.into(),
                dead,
                window_active,
                active: !command.is_empty(),
                pid,
                input_generation: generation.into(),
                current_path: path.into(),
            });
        } else if let Some(client) = line.strip_prefix("C\t") {
            observation.clients.extend(parser::parse_clients(client)?);
        } else {
            return Err(TmuxError::parse_failed("unknown observation record"));
        }
    }
    if expected.len() != session_count {
        return Err(TmuxError::parse_failed("incomplete Session observation"));
    }
    for (id, count) in expected {
        if !observation.foreground.contains_key(&id)
            || observation.panes[&id].iter().filter(|p| p.window_active).count() != count
        {
            return Err(TmuxError::parse_failed("incomplete active window observation"));
        }
    }
    Ok(observation)
}

/// Snapshot of a unique direct launch within a registered session. Only the
/// scoped lookup below can issue one. The caller must recheck agent idleness.
pub struct TmuxLaunchPane {
    binding: crate::TmuxSessionBinding,
    pane: String,
    window: String,
    pid: u32,
    program: String,
    last: bool,
}

impl TmuxLaunchPane {
    pub fn is_last(&self) -> bool {
        self.last
    }
}

// tmux renders a single shell-command argument with args_escape. Compare
// literal data here, never interpolate command lines into tmux format syntax.
fn launch_matches(rendered: &str, command: &str) -> bool {
    if rendered == command {
        return true;
    }
    let Some(quoted) = rendered.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return false;
    };
    let mut chars = quoted.chars();
    for c in command.chars() {
        match chars.next() {
            Some('\\') if matches!(c, '\\' | '"' | '$') && chars.next() == Some(c) => {}
            Some(v) if v == c && v != '"' && v != '\\' => {}
            _ => return false,
        }
    }
    chars.next().is_none()
}

impl TmuxClient {
    /// Only the requested session, including its hidden windows. A foreground
    /// executable alone is insufficient: a shell could be running it by hand.
    pub async fn unique_launch_pane(
        &self,
        binding: &crate::TmuxSessionBinding,
        program: &str,
        launches: &[String],
    ) -> TmuxResult<TmuxLaunchPane> {
        if binding.managed_marker.is_none()
            || program.is_empty()
            || !program
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || launches
                .iter()
                .any(|c| c.is_empty() || c.chars().any(char::is_control))
        {
            return Err(TmuxError::invalid_input("invalid registered launch"));
        }
        let fields = format!(
            "{}\t#{{pane_id}}\t#{{window_id}}\t#{{pane_pid}}\t#{{pane_dead}}\t#{{window_linked}}\t#{{pane_current_command}}\t#{{pane_start_command}}",
            binding.condition()?
        );
        let output = self
            .run_checked([
                "-N",
                "list-panes",
                "-s",
                "-t",
                &binding.session_id,
                "-F",
                &fields,
            ])
            .await?;
        let changed =
            || TmuxError::target_not_found("Cannot identify one unshared registered pane");
        let mut found = None;
        let number = |v: &str, prefix| {
            v.strip_prefix(prefix)
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        };
        for line in output.lines() {
            let mut parts = line.splitn(8, '\t');
            let [Some("1"), Some(pane), Some(window), Some(pid), Some(dead), Some(linked), Some(current), Some(command)] =
                std::array::from_fn(|_| parts.next())
            else {
                return Err(changed());
            };
            if dead != "0"
                || !launches
                    .iter()
                    .any(|expected| launch_matches(command, expected))
            {
                continue;
            }
            if found.is_some()
                || linked != "0"
                || current != program
                || !number(pane, '%')
                || !number(window, '@')
            {
                return Err(changed());
            }
            found = Some(TmuxLaunchPane {
                binding: binding.clone(),
                pane: pane.into(),
                window: window.into(),
                pid: pid.parse().ok().filter(|v| *v != 0).ok_or_else(changed)?,
                program: program.into(),
                last: output.lines().count() == 1,
            });
        }
        found.ok_or_else(changed)
    }

    /// Revalidate the process and physical container inside tmux. Never
    /// escalate a refused pane close into a window or session close.
    pub async fn kill_bound_launch_pane(&self, proof: &TmuxLaunchPane) -> TmuxResult<bool> {
        self.ensure_mutation_target()?;
        let single = "#{&&:#{==:#{session_windows},1},#{==:#{window_panes},1}}";
        let clauses = [
            proof.binding.condition()?,
            format!("#{{==:#{{pane_id}},{}}}", proof.pane),
            format!("#{{==:#{{window_id}},{}}}", proof.window),
            format!("#{{==:#{{pane_pid}},{}}}", proof.pid),
            format!("#{{==:#{{pane_current_command}},{}}}", proof.program),
            "#{==:#{window_linked},0}".into(),
            "#{==:#{pane_dead},0}".into(),
            format!("#{{==:{single},{}}}", u8::from(proof.last)),
        ];
        let guard = clauses
            .into_iter()
            .reduce(|a, b| format!("#{{&&:{a},{b}}}"))
            .unwrap();
        let gate = self.mutation_gate();
        let _guard = gate.lock().await;
        let result = self
            .run_checked_owned(vec![
                "-N".into(),
                "if-shell".into(),
                "-F".into(),
                "-t".into(),
                proof.pane.clone(),
                guard,
                format!("kill-pane -t '{}'", proof.pane),
                "display-message -p POLAR_LAUNCH_CHANGED".into(),
            ])
            .await?;
        Ok(result.trim() != "POLAR_LAUNCH_CHANGED")
    }
}


