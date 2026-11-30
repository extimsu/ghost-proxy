//! sshd:// (cargo feature "ssh"): port forwarding over SSH, as gost's sshd and OpenSSH do it.
//! A listener is an SSH server whose direct-tcpip channels are the proxy connections; a chain
//! node opens a direct-tcpip channel to the next hop or the target, on an SSH connection its
//! tunnels share. Any SSH server that allows TCP forwarding can be a chain node.

pub use imp::*;

#[cfg(feature = "ssh")]
mod imp {
    use crate::*;
    use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
    use russh::{ChannelOpenFailure, MethodKind, MethodSet, client, server};
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::ReadBuf;

    /// An sshd node's keys, loaded from its parameters by `setup`.
    pub struct Keys {
        key: Option<Arc<PrivateKey>>, // privateKeyFile: the listener's host key, a chain node's user key
        authorized: Vec<PublicKey>,   // listener: authorizedKeys
        host: HostCheck,              // chain node: how the server's key is checked
    }

    impl std::fmt::Debug for Keys {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("ssh::Keys")
        }
    }

    enum HostCheck {
        Insecure,
        Key(PublicKey),
        Fingerprint(String),
        KnownHosts(std::path::PathBuf),
    }

    fn home(path: &str) -> std::path::PathBuf {
        match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
            (Some(rest), Some(h)) => std::path::Path::new(&h).join(rest),
            _ => path.into(),
        }
    }

    /// `%XX` escapes decoded, as gost reads a URL's hostKey= (`+` stays `+` here).
    fn unescape(v: &str) -> String {
        let (b, mut out) = (v.as_bytes(), Vec::with_capacity(v.len()));
        let mut i = 0;
        while i < b.len() {
            let hex = b
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
            match (b[i], hex) {
                (b'%', Some(x)) => {
                    out.push(x);
                    i += 3;
                }
                (c, _) => {
                    out.push(c);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Load the files an sshd listener (`listener`) or chain node names.
    pub fn setup(n: &mut Node, listener: bool) -> Result<(), String> {
        let get = |k: &str| n.params.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
        let key = match get("privateKeyFile") {
            Some(f) => Some(Arc::new(
                russh::keys::load_secret_key(home(&f), get("passphrase").as_deref())
                    .map_err(|e| format!("privateKeyFile {f}: {e}"))?,
            )),
            None => None,
        };
        let mut authorized = Vec::new();
        if let Some(f) = get("authorizedKeys") {
            let text = std::fs::read_to_string(home(&f)).map_err(|e| format!("authorizedKeys {f}: {e}"))?;
            for e in russh::keys::ssh_key::AuthorizedKeys::new(&text) {
                authorized.push(e.map_err(|e| format!("authorizedKeys {f}: {e}"))?.public_key().clone());
            }
        }
        let host = match (
            get("insecureSkipHostKeyVerify").as_deref(),
            get("hostKey").map(|k| unescape(&k)),
            get("hostKeyFile"),
        ) {
            (Some(v), ..) if parse_bool(v)? => HostCheck::Insecure,
            (_, Some(k), _) if k.starts_with("SHA256:") => HostCheck::Fingerprint(k),
            (_, Some(k), _) => HostCheck::Key(PublicKey::from_openssh(&k).map_err(|e| format!("hostKey: {e}"))?),
            (_, None, Some(f)) => HostCheck::KnownHosts(home(&f)),
            (_, None, None) => HostCheck::KnownHosts(home("~/.ssh/known_hosts")),
        };
        if listener && key.is_none() {
            return Err(format!("sshd://{} needs privateKeyFile= (its SSH host key)", n.addr));
        }
        if !listener && n.auth.is_none() {
            return Err(format!(
                "sshd://{} needs user@ (with :password or privateKeyFile=)",
                n.addr
            ));
        }
        n.ssh = Some(Arc::new(Keys { key, authorized, host }));
        Ok(())
    }

    // ---------- chain node ----------

    pub struct Client {
        keys: Arc<Keys>,
        addr: String,
    }

    impl client::Handler for Client {
        type Error = russh::Error;

        async fn check_server_key(&mut self, k: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
            let key = match k {
                PublicKeyOrCertificate::PublicKey { key, .. } => key,
                PublicKeyOrCertificate::Certificate(_) => return Ok(matches!(self.keys.host, HostCheck::Insecure)),
            };
            let ok = match &self.keys.host {
                HostCheck::Insecure => true,
                HostCheck::Key(k) => k.key_data() == key.key_data(),
                HostCheck::Fingerprint(f) => key.fingerprint(HashAlg::Sha256).to_string() == *f,
                HostCheck::KnownHosts(path) => {
                    let (host, port) = split_host_port(&self.addr).unwrap_or((&self.addr, 22));
                    russh::keys::check_known_hosts_path(host, port, key, path).unwrap_or(false)
                }
            };
            if !ok {
                log!(
                    "sshd {}: unknown host key {} (set hostKey=, hostKeyFile= or insecureSkipHostKeyVerify=true)",
                    self.addr,
                    key.fingerprint(HashAlg::Sha256)
                );
            }
            Ok(ok)
        }
    }

    type Conn = client::Handle<Client>;

    async fn login(n: &Node, s: Stream) -> io::Result<Conn> {
        let e = |x: &dyn std::fmt::Display| err(format!("sshd {}: {x}", n.addr));
        let keys = n.ssh.clone().ok_or_else(|| e(&"not set up"))?;
        let cfg = Arc::new(client::Config {
            keepalive_interval: Some(Duration::from_secs(30)),
            inactivity_timeout: None,
            ..Default::default()
        });
        let handler = Client {
            keys: keys.clone(),
            addr: n.addr.clone(),
        };
        let mut h = timeout(DIAL_TIMEOUT, client::connect_stream(cfg, s, handler))
            .await
            .map_err(|_| e(&"handshake timed out"))?
            .map_err(|x| e(&x))?;
        let (user, pass) = n.auth.clone().unwrap_or_default();
        let mut ok = false;
        if let Some(k) = &keys.key {
            let hash = match k.algorithm().is_rsa() {
                true => h.best_supported_rsa_hash().await.map_err(|x| e(&x))?.flatten(),
                false => None,
            };
            let key = PrivateKeyWithHashAlg::new(k.clone(), hash);
            ok = h.authenticate_publickey(&user, key).await.map_err(|x| e(&x))?.success();
        }
        if !ok && !pass.is_empty() {
            ok = h
                .authenticate_password(&user, &pass)
                .await
                .map_err(|x| e(&x))?
                .success();
        }
        match ok {
            true => Ok(h),
            false => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("sshd {}: authentication failed", n.addr),
            )),
        }
    }

    async fn open(h: &Conn, n: &Node, next: &str) -> io::Result<russh::ChannelStream<client::Msg>> {
        let (host, port) = split_host_port(next).ok_or_else(|| err(format!("bad address {next}")))?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        match timeout(
            DIAL_TIMEOUT,
            h.channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0),
        )
        .await
        {
            Ok(Ok(c)) => Ok(c.into_stream()),
            Ok(Err(russh::Error::ChannelOpenFailure(why))) => Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!("sshd {}: {next}: {why:?}", n.addr),
            )),
            Ok(Err(x)) => Err(err(format!("sshd {}: {x}", n.addr))),
            Err(_) => Err(err(format!("sshd {}: {next}: timed out", n.addr))),
        }
    }

    /// A chain node's SSH connection, shared by its tunnels.
    #[derive(Default)]
    pub struct Pool(tokio::sync::Mutex<Option<Arc<Conn>>>);

    impl std::fmt::Debug for Pool {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("ssh::Pool")
        }
    }

    /// A channel to `next` through sshd node `n`: on its shared connection when it is the first
    /// hop, else on a connection of its own over `prev`, kept for as long as the channel.
    pub async fn channel(n: &Node, prev: Option<Stream>, next: &str) -> io::Result<Stream> {
        if let Some(p) = prev {
            let h = Arc::new(login(n, p).await?);
            let s = open(&h, n, next).await?;
            return Ok(Box::new(Keep { s, _conn: h }));
        }
        let mut g = n.ssh_conn.0.lock().await; // one login at a time, so they share the connection
        let h = match g.as_ref().filter(|h| !h.is_closed()) {
            Some(h) => h.clone(),
            None => {
                let h = Arc::new(login(n, Box::new(connect(&n.addr).await?)).await?);
                *g = Some(h.clone());
                h
            }
        };
        drop(g);
        Ok(Box::new(Keep {
            s: open(&h, n, next).await?,
            _conn: h,
        }))
    }

    /// A channel and the connection it runs on.
    struct Keep<S> {
        s: S,
        _conn: Arc<Conn>,
    }

    impl<S: AsyncRead + Unpin> AsyncRead for Keep<S> {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.s).poll_read(cx, b)
        }
    }

    impl<S: AsyncWrite + Unpin> AsyncWrite for Keep<S> {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.s).poll_write(cx, b)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.s).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.s).poll_shutdown(cx)
        }
    }

    // ---------- listener ----------

    struct Server {
        node: Arc<Node>,
        chain: Arc<Vec<Hop>>,
        peer: SocketAddr,
        user: Arc<Mutex<Option<String>>>,
        slot: Option<HandshakeSlot>,
    }

    impl Server {
        fn accept(&mut self, user: &str) -> server::Auth {
            *lock(&self.user) = Some(user.to_string());
            self.slot = None; // logged in: the handshake is over
            server::Auth::Accept
        }

        fn reject(&self) -> server::Auth {
            Stats::add(&self.node.stats.auth_fails, 1);
            record_fail(self.peer.ip());
            server::Auth::Reject {
                proceed_with_methods: None,
                partial_success: false,
            }
        }

        fn authorized(&self, key: &PublicKey) -> bool {
            let keys = self.node.ssh.as_ref().map_or(&[][..], |k| &k.authorized[..]);
            keys.iter().any(|k| k.key_data() == key.key_data())
        }
    }

    impl server::Handler for Server {
        type Error = russh::Error;

        async fn auth_password(&mut self, user: &str, password: &str) -> Result<server::Auth, Self::Error> {
            if banned(self.peer.ip()) {
                return Ok(self.reject());
            }
            match self.node.user_by_password(user.as_bytes(), password.as_bytes()) {
                Some(u) => {
                    let u = u.to_string();
                    Ok(self.accept(&u))
                }
                None => Ok(self.reject()),
            }
        }

        async fn auth_publickey_offered(
            &mut self,
            _: &str,
            key: server::PublicKeyOffer<'_>,
        ) -> Result<server::Auth, Self::Error> {
            Ok(match self.authorized(key.public_key) {
                true => server::Auth::Accept,
                false => server::Auth::Reject {
                    proceed_with_methods: None,
                    partial_success: false,
                },
            })
        }

        async fn auth_publickey(
            &mut self,
            user: &str,
            key: server::VerifiedPublicKey<'_>,
        ) -> Result<server::Auth, Self::Error> {
            match self.authorized(key.public_key) && !banned(self.peer.ip()) {
                true => Ok(self.accept(user)),
                false => Ok(self.reject()),
            }
        }

        async fn channel_open_direct_tcpip(
            &mut self,
            channel: russh::Channel<server::Msg>,
            host: &str,
            port: u32,
            _: &str,
            _: u32,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            let user = lock(&self.user).clone();
            let (Some(user), Ok(port)) = (user, u16::try_from(port)) else {
                reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
                return Ok(());
            };
            let Ok(permit) = CONNS.try_acquire() else {
                Stats::add(&self.node.stats.dropped, 1);
                reply.reject(ChannelOpenFailure::ResourceShortage).await;
                return Ok(());
            };
            let target = match host.contains(':') {
                true => format!("[{host}]:{port}"),
                false => format!("{host}:{port}"),
            };
            let (node, chain, peer) = (self.node.clone(), self.chain.clone(), self.peer);
            tokio::spawn(async move {
                let _permit = permit;
                let upstream = match timeout(DIAL_TIMEOUT, dial(&chain, &target, &node.policy)).await {
                    Ok(Ok(u)) => u,
                    Ok(Err(e)) => {
                        reply.reject(ChannelOpenFailure::ConnectFailed).await;
                        return failed(&node, peer, e);
                    }
                    Err(_) => {
                        reply.reject(ChannelOpenFailure::ConnectFailed).await;
                        return failed(&node, peer, err(format!("{target}: timed out")));
                    }
                };
                reply.accept().await;
                let s = crate::server::Session {
                    client: Box::new(channel.into_stream()),
                    upstream: Upstream::Tcp(upstream),
                    target,
                    user: Some(user),
                };
                run(s, peer, &node).await;
            });
            Ok(())
        }
    }

    /// One SSH client of an sshd:// listener, until it disconnects.
    pub async fn serve(c: Stream, peer: SocketAddr, node: &Arc<Node>, chain: &Arc<Vec<Hop>>, slot: HandshakeSlot) {
        let keys = node.ssh.clone().expect("set by setup");
        let mut methods = Vec::new();
        if !node.users.is_empty() {
            methods.push(MethodKind::Password);
        }
        if !keys.authorized.is_empty() {
            methods.push(MethodKind::PublicKey);
        }
        let cfg = Arc::new(server::Config {
            keys: keys.key.iter().map(|k| (**k).clone()).collect(),
            methods: MethodSet::from(&methods[..]),
            auth_rejection_time: Duration::from_secs(1),
            auth_rejection_time_initial: Some(Duration::ZERO),
            inactivity_timeout: None,
            keepalive_interval: Some(Duration::from_secs(30)),
            ..Default::default()
        });
        let user = Arc::new(Mutex::new(None));
        let handler = Server {
            node: node.clone(),
            chain: chain.clone(),
            peer,
            user: user.clone(),
            slot: Some(slot),
        };
        let running = match timeout(HANDSHAKE_TIMEOUT, server::run_stream(cfg, c, handler)).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return failed(node, peer, err(format!("sshd: {e}"))),
            Err(_) => return failed(node, peer, err("handshake timed out")),
        };
        // a client that does not log in in time is dropped
        let h = running.handle();
        let login = async {
            tokio::time::sleep(HANDSHAKE_TIMEOUT).await;
            if lock(&user).is_none() {
                let _ = h
                    .disconnect(
                        russh::Disconnect::ByApplication,
                        "login timed out".into(),
                        String::new(),
                    )
                    .await;
                failed(node, peer, err("sshd: login timed out"));
            }
            std::future::pending::<()>().await
        };
        tokio::select! {
            _ = running => {}
            _ = login => {}
        }
    }
}

/// Built without SSH: no node gets the scheme, so nothing here is reached.
#[cfg(not(feature = "ssh"))]
mod imp {
    use crate::*;

    #[derive(Debug)]
    pub struct Keys;

    #[derive(Debug, Default)]
    pub struct Pool;

    pub fn setup(_: &mut Node, _: bool) -> Result<(), String> {
        Err("built without SSH (cargo feature \"ssh\")".into())
    }

    pub async fn channel(_: &Node, _: Option<Stream>, _: &str) -> io::Result<Stream> {
        Err(err("built without SSH (cargo feature \"ssh\")"))
    }

    pub async fn serve(_: Stream, _: SocketAddr, _: &Arc<Node>, _: &Arc<Vec<Hop>>, _: HandshakeSlot) {}
}
