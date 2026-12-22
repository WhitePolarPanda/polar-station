//! IDEA-CAVE document history and indexes shared by Station and Full.
#![cfg(unix)]
pub mod active_itree;
pub mod compact_documents;
#[allow(dead_code)]
pub mod index;
mod revision_write;
pub mod history {
    pub use super::revision_write::*;
    pub(crate) use super::revision_write::{PreparedRevision, validate_branch};
}

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("IDEA-CAVE: {0}")]
    Model(#[from] polar_ideacave::Error),
    #[error("CAS: {0}")]
    Cas(#[from] polar_cas::Error),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported native execution: {0}")]
    Unsupported(&'static str),
    #[error("native definition has no installed executor: {0}")]
    MissingExecutor(String),
    #[error("invalid runtime request: {0}")]
    Invalid(&'static str),
    #[error("index rebuild required: {0}")]
    RebuildRequired(String),
    #[error("search: {0}")]
    Search(#[from] tantivy::TantivyError),
    #[error("runtime/index conflict")]
    Conflict,
    #[error("runtime resource budget exceeded")]
    Limit,
    #[error("content operation: {0}")]
    Content(String),
}
