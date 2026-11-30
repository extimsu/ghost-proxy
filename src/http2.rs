//! gost's h2 / h2c transports (cargo feature "h2"): every tunnel is one HTTP/2 stream on a
//! shared HTTP/2 connection, over TLS (h2) or cleartext with prior knowledge (h2c). The stream
//! is a CONNECT request, or a GET of `path` when the node sets one; a 200 answer opens it.

pub use imp::*;

#[cfg(feature = "h2")]
mod imp {
    use crate::*;
    use ::h2::{RecvStream, SendStream, client::SendRequest};
    use bytes::{Buf, Bytes};
    use http::{Method, Request, Response, StatusCode};
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll, ready};
    use tokio::io::ReadBuf;
    use tokio::sync::mpsc;

    // ponytail: fixed windows, as large as Go's defaults are in practice; tune if memory matters
    const STREAM_WINDOW: u32 = 1 << 20;
    const CONN_WINDOW: u32 = 16 << 20;

    /// One HTTP/2 stream as a byte stream.
    pub struct H2Stream {
        send: SendStream<Bytes>,
        recv: RecvStream,
        buf: Bytes,
    }

    impl AsyncRead for H2Stream {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            while self.buf.is_empty() {
                match ready!(self.recv.poll_data(cx)) {
                    None => return Poll::Ready(Ok(())),
                    Some(Ok(b)) => self.buf = b,
                    // the peer ended the stream without error: an end of file
                    Some(Err(e)) if e.reason() == Some(::h2::Reason::NO_ERROR) => return Poll::Ready(Ok(())),
                    Some(Err(e)) => return Poll::Ready(Err(io::Error::other(e))),
                }
            }
            let n = self.buf.len().min(out.remaining());
            out.put_slice(&self.buf[..n]);
            self.buf.advance(n);
            let _ = self.recv.flow_control().release_capacity(n);
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for H2Stream {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
            if b.is_empty() {
                return Poll::Ready(Ok(0));
            }
            self.send.reserve_capacity(b.len());
            let res = match ready!(self.send.poll_capacity(cx)) {
                Some(Ok(n)) => {
                    let n = n.min(b.len());
                    self.send.send_data(Bytes::copy_from_slice(&b[..n]), false).map(|_| n)
                }
                Some(Err(e)) => Err(e),
                None => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            };
            Poll::Ready(res.map_err(io::Error::other))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(())) // the connection's task writes as soon as data is queued
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            let _ = self.send.send_data(Bytes::new(), true);
            Poll::Ready(Ok(()))
        }
    }

    /// A chain node's HTTP/2 connection, shared by its tunnels.
    #[derive(Default)]
    pub struct Pool(tokio::sync::Mutex<Option<SendRequest<Bytes>>>);

    impl std::fmt::Debug for Pool {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("h2::Pool")
        }
    }

    impl Pool {
        /// A new stream on the live connection, or on one over the connection `dial` makes.
        pub async fn stream<F: Future<Output = io::Result<Stream>>>(
            &self,
            dial: impl FnOnce() -> F,
            n: &Node,
        ) -> io::Result<H2Stream> {
            let mut g = self.0.lock().await; // one dial at a time, so they share the connection
            let live = match g.clone() {
                Some(c) => c.ready().await.ok(),
                None => None,
            };
            let client = match live {
                Some(c) => c,
                None => {
                    let (c, conn) = ::h2::client::Builder::new()
                        .initial_window_size(STREAM_WINDOW)
                        .initial_connection_window_size(CONN_WINDOW)
                        .handshake(dial().await?)
                        .await
                        .map_err(|e| err(format!("h2 {}: {e}", n.addr)))?;
                    tokio::spawn(conn);
                    c
                }
            };
            *g = Some(client.clone());
            drop(g);
            open(client, n).await
        }
    }

    async fn open(client: SendRequest<Bytes>, n: &Node) -> io::Result<H2Stream> {
        let e = |e: ::h2::Error| err(format!("h2 {}: {e}", n.addr));
        let authority = n.ws_host.as_deref().unwrap_or(&n.addr);
        let req = match path(n) {
            Some(p) => {
                let scheme = if n.tls { "https" } else { "http" };
                Request::get(format!("{scheme}://{authority}{p}"))
            }
            None => Request::builder().method(Method::CONNECT).uri(authority),
        };
        let req = req.body(()).map_err(|x| err(format!("h2 {}: {x}", n.addr)))?;
        let mut client = client.ready().await.map_err(e)?;
        let (resp, send) = client.send_request(req, false).map_err(e)?;
        let resp = timeout(DIAL_TIMEOUT, resp)
            .await
            .map_err(|_| err(format!("h2 {}: no answer", n.addr)))?
            .map_err(e)?;
        if resp.status() != StatusCode::OK {
            return Err(err(format!("h2 {}: tunnel refused: {}", n.addr, resp.status())));
        }
        Ok(H2Stream {
            send,
            recv: resp.into_body(),
            buf: Bytes::new(),
        })
    }

    /// The `path` a node sets: tunnels are then GET requests of it rather than CONNECT.
    fn path(n: &Node) -> Option<&str> {
        n.keys.contains(&"path").then_some(n.ws_path.as_str())
    }

    /// Serve HTTP/2 on an accepted connection; its tunnels come out of the receiver.
    pub fn accept(conn: Stream, node: &Node) -> mpsc::Receiver<H2Stream> {
        let want = path(node).map(str::to_string);
        let (tx, rx) = mpsc::channel(16);
        tokio::spawn(async move {
            let h = ::h2::server::Builder::new()
                .initial_window_size(STREAM_WINDOW)
                .initial_connection_window_size(CONN_WINDOW)
                .max_concurrent_streams(crate::mux::MAX_STREAMS as u32)
                .handshake::<_, Bytes>(conn);
            let Ok(Ok(mut conn)) = timeout(HANDSHAKE_TIMEOUT, h).await else {
                return;
            };
            while let Some(Ok((req, mut respond))) = conn.accept().await {
                // as gost: with a path, any request for exactly it; without, CONNECT only
                let ok = match &want {
                    Some(p) => req.uri().path_and_query().is_some_and(|q| q.as_str() == p),
                    None => req.method() == Method::CONNECT,
                };
                let status = if ok { StatusCode::OK } else { StatusCode::BAD_REQUEST };
                let resp = Response::builder().status(status).body(()).expect("valid response");
                let Ok(send) = respond.send_response(resp, !ok) else {
                    continue;
                };
                if ok {
                    let s = H2Stream {
                        send,
                        recv: req.into_body(),
                        buf: Bytes::new(),
                    };
                    if tx.send(s).await.is_err() {
                        break;
                    }
                }
            }
            // keep the open streams going until they end
            let _ = std::future::poll_fn(|cx| conn.poll_closed(cx)).await;
        });
        rx
    }
}

/// Built without HTTP/2: no node gets the transport, so nothing here is reached.
#[cfg(not(feature = "h2"))]
mod imp {
    use crate::*;
    use std::future::Future;

    #[derive(Debug, Default)]
    pub struct Pool {
        _none: (),
    }
    pub type H2Stream = Stream;

    impl Pool {
        pub async fn stream<F: Future<Output = io::Result<Stream>>>(
            &self,
            _: impl FnOnce() -> F,
            _: &Node,
        ) -> io::Result<H2Stream> {
            Err(err("built without HTTP/2 (cargo feature \"h2\")"))
        }
    }

    pub fn accept(_: Stream, _: &Node) -> tokio::sync::mpsc::Receiver<H2Stream> {
        tokio::sync::mpsc::channel(1).1
    }
}
