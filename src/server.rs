//! Server side: accepting clients and speaking HTTP / SOCKS5 to them.

use crate::*;

pub struct Session {
    pub client: Stream,
    pub upstream: Stream,
    pub target: String,
    pub user: Option<String>,
}

pub async fn serve(listener: TcpListener, node: Arc<Node>, chain: Arc<Vec<Hop>>) {
    loop {
        // Waiting for a slot before accept() leaves excess clients in the kernel backlog.
        let permit = CONNS.acquire().await.expect("semaphore never closed");
        let (client, peer) = match listener.accept().await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("accept {}: {e}", node.addr);
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Drop silently: no handshake, no work for a refused, locked-out or flooding client.
        let dropped = || Stats::add(&node.stats.dropped, 1);
        if node.admission.as_ref().is_some_and(|a| !a.admits(peer.ip())) || banned(peer.ip()) {
            dropped();
            continue;
        }
        let listener_permit = match &node.limits.conns {
            Some(sem) => match sem.clone().try_acquire_owned() {
                Ok(p) => Some(p),
                Err(_) => {
                    dropped(); // climiter reached
                    continue;
                }
            },
            None => None,
        };
        let Some(slot) = HandshakeSlot::take(peer.ip()) else {
            dropped();
            continue;
        };
        let (node, chain) = (node.clone(), chain.clone());
        tokio::spawn(async move {
            let _permits = (permit, listener_permit);
            tune(&client);
            let res = timeout(HANDSHAKE_TIMEOUT, handshake(client, &node, &chain)).await;
            drop(slot);
            match res {
                Ok(Ok(s)) => {
                    let user = s.user.as_deref().map(|u| format!(" {u}")).unwrap_or_default();
                    eprintln!("{peer}{user} -> {}://{} -> {}", node.name(), node.addr, s.target);
                    Stats::add(&node.stats.conns, 1);
                    let _active = Active::new(&node.stats);
                    let client = Box::new(Counted {
                        inner: s.client,
                        stats: node.stats.clone(),
                    });
                    let _ = relay(client, s.upstream, &node.limits).await;
                }
                Ok(Err(e)) => {
                    Stats::add(&node.stats.errors, 1);
                    if e.kind() == io::ErrorKind::PermissionDenied {
                        Stats::add(&node.stats.auth_fails, 1);
                        record_fail(peer.ip());
                    }
                    if is_denied(&e) {
                        Stats::add(&node.stats.denied, 1);
                    }
                    eprintln!("{peer}: {e}")
                }
                Err(_) => {
                    Stats::add(&node.stats.errors, 1);
                    eprintln!("{peer}: handshake timed out")
                }
            }
        });
    }
}

pub async fn handshake(c: TcpStream, node: &Node, chain: &[Hop]) -> io::Result<Session> {
    if let Some(cfg) = &node.server_tls {
        let c = tls::accept(cfg, c).await?;
        return match node.scheme.as_str() {
            "http" => http_serve(c, node, chain).await,
            _ => socks5_serve(c, node, chain).await,
        };
    }
    let scheme = match node.scheme.as_str() {
        "auto" => {
            let mut b = [0u8];
            c.peek(&mut b).await?;
            if b[0] == 5 { "socks5" } else { "http" }
        }
        s => s,
    };
    match scheme {
        "tcp" => {
            let target = node.target.clone().unwrap_or_default();
            let upstream = dial(chain, &target, &node.policy).await?;
            Ok(Session {
                client: Box::new(c),
                upstream,
                target,
                user: None,
            })
        }
        "http" => http_serve(Box::new(c), node, chain).await,
        _ => socks5_serve(Box::new(c), node, chain).await,
    }
}

pub async fn http_serve(c: Stream, node: &Node, chain: &[Hop]) -> io::Result<Session> {
    pub const BAD_REQUEST: &[u8] = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let mut r = BufReader::new(c);
    let mut lines = Vec::new();
    let mut total = 0;
    loop {
        let mut line = String::new();
        total += (&mut r).take(MAX_HEAD - total).read_line(&mut line).await? as u64;
        // A line without its '\n' was cut off by EOF or by the size limit.
        let Some(line) = line.strip_suffix('\n') else {
            return Err(err("http: truncated or oversized request head"));
        };
        // Strip exactly one CR: any other CR is caught below as a bare CR.
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            break;
        }
        // Bare CR, NUL, other controls or obs-fold lines can desync upstream parsers (smuggling).
        if line.starts_with([' ', '\t']) || line.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            send(r.get_mut(), BAD_REQUEST).await?;
            return Err(err("http: malformed request head"));
        }
        lines.push(line.to_string());
    }
    let mut first = lines
        .first()
        .map(|l| l.split_whitespace())
        .ok_or_else(|| err("http: empty request"))?;
    let (method, uri) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let version = first.next().unwrap_or("HTTP/1.1");
    let header = |name: &str| {
        lines[1..].iter().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    };

    let mut user = None;
    if !node.users.is_empty() {
        let given = header("proxy-authorization")
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
            .map(|(_, t)| t.trim());
        user = given.and_then(|t| node.user_by_token(t)).map(str::to_string);
        if user.is_none() {
            let resp = "HTTP/1.1 407 Proxy Authentication Required\r\n\
                        Proxy-Authenticate: Basic realm=\"ghost-proxy\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            send(r.get_mut(), resp.as_bytes()).await?;
            // No credentials is the normal first step of a browser; only wrong ones count as an attempt.
            return Err(match given {
                Some(_) => auth_failed("http: proxy authentication failed"),
                None => err("http: proxy authentication required"),
            });
        }
    }

    let connect = method.eq_ignore_ascii_case("CONNECT");
    let (target, head) = if connect {
        (uri.to_string(), None)
    } else if let Some(rest) = uri.strip_prefix("http://") {
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let path = if path.is_empty() { "/" } else { path };
        let target = match split_host_port(authority) {
            Some(_) => authority.to_string(),
            None => format!("{authority}:80"),
        };
        // ponytail: forces Connection: close (one request per client connection);
        // per-request re-dialing needed if keep-alive across hosts ever matters.
        let mut head = format!("{method} {path} {version}\r\n");
        for l in &lines[1..] {
            let k = l.split(':').next().unwrap_or("").trim();
            if !["proxy-authorization", "proxy-connection", "connection", "keep-alive"]
                .iter()
                .any(|h| k.eq_ignore_ascii_case(h))
            {
                head += l;
                head += "\r\n";
            }
        }
        head += "Connection: close\r\n\r\n";
        (target, Some(head))
    } else {
        send(r.get_mut(), BAD_REQUEST).await?;
        return Err(err(format!("http: unsupported request {method} {uri}")));
    };

    let mut u = match dial(chain, &target, &node.policy).await {
        Ok(u) => u,
        Err(e) => {
            let resp: &[u8] = match is_denied(&e) {
                true => b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                false => b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            };
            send(r.get_mut(), resp).await?;
            return Err(e);
        }
    };
    match head {
        Some(h) => u.write_all(h.as_bytes()).await?,
        None => send(r.get_mut(), b"HTTP/1.1 200 Connection established\r\n\r\n").await?,
    }
    send(&mut u, r.buffer()).await?; // bytes the client sent past the head
    Ok(Session {
        client: r.into_inner(),
        upstream: u,
        target,
        user,
    })
}

pub async fn socks5_serve(mut c: Stream, node: &Node, chain: &[Hop]) -> io::Result<Session> {
    let mut h = [0u8; 2];
    c.read_exact(&mut h).await?;
    if h[0] != 5 {
        return Err(err(format!("socks: unsupported version {}", h[0])));
    }
    let mut methods = vec![0u8; h[1] as usize];
    c.read_exact(&mut methods).await?;
    let want = if node.users.is_empty() { 0 } else { 2 };
    if !methods.contains(&want) {
        send(&mut c, &[5, 0xff]).await?;
        return Err(err("socks5: no acceptable auth method"));
    }
    send(&mut c, &[5, want]).await?;

    let mut user = None;
    if want == 2 {
        let ver = c.read_u8().await?;
        let mut u = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut u).await?;
        let mut p = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut p).await?;
        user = node.user_by_password(&u, &p).filter(|_| ver == 1).map(str::to_string);
        send(&mut c, &[1, user.is_none() as u8]).await?;
        if user.is_none() {
            return Err(auth_failed("socks5: authentication failed"));
        }
    }

    let mut req = [0u8; 4];
    c.read_exact(&mut req).await?;
    let target = read_addr(&mut c, req[3]).await?;
    let reply = |code: u8| [5, code, 0, 1, 0, 0, 0, 0, 0, 0];
    if req[1] != 1 {
        // ponytail: CONNECT only; BIND / UDP ASSOCIATE answer "command not supported".
        send(&mut c, &reply(7)).await?;
        return Err(err(format!("socks5: unsupported command {}", req[1])));
    }
    let upstream = match dial(chain, &target, &node.policy).await {
        Ok(u) => u,
        Err(e) => {
            // 2: connection not allowed by ruleset, 5: connection refused
            send(&mut c, &reply(if is_denied(&e) { 2 } else { 5 })).await?;
            return Err(e);
        }
    };
    send(&mut c, &reply(0)).await?;
    Ok(Session {
        client: c,
        upstream,
        target,
        user,
    })
}
