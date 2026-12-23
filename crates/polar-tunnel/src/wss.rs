//! Turn one upgraded WebSocket into a binary stream. Set frame and message
//! limits at the handshake. TLS and subprotocol selection stay with the owner.
use crate::{BoxIo, TunnelIo};
use bytes::Bytes;
use futures_util::{Sink, Stream};
use std::{
    io,
    num::NonZeroUsize,
    pin::Pin,
    task::{ready, Context, Poll, Waker},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_tungstenite::{
    tungstenite::{Error, Message},
    WebSocketStream,
};
use tokio_util::io::StreamReader;

pub fn from_upgraded<S: TunnelIo>(
    socket: WebSocketStream<S>,
    max_write: NonZeroUsize,
) -> io::Result<BoxIo> {
    Ok(Box::new(adapt(socket, max_write)))
}

/// Borrow the socket when the caller owns a connection with a Drop guard.
/// The owner must discard the socket after this transfer.
pub fn borrow_upgraded<S: TunnelIo>(
    socket: &mut WebSocketStream<S>,
    max_write: NonZeroUsize,
) -> impl AsyncRead + AsyncWrite + Unpin + Send + '_ {
    adapt(socket, max_write)
}

trait Socket: Stream<Item = Result<Message, Error>> + Sink<Message, Error = Error> + Unpin {}
impl<S: TunnelIo> Socket for WebSocketStream<S> {}
impl<S: TunnelIo> Socket for &mut WebSocketStream<S> {}

fn adapt<S: Socket>(socket: S, max_write: NonZeroUsize) -> Tunnel<S> {
    let frames = Frames {
        socket,
        dirty: false,
        closed: false,
        reader: None,
    };
    Tunnel {
        input: StreamReader::new(frames),
        max_write: max_write.get(),
    }
}

struct Frames<S> {
    socket: S,
    dirty: bool,
    closed: bool,
    reader: Option<Waker>,
}

fn error(e: Error) -> io::Error {
    match e {
        Error::Io(e) => e,
        Error::AlreadyClosed | Error::ConnectionClosed => io::ErrorKind::BrokenPipe.into(),
        _ => io::Error::new(io::ErrorKind::InvalidData, e),
    }
}

impl<S: Socket> Frames<S> {
    fn flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.dirty {
            ready!(Pin::new(&mut self.socket).poll_flush(cx)).map_err(error)?;
            self.dirty = false;
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: Socket> Stream for Frames<S> {
    type Item = io::Result<Bytes>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.reader = Some(cx.waker().clone());
        loop {
            // Keep reading even if the other side is simultaneously blocked writing.
            if let Poll::Ready(Err(e)) = self.flush(cx) {
                self.closed = true;
                self.dirty = false;
                return Poll::Ready(Some(Err(e)));
            }
            if self.closed {
                return Poll::Ready(None);
            }
            match ready!(Pin::new(&mut self.socket).poll_next(cx)) {
                Some(Ok(Message::Binary(v))) if !v.is_empty() => {
                    return Poll::Ready(Some(Ok(v.into())))
                }
                Some(Ok(Message::Ping(_))) => self.dirty = true, // tungstenite queues the pong
                Some(Ok(Message::Pong(_) | Message::Binary(_))) => continue,
                Some(Ok(Message::Close(_))) => {
                    self.closed = true;
                    self.dirty = true;
                }
                None => {
                    self.closed = true;
                }
                other => {
                    self.closed = true;
                    return Poll::Ready(Some(Err(match other {
                        Some(Err(e)) => error(e),
                        _ => io::Error::new(
                            io::ErrorKind::InvalidData,
                            "expected binary WebSocket data",
                        ),
                    })));
                }
            }
        }
    }
}

struct Tunnel<S> {
    input: StreamReader<Frames<S>, Bytes>,
    max_write: usize,
}

impl<S: Socket> AsyncRead for Tunnel<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.input).poll_read(cx, buf)
    }
}
impl<S: Socket> AsyncWrite for Tunnel<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let n = data.len().min(self.max_write);
        if n == 0 {
            return Poll::Ready(Ok(0));
        }
        let frames = self.input.get_mut();
        if frames.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        ready!(frames.flush(cx))?;
        let mut ws = Pin::new(&mut frames.socket);
        ready!(ws.as_mut().poll_ready(cx)).map_err(error)?;
        ws.start_send(Message::Binary(data[..n].to_vec()))
            .map_err(error)?;
        frames.dirty = true;
        // Some clients split the stream and await a response immediately after
        // write_all. Let the pending reader finish a backpressured final flush.
        match frames.flush(cx) {
            Poll::Ready(result) => result?,
            Poll::Pending => {
                if let Some(reader) = frames.reader.take() {
                    reader.wake()
                }
            }
        }
        Poll::Ready(Ok(n))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.input.get_mut().flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let frames = self.input.get_mut();
        ready!(frames.flush(cx))?;
        Pin::new(&mut frames.socket).poll_close(cx).map_err(error)
    }
}
