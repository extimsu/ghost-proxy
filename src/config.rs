//! `-C file`: a gost v3 YAML (or JSON) configuration. Every service and chain node is turned
//! into the node URL it stands for, so a file is checked exactly like `-L` and `-F`.

use crate::*;
use yaml_rust2::{Yaml, YamlLoader};

pub fn load(path: &str) -> Result<Setup, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    from_str(&text)
}

pub fn from_str(text: &str) -> Result<Setup, String> {
    let docs = YamlLoader::load_from_str(text).map_err(|e| e.to_string())?;
    let doc = docs.first().ok_or("the file is empty")?;
    map(
        doc,
        "the file",
        &[
            "services",
            "chains",
            "hops",
            "authers",
            "admissions",
            "bypasses",
            "limiters",
            "climiters",
            "metrics",
            "log",
        ],
    )?;
    let mut s = Setup {
        listen: Vec::new(),
        chains: vec![(String::new(), Vec::new())],
        metrics: None,
    };
    for (i, c) in list(&doc["chains"], "chains")?.into_iter().enumerate() {
        let at = format!("chains[{i}]");
        map(c, &at, &["name", "hops", "metadata"])?;
        let name = required(&c["name"], &format!("{at}.name"))?;
        if s.chains.iter().any(|(n, _)| *n == name) {
            return Err(format!("{at}: chain {name:?} is defined twice"));
        }
        let mut hops = Vec::new();
        for (j, h) in list(&c["hops"], &format!("{at}.hops"))?.into_iter().enumerate() {
            hops.push(hop(doc, h, &format!("{at}.hops[{j}]"))?);
        }
        s.chains.push((name, hops));
    }
    for (i, svc) in list(&doc["services"], "services")?.into_iter().enumerate() {
        let at = format!("services[{i}]");
        let (node, chain) = service(doc, svc, &at)?;
        let c = match chain {
            None => 0,
            Some(name) => s
                .chains
                .iter()
                .position(|(n, _)| *n == name)
                .ok_or_else(|| format!("{at}: no chain named {name:?}"))?,
        };
        s.listen.push((node, c));
    }
    let m = map(&doc["metrics"], "metrics", &["addr", "path"])?;
    if let Some(p) = scalar(&m["path"], "metrics.path")?
        && p != "/metrics"
    {
        return Err("metrics.path: only /metrics is supported".into());
    }
    s.metrics = scalar(&m["addr"], "metrics.addr")?;
    Ok(s)
}

fn service(doc: &Yaml, s: &Yaml, at: &str) -> Result<(Node, Option<String>), String> {
    map(
        s,
        at,
        &[
            "name",
            "addr",
            "handler",
            "listener",
            "forwarder",
            "admission",
            "admissions",
            "bypass",
            "bypasses",
            "limiter",
            "climiter",
            "metadata",
        ],
    )?;
    let addr = required(&s["addr"], &format!("{at}.addr"))?;
    let h_at = format!("{at}.handler");
    let h = map(
        &s["handler"],
        &h_at,
        &["type", "auth", "auther", "authers", "chain", "tls", "metadata"],
    )?;
    let l_at = format!("{at}.listener");
    let l = map(
        &s["listener"],
        &l_at,
        &["type", "chain", "auth", "auther", "authers", "tls", "metadata"],
    )?;
    let handler = scalar(&h["type"], &h_at)?.unwrap_or_else(|| "auto".into());
    let listener = scalar(&l["type"], &l_at)?.unwrap_or_else(|| "tcp".into());
    let scheme = match (handler.as_str(), listener.as_str()) {
        (f @ ("tcp" | "udp" | "rtcp" | "sshd"), l) if l == f => f.to_string(),
        ("tcp" | "udp" | "rtcp" | "sshd", l) => {
            return Err(format!("{at}: a {handler} handler needs a {handler} listener, not {l}"));
        }
        (h @ ("auto" | "http" | "socks" | "socks5"), "tcp") => h.to_string(),
        (h @ ("auto" | "http" | "socks" | "socks5"), l) => format!("{h}+{l}"),
        (h, _) => return Err(format!("{h_at}: handler type {h:?} is not supported")),
    };

    let mut q = Query::default();
    for (y, where_) in [
        (&s["metadata"], at),
        (&h["metadata"], &h_at[..]),
        (&l["metadata"], &l_at[..]),
    ] {
        q.metadata(y, &format!("{where_}.metadata"))?;
    }
    for (y, where_) in [(&h["tls"], &h_at), (&l["tls"], &l_at)] {
        q.tls(y, &format!("{where_}.tls"))?;
    }
    q.rules(doc, "admissions", &names(s, "admission", at)?, "admission", at)?;
    q.rules(doc, "bypasses", &names(s, "bypass", at)?, "bypass", at)?;
    if let Some(name) = scalar(&s["limiter"], &format!("{at}.limiter"))? {
        q.limiter(doc, &name, at)?;
    }
    if let Some(name) = scalar(&s["climiter"], &format!("{at}.climiter"))? {
        q.climiter(doc, &name, at)?;
    }

    let mut users = Vec::new();
    for (y, where_) in [(h, &h_at), (l, &l_at)] {
        users.extend(auth(&y["auth"], &format!("{where_}.auth"))?);
        for name in names(y, "auther", where_)? {
            let (u, file) = auther(doc, &name, where_)?;
            users.extend(u);
            if let Some(f) = file {
                q.push("authFile", &f, where_)?;
            }
        }
    }

    let f_at = format!("{at}.forwarder");
    let f = map(&s["forwarder"], &f_at, &["nodes", "selector"])?;
    let mut targets = Vec::new();
    for (i, n) in list(&f["nodes"], &format!("{f_at}.nodes"))?.into_iter().enumerate() {
        let n_at = format!("{f_at}.nodes[{i}]");
        map(n, &n_at, &["name", "addr"])?;
        targets.push(required(&n["addr"], &format!("{n_at}.addr"))?);
    }
    q.selector(&f["selector"], &format!("{f_at}.selector"))?;

    let target = match targets.is_empty() {
        true => String::new(),
        false => format!("/{}", targets.join(",")),
    };
    let url = format!("{scheme}://{addr}{target}{}", q.encode());
    let mut n = Node::parse(&url).map_err(|e| format!("{at}: {e}"))?;
    if n.auth.is_some() {
        return Err(format!("{at}: put credentials in handler.auth, not in addr"));
    }
    n.users.extend(users);
    n.refresh_tokens();
    let chain = match scalar(&h["chain"], &h_at)? {
        Some(c) => Some(c),
        None => scalar(&l["chain"], &l_at)?,
    };
    Ok((n, chain))
}

/// A hop inline, or by name from the top-level `hops`.
fn hop(doc: &Yaml, h: &Yaml, at: &str) -> Result<Vec<Node>, String> {
    let keys = ["name", "selector", "bypass", "bypasses", "nodes"];
    let h = match h {
        Yaml::String(name) => named(doc, "hops", name, at)?,
        _ => h,
    };
    map(h, at, &keys)?;
    let h = match (&h["nodes"], scalar(&h["name"], at)?) {
        (Yaml::BadValue, Some(name)) => named(doc, "hops", &name, at)?,
        _ => h,
    };
    map(h, at, &keys)?;
    let mut q = Query::default();
    q.selector(&h["selector"], &format!("{at}.selector"))?;
    q.rules(doc, "bypasses", &names(h, "bypass", at)?, "bypass", at)?;
    let mut nodes = Vec::new();
    for (i, n) in list(&h["nodes"], &format!("{at}.nodes"))?.into_iter().enumerate() {
        nodes.push(chain_node(n, q.clone(), &format!("{at}.nodes[{i}]"))?);
    }
    if nodes.is_empty() {
        return Err(format!("{at}: a hop needs nodes"));
    }
    Ok(nodes)
}

fn chain_node(n: &Yaml, mut q: Query, at: &str) -> Result<Node, String> {
    map(n, at, &["name", "addr", "connector", "dialer", "metadata"])?;
    let addr = required(&n["addr"], &format!("{at}.addr"))?;
    let c_at = format!("{at}.connector");
    let c = map(&n["connector"], &c_at, &["type", "auth", "metadata"])?;
    let d_at = format!("{at}.dialer");
    let d = map(&n["dialer"], &d_at, &["type", "auth", "tls", "metadata"])?;
    let connector = scalar(&c["type"], &c_at)?.unwrap_or_else(|| "http".into());
    if !["http", "socks", "socks5", "sshd"].contains(&connector.as_str()) {
        return Err(format!("{c_at}: connector type {connector:?} is not supported"));
    }
    let dialer = scalar(&d["type"], &d_at)?.unwrap_or_else(|| "tcp".into());
    let scheme = match (connector.as_str(), dialer.as_str()) {
        ("sshd", "sshd") => connector,
        ("sshd", t) | (_, t @ "sshd") => {
            return Err(format!("{at}: sshd needs both connector and dialer sshd, not {t}"));
        }
        (_, "tcp") => connector,
        (_, t) => format!("{connector}+{t}"),
    };
    for (y, where_) in [
        (&n["metadata"], at),
        (&c["metadata"], &c_at[..]),
        (&d["metadata"], &d_at[..]),
    ] {
        q.metadata(y, &format!("{where_}.metadata"))?;
    }
    q.tls(&d["tls"], &format!("{d_at}.tls"))?;
    let url = format!("{scheme}://{addr}{}", q.encode());
    let mut node = Node::parse(&url).map_err(|e| format!("{at}: {e}"))?;
    // gost's sshd dialer takes its login from the dialer's auth
    if let Some(a) = auth(&c["auth"], &format!("{c_at}.auth"))?.or(auth(&d["auth"], &format!("{d_at}.auth"))?) {
        node.auth = Some(a);
    }
    Ok(node)
}

/// Parameters of a node URL, built up from the config.
#[derive(Clone, Default)]
struct Query(Vec<(String, String)>);

impl Query {
    fn push(&mut self, k: &str, v: &str, at: &str) -> Result<(), String> {
        if v.contains(['&', '#']) {
            return Err(format!("{at}: {k}: '&' and '#' are not allowed in values"));
        }
        self.0.push((k.to_string(), v.to_string()));
        Ok(())
    }

    fn encode(&self) -> String {
        let q: Vec<String> = self.0.iter().map(|(k, v)| format!("{k}={v}")).collect();
        match q.is_empty() {
            true => String::new(),
            false => format!("?{}", q.join("&")),
        }
    }

    /// `metadata` maps straight onto node parameters (`udp`, `bind`, `path`, `ttl`, ...).
    fn metadata(&mut self, y: &Yaml, at: &str) -> Result<(), String> {
        let Some(h) = hash(y, at)? else { return Ok(()) };
        for (k, v) in h {
            let k = k.as_str().ok_or_else(|| format!("{at}: keys must be strings"))?;
            let v = match v {
                Yaml::Array(a) => {
                    let all: Result<Vec<String>, String> = a
                        .iter()
                        .map(|x| scalar(x, &format!("{at}.{k}"))?.ok_or(format!("{at}.{k}: empty value")))
                        .collect();
                    all?.join(",")
                }
                v => scalar(v, &format!("{at}.{k}"))?.unwrap_or_default(),
            };
            self.push(k, &v, at)?;
        }
        Ok(())
    }

    fn tls(&mut self, y: &Yaml, at: &str) -> Result<(), String> {
        map(y, at, &["certFile", "keyFile", "caFile", "secure"])?;
        for k in ["certFile", "keyFile", "caFile"] {
            if let Some(v) = scalar(&y[k], &format!("{at}.{k}"))? {
                self.push(k, &v, at)?;
            }
        }
        // `secure: false` (gost's default) skips certificate checks; certificates are always checked here
        Ok(())
    }

    fn selector(&mut self, y: &Yaml, at: &str) -> Result<(), String> {
        map(y, at, &["strategy", "maxFails", "failTimeout"])?;
        for k in ["strategy", "maxFails", "failTimeout"] {
            if let Some(v) = scalar(&y[k], &format!("{at}.{k}"))? {
                self.push(k, &v, at)?;
            }
        }
        Ok(())
    }

    /// Named entries of `admissions` or `bypasses` as one rule list (`~` for a whitelist).
    fn rules(&mut self, doc: &Yaml, section: &str, names: &[String], param: &str, at: &str) -> Result<(), String> {
        if names.is_empty() {
            return Ok(());
        }
        let (mut white, mut rules) = (None, Vec::new());
        for name in names {
            let r = named(doc, section, name, at)?;
            let r_at = format!("{section} {name:?}");
            map(r, &r_at, &["name", "whitelist", "reverse", "matchers", "file"])?;
            let w = [&r["whitelist"], &r["reverse"]]
                .into_iter()
                .any(|y| y.as_bool() == Some(true));
            if white.replace(w).is_some_and(|old| old != w) {
                return Err(format!("{at}: {section} mixes whitelists and blacklists"));
            }
            for (i, m) in list(&r["matchers"], &format!("{r_at}.matchers"))?
                .into_iter()
                .enumerate()
            {
                rules.extend(scalar(m, &format!("{r_at}.matchers[{i}]"))?);
            }
            let f = map(&r["file"], &format!("{r_at}.file"), &["path"])?;
            if let Some(p) = scalar(&f["path"], &format!("{r_at}.file.path"))? {
                rules.push(match p.starts_with('/') || p.starts_with("./") {
                    true => p,
                    false => format!("./{p}"),
                });
            }
        }
        let tilde = if white == Some(true) { "~" } else { "" };
        self.push(param, &format!("{tilde}{}", rules.join(",")), at)
    }

    /// gost's traffic limits: `$ IN [OUT]` for the whole service, `$$ IN [OUT]` per connection.
    fn limiter(&mut self, doc: &Yaml, name: &str, at: &str) -> Result<(), String> {
        for (scope, rate) in limits(doc, "limiters", name, at)? {
            let mut r = rate.split_whitespace();
            let (inp, out) = (r.next(), r.next());
            let (k_in, k_out) = match scope.as_str() {
                "$" => ("limiter.in", "limiter.out"),
                "$$" => ("limiter.conn.in", "limiter.conn.out"),
                s => {
                    return Err(format!(
                        "{at}: limiter {name:?}: only $ and $$ limits are supported, not {s:?}"
                    ));
                }
            };
            for (k, v) in [(k_in, inp), (k_out, out)] {
                if let Some(v) = v {
                    self.push(k, v, at)?;
                }
            }
        }
        Ok(())
    }

    /// `$ N`: at most N connections at once on the service.
    fn climiter(&mut self, doc: &Yaml, name: &str, at: &str) -> Result<(), String> {
        for (scope, n) in limits(doc, "climiters", name, at)? {
            if scope != "$" {
                return Err(format!(
                    "{at}: climiter {name:?}: only a $ limit is supported, not {scope:?}"
                ));
            }
            self.push("climiter", n.trim(), at)?;
        }
        Ok(())
    }
}

/// The `limits` of a named limiter, as (scope, rest of the line).
fn limits(doc: &Yaml, section: &str, name: &str, at: &str) -> Result<Vec<(String, String)>, String> {
    let l = named(doc, section, name, at)?;
    let l_at = format!("{section} {name:?}");
    map(l, &l_at, &["name", "limits"])?;
    let mut out = Vec::new();
    for (i, v) in list(&l["limits"], &format!("{l_at}.limits"))?.into_iter().enumerate() {
        let v = scalar(v, &format!("{l_at}.limits[{i}]"))?.unwrap_or_default();
        let (scope, rest) = v.trim().split_once(char::is_whitespace).unwrap_or((v.trim(), ""));
        out.push((scope.to_string(), rest.trim().to_string()));
    }
    Ok(out)
}

/// The users of a named auther, and its user file if it has one.
type Users = Vec<(String, String)>;

fn auther(doc: &Yaml, name: &str, at: &str) -> Result<(Users, Option<String>), String> {
    let a = named(doc, "authers", name, at)?;
    let a_at = format!("authers {name:?}");
    map(a, &a_at, &["name", "auths", "file"])?;
    let mut users = Vec::new();
    for (i, u) in list(&a["auths"], &format!("{a_at}.auths"))?.into_iter().enumerate() {
        users.extend(auth(u, &format!("{a_at}.auths[{i}]"))?);
    }
    let f = map(&a["file"], &format!("{a_at}.file"), &["path"])?;
    Ok((users, scalar(&f["path"], &format!("{a_at}.file.path"))?))
}

fn auth(y: &Yaml, at: &str) -> Result<Option<(String, String)>, String> {
    map(y, at, &["username", "password"])?;
    Ok(match scalar(&y["username"], at)? {
        Some(u) => Some((u, scalar(&y["password"], at)?.unwrap_or_default())),
        None => None,
    })
}

/// `key: name` and `keys: [names]` together (`bypass` / `bypasses`, `auther` / `authers`).
fn names(y: &Yaml, key: &str, at: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = scalar(&y[key], &format!("{at}.{key}"))?.into_iter().collect();
    let many = format!("{key}s");
    for (i, v) in list(&y[many.as_str()], &format!("{at}.{many}"))?
        .into_iter()
        .enumerate()
    {
        out.extend(scalar(v, &format!("{at}.{many}[{i}]"))?);
    }
    Ok(out)
}

/// The entry of a top-level section with this name.
fn named<'a>(doc: &'a Yaml, section: &str, name: &str, at: &str) -> Result<&'a Yaml, String> {
    list(&doc[section], section)?
        .into_iter()
        .find(|e| e["name"].as_str() == Some(name))
        .ok_or_else(|| format!("{at}: no {section} entry named {name:?}"))
}

fn hash<'a>(y: &'a Yaml, at: &str) -> Result<Option<&'a yaml_rust2::yaml::Hash>, String> {
    match y {
        Yaml::Hash(h) => Ok(Some(h)),
        Yaml::BadValue | Yaml::Null => Ok(None),
        _ => Err(format!("{at}: expected a mapping")),
    }
}

/// A mapping (or nothing) whose keys are all in `allowed`.
fn map<'a>(y: &'a Yaml, at: &str, allowed: &[&str]) -> Result<&'a Yaml, String> {
    for k in hash(y, at)?.into_iter().flat_map(|h| h.keys()) {
        match k.as_str() {
            Some(k) if allowed.contains(&k) => {}
            Some(k) => return Err(format!("{at}: {k:?} is not supported here")),
            None => return Err(format!("{at}: keys must be strings")),
        }
    }
    Ok(y)
}

fn list<'a>(y: &'a Yaml, at: &str) -> Result<Vec<&'a Yaml>, String> {
    match y {
        Yaml::Array(a) => Ok(a.iter().collect()),
        Yaml::BadValue | Yaml::Null => Ok(Vec::new()),
        _ => Err(format!("{at}: expected a list")),
    }
}

fn scalar(y: &Yaml, at: &str) -> Result<Option<String>, String> {
    match y {
        Yaml::String(s) | Yaml::Real(s) => Ok(Some(s.clone())),
        Yaml::Integer(i) => Ok(Some(i.to_string())),
        Yaml::Boolean(b) => Ok(Some(b.to_string())),
        Yaml::BadValue | Yaml::Null => Ok(None),
        _ => Err(format!("{at}: expected a single value")),
    }
}

fn required(y: &Yaml, at: &str) -> Result<String, String> {
    scalar(y, at)?.ok_or_else(|| format!("{at} is required"))
}
