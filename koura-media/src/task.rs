#[cfg(feature = "tokio")]
use std::{
    fmt,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

#[cfg(feature = "tokio")]
use crate::error::{MediaError, Result};

/// Future returned by awaiting any `koura-media` request builder on a Tokio runtime.
///
/// Internally delegates blocking `FFmpeg` / SILK work to [`tokio::task::spawn_blocking`].
#[cfg(feature = "tokio")]
#[must_use = "futures do nothing unless you `.await` or poll them"]
pub struct MediaFuture<T>(tokio::task::JoinHandle<Result<T>>);

#[cfg(feature = "tokio")]
impl<T> fmt::Debug for MediaFuture<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaFuture").finish_non_exhaustive()
    }
}

#[cfg(feature = "tokio")]
impl<T> Future for MediaFuture<T> {
    type Output = Result<T>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match Pin::new(&mut self.0).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(result)) => Poll::Ready(result),
            Poll::Ready(Err(join_err)) => Poll::Ready(Err(MediaError::TaskJoin(join_err))),
        }
    }
}

#[cfg(feature = "tokio")]
pub(crate) fn spawn_blocking<F, T>(f: F) -> MediaFuture<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    MediaFuture(tokio::task::spawn_blocking(f))
}
