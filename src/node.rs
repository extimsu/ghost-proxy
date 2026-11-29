//! Listener and chain node URLs.

use crate::*;

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub scheme: String, // base protocol: auto | http | socks5 | tcp
    pub tls: bool,
    pub auth: Option<(String, String)>, // from the URL; what a chain hop sends
    pub users: Vec<(String, String)>,   // who a listener lets in
    pub tokens: Vec<String>,            // base64(user:pass) per user, for HTTP Basic
    pub addr: String,
    pub target: Option<String>,
    pub keys: Vec<&'static str>,       // parameters given, for validation
    pub params: Vec<(String, String)>, // TLS files: cert / key / ca
    pub policy: Policy,
    pub admission: Option<Rules>,
    pub limits: Limits,
    pub server_tls: Option<tls::Server>,
    pub client_tls: Option<tls::Client>,
}

impl Node {
    pub fn parse(s: &str) -> Result<Node, String> {
        let (scheme, rest) = s.split_once("://").unwrap_or(("auto", s));
        let scheme = scheme.to_ascii_lowercase();
        let (scheme, tls) = match scheme.as_str() {
            "https" => ("http", true),
            s => s.strip_suffix("+tls").map_or((s, false), |b| (b, true)),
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
            users: auth.iter().cloned().collect(),
            auth,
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
                _ => return Err(format!("unknown parameter {k:?} in {s:?}")),
            };
            if n.keys.contains(&key) {
                return Err(format!("parameter {k:?} given twice in {s:?}"));
            }
            n.keys.push(key);
            let rate = || parse_size(v).map(|r| Some(Arc::new(Bucket::new(r)))).map_err(bad);
            match key {
                "cert" | "key" | "ca" => n.params.push((key.to_string(), v.to_string())),
                "bypass" => n.policy.bypass = Some(Rules::parse(v).map_err(bad)?),
                "admission" => n.admission = Some(Rules::parse(v).map_err(bad)?),
                "allowLocal" => allow_local = parse_bool(v).map_err(bad)?,
                "authFile" => n.users.extend(load_users(v).map_err(bad)?),
                "limiter.in" => n.limits.listener_in = rate()?,
                "limiter.out" => n.limits.listener_out = rate()?,
                "limiter.conn.in" => n.limits.conn_in = Some(parse_size(v).map_err(bad)?),
                "limiter.conn.out" => n.limits.conn_out = Some(parse_size(v).map_err(bad)?),
                _ => {
                    let max = v
                        .parse()
                        .ok()
                        .filter(|&m| m > 0)
                        .ok_or(bad("must be a positive number".into()))?;
                    n.limits.conns = Some(Arc::new(Semaphore::new(max)));
                }
            }
        }
        // Proxy clients may not reach the proxy host itself unless allowed.
        n.policy.deny_local = ["auto", "http", "socks5"].contains(&n.scheme.as_str()) && !allow_local;
        n.refresh_tokens();
        let (addr, target) = match hostpart.split_once('/') {
            Some((a, t)) if !t.is_empty() => (a, Some(t.to_string())),
            Some((a, _)) => (a, None),
            None => (hostpart, None),
        };
        if split_host_port(addr).is_none() {
            return Err(format!("invalid host:port in {s:?}"));
        }
        n.addr = if addr.starts_with(':') {
            format!("0.0.0.0{addr}")
        } else {
            addr.to_string()
        };
        n.target = target;
        Ok(n)
    }

    pub fn name(&self) -> String {
        match (self.scheme.as_str(), self.tls) {
            ("http", true) => "https".into(),
            (s, true) => format!("{s}+tls"),
            (s, false) => s.into(),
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
            .map(|(u, p)| base64(format!("{u}:{p}").as_bytes()))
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
            if ct_eq(given.as_bytes(), t.as_bytes()) {
                found = Some(i);
            }
        }
        found.map(|i| self.users[i].0.as_str())
    }

    /// The user with these SOCKS5 credentials; constant-time like `user_by_token`.
    pub fn user_by_password(&self, user: &[u8], pass: &[u8]) -> Option<&str> {
        let mut found = None;
        for (i, (u, p)) in self.users.iter().enumerate() {
            if ct_eq(user, u.as_bytes()) & ct_eq(pass, p.as_bytes()) {
                found = Some(i);
            }
        }
        found.map(|i| self.users[i].0.as_str())
    }
}

fn parse_bool(v: &str) -> Result<bool, String> {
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
