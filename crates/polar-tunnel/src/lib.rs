//! Adapters for reliable, ordered carriers. Authentication belongs to the caller.
use tokio::io::{AsyncRead, AsyncWrite};

pub trait TunnelIo: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> TunnelIo for T {}
pub type BoxIo = Box<dyn TunnelIo>;

#[cfg(feature = "wss")]
pub mod wss;

#[cfg(feature = "rtc")]
pub mod rtc;
