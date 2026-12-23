//! One read-only tmux inspection per target and active transport. Setup
//! always probes again and never runs on a different connection.
use super::{tmux_bundle, SshConnectionLease, SshConnectionManager, State, TmuxClient};
use anyhow::{Context, Result};
use polar_station_protocol::TmuxSetupV1;
use polar_tmux_core::TmuxEnvironment;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{Mutex, OnceCell};

const RECOMMENDED: &str = "next-3.9";

async fn probe(client: &TmuxClient) -> Result<(TmuxEnvironment, String)> {
    let script = format!("{}\nstation_probe", client.environment_script());
    // Automatic checks must not execute login profile hooks.
    let query = async {
        if matches!(client.target(), polar_tmux_core::TmuxTarget::Local) {
            let mut shell = tokio::process::Command::new("/bin/sh");
            shell.args(["-c", &script]);
            super::super::target_directory::output(&mut shell).await
        } else {
            super::super::target_directory::client_output(client, &script).await
        }
    };
    let raw = tokio::time::timeout(Duration::from_secs(2), query)
        .await
        .context("tmux inspection timed out")??;
    let output = String::from_utf8(raw)?;
    let facts = TmuxEnvironment::parse(&output, RECOMMENDED)
        .context("Cannot read tmux settings on this machine")?;
    Ok((facts, output))
}

type Inspection = (State, Option<TmuxSetupV1>);
fn status(facts: &TmuxEnvironment) -> Inspection {
    let state = if facts.installed.is_some() {
        State::Available
    } else {
        State::Missing
    };
    let advisory = if facts.needs_setup() {
        TmuxSetupV1::NeedsSetup
    } else if facts.pending_switch {
        TmuxSetupV1::PendingSwitch
    } else {
        TmuxSetupV1::Ready
    };
    (state, Some(advisory))
}

#[derive(PartialEq, Eq)]
struct Scope {
    configuration: u64,
    transport: Option<polar_ssh::SshTransportGeneration>,
}
struct Entry {
    scope: Scope,
    result: Arc<OnceCell<Inspection>>,
    warmed: Option<tokio::time::Instant>,
}
#[derive(Default)]
pub(in crate::services) struct TmuxChecks(Mutex<HashMap<String, Entry>>);

impl TmuxChecks {
    pub(in crate::services) async fn invalidate(&self, id: &str) {
        self.0.lock().await.remove(id);
    }

    pub(in crate::services) async fn inspect(
        &self,
        client: &TmuxClient,
        id: &str,
        configuration: u64,
        lease: Option<&SshConnectionLease>,
        warm: bool,
        force: bool,
    ) -> Inspection {
        let scope = Scope {
            configuration,
            transport: lease.map(SshConnectionLease::transport_generation),
        };
        let cell = {
            let mut cache = self.0.lock().await;
            let entry = cache.entry(id.to_owned()).or_insert_with(|| Entry {
                scope: Scope {
                    configuration,
                    transport: None,
                },
                result: Arc::default(),
                warmed: None,
            });
            // Only a recent connection probe may satisfy the first New request.
            // Explicit Diagnostics and post-setup reads must see live changes.
            let fresh = !force
                && entry
                    .warmed
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
            if entry.scope != scope || (entry.result.initialized() && !fresh) {
                entry.scope = scope;
                entry.result = Arc::default();
            }
            entry.warmed = warm.then(tokio::time::Instant::now);
            entry.result.clone()
        };
        *cell
            .get_or_init(|| async {
                probe(client)
                    .await
                    .map(|(facts, _)| status(&facts))
                    .unwrap_or((State::Unavailable, None))
            })
            .await
    }
}

pub(super) async fn prepare(
    client: &TmuxClient,
    ssh: Option<(&SshConnectionManager, &SshConnectionLease)>,
) -> Result<String> {
    let (facts, expected) = probe(client).await?;
    let archive = if facts.upgrade || facts.installed.is_none() {
        tmux_bundle::stage(client, ssh).await?
    } else {
        String::new()
    };
    Ok(interactive(client, &facts, &expected, &archive))
}

fn interactive(
    client: &TmuxClient,
    facts: &TmuxEnvironment,
    expected: &str,
    archive: &str,
) -> String {
    let yes = |value: bool| if value { "yes" } else { "no" };
    format!(
        r#"set -eu
{archive}
{environment}
{installer}
station_expected={expected}
station_version={RECOMMENDED}
station_disk={installed}
station_server={server}
station_live={live}
station_switch_only={switch_only}
station_pending={pending}
station_restart_after_upgrade={server_upgrade}
station_sessions={sessions}
station_lines={lines}
station_custom={custom}
station_mouse={mouse}
station_upgrade={upgrade}
{setup}
"#,
        environment = client.environment_script(),
        installer = include_str!("install_tmux.sh"),
        expected = polar_ssh::quote_posix(expected.trim_end()),
        installed = facts.installed.as_deref().unwrap_or("missing"),
        server = facts.server.as_deref().unwrap_or("none"),
        live = yes(facts.server.is_some()),
        switch_only = yes(facts.pending_switch && !facts.needs_setup()),
        pending = yes(facts.pending_switch),
        server_upgrade = yes(facts.server_below_recommended),
        sessions = facts.sessions,
        lines = facts
            .lines
            .map(|n| n.to_string())
            .unwrap_or_else(|| "mixed".into()),
        custom = yes(facts.custom),
        mouse = if facts.mouse { "on" } else { "off" },
        upgrade = yes(facts.upgrade || facts.installed.is_none()),
        setup = include_str!("setup_tmux.sh")
    )
}


