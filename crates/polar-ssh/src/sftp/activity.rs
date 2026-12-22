//! russh-sftp 2.4 pipelines writes without request timers. A lost reply can
//! block both copy and shutdown. Observe only this subsystem, never the SSH
//! master or unrelated terminal traffic.
use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::watch,
};

pub(super) struct Activity(watch::Receiver<()>);

struct Observed<S> {
    inner: S,
    replies: Option<watch::Sender<()>>,
}

impl Activity {
    pub(super) fn observe<S: AsyncRead + AsyncWrite + Unpin>(
        inner: S,
    ) -> (Self, impl AsyncRead + AsyncWrite + Unpin) {
        let (tx, rx) = watch::channel(());
        (
            Self(rx),
            Observed {
                inner,
                replies: Some(tx),
            },
        )
    }

    pub(super) async fn run<T>(
        &self,
        operation: impl Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        let mut replies = self.0.clone();
        replies.mark_unchanged();
        let idle = Duration::from_secs(russh_sftp::client::Config::default().request_timeout_secs);
        tokio::pin!(operation);
        loop {
            tokio::select! {
                biased;
                result = &mut operation => return result,
                progress = tokio::time::timeout(idle, replies.changed()) => match progress {
                    Ok(Ok(())) => (),
                    Ok(Err(_)) => return Err(io::ErrorKind::BrokenPipe.into()),
                    Err(_) => return Err(io::ErrorKind::TimedOut.into()),
                }
            }
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Observed<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let capacity = buf.remaining();
        let result = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(read) = &result {
            if read.is_err() || (capacity > 0 && buf.filled().len() == before) {
                self.replies.take();
            } else if let Some(tx) = &self.replies {
                tx.send_replace(());
            }
        }
        result
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Observed<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write(cx, buf);
        if matches!(result, Poll::Ready(Err(_))) {
            self.replies.take();
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
