//! The owner must keep the peer connection alive and detach the channel
//! exclusively, including its buffered-amount-low callback.
use crate::BoxIo;
use futures_util::task::AtomicWaker;
use std::{
    io,
    num::NonZeroUsize,
    pin::Pin,
    sync::Arc,
    task::{ready, Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use webrtc_data::{
    data_channel::{DataChannel, PollDataChannel},
    message::message_channel_open::ChannelType,
};

pub fn from_detached(
    channel: Arc<DataChannel>,
    read_capacity: NonZeroUsize,
    max_write: NonZeroUsize,
) -> io::Result<BoxIo> {
    let chunk = max_write.get();
    if channel.config.channel_type != ChannelType::Reliable
        || chunk > read_capacity.get()
        || (channel.config.max_message_size != 0
            && chunk > channel.config.max_message_size as usize)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "requires an ordered reliable channel and compatible message limits",
        ));
    }
    let low = chunk.checked_mul(4).ok_or(io::ErrorKind::InvalidInput)?;
    let writer = Arc::new(AtomicWaker::new());
    let wake = writer.clone();
    channel.set_buffered_amount_low_threshold(low);
    channel.on_buffered_amount_low(Box::new(move || {
        wake.wake();
        Box::pin(async {})
    }));
    let mut inner = PollDataChannel::new(channel);
    inner.set_read_buf_capacity(read_capacity.get());
    Ok(Box::new(Tunnel {
        inner,
        writer,
        chunk,
        low,
    }))
}

struct Tunnel {
    inner: PollDataChannel,
    writer: Arc<AtomicWaker>,
    chunk: usize,
    low: usize,
}
// The peer can still own the detached DataChannel after this reader is
// gone. Reset this stream so its remote role can be leased again, without
// closing the SCTP association shared by other roles.
impl Drop for Tunnel {
    fn drop(&mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let channel = self.inner.clone_inner();
            runtime.spawn(async move {
                let _ = channel.close().await;
            });
        }
    }
}
impl AsyncRead for Tunnel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}
impl AsyncWrite for Tunnel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        ready!(self.as_mut().poll_flush(cx))?;
        if self.inner.buffered_amount() > self.low {
            self.writer.register(cx.waker());
            if self.inner.buffered_amount() > self.low {
                return Poll::Pending;
            }
        }
        let n = buf.len().min(self.chunk);
        Pin::new(&mut self.inner).poll_write(cx, &buf[..n])
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_flush(cx))?;
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
