//! Read-only execution identity on the existing target transport.
//! This does not discover credentials, accept SSH keys or infer identity from addresses.
use anyhow::Result;
use polar_station_protocol::{
    HostExecutionUserV1, HostIdentityObservationV1, HostServerKeyV1, HostSystemIdentityV1,
};
use polar_tmux_core::TmuxClient;
pub(super) async fn read(client: &TmuxClient) -> Result<HostIdentityObservationV1> {
    let bytes = super::target_directory::client_output(client, polar_ssh::execution_identity::SCRIPT).await?;
    let observed_at =
        time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339)?;
    parse(&bytes, observed_at)
}

fn parse(bytes: &[u8], observed_at: String) -> Result<HostIdentityObservationV1> {
    let account = polar_ssh::execution_identity::parse(bytes)?;
    let mut observation = observe_account(Some(account));
    observation.observed_at = Some(observed_at);
    Ok(observation)
}

fn observe_account(account: Option<polar_ssh::ExecutionIdentity>) -> HostIdentityObservationV1 {
    let Some(account) = account else { return HostIdentityObservationV1::default() };
    HostIdentityObservationV1 {
        system: account.system.map(|(kind, value)| HostSystemIdentityV1 { kind, value }),
        user: Some(HostExecutionUserV1 { name: account.username, uid: account.uid }),
        hostname: account.hostname,
        platform: Some(account.platform),
        ..Default::default()
    }
}

pub(super) fn ssh_observation(host: polar_ssh::SshHostIdentity) -> HostIdentityObservationV1 {
    let mut observation = observe_account(host.account);
    if let Some((algorithm, fingerprint)) = host.server_algorithm.zip(host.server_fingerprint) {
        observation.server_keys.push(HostServerKeyV1 { algorithm, fingerprint });
    }
    observation.observed_at = time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).ok();
    observation
}


