//! A reader that knows when its last byte came.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::Instant;

/// Notes when a byte last came through `inner`, so that a client in the middle of a long line
/// still counts as alive.
pub(super) struct LastRead<R> {
    inner: R,
    at: Instant,
}

impl<R> LastRead<R> {
    /// Counts from now, as if a byte had just come.
    pub(super) fn new(inner: R) -> Self {
        Self {
            inner,
            at: Instant::now(),
        }
    }

    pub(super) fn at(&self) -> Instant {
        self.at
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for LastRead<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let polled = Pin::new(&mut this.inner).poll_read(context, buf);
        if buf.filled().len() > before {
            this.at = Instant::now();
        }
        polled
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_read_byte_moves_the_time_and_an_empty_read_does_not() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (mut sender, received) = tokio::io::duplex(64);
        let mut reader = LastRead::new(received);
        let created = reader.at();
        let mut buffer = [0; 8];

        tokio::time::advance(Duration::from_secs(5)).await;
        sender.write_all(b"ab").await.unwrap();
        let read = reader.read(&mut buffer).await.unwrap();
        let after_bytes = reader.at();
        tokio::time::advance(Duration::from_secs(5)).await;
        drop(sender);
        let end = reader.read(&mut buffer).await.unwrap();

        assert_eq!(read, 2);
        assert_eq!(after_bytes - created, Duration::from_secs(5));
        assert_eq!(end, 0);
        assert_eq!(reader.at(), after_bytes, "the end of the stream is no byte");
    }
}
