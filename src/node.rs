//! Listener and chain node URLs.

use crate::*;

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub scheme: String, // base protocol: auto | http | socks5 | tcp
    pub tls: bool,
    pub auth: Option<(String, String)>,
    pub addr: String,
    pub target: Option<String>,
    pub params: Vec<(String, String)>, // cert / key / ca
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
        let mut params = Vec::new();
        for kv in query.split('&').filter(|kv| !kv.is_empty()) {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| format!("bad parameter {kv:?} in {s:?}"))?;
            let k = match k {
                "certFile" | "cert" => "cert",
                "keyFile" | "key" => "key",
                "caFile" | "ca" => "ca",
                _ => return Err(format!("unknown parameter {k:?} in {s:?}")),
            };
            params.push((k.to_string(), v.to_string()));
        }
        let (addr, target) = match hostpart.split_once('/') {
            Some((a, t)) if !t.is_empty() => (a, Some(t.to_string())),
            Some((a, _)) => (a, None),
            None => (hostpart, None),
        };
        if split_host_port(addr).is_none() {
            return Err(format!("invalid host:port in {s:?}"));
        }
        let addr = if addr.starts_with(':') {
            format!("0.0.0.0{addr}")
        } else {
            addr.to_string()
        };
        Ok(Node {
            scheme,
            tls,
            auth,
            addr,
            target,
            params,
            ..Default::default()
        })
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

    pub fn auth_token(&self) -> Option<String> {
        self.auth.as_ref().map(|(u, p)| base64(format!("{u}:{p}").as_bytes()))
    }
}
