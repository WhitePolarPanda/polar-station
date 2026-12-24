//! A numeric basename is only a reason to check a known Claude conversation.
//! Never infer an agent from an arbitrary Shell, or ship process arguments to the Host.
use super::pane_recovery::check;
use super::*;
use polar_station_protocol::TmuxPane;

pub(super) const UNVERIFIED: &str =
    "Could not verify the original Claude Session. Check Sessions before trying again.";
pub(super) const DIFFERENT: &str = "This terminal was started with another Claude Session ID";

pub(super) fn candidate(kind: SessionKind, command: &str) -> bool {
    if kind != SessionKind::ClaudePlane || command.len() > 32 {
        return false;
    }
    let mut parts = command.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
}

// Results belong to this observation only. Never cache a PID across operations.
#[derive(Default)]
pub(super) struct Checks {
    requests: BTreeMap<u32, (String, String)>,
}

impl Checks {
    pub(super) fn add(&mut self, pid: u32, command: &str, original: &str) {
        if pid != 0
            && candidate(SessionKind::ClaudePlane, command)
            && uuid::Uuid::parse_str(original).is_ok_and(|u| u.to_string() == original)
        {
            self.requests
                .insert(pid, (command.to_owned(), original.to_owned()));
        }
    }

    pub(super) async fn run(
        mut self,
        client: &TmuxClient,
    ) -> Result<BTreeMap<u32, Option<String>>> {
        let mut result = BTreeMap::new();
        if self.requests.is_empty() {
            return Ok(result);
        }
        let pids = self
            .requests
            .keys()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let rows = self
            .requests
            .iter()
            .map(|(pid, (version, id))| format!("{pid}:{version}:{id}"))
            .collect::<Vec<_>>()
            .join(" ");
        let script = format!(
            "export station_agent=claude station_pids={pids} station_native={}\n{}",
            shell_quote(&rows),
            include_str!("foreground_thread.sh")
        );
        let output = crate::services::target_directory::client_output(client, &script)
            .await
            .map_err(|_| check(UNVERIFIED))?;
        for line in std::str::from_utf8(&output)
            .map_err(|_| check(UNVERIFIED))?
            .lines()
        {
            let (pid, verdict) = line.split_once(' ').ok_or_else(|| check(UNVERIFIED))?;
            let pid = pid.parse::<u32>().map_err(|_| check(UNVERIFIED))?;
            let (_, original) = self
                .requests
                .remove(&pid)
                .ok_or_else(|| check(UNVERIFIED))?;
            let verified = match verdict {
                "exact" => Some(original),
                "different" => None,
                _ => return Err(check(UNVERIFIED).into()),
            };
            result.insert(pid, verified);
        }
        Ok(result)
    }
}

pub(super) async fn verify(
    client: &TmuxClient,
    pid: Option<u32>,
    command: &str,
    original: &str,
) -> Result<()> {
    let pid = pid.ok_or_else(|| check(UNVERIFIED))?;
    let mut checks = Checks::default();
    checks.add(pid, command, original);
    match checks.run(client).await?.get(&pid) {
        Some(Some(_)) => Ok(()),
        Some(None) => Err(check(DIFFERENT).into()),
        None => Err(check(UNVERIFIED).into()),
    }
}

pub(super) async fn running(
    client: &TmuxClient,
    pane: &TmuxPane,
    kind: SessionKind,
    original: Option<&str>,
) -> Result<bool> {
    if pane.dead {
        return Ok(false);
    }
    if candidate(kind, &pane.current_command) {
        verify(
            client,
            pane.pid,
            &pane.current_command,
            original.ok_or_else(|| check(UNVERIFIED))?,
        )
        .await?;
        return Ok(true);
    }
    Ok(pane_recovery::running(kind, &pane.current_command))
}

impl TargetObservation {
    pub(super) fn active_pid(&self, id: &str) -> Option<u32> {
        self.panes
            .get(id)?
            .iter()
            .find(|p| p.window_active && p.active && !p.dead)?
            .pid
    }

    pub(super) async fn verify_native(
        &self,
        client: &TmuxClient,
        id: &str,
        command: &str,
        original: &str,
    ) -> Result<()> {
        let pid = if let Some(pid) = self.active_pid(id) {
            pid
        } else {
            // Immediate creation publishes the command before the catalog has pane details.
            let expected = SessionLifecycle::binding_from_snapshot(self, None, id)?
                .ok_or_else(|| check(UNVERIFIED))?;
            let (binding, pane, _) = client.observe_session_pane(id, None).await?;
            if binding != expected || pane.dead || pane.current_command != command {
                return Err(check(UNVERIFIED).into());
            }
            pane.pid.ok_or_else(|| check(UNVERIFIED))?
        };
        verify(client, Some(pid), command, original).await
    }
}
