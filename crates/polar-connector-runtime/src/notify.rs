//! Stateless Telegram provider. The caller owns the existing durable ledger,
//! per-Bot lease, credentials and transaction which advances the cursor.
use anyhow::{ensure, Result};
pub use polar_connector_contract::notify::{NotifyReceiptV1, NotifyStatusV1};
use polar_telegram::{
    TelegramApiFailure, TelegramBotApiClient, TelegramOutboundMessage, TelegramUpdateBatch,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TelegramTarget {
    Chat,
    Reply(i32),
    Topic(i64),
}

/// Scope the reply lookup to a provider account AND the chat that received it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TelegramReference {
    pub bot: i64,
    pub chat: i64,
    pub message: i32,
}
impl TelegramReference {
    pub fn new(bot: i64, chat: i64, message: i32) -> Option<Self> {
        (bot > 0 && chat != 0 && message > 0).then_some(Self { bot, chat, message })
    }
}

pub async fn receive(
    client: &TelegramBotApiClient,
    bot: &str,
    offset: Option<u64>,
) -> Result<TelegramUpdateBatch> {
    client.poll_batch(bot, offset, 30).await
}

pub async fn deliver(
    client: &TelegramBotApiClient,
    delivery_id: &str,
    message: TelegramOutboundMessage,
    target: TelegramTarget,
) -> Result<NotifyReceiptV1> {
    ensure!(
        !delivery_id.is_empty() && message.chat_id != 0,
        "Invalid Telegram delivery"
    );
    let chat = message.chat_id;
    let sent = match target {
        TelegramTarget::Chat => client.send_text(message).await?,
        TelegramTarget::Reply(id) => client.send_text_reply(message, Some(id)).await?,
        TelegramTarget::Topic(id) => client.send_text_in_thread(message, id, None).await?,
    };
    ensure!(
        sent.message_id > 0 && sent.chat_id == chat,
        "Incomplete Telegram receipt"
    );
    Ok(NotifyReceiptV1 {
        delivery_id: delivery_id.into(),
        status: NotifyStatusV1::Sent,
        provider_message_id: Some(sent.message_id.to_string()),
    })
}

/// Transport loss and server errors may occur after acceptance. A caller
/// must not schedule them like a definite refusal.
pub fn failure_status(error: &anyhow::Error) -> NotifyStatusV1 {
    match error.downcast_ref::<TelegramApiFailure>() {
        Some(TelegramApiFailure::RateLimited { .. }) => NotifyStatusV1::RateLimited,
        Some(TelegramApiFailure::Rejected { code }) if *code >= 500 => NotifyStatusV1::Unknown,
        Some(_) => NotifyStatusV1::Rejected,
        None => NotifyStatusV1::Unknown,
    }
}


