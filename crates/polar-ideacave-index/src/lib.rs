//! Shared indexing primitives for IDEA-CAVE documents and record streams.
pub mod fulltext;
pub mod identity;

#[cfg(unix)]
pub mod bindings;
#[cfg(unix)]
pub mod projection;
#[cfg(unix)]
pub mod rows;

#[cfg(unix)]
pub mod documents;
