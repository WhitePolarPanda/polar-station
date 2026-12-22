#[cfg(feature = "bot-api")]
mod bot_api;
mod client;
mod config;
mod runtime;

#[cfg(feature = "bot-api")]
pub use bot_api::{TelegramApiFailure, TelegramBotApiBot, TelegramBotApiClient};
pub use client::{
    build_client_from_env, BoxedTelegramClient, TelegramBotRuntimeView,
    TelegramClient,
};
pub use config::{TelegramClientProvider, TelegramProviderBotConfig, TelegramProviderConfig};
pub use runtime::{
    TelegramAttachmentPayload, TelegramDownloadedFile, TelegramInboundAttachment,
    TelegramInboundEnvelope, TelegramInboundMessage, TelegramMessageMetadata,
    TelegramOutboundDocument, TelegramOutboundMessage, TelegramOutboundPhoto,
    TelegramProviderUpdate, TelegramSentMessage, TelegramTypingAction, TelegramUpdateBatch,
};
