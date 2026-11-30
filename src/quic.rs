//! gost's quic transport (cargo feature "quic"): QUIC v1 with TLS 1.3 and ALPN h3 / quic/v1;
//! every tunnel is one bidirectional stream on a connection shared by a node's tunnels.

pub use imp::*;

#[cfg(feature = "quic")]
mod imp {
    use crate::*;
    use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};

    // as gost: keepalive every 10 s, a silent connection ends after 90 s
    fn transport() -> Arc<quinn::TransportConfig> {
        let mut t = quinn::TransportConfig::default();
        t.keep_alive_interval(Some(Duration::from_secs(10)));
        t.max_idle_timeout(Some(quinn::IdleTimeout::from(quinn::VarInt::from_u32(90_000))));
        t.max_concurrent_bidi_streams(quinn::VarInt::from_u32(crate::mux::MAX_STREAMS as u32));
        t.max_concurrent_uni_streams(quinn::VarInt::from_u32(0));
        Arc::new(t)
    }

    pub type Endpoint = quinn::Endpoint;

    /// The listener's UDP endpoint, with the TLS config `tls::setup_server` made.
    pub fn listen(node: &Node) -> io::Result<Endpoint> {
        let tls = node.server_tls.clone().ok_or_else(|| err("quic needs TLS"))?;
        let crypto = QuicServerConfig::try_from(tls).map_err(|e| err(format!("quic: {e}")))?;
        let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        cfg.transport_config(transport());
        let addr = std::net::ToSocketAddrs::to_socket_addrs(&node.addr)?
            .next()
            .ok_or_else(|| err(format!("{}: no address", node.addr)))?;
        quinn::Endpoint::server(cfg, addr)
    }

    pub async fn serve(ep: Endpoint, node: Arc<Node>, chain: Arc<Vec<Hop>>) {
        let local = ep.local_addr().map(|a| a.ip()).unwrap_or(Ipv4Addr::UNSPECIFIED.into());
        while let Some(inc) = ep.accept().await {
            let peer = inc.remote_address();
            let dropped = || Stats::add(&node.stats.dropped, 1);
            if node.admission.as_ref().is_some_and(|a| !a.admits(peer.ip())) || banned(peer.ip()) {
                inc.ignore();
                dropped();
                continue;
            }
            let Ok(permit) = CONNS.try_acquire() else {
                inc.ignore();
                dropped();
                continue;
            };
            let listener_permit = match &node.limits.conns {
                Some(sem) => match sem.clone().try_acquire_owned() {
                    Ok(p) => Some(p),
                    Err(_) => {
                        inc.ignore();
                        dropped();
                        continue;
                    }
                },
                None => None,
            };
            let (node, chain) = (node.clone(), chain.clone());
            tokio::spawn(async move {
                let _permits = (permit, listener_permit);
                let conn = match inc.accept() {
                    Ok(c) => timeout(HANDSHAKE_TIMEOUT, c).await,
                    Err(e) => return failed(&node, peer, err(format!("quic: {e}"))),
                };
                let conn = match conn {
                    Ok(Ok(c)) => c,
                    Ok(Err(e)) => return failed(&node, peer, err(format!("quic: {e}"))),
                    Err(_) => return failed(&node, peer, err("handshake timed out")),
                };
                let link = (conn.local_ip().unwrap_or(local), peer.ip());
                while let Ok((send, recv)) = conn.accept_bi().await {
                    serve_stream(Box::new(tokio::io::join(recv, send)), peer, link, &node, &chain);
                }
            });
        }
    }

    /// A chain node's QUIC connection, shared by its tunnels.
    #[derive(Default)]
    pub struct Pool(tokio::sync::Mutex<Option<quinn::Connection>>);

    impl std::fmt::Debug for Pool {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("quic::Pool")
        }
    }

    impl Pool {
        /// A new stream on the live connection, or on a new one.
        pub async fn stream(&self, n: &Node) -> io::Result<Stream> {
            let mut g = self.0.lock().await; // one dial at a time, so they share the connection
            let conn = match g.as_ref().filter(|c| c.close_reason().is_none()) {
                Some(c) => c.clone(),
                None => {
                    let c = connect(n).await?;
                    *g = Some(c.clone());
                    c
                }
            };
            drop(g);
            let (send, recv) = timeout(DIAL_TIMEOUT, conn.open_bi())
                .await
                .map_err(|_| err(format!("quic {}: no stream", n.addr)))?
                .map_err(|e| err(format!("quic {}: {e}", n.addr)))?;
            Ok(Box::new(tokio::io::join(recv, send)))
        }
    }

    async fn connect(n: &Node) -> io::Result<quinn::Connection> {
        let e = |e: &dyn std::fmt::Display| err(format!("quic {}: {e}", n.addr));
        let tls = n.client_tls.clone().ok_or_else(|| err("quic needs TLS"))?;
        let crypto = QuicClientConfig::try_from(tls).map_err(|x| e(&x))?;
        let mut cfg = quinn::ClientConfig::new(Arc::new(crypto));
        cfg.transport_config(transport());
        let addrs: Vec<SocketAddr> = timeout(DIAL_TIMEOUT, tokio::net::lookup_host(&n.addr))
            .await
            .map_err(|_| e(&"resolve timed out"))??
            .collect();
        // ponytail: one address, IPv4 first (`localhost` is often ::1 first); no happy eyeballs
        let to = *addrs
            .iter()
            .find(|a| a.is_ipv4())
            .or(addrs.first())
            .ok_or_else(|| e(&"no address"))?;
        let any: IpAddr = match to {
            SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let mut ep = quinn::Endpoint::client(SocketAddr::new(any, 0))?;
        ep.set_default_client_config(cfg);
        let host = split_host_port(&n.addr).map_or("", |(h, _)| h);
        let connecting = ep.connect(to, host).map_err(|x| e(&x))?;
        timeout(DIAL_TIMEOUT, connecting)
            .await
            .map_err(|_| e(&"handshake timed out"))?
            .map_err(|x| e(&x))
    }
}

/// Built without QUIC: no node gets the transport, so nothing here is reached.
#[cfg(not(feature = "quic"))]
mod imp {
    use crate::*;

    pub struct Endpoint(std::convert::Infallible);

    impl Endpoint {
        pub fn local_addr(&self) -> io::Result<SocketAddr> {
            match self.0 {}
        }
    }

    pub fn listen(_: &Node) -> io::Result<Endpoint> {
        Err(err("built without QUIC (cargo feature \"quic\")"))
    }

    pub async fn serve(ep: Endpoint, _: Arc<Node>, _: Arc<Vec<Hop>>) {
        match ep.0 {}
    }

    #[derive(Debug, Default)]
    pub struct Pool;

    impl Pool {
        pub async fn stream(&self, _: &Node) -> io::Result<Stream> {
            Err(err("built without QUIC (cargo feature \"quic\")"))
        }
    }
}
