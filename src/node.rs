//! Listener and chain node URLs.

use crate::*;

/// What carries the proxy protocol: plain TCP, WebSocket, or multiplexed WebSocket (smux).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Transport {
    #[default]
    Tcp,
    Ws,
    Mws,
    H2, // h2 with TLS, h2c without
    Quic,
    Kcp,
}

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub scheme: String, // base protocol: auto | http | socks5 | tcp | udp | rtcp
    pub tls: bool,
    pub transport: Transport,
    pub ws_path: String,                    // ws: the HTTP path of the WebSocket endpoint
    pub ws_host: Option<String>,            // ws chain node: Host header (default: the node's address)
    pub mux: Arc<crate::mux::Pool>,         // mws chain node: its shared session
    pub h2: Arc<crate::http2::Pool>,        // h2 chain node: its shared connection
    pub quic: Arc<crate::quic::Pool>,       // quic chain node: its shared connection
    pub kcp: Option<crate::kcp::Config>,    // kcp node: its kcp.* settings
    pub ssh: Option<Arc<crate::ssh::Keys>>, // sshd node: its keys, from ssh::setup
    pub ssh_conn: Arc<crate::ssh::Pool>,    // sshd chain node: its shared connection
    pub auth: Option<(String, String)>,     // from the URL; what a chain hop sends
    pub users: Vec<(String, String)>,       // who a listener lets in
    pub tokens: Vec<Option<String>>,        // base64(user:pass) per plain-password user, for HTTP Basic
    pub addr: String,
    pub addrs: Vec<String>,     // -F only: every address of the hop, `addr` is the first
    pub target: Option<String>, // the first of `targets`
    pub targets: Vec<String>,
    pub target_sel: Option<Arc<Selector>>, // which of `targets` to use next
    pub ports: Option<(u16, u16)>,         // listen port range, before expand()
    pub target_ports: Option<(u16, u16)>,  // target port range, before expand()
    pub udp: bool,                         // socks5: UDP ASSOCIATE allowed
    pub bind: bool,                        // socks5: BIND (remote port forwarding) allowed
    pub ttl: Duration,                     // udp://: idle time before a client's session ends
    pub keys: Vec<&'static str>,           // parameters given, for validation
    pub params: Vec<(String, String)>,     // TLS files: cert / key / ca
    pub policy: Policy,
    pub admission: Option<Rules>,
    pub limits: Limits,
    pub strategy: Strategy,
    pub max_fails: u32,
    pub fail_timeout: Duration,
    pub stats: Arc<Stats>,
    pub server_tls: Option<tls::Server>,
    pub client_tls: Option<tls::Client>,
}

/// gost's kcp.* parameters that this transport reads.
pub const KCP_PARAMS: [&str; 7] = [
    "kcp.key",
    "kcp.crypt",
    "kcp.mode",
    "kcp.mtu",
    "kcp.sndwnd",
    "kcp.rcvwnd",
    "kcp.nocomp",
];

impl Node {
    pub fn parse(s: &str) -> Result<Node, String> {
        let (scheme, rest) = s.split_once("://").unwrap_or(("auto", s));
        let scheme = scheme.to_ascii_lowercase();
        // base+transport, as gost: http+tls, socks5+wss; a bare ws:// is auto (listener) / http (-F)
        let (base, transport) = match scheme.as_str() {
            "https" => ("http", "tls"),
            t @ ("ws" | "wss" | "mws" | "mwss" | "h2" | "h2c" | "quic" | "kcp") => ("auto", t),
            s => s.split_once('+').unwrap_or((s, "")),
        };
        let (scheme, transport, tls) = match transport {
            "" => (base, Transport::Tcp, false),
            "tls" => (base, Transport::Tcp, true),
            "ws" => (base, Transport::Ws, false),
            "wss" => (base, Transport::Ws, true),
            "mws" => (base, Transport::Mws, false),
            "mwss" => (base, Transport::Mws, true),
            "h2" if cfg!(feature = "h2") => (base, Transport::H2, true),
            "h2c" if cfg!(feature = "h2") => (base, Transport::H2, false),
            "quic" if cfg!(feature = "quic") => (base, Transport::Quic, true),
            "kcp" if cfg!(feature = "kcp") => (base, Transport::Kcp, false),
            t => {
                return Err(format!(
                    "unknown transport {t:?} in {s:?} (use tls, ws, wss, mws, mwss, h2, h2c, quic or kcp)"
                ));
            }
        };
        let scheme = if scheme == "socks" { "socks5" } else { scheme }.to_string();
        let (auth, hostpart) = match rest.rsplit_once('@') {
            Some((a, h)) => {
                let (u, p) = a.split_once(':').unwrap_or((a, ""));
                if u.len() > 255 || p.len() > 255 {
                    return Err(format!("credentials too long in {s:?}"));
                }
                (Some((u.to_string(), p.to_string())), h)
            }
            None => (None, rest),
        };
        let (hostpart, query) = hostpart.split_once('?').unwrap_or((hostpart, ""));
        let mut n = Node {
            scheme,
            tls,
            transport,
            ws_path: "/ws".into(),
            users: auth.iter().cloned().collect(),
            auth,
            max_fails: 1,
            fail_timeout: Duration::from_secs(30),
            ttl: Duration::from_secs(60),
            ..Default::default()
        };
        let mut allow_local = false;
        for kv in query.split('&').filter(|kv| !kv.is_empty()) {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| format!("bad parameter {kv:?} in {s:?}"))?;
            let bad = |e: String| format!("{k}: {e}");
            let key = match k {
                "certFile" | "cert" => "cert",
                "keyFile" | "key" => "key",
                "caFile" | "ca" => "ca",
                "bypass" => "bypass",
                "admission" => "admission",
                "allowLocal" => "allowLocal",
                "authFile" => "authFile",
                "limiter.in" => "limiter.in",
                "limiter.out" => "limiter.out",
                "limiter.conn.in" => "limiter.conn.in",
                "limiter.conn.out" => "limiter.conn.out",
                "climiter" => "climiter",
                "strategy" => "strategy",
                "maxFails" => "maxFails",
                "failTimeout" => "failTimeout",
                "udp" => "udp",
                "bind" => "bind",
                "ttl" => "ttl",
                "path" | "ws.path" => "path",
                "host" | "ws.host" => "host",
                "privateKeyFile" => "privateKeyFile",
                "passphrase" => "passphrase",
                "authorizedKeys" => "authorizedKeys",
                "hostKey" => "hostKey",
                "hostKeyFile" | "knownHostsFile" => "hostKeyFile",
                "insecureSkipHostKeyVerify" => "insecureSkipHostKeyVerify",
                k if KCP_PARAMS.contains(&k) => KCP_PARAMS[KCP_PARAMS.iter().position(|p| *p == k).expect("listed")],
                _ => return Err(format!("unknown parameter {k:?} in {s:?}")),
            };
            if n.keys.contains(&key) {
                return Err(format!("parameter {k:?} given twice in {s:?}"));
            }
            n.keys.push(key);
            let rate = || parse_size(v).map(|r| Some(Arc::new(Bucket::new(r)))).map_err(bad);
            match key {
                "cert" | "key" | "ca" => n.params.push((key.to_string(), v.to_string())),
                k if k.starts_with("kcp.") => n.params.push((key.to_string(), v.to_string())),
                "privateKeyFile"
                | "passphrase"
                | "authorizedKeys"
                | "hostKey"
                | "hostKeyFile"
                | "insecureSkipHostKeyVerify" => n.params.push((key.to_string(), v.to_string())),
                "bypass" => n.policy.bypass = Some(Rules::parse(v).map_err(bad)?),
                "admission" => n.admission = Some(Rules::parse(v).map_err(bad)?),
                "allowLocal" => allow_local = parse_bool(v).map_err(bad)?,
                "authFile" => n.users.extend(load_users(v).map_err(bad)?),
                "limiter.in" => n.limits.listener_in = rate()?,
                "limiter.out" => n.limits.listener_out = rate()?,
                "limiter.conn.in" => n.limits.conn_in = Some(parse_size(v).map_err(bad)?),
                "limiter.conn.out" => n.limits.conn_out = Some(parse_size(v).map_err(bad)?),
                "climiter" => n.limits.conns = Some(Arc::new(Semaphore::new(positive(v).map_err(bad)?))),
                "strategy" => n.strategy = Strategy::parse(v).map_err(bad)?,
                "maxFails" => n.max_fails = positive(v).map_err(bad)?.min(u32::MAX as usize) as u32,
                "failTimeout" => n.fail_timeout = parse_duration(v).map_err(bad)?,
                "udp" => n.udp = parse_bool(v).map_err(bad)?,
                "bind" => n.bind = parse_bool(v).map_err(bad)?,
                "path" if !v.starts_with('/') => return Err(format!("{k}: must start with /")),
                "path" => n.ws_path = v.to_string(),
                "host" => n.ws_host = Some(v.to_string()),
                _ => n.ttl = parse_duration(v).map_err(bad)?,
            }
        }
        if n.transport == Transport::Kcp {
            n.kcp = Some(crate::kcp::Config::parse(&n.params)?);
        }
        // Proxy clients may not reach the proxy host itself unless allowed.
        n.policy.deny_local = ["auto", "http", "socks5", "sshd"].contains(&n.scheme.as_str()) && !allow_local;
        n.refresh_tokens();
        let (addr, target) = hostpart.split_once('/').unwrap_or((hostpart, ""));
        // a,b,c: several nodes for one chain hop; :8000-8003 a range of listen ports
        for addr in addr.split(',') {
            let addr = match split_range(addr) {
                Some((base, lo, hi)) => {
                    n.ports = Some((lo, hi));
                    format!("{base}:{lo}")
                }
                None => addr.to_string(),
            };
            if split_host_port(&addr).is_none() {
                return Err(format!("invalid host:port in {s:?}"));
            }
            n.addrs.push(match addr.starts_with(':') {
                true => format!("0.0.0.0{addr}"),
                false => addr,
            });
        }
        n.addr = n.addrs[0].clone();
        // forward targets: one, a list (failover / balancing), or a port range
        for t in target.split(',').filter(|t| !t.is_empty()) {
            let t = match split_range(t) {
                Some((base, lo, hi)) => {
                    n.target_ports = Some((lo, hi));
                    format!("{base}:{lo}")
                }
                None => t.to_string(),
            };
            n.targets.push(t);
        }
        n.target = n.targets.first().cloned();
        if n.ports.is_some() && n.addrs.len() > 1 || n.target_ports.is_some() && n.targets.len() > 1 {
            return Err(format!(
                "a port range cannot be combined with a list of addresses in {s:?}"
            ));
        }
        n.target_sel = Some(Arc::new(Selector::new(n.targets.len().max(1), &n)));
        Ok(n)
    }

    /// A listener with a port range becomes one listener per port; the target range, if any,
    /// maps port by port. Limits are shared by all ports of the range.
    pub fn expand(self) -> Result<Vec<Node>, String> {
        let Some((lo, hi)) = self.ports else {
            return match self.target_ports {
                Some(_) => Err(format!(
                    "{}://{}: a target port range needs a listen port range",
                    self.name(),
                    self.addr
                )),
                None => Ok(vec![self]),
            };
        };
        if hi - lo >= MAX_PORT_RANGE {
            return Err(format!("port range {lo}-{hi} is larger than {MAX_PORT_RANGE} ports"));
        }
        if let Some((tlo, thi)) = self.target_ports
            && thi - tlo != hi - lo
        {
            return Err(format!("port ranges {lo}-{hi} and {tlo}-{thi} differ in size"));
        }
        let with_port = |addr: &str, p: u16| {
            addr.rsplit_once(':')
                .map_or(addr.to_string(), |(h, _)| format!("{h}:{p}"))
        };
        Ok((lo..=hi)
            .map(|p| {
                let mut n = Node {
                    addr: with_port(&self.addr, p),
                    ports: None,
                    target_ports: None,
                    stats: Default::default(),
                    ..self.clone()
                };
                n.addrs = vec![n.addr.clone()];
                if let (Some(t), Some((tlo, _))) = (&self.target, self.target_ports) {
                    n.targets = vec![with_port(t, tlo + (p - lo))];
                    n.target = n.targets.first().cloned();
                }
                n.target_sel = Some(Arc::new(Selector::new(n.targets.len().max(1), &n)));
                n
            })
            .collect())
    }

    pub fn name(&self) -> String {
        let t = match (self.transport, self.tls) {
            (Transport::Tcp, false) => "",
            (Transport::Tcp, true) => "tls",
            (Transport::Ws, false) => "ws",
            (Transport::Ws, true) => "wss",
            (Transport::Mws, false) => "mws",
            (Transport::Mws, true) => "mwss",
            (Transport::H2, false) => "h2c",
            (Transport::H2, true) => "h2",
            (Transport::Quic, _) => "quic",
            (Transport::Kcp, _) => "kcp",
        };
        match (self.scheme.as_str(), t) {
            (s, "") => s.into(),
            ("http", "tls") => "https".into(),
            ("auto", t) if t != "tls" => t.into(),
            (s, t) => format!("{s}+{t}"),
        }
    }

    #[cfg_attr(not(feature = "tls"), allow(dead_code))] // only the TLS module reads parameters
    pub fn param(&self, k: &str) -> Option<&str> {
        self.params.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.as_str())
    }

    pub fn refresh_tokens(&mut self) {
        self.tokens = self
            .users
            .iter()
            .map(|(u, p)| (!crate::passwd::is_hash(p)).then(|| base64(format!("{u}:{p}").as_bytes())))
            .collect();
    }

    pub fn auth_token(&self) -> Option<String> {
        self.auth.as_ref().map(|(u, p)| base64(format!("{u}:{p}").as_bytes()))
    }

    /// The user whose HTTP Basic token this is. Every token is compared, so the time taken
    /// does not reveal which (or whether a) user matched.
    pub fn user_by_token(&self, given: &str) -> Option<&str> {
        let mut found = None;
        for (i, t) in self.tokens.iter().enumerate() {
            if t.as_ref().is_some_and(|t| ct_eq(given.as_bytes(), t.as_bytes())) {
                found = Some(i);
            }
        }
        found.map(|i| self.users[i].0.as_str())
    }

    /// The plain-password user with these credentials; constant-time like `user_by_token`.
    /// Hashed users never match here: their hash is not their password.
    pub fn user_by_password(&self, user: &[u8], pass: &[u8]) -> Option<&str> {
        let mut found = None;
        for (i, (u, p)) in self.users.iter().enumerate() {
            if ct_eq(user, u.as_bytes()) & ct_eq(pass, p.as_bytes()) & !crate::passwd::is_hash(p) {
                found = Some(i);
            }
        }
        found.map(|i| self.users[i].0.as_str())
    }

    /// The user with these credentials, plain or hashed (SOCKS5, SSH and HTTP Basic logins).
    pub async fn login(&self, user: &[u8], pass: &[u8]) -> Option<String> {
        if let Some(u) = self.user_by_password(user, pass) {
            return Some(u.to_string());
        }
        // An unknown user still costs an argon2 run when there are hashed users, so that the
        // time taken does not tell which user names exist.
        let mut pick = None;
        for (u, p) in &self.users {
            if crate::passwd::is_hash(p) && (pick.is_none() || u.as_bytes() == user) {
                pick = Some((u, p));
            }
        }
        let (u, h) = pick?;
        let ok = crate::passwd::verify(h, pass).await && u.as_bytes() == user;
        ok.then(|| u.clone())
    }

    /// The user of an HTTP `Proxy-Authorization: Basic` token.
    pub async fn login_basic(&self, token: &str) -> Option<String> {
        if let Some(u) = self.user_by_token(token) {
            return Some(u.to_string());
        }
        let raw = unbase64(token)?;
        let colon = raw.iter().position(|&b| b == b':')?;
        self.login(&raw[..colon], &raw[colon + 1..]).await
    }
}

/// How a chain hop with several nodes picks one (gost's selector strategies).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Strategy {
    #[default]
    Round,
    Random,
    Fifo,
}

impl Strategy {
    fn parse(v: &str) -> Result<Strategy, String> {
        match v {
            "round" | "rr" => Ok(Strategy::Round),
            "random" | "rand" => Ok(Strategy::Random),
            "fifo" | "ha" => Ok(Strategy::Fifo),
            _ => Err(format!("{v:?} is not round, random or fifo")),
        }
    }
}

const MAX_PORT_RANGE: u16 = 1024;

/// "host:lo-hi" -> ("host", lo, hi)
fn split_range(addr: &str) -> Option<(&str, u16, u16)> {
    let (h, p) = addr.rsplit_once(':')?;
    let (lo, hi) = p.split_once('-')?;
    let (lo, hi) = (lo.parse().ok()?, hi.parse().ok()?);
    (lo <= hi).then_some((h, lo, hi))
}

fn positive(v: &str) -> Result<usize, String> {
    v.parse()
        .ok()
        .filter(|&m| m > 0)
        .ok_or("must be a positive number".into())
}

/// "30s", "500ms", "2m", "1h"; a bare number is seconds.
pub fn parse_duration(v: &str) -> Result<Duration, String> {
    let bad = || format!("bad duration {v:?} (use e.g. 30s, 500ms)");
    let split = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    let (num, unit) = v.split_at(split);
    let num: u64 = num.parse().map_err(|_| bad())?;
    let secs = match unit {
        "ms" => return Ok(Duration::from_millis(num)),
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return Err(bad()),
    };
    num.checked_mul(secs).map(Duration::from_secs).ok_or_else(bad)
}

pub fn parse_bool(v: &str) -> Result<bool, String> {
    match v {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("{v:?} is not true or false")),
    }
}

/// gost's auth file format: one `user password` pair per line, `#` comments.
fn load_users(path: &str) -> Result<Vec<(String, String)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut users = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue; // only whole-line comments: passwords may contain '#'
        }
        let mut f = line.split_whitespace();
        match (f.next(), f.next(), f.next()) {
            (Some(u), Some(p), None) => users.push((u.to_string(), p.to_string())),
            _ => return Err(format!("{path}:{}: expected \"user password\"", i + 1)),
        }
    }
    if users.is_empty() {
        return Err(format!("{path}: no users"));
    }
    Ok(users)
}
