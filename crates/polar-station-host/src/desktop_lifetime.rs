//! Only an explicitly managed standalone service observes desktop lifetimes.
//! IPC transports may reconnect or switch independently of the owning process.
use polar_station_settings::host_lifetime::HostLifetime;
use std::{io, time::Duration};
use tokio::sync::{oneshot, Notify};

pub(crate) async fn admit(service: &HostLifetime) -> io::Result<bool> {
    if service.paused()? { return Ok(false); }
    if !service.follows_app()? {
        return Ok(true);
    }
    // The private systemd client pulls in its Host before exec. Allow the
    // client to acquire its lease, without opening network or credential stores.
    for _ in 0..50 {
        if service.desktop_present()? {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(service.desktop_present()? || !service.follows_app()?)
}

pub(crate) async fn end(service: Option<HostLifetime>, attached: &Notify) -> io::Result<()> {
    let Some(service) = service else {
        return std::future::pending().await;
    };
    if !service.desktop_present()? && !service.follows_app()? {
        attached.notified().await;
    }
    loop {
        // Never occupy a Tokio worker or hold runtime shutdown open on flock.
        let lease = service.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::Builder::new()
            .name("station-lease".into())
            .spawn(move || {
                let _ = tx.send(lease.wait_for_last_desktop());
            })?;
        if rx.await.map_err(io::Error::other)?? && !service.desktop_present()? {
            return Ok(());
        }
        attached.notified().await;
    }
}
