//! Execute terminal input effects through the existing authenticated Session client.
//! Scheduling belongs to DesktopClient; this adapter owns no queue or UI state.
use crate::session_client::SessionClient;
use polar_station_session::InputRequest as Request;
use polar_station_session::SessionBackend;
use std::path::PathBuf;

pub use polar_station_session::InputJob as DesktopSessionRequest;

pub async fn execute(
    job: DesktopSessionRequest,
    socket_path: PathBuf,
) -> crate::desktop_client::DesktopClientEvent {
    let client = SessionClient::new(socket_path, crate::local_ipc::effective_uid(), None);
    let result: anyhow::Result<serde_json::Value> = async {
        match job.request {
            Request::ResolveInput { input } => {
                input.validate_desktop()?;
                Ok(serde_json::to_value(client.resolve_input(input).await?)?)
            }
            Request::Send { principal, input } => {
                Ok(serde_json::to_value(client.send(&principal, input).await?)?)
            }
            Request::Receipt { principal, input } => Ok(serde_json::to_value(
                client.receipt(&principal, input).await?,
            )?),
        }
    }
    .await;
    match result {
        Ok(value) => crate::desktop_client::DesktopClientEvent::SessionCompleted {
            request_id: job.request_id,
            value: Some(value),
            error: None,
        },
        Err(error) => crate::desktop_client::DesktopClientEvent::SessionCompleted {
            request_id: job.request_id,
            value: None,
            error: Some(format!("{error:#}")),
        },
    }
}


