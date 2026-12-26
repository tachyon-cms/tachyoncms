//! Serving the API on a TCP listener, with a send timeout: a client that takes none of an
//! answer's bytes for that long is cut off. The time limit ends when the headers are sent,
//! and an answer's in-flight slot is held until its body is (M12), so without this a client
//! that stops reading would hold the slot, and the body's memory, for as long as it liked.
//! It's a stall timeout, not a total, like nginx's `send_timeout`: a download that keeps
//! moving at any normal speed is never cut off. Two limits follow. The server sees progress
//! only when the kernel reports the socket writable, so a reader taking a few hundred bytes a
//! second can still be cut off; and a client that drains one segment just inside every
//! timeout keeps its slot, bounded by `anonymous_in_flight`.
//!
//! HTTP/1.1 only. Over h2c a client that sends no WINDOW_UPDATE stalls its streams while the
//! socket stays writable, so no write ever waits and the timeout never fires; browsers never
//! speak h2c, and proxies talk HTTP/1.1 upstream by default.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::serve::Listener;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::Sleep;
use tower::{Layer, ServiceExt};

/// Serves `app` over HTTP/1.1 on `listener` until `shutdown` resolves, then waits for open
/// connections to finish, as `axum::serve` with `ConnectInfo<SocketAddr>` and graceful
/// shutdown does. Cuts off a client that takes none of an answer for `send_timeout`.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    send_timeout: Duration,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    serve_with(listener, app, send_timeout, HEAD_TIMEOUT, shutdown).await
}

/// How long a connection may take to send a request's head, and how long it may sit idle
/// between requests. Without it a client trickling a head holds a socket for good, and one
/// with half a head sent holds up graceful shutdown for good.
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);

/// `serve`, with the head timeout as given.
async fn serve_with(
    mut listener: TcpListener,
    app: Router,
    send_timeout: Duration,
    head_timeout: Duration,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    // axum's own shutdown: dropping `signal_rx` tells every connection to finish, and each
    // connection holds a `close_rx` until it has.
    let (signal_tx, signal_rx) = watch::channel(());
    tokio::spawn(async move {
        shutdown.await;
        drop(signal_rx);
    });
    let (close_tx, close_rx) = watch::channel(());
    loop {
        let (io, peer): (_, SocketAddr) = tokio::select! {
            conn = Listener::accept(&mut listener) => conn,
            () = signal_tx.closed() => break,
        };
        let io = TokioIo::new(Stalling {
            io,
            after: send_timeout,
            stalled: None,
        });
        let app = axum::Extension(ConnectInfo(peer))
            .layer(app.clone())
            .map_request(|req: Request<Incoming>| req.map(Body::new));
        let service = TowerToHyperService::new(app);
        let signal_tx = signal_tx.clone();
        let close_rx = close_rx.clone();
        tokio::spawn(async move {
            let conn = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(head_timeout)
                .serve_connection(io, service)
                .with_upgrades();
            let mut conn = std::pin::pin!(conn);
            let mut closing = std::pin::pin!(signal_tx.closed());
            let mut asked = false;
            loop {
                tokio::select! {
                    result = conn.as_mut() => {
                        if let Err(e) = result {
                            tracing::trace!("connection ended: {e}");
                        }
                        break;
                    }
                    () = &mut closing, if !asked => {
                        asked = true;
                        conn.as_mut().graceful_shutdown();
                    }
                }
            }
            drop(close_rx);
        });
    }
    drop(close_rx);
    drop(listener);
    close_tx.closed().await;
    Ok(())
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
    use axum::body::Bytes;
    use axum::routing::get;
    use std::convert::Infallible;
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
    async fn handlers_get_the_peer_address() {
        let app = Router::new().route(
            "/",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(
            listener,
            app,
            Duration::from_secs(5),
            std::future::pending(),
        ));
        let got = tokio::task::spawn_blocking(move || {
            let mut got = String::new();
            get_root(addr).read_to_string(&mut got).unwrap();
            got
        })
        .await
        .unwrap();
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        assert!(got.ends_with("\r\n\r\n127.0.0.1"), "{got}");
    }

    #[tokio::test]
    async fn shutdown_lets_an_open_answer_finish_then_returns() {
        let (reached, mut arrived) = tokio::sync::mpsc::channel::<()>(1);
        let app = Router::new().route(
            "/",
            get(move || async move {
                reached.send(()).await.unwrap();
                tokio::time::sleep(Duration::from_millis(300)).await;
                "done"
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let served = tokio::spawn(serve(listener, app, Duration::from_secs(5), async {
            let _ = stopped.await;
        }));
        let client = tokio::task::spawn_blocking(move || {
            let mut got = String::new();
            get_root(addr).read_to_string(&mut got).unwrap();
            got
        });
        // Shut down only once the answer is underway.
        arrived.recv().await.unwrap();
        stop.send(()).unwrap();
        let got = client.await.unwrap();
        assert!(got.ends_with("done"), "{got}");
        tokio::time::timeout(Duration::from_secs(10), served)
            .await
            .expect("serve never returned")
            .unwrap()
            .unwrap();
    }

    /// A server with a 300 ms head timeout, stopped by the returned sender.
    async fn heads_server() -> (
        SocketAddr,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<io::Result<()>>,
    ) {
        let app = Router::new().route("/", get(|| async { "ok" }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let served = tokio::spawn(serve_with(
            listener,
            app,
            Duration::from_secs(5),
            Duration::from_millis(300),
            async {
                let _ = stopped.await;
            },
        ));
        (addr, stop, served)
    }

    /// Connects and sends half a request head, then nothing.
    fn half_a_head(addr: SocketAddr) -> std::net::TcpStream {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nho").unwrap();
        s
    }

    #[tokio::test]
    async fn a_client_that_stops_mid_head_is_closed_after_the_head_timeout() {
        let (addr, _stop, _served) = heads_server().await;
        let closed = tokio::task::spawn_blocking(move || {
            let mut s = half_a_head(addr);
            s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            let start = std::time::Instant::now();
            let mut got = Vec::new();
            // Closed: EOF, or a reset; a read timeout means it was never closed.
            let gone = match s.read_to_end(&mut got) {
                Ok(_) => true,
                Err(e) => !matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ),
            };
            (gone, start.elapsed())
        })
        .await
        .unwrap();
        assert!(closed.0, "never closed");
        assert!(closed.1 < Duration::from_secs(10), "{:?}", closed.1);
    }

    #[tokio::test]
    async fn shutdown_finishes_with_half_a_head_open() {
        let (addr, stop, served) = heads_server().await;
        let client = tokio::task::spawn_blocking(move || half_a_head(addr))
            .await
            .unwrap();
        // Let the server read the bytes, so the connection isn't idle when shutdown starts.
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), served)
            .await
            .expect("shutdown waited on half a head")
            .unwrap()
            .unwrap();
        drop(client);
    }

    #[tokio::test]
    async fn an_h2c_client_never_gets_http2() {
        let (addr, _dropped) = server(1, Duration::from_secs(5)).await;
        let got = tokio::task::spawn_blocking(move || {
            let mut s = std::net::TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            // The prior-knowledge preface, then an empty SETTINGS frame.
            s.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0")
                .unwrap();
            let mut got = Vec::new();
            let _ = s.read_to_end(&mut got);
            got
        })
        .await
        .unwrap();
        // An h2 server's first frame is its SETTINGS: type 4 in the fourth byte.
        assert!(
            got.is_empty() || got.starts_with(b"HTTP/1.1 "),
            "{:?}",
            String::from_utf8_lossy(&got[..got.len().min(64)])
        );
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
        // 8 MiB, read in sips over longer than the timeout through a 64 KiB receive buffer,
        // so the server's writes wait on the reader even on Linux's large loopback buffers.
        let chunks = 128;
        let (addr, _dropped) = server(chunks, Duration::from_millis(300)).await;
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(64 * 1024).unwrap();
        let client = socket.connect(addr).await.unwrap().into_std().unwrap();
        client.set_nonblocking(false).unwrap();
        let got = tokio::task::spawn_blocking(move || {
            let mut client = client;
            client
                .write_all(b"GET / HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
                .unwrap();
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
