//! Private, opt-in Worker. The existing Host listener owns this task and all
//! negotiated peers. Losing a signaling socket does not stop an active peer.
use super::*;
use managed::{RtcAcceptor, RtcPending};
use polar_station_client::pairing_frames::rendezvous::{Endpoint, Frame, Socket};
use std::collections::HashMap;
use tokio::{sync::oneshot, task::JoinSet};

pub(super) async fn configure(access: &Arc<MobileAccess>) {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let dir = std::path::PathBuf::from(home).join(".config/polar-station");
    let value = match tokio::fs::read_to_string(dir.join("rendezvous")).await {
        Ok(value) => value,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(_) => {
            tracing::warn!("Station Worker configuration unreadable");
            return;
        }
    };
    let Ok(endpoint) = Endpoint::public(value.trim()) else {
        tracing::warn!("Invalid Station Worker domain");
        return;
    };
    let id = access.node_id.clone();
    let written = tokio::task::spawn_blocking(move || -> Result<()> {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        writeln!(file, "{id}")?;
        file.persist(dir.join("rendezvous-host-id"))?;
        Ok(())
    })
    .await;
    if !matches!(written, Ok(Ok(()))) {
        tracing::warn!("Station Worker public Host ID could not be written");
    }
    let _ = access.rendezvous.set(endpoint);
}

pub(super) async fn run(access: Arc<MobileAccess>, mut ready: Option<oneshot::Sender<()>>) {
    let Some(endpoint) = access.rendezvous.get() else {
        return;
    };
    let mut sessions = JoinSet::new();
    let mut failures = 0usize;
    loop {
        let started = Instant::now();
        let result = timeout(
            HANDSHAKE_DURATION,
            endpoint.connect(&access.signer, &access.node_id, None),
        )
        .await;
        if let Ok(Ok(mut socket)) = result {
            tracing::info!("Station Worker connected");
            if let Some(ready) = ready.take() {
                let _ = ready.send(());
            }
            let _ = serve(&access, endpoint, &mut socket, &mut sessions).await;
        }
        if started.elapsed() > Duration::from_secs(60) {
            failures = 0;
        }
        failures = failures.saturating_add(1);
        let delay = polar_connect_recovery::Policy::MobileBrowse.delay(failures);
        tracing::warn!(
            retry_seconds = delay.as_secs(),
            "Station Worker unavailable, direct access remains active"
        );
        while sessions.try_join_next().is_some() {}
        tokio::time::sleep(delay).await;
    }
}

async fn serve(
    access: &Arc<MobileAccess>,
    endpoint: &Endpoint,
    wire: &mut Socket,
    sessions: &mut JoinSet<()>,
) -> Result<()> {
    let mut pending: HashMap<Uuid, (Instant, RtcPending)> = HashMap::new();
    loop {
        let deadline = pending.values().map(|(d, _)| *d).min();
        let frame = tokio::select! {
            Some(_)=sessions.join_next()=>continue,
            _=async{if let Some(d)=deadline{tokio::time::sleep_until(d).await}},if deadline.is_some()=>{
                pending.retain(|_,(until,_)|*until>Instant::now());
                continue;
            }
            frame=wire.read()=>frame?,
        };
        let (id, response) = match frame {
            Frame::Begin {
                id: Some(id),
                node: Some(device),
                offer: Some(offer),
                nonce,
            } => {
                let result = async {
                    ensure!(pending.len() < 4 && !pending.contains_key(&id), "Busy");
                    let grants = access.stores.grants.clone();
                    let cert = tokio::task::spawn_blocking(move || {
                        grants.active_certificate(offer.to_string(), device, now_ms())
                    })
                    .await??
                    .context("No active pairing")?;
                    let (signal, attempt) = RtcAcceptor::new(access).challenge(cert, nonce).await?;
                    pending.insert(id, (Instant::now() + Duration::from_secs(20), attempt));
                    Ok::<_, anyhow::Error>(Frame::Challenge {
                        id: Some(id),
                        signal,
                        ice: vec![],
                    })
                }
                .await;
                (id, result)
            }
            Frame::Offer {
                id: Some(id),
                signal,
                ice,
            } => {
                let result = async {
                    let (_, attempt) = pending.remove(&id).context("No pending exchange")?;
                    let until = signal.context.expires_ms;
                    ensure!(until > now_ms(), "Expired exchange");
                    let (signal, session) = attempt
                        .accept(signal, endpoint.settings(), endpoint.ice(ice)?)
                        .await?;
                    sessions.spawn(session.hold(access.clone()));
                    Ok::<_, anyhow::Error>(Frame::Answer {
                        id: Some(id),
                        signal,
                    })
                }
                .await;
                (id, result)
            }
            _ => anyhow::bail!("Invalid Worker message"),
        };
        timeout(
            HANDSHAKE_DURATION,
            wire.send(&response.unwrap_or(Frame::Reject { id })),
        )
        .await??;
    }
}
