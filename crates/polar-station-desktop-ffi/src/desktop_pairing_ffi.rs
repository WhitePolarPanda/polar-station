use polar_station_client::{
    desktop_pairing::{present, PairingAction},
    session_client::SessionClient,
};
use std::{
    collections::HashMap,
    ffi::{c_char, CString},
    sync::{Mutex, OnceLock},
};
use tokio::sync::watch;

type Actions = Mutex<HashMap<u64, watch::Sender<PairingAction>>>;
static ACTIVE: OnceLock<Actions> = OnceLock::new();
static EXECUTOR: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();

/// The callback runs on a worker. Its JSON pointer expires on return.
#[no_mangle]
pub extern "C" fn polar_station_desktop_pairing_open(
    token: u64,
    event: Option<extern "C" fn(u64, *const c_char)>,
) -> bool {
    let Some(event) = event else {
        return false;
    };
    let Some(executor) = EXECUTOR.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .ok()
    }) else {
        return false;
    };
    let (send, recv) = watch::channel(PairingAction::None);
    let Ok(mut active) = ACTIVE.get_or_init(Actions::default).lock() else {
        return false;
    };
    if active.contains_key(&token) || token == 0 {
        return false;
    }
    active.insert(token, send);
    drop(active);
    executor.spawn(async move {
        let publish = |value: serde_json::Value| {
            if let Ok(json) = CString::new(value.to_string()) {
                event(token, json.as_ptr());
            }
        };
        match crate::desktop_client_ffi::selected_backend_socket() {
            Ok(path) => present(SessionClient::new(path, polar_station_client::local_ipc::effective_uid(), None), recv, publish).await,
            Err(_) => publish(serde_json::json!({"phase":"failed","message":"Wait for the Station Host, then generate a new QR."})),
        }
        if let Ok(mut active) = ACTIVE.get_or_init(Actions::default).lock() {
            active.remove(&token);
        }
    });
    true
}

#[no_mangle]
pub extern "C" fn polar_station_desktop_pairing_action(token: u64, action: u8) {
    let action = match action {
        1 => PairingAction::Approve,
        2 => PairingAction::Reject,
        3 => PairingAction::Close,
        _ => return,
    };
    if let Ok(active) = ACTIVE.get_or_init(Actions::default).lock() {
        if let Some(send) = active.get(&token) {
            send.send_if_modified(|current| {
                if *current == PairingAction::Close {
                    return false;
                }
                *current = action;
                true
            });
        }
    }
}
