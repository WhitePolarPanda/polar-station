#[cfg(target_os = "linux")]
use super::linux::listen;
#[cfg(target_os = "macos")]
use super::macos::listen;
use super::*;
use std::{os::fd::AsRawFd, time::Duration};
use tokio::io::unix::AsyncFd;

pub(super) async fn run(tx: Publisher) {
    let (paths, events) = watch::channel(());
    tokio::select! {
        _=tx.0.closed()=>{},
        _=listen(tx.clone(),paths)=>{
            // Keep the source open after loss of both native subscriptions.
            // Unavailable monitoring cannot prove an offline or suspended state.
            tx.0.send_modify(|s| {
                s.network = None;
                s.offline = false;
                s.suspended = false;
                s.path_revision = s.path_revision.wrapping_add(1);
            });
            tx.0.closed().await;
        },
        _=coalesce(&tx,events)=>{},
    }
}

async fn coalesce(tx: &Publisher, mut changes: watch::Receiver<()>) {
    while changes.changed().await.is_ok() {
        // Fixed leading window. A busy router must not postpone wake indefinitely.
        tokio::time::sleep(Duration::from_millis(150)).await;
        changes.borrow_and_update();
        tx.refresh();
    }
    // An observer that failed to start cannot prove any host offline.
    tx.0.send_modify(|s| {
        s.network = None;
        s.offline = false;
        s.path_revision += 1;
    });
    std::future::pending::<()>().await;
}

pub(super) async fn routes(
    tx: &Publisher,
    socket: io::Result<OwnedFd>,
    changes: watch::Sender<()>,
) {
    let Ok(fd) = socket else { return };
    // SAFETY: OwnedFd is exclusively moved into the registration.
    let Ok(socket) = (unsafe { AsyncFd::register(fd) }) else {
        return;
    };
    tx.refresh_path(true);
    let mut buf = [0_u8; 8192];
    while let Ok(mut ready) = socket.readable().await {
        let result = ready.try_io(|fd| {
            // SAFETY: fd is live and buf is writable for exactly its length.
            let n = unsafe {
                libc::recv(
                    fd.as_raw_fd(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if n < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        });
        match result {
            Err(_) => continue,
            Ok(Err(e)) if e.raw_os_error() == Some(libc::ENOBUFS) => {}
            Ok(Err(_) | Ok(0)) => return,
            Ok(Ok(_n)) =>
            {
                #[cfg(target_os = "macos")]
                if !super::darwin::darwin_route_buffer_contains_change(&buf[.._n]) {
                    continue;
                }
            }
        }
        changes.send_replace(());
    }
}


