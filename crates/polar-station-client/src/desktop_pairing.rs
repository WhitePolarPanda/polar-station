//! Desktop-side pairing invitation and shared native presentation.

use anyhow::ensure;
use polar_station_protocol::{
    mobile_pairing::MobileQrInvitation,
    mobile_wire::{MobileNetworkV1, MobileOwnerRequestV1 as Request, MobileOwnerStatusV1 as Status},
};
use qrcode::{types::Color, EcLevel, QrCode};
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::session_client::SessionClient;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum PairingAction {
    None,
    Approve,
    Reject,
    Close,
}

pub async fn present(
    client: SessionClient,
    mut actions: watch::Receiver<PairingAction>,
    mut publish: impl FnMut(Value),
) {
    if *actions.borrow() == PairingAction::Close {
        return;
    }
    let offer_id = polar_identity::generation::new_uuid_v7();
    let result = async {
        let invitation = MobileQrInvitation::generate(offer_id)?;
        let mut phase = client.mobile_owner(Request::BeginQr { invitation: invitation.encode().to_string() }).await?;
        let Status::Waiting { offer_id: registered, addresses, service_port } = &phase else {
            anyhow::bail!("Station did not register the pairing invitation");
        };
        ensure!(*registered == offer_id, "Station registered a different pairing invitation");
        let invitation = invitation.with_addresses(addresses.clone())?.encode();
        let qr = QrCode::with_error_correction_level(invitation.as_bytes(), EcLevel::M)?;
        let mut instructions = "Open Polar Station on your iPhone and scan this code. It expires after three minutes.".to_owned();
        for address in addresses {
            let label = match address.network { MobileNetworkV1::LocalNetwork => "Local Network", MobileNetworkV1::Tailscale => "Tailscale" };
            instructions.push_str(&format!("\n{label}: {}", address.authority()));
        }
        if *service_port != 0 {
            instructions.push_str(&format!("\nAfter pairing: port {service_port}"));
        }
        let side = qr.width();
        let cells: String = qr.into_colors().into_iter().map(|pixel| {
            if pixel == Color::Dark { '1' } else { '0' }
        }).collect();
        if *actions.borrow() != PairingAction::Close {
            publish(json!({"phase":"qr","side":side,"cells":cells,
                "message": instructions}));
        }
        let mut approved = false;
        loop {
            let action = *actions.borrow_and_update();
            if matches!(action, PairingAction::Close | PairingAction::Reject) {
                break Ok::<_, anyhow::Error>(false);
            }
            if action == PairingAction::Approve && !approved && matches!(phase, Status::ApprovalRequired { .. }) {
                client.mobile_owner(Request::Decide { offer_id, allow: true }).await?;
                approved = true;
                publish(json!({"phase":"activating", "message":"Waiting for the iPhone to connect…"}));
            }
            let next = tokio::select! {
                change = actions.changed() => {
                    if change.is_err() { break Ok(false); }
                    continue;
                }
                reply = client.mobile_owner(Request::Wait { offer_id, after: phase.clone() }) => reply?,
            };
            if next == phase { continue; }
            phase = next;
            match &phase {
                Status::ApprovalRequired { device_name, .. } => publish(json!({
                    "phase":"approval", "message":format!("Allow {device_name} to access this Station?")
                })),
                Status::Approved { .. } => publish(json!({"phase":"activating", "message":"Waiting for the iPhone to connect…"})),
                Status::Activated { .. } => {
                    publish(json!({"phase":"paired", "message":"This iPhone is paired."}));
                    break Ok(true);
                }
                Status::Denied { .. } => break Ok(false),
                _ => anyhow::bail!("Unexpected Station pairing status"),
            }
        }
    }.await;
    if matches!(result, Ok(true)) {
        return;
    }
    let _ = client.mobile_owner(Request::Cancel { offer_id }).await;
    if *actions.borrow() == PairingAction::Close {
        return;
    }
    let message = match result {
        Ok(false) => {
            "This invitation was declined, canceled, or expired. Generate a new QR to try again."
                .into()
        }
        Err(error) => error.to_string(),
        Ok(true) => unreachable!(),
    };
    publish(json!({"phase":"failed", "message":message}));
}


