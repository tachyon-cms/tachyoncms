//! Serving the API on a TCP listener, with a send timeout: a client that takes none of an
//! answer's bytes for that long is cut off. The time limit ends when the headers are sent,
//! and an answer's in-flight slot is held until its body is (M12), so without this a client
//! that stops reading would hold the slot, and the body's memory, for as long as it liked.
//! It's a stall timeout, not a total: a big download on a slow line keeps going as long as
//! some of it gets through.

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::serve::{IncomingStream, Listener};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Sleep;
use tower::Layer;

/// Serves `app` on `listener` until `shutdown` resolves, as `axum::serve` with the peer's
/// address as `ConnectInfo<SocketAddr>` does, and cuts off a client that takes none of an
/// answer for `send_timeout`.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    send_timeout: Duration,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let listener = Stalls {
        inner: listener,
        after: send_timeout,
    };
    // What `into_make_service_with_connect_info` does, which only takes axum's own listeners.
    let make = tower::service_fn(move |incoming: IncomingStream<'_, Stalls>| {
        let app = axum::Extension(ConnectInfo(*incoming.remote_addr())).layer(app.clone());
        async move { Ok::<_, Infallible>(app) }
    });
    axum::serve(listener, make)
        .with_graceful_shutdown(shutdown)
        .await
}

/// A TCP listener whose connections give up on a stalled write.
struct Stalls {
    inner: TcpListener,
    after: Duration,
}

impl Listener for Stalls {
    type Io = Stalling<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, addr) = Listener::accept(&mut self.inner).await;
        (
            Stalling {
                io,
                after: self.after,
                stalled: None,
            },
            addr,
        )
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// A connection whose writes fail once one has made no progress for `after`. Reads pass
/// through: an idle keep-alive connection waits on a read, and the time limit covers a
/// request body.
struct Stalling<T> {
    io: T,
    after: Duration,
    /// Since the first write that couldn't go out; cleared by any progress.
    stalled: Option<Pin<Box<Sleep>>>,
}

impl<T> Stalling<T> {
    fn watch<R>(
        &mut self,
        cx: &mut Context<'_>,
        polled: Poll<io::Result<R>>,
    ) -> Poll<io::Result<R>> {
        if polled.is_ready() {
            self.stalled = None;
            return polled;
        }
        let after = self.after;
        let timer = self
            .stalled
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(after)));
        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the client took none of the answer for too long",
            ))),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Stalling<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Stalling<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.io).poll_write(cx, buf);
        self.watch(cx, polled)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        self.watch(cx, polled)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let polled = Pin::new(&mut self.io).poll_flush(cx);
        self.watch(cx, polled)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let polled = Pin::new(&mut self.io).poll_shutdown(cx);
        self.watch(cx, polled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, Bytes};
    use axum::routing::get;
    use std::io::{Read, Write};
    use std::sync::mpsc;

    const CHUNK: usize = 64 * 1024;

    /// Sends on drop: the answer's body, and the slot it would hold, is gone.
    struct Dropped(mpsc::Sender<()>);

    impl Drop for Dropped {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    /// The API stand-in: `GET /` answers `chunks` of 64 KiB, made as they're asked for, and
    /// says when its body is dropped. Served with `send_timeout`; returns its address.
    async fn server(chunks: usize, send_timeout: Duration) -> (SocketAddr, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let app = Router::new().route(
            "/",
            get(move || {
                let guard = Dropped(tx.clone());
                let body = futures_util::stream::unfold((0, guard), move |(n, guard)| async move {
                    (n < chunks).then(|| {
                        (
                            Ok::<_, Infallible>(Bytes::from(vec![b'x'; CHUNK])),
                            (n + 1, guard),
                        )
                    })
                });
                async move { Body::from_stream(body) }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, app, send_timeout, std::future::pending()));
        (addr, rx)
    }

    fn get_root(addr: SocketAddr) -> std::net::TcpStream {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
            .unwrap();
        s
    }

    #[tokio::test]
    async fn a_client_that_stops_reading_is_cut_off_and_its_answer_dropped() {
        // 4 GiB, far past any socket buffer, made only as it's sent.
        let (addr, dropped) = server(65_536, Duration::from_millis(300)).await;
        let client = get_root(addr);
        let gone = tokio::task::spawn_blocking(move || {
            dropped.recv_timeout(Duration::from_secs(20)).is_ok()
        });
        assert!(gone.await.unwrap(), "the stalled answer was never dropped");
        drop(client);
    }

    #[tokio::test]
    async fn a_slow_reader_that_keeps_reading_gets_the_whole_answer() {
        // 8 MiB, past the socket buffers, read in sips over longer than the timeout.
        let chunks = 128;
        let (addr, _dropped) = server(chunks, Duration::from_millis(300)).await;
        let got = tokio::task::spawn_blocking(move || {
            let mut client = get_root(addr);
            let mut got = Vec::new();
            let mut buf = vec![0; CHUNK];
            let start = std::time::Instant::now();
            loop {
                match client.read(&mut buf).unwrap() {
                    0 => break,
                    n => got.extend_from_slice(&buf[..n]),
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            (got, start.elapsed())
        })
        .await
        .unwrap();
        let (got, took) = got;
        let body = got
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|at| got.len() - at - 4)
            .unwrap();
        // Chunked framing adds a little around each chunk.
        assert!(body >= chunks * CHUNK, "{body} bytes in {took:?}");
        assert!(took > Duration::from_millis(300), "{took:?}");
    }
}
