//! Delivery uses only the published upload and the original Codex receipt ledger.
use super::{confirmation, lookup, Session, SqliteFileUploads, UNAVAILABLE};
use crate::services::codex_control::CodexControlService;
use polar_station_protocol::{
    CodexApiV1, CodexCommandV1, CodexRequestEnvelopeV1, CodexResultV1,
    CodexSubmissionStatusV1 as Status, PROTOCOL_VERSION,
};

struct Delivery<'a> {
    control: &'a CodexControlService,
    session: &'a Session,
    intent: &'a str,
}

impl Delivery<'_> {
    async fn request(&self, command: CodexCommandV1) -> Result<Option<Status>, ()> {
        let response = self
            .control
            .dispatch(
                "station-file-upload",
                true,
                CodexRequestEnvelopeV1 {
                    protocol_version: PROTOCOL_VERSION,
                    api: CodexApiV1::CodexV1,
                    request_id: polar_identity::generation::new_uuid_v4().to_string(),
                    owner_host_id: self.session.owner_host_id.clone(),
                    command,
                },
            )
            .await;
        match response.result {
            CodexResultV1::Receipt { receipt: Some(row) } if row.intent_id == self.intent => {
                Ok(Some(row.status))
            }
            CodexResultV1::Receipt { receipt: None } => Ok(None),
            _ => Err(()),
        }
    }

    async fn send(&self, text: &str) -> Option<Status> {
        self.request(CodexCommandV1::SubmitThreadText {
            endpoint_id: self.session.endpoint_id.clone(),
            thread_id: self.session.session_id.clone(),
            intent_id: self.intent.into(),
            text: text.into(),
        })
        .await
        .ok()
        .flatten()
    }
}

pub(super) async fn send_initial(
    store: &SqliteFileUploads,
    id: &str,
    control: &CodexControlService,
) -> Result<(), &'static str> {
    deliver(store, id, control, Action::Initial).await
}

pub(super) async fn retry(
    store: &SqliteFileUploads,
    id: &str,
    rejected_intent: Option<&str>,
    control: &CodexControlService,
) -> Result<(), &'static str> {
    deliver(store, id, control, Action::Retry(rejected_intent)).await
}

enum Action<'a> {
    Initial,
    Retry(Option<&'a str>),
}

async fn deliver(
    store: &SqliteFileUploads,
    id: &str,
    control: &CodexControlService,
    action: Action<'_>,
) -> Result<(), &'static str> {
    let (source, record) = lookup(store, id)?;
    if record.phase != "published" {
        return Ok(());
    }
    let mut saved = confirmation(&record)?;
    if let Some(reference) = source.history.as_ref().and_then(|m|m.route.as_ref()).and_then(|r|r.terminal.as_ref()) {
        // A terminal has no receipt ledger. Never replay an uncertain write.
        if !matches!(action, Action::Initial) || record.notification.as_deref()!=Some("pending") {
            return Ok(());
        }
        let serialized=record.confirmation.as_deref().ok_or(UNAVAILABLE)?;
        let text=saved.notification.as_deref().ok_or(UNAVAILABLE)?;
        let network=control.network.as_ref().ok_or(UNAVAILABLE)?;
        let lifecycle=control.lifecycle.get().ok_or(UNAVAILABLE)?;
        let target=network.targets.get(&reference.target_id).ok_or(UNAVAILABLE)?;
        if !store.claim_terminal_notification(id,serialized).map_err(|_|UNAVAILABLE)? {return Ok(())}
        if lifecycle.send_bound_text(&network.targets,&target,&network.ssh,reference,text,true).await.is_ok(){
            store.notification(id,serialized,"accepted").map_err(|_|UNAVAILABLE)?;
        }
        return Ok(());
    }
    let (Some(session), Some(text)) = (source.session.as_ref(), saved.notification.as_deref())
    else {
        return Ok(());
    };
    let mut serialized = record.confirmation.ok_or(UNAVAILABLE)?;
    let status = record.notification.as_deref();
    let intent = saved.notification_intent.as_deref().unwrap_or(id);
    let delivery = Delivery {
        control,
        session,
        intent,
    };
    let result = match (action, status) {
        (Action::Initial, Some("pending")) if saved.notification_intent.is_none() => {
            delivery.send(text).await
        }
        (Action::Retry(Some(previous)), Some("rejected")) if previous == intent => {
            // A rejected receipt is terminal. A click authorizes one replacement
            // for that specific rejection, even across simultaneous clients.
            let next = polar_identity::generation::new_uuid_v7().to_string();
            saved.notification_intent = Some(next.clone());
            let replacement = serde_json::to_string(&saved).map_err(|_| UNAVAILABLE)?;
            if !store
                .retry_rejected_notification(id, &serialized, replacement.clone())
                .map_err(|_| UNAVAILABLE)?
            {
                return Ok(());
            }
            serialized = replacement;
            Delivery {
                control,
                session,
                intent: &next,
            }
            .send(text)
            .await
        }
        (Action::Retry(None), Some("pending" | "unknown")) => {
            match delivery
                .request(CodexCommandV1::GetReceipt {
                    intent_id: intent.into(),
                })
                .await
            {
                Ok(None | Some(Status::Received)) if status == Some("pending") && source.history.is_none() => {
                    delivery.send(text).await
                }
                Ok(receipt) => receipt,
                Err(()) => return Ok(()),
            }
        }
        _ => return Ok(()),
    };
    let state = match result {
        Some(Status::Accepted) => "accepted",
        Some(Status::Rejected) => "rejected",
        Some(Status::Unknown) => "unknown",
        Some(Status::Submitting | Status::Received) | None => return Ok(()),
    };
    store
        .notification(id, &serialized, state)
        .map_err(|_| UNAVAILABLE)
}
