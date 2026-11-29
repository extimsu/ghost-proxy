//! Server side: accepting clients and speaking HTTP / SOCKS5 to them.

use crate::*;

pub type Session = (Stream, Stream, String);

pub async fn serve(listener: TcpListener, node: Arc<Node>, chain: Arc<Vec<Node>>) {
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
        // Drop silently: no handshake, no work for a locked-out or flooding client.
        if banned(peer.ip()) {
            continue;
        }
        let Some(slot) = HandshakeSlot::take(peer.ip()) else {
            continue;
        };
        let (node, chain) = (node.clone(), chain.clone());
        tokio::spawn(async move {
            let _permit = permit;
            tune(&client);
            let res = timeout(HANDSHAKE_TIMEOUT, handshake(client, &node, &chain)).await;
            drop(slot);
            match res {
                Ok(Ok((mut c, mut u, target))) => {
                    eprintln!("{peer} -> {}://{} -> {target}", node.name(), node.addr);
                    let _ = copy_bidirectional_with_sizes(&mut c, &mut u, COPY_BUF, COPY_BUF).await;
                }
                Ok(Err(e)) => {
                    if e.kind() == io::ErrorKind::PermissionDenied {
                        record_fail(peer.ip());
                    }
                    eprintln!("{peer}: {e}")
                }
                Err(_) => eprintln!("{peer}: handshake timed out"),
            }
        });
    }
}

pub async fn handshake(c: TcpStream, node: &Node, chain: &[Node]) -> io::Result<Session> {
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
            let u = dial(chain, &target).await?;
            Ok((Box::new(c), u, target))
        }
        "http" => http_serve(Box::new(c), node, chain).await,
        _ => socks5_serve(Box::new(c), node, chain).await,
    }
}

pub async fn http_serve(c: Stream, node: &Node, chain: &[Node]) -> io::Result<Session> {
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

    if let Some(tok) = node.auth_token() {
        let given = header("proxy-authorization")
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
            .map(|(_, t)| t.trim());
        if !given.is_some_and(|v| ct_eq(v.as_bytes(), tok.as_bytes())) {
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

    let mut u = match dial(chain, &target).await {
        Ok(u) => u,
        Err(e) => {
            send(
                r.get_mut(),
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await?;
            return Err(e);
        }
    };
    match head {
        Some(h) => u.write_all(h.as_bytes()).await?,
        None => send(r.get_mut(), b"HTTP/1.1 200 Connection established\r\n\r\n").await?,
    }
    send(&mut u, r.buffer()).await?; // bytes the client sent past the head
    Ok((r.into_inner(), u, target))
}

pub async fn socks5_serve(mut c: Stream, node: &Node, chain: &[Node]) -> io::Result<Session> {
    let mut h = [0u8; 2];
    c.read_exact(&mut h).await?;
    if h[0] != 5 {
        return Err(err(format!("socks: unsupported version {}", h[0])));
    }
    let mut methods = vec![0u8; h[1] as usize];
    c.read_exact(&mut methods).await?;
    let want = if node.auth.is_some() { 2 } else { 0 };
    if !methods.contains(&want) {
        send(&mut c, &[5, 0xff]).await?;
        return Err(err("socks5: no acceptable auth method"));
    }
    send(&mut c, &[5, want]).await?;

    if let Some((user, pass)) = &node.auth {
        let ver = c.read_u8().await?;
        let mut u = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut u).await?;
        let mut p = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut p).await?;
        let ok = ver == 1 && ct_eq(&u, user.as_bytes()) & ct_eq(&p, pass.as_bytes());
        send(&mut c, &[1, !ok as u8]).await?;
        if !ok {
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
    let u = match dial(chain, &target).await {
        Ok(u) => u,
        Err(e) => {
            send(&mut c, &reply(5)).await?;
            return Err(e);
        }
    };
    send(&mut c, &reply(0)).await?;
    Ok((c, u, target))
}
