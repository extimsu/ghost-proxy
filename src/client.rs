//! Client side: dialing through the proxy chain.

use crate::*;

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub type Stream = Box<dyn Io>;

pub async fn connect(addr: &str) -> io::Result<TcpStream> {
    let s = timeout(DIAL_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| err(format!("dial {addr}: timed out")))??;
    tune(&s);
    Ok(s)
}

/// Connect to `target` directly, to an address `policy` allows. The name is resolved once
/// and only checked addresses are dialed, so DNS rebinding cannot reach a denied one.
pub async fn connect_allowed(target: &str, policy: &Policy) -> io::Result<TcpStream> {
    let (host, _) = split_host_port(target).ok_or_else(|| err(format!("bad address {target}")))?;
    let addrs: Vec<SocketAddr> = timeout(DIAL_TIMEOUT, tokio::net::lookup_host(target))
        .await
        .map_err(|_| err(format!("resolve {target}: timed out")))??
        .collect();
    let allowed: Vec<SocketAddr> = addrs
        .iter()
        .copied()
        .filter(|a| policy.allows(host, Some(a.ip())))
        .collect();
    if allowed.is_empty() {
        return Err(match addrs.is_empty() {
            true => err(format!("resolve {target}: no addresses")),
            false => denied(format!("{target}: destination not allowed")),
        });
    }
    let s = timeout(DIAL_TIMEOUT, TcpStream::connect(&allowed[..]))
        .await
        .map_err(|_| err(format!("dial {target}: timed out")))??;
    tune(&s);
    Ok(s)
}

pub async fn dial(chain: &[Node], target: &str, policy: &Policy) -> io::Result<Stream> {
    let Some(first) = chain.first() else {
        return Ok(Box::new(connect_allowed(target, policy).await?));
    };
    let host = split_host_port(target).map_or(target, |(h, _)| h);
    if !policy.allows(host, None) {
        return Err(denied(format!("{target}: destination not allowed")));
    }
    let mut s: Stream = Box::new(connect(&first.addr).await?);
    for (i, node) in chain.iter().enumerate() {
        if let Some(cfg) = &node.client_tls {
            s = tls::connect(cfg, node, s).await?;
        }
        let next = chain.get(i + 1).map_or(target, |n| n.addr.as_str());
        match node.scheme.as_str() {
            "http" => http_connect(&mut s, node, next).await?,
            _ => socks5_connect(&mut s, node, next).await?,
        }
    }
    Ok(s)
}

pub async fn http_connect<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    s: &mut S,
    node: &Node,
    target: &str,
) -> io::Result<()> {
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(t) = node.auth_token() {
        req += &format!("Proxy-Authorization: Basic {t}\r\n");
    }
    req += "\r\n";
    send(s, req.as_bytes()).await?;
    // Read byte-by-byte so no tunneled payload gets swallowed past the head.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() as u64 >= MAX_HEAD {
            return Err(err("http: response head too large"));
        }
        head.push(s.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    if head.split_whitespace().nth(1) != Some("200") {
        let status = head.lines().next().unwrap_or("");
        return Err(err(format!("http {}: CONNECT {target} refused: {status}", node.addr)));
    }
    Ok(())
}

pub async fn socks5_connect<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    s: &mut S,
    node: &Node,
    target: &str,
) -> io::Result<()> {
    let method = if node.auth.is_some() { 2 } else { 0 };
    send(s, &[5, 1, method]).await?;
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await?;
    if r != [5, method] {
        return Err(err(format!("socks5 {}: auth method rejected", node.addr)));
    }
    if let Some((u, p)) = &node.auth {
        let mut m = vec![1, u.len() as u8];
        m.extend(u.as_bytes());
        m.push(p.len() as u8);
        m.extend(p.as_bytes());
        send(s, &m).await?;
        s.read_exact(&mut r).await?;
        if r[1] != 0 {
            return Err(err(format!("socks5 {}: authentication failed", node.addr)));
        }
    }
    let mut req = vec![5, 1, 0];
    encode_addr(&mut req, target)?;
    send(s, &req).await?;
    let mut h = [0u8; 4];
    s.read_exact(&mut h).await?;
    if h[1] != 0 {
        return Err(err(format!(
            "socks5 {}: connect {target} failed (code {})",
            node.addr, h[1]
        )));
    }
    read_addr(s, h[3]).await?;
    Ok(())
}

pub fn encode_addr(buf: &mut Vec<u8>, target: &str) -> io::Result<()> {
    let (host, port) = split_host_port(target).ok_or_else(|| err(format!("bad address {target}")))?;
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            buf.push(1);
            buf.extend(ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            buf.push(4);
            buf.extend(ip.octets());
        }
        Err(_) if host.len() <= 255 => {
            buf.push(3);
            buf.push(host.len() as u8);
            buf.extend(host.as_bytes());
        }
        Err(_) => return Err(err("hostname too long")),
    }
    buf.extend(port.to_be_bytes());
    Ok(())
}

pub async fn read_addr<S: AsyncRead + Unpin + ?Sized>(s: &mut S, atyp: u8) -> io::Result<String> {
    let host = match atyp {
        1 => {
            let mut b = [0u8; 4];
            s.read_exact(&mut b).await?;
            Ipv4Addr::from(b).to_string()
        }
        4 => {
            let mut b = [0u8; 16];
            s.read_exact(&mut b).await?;
            format!("[{}]", Ipv6Addr::from(b))
        }
        3 => {
            let mut b = vec![0u8; s.read_u8().await? as usize];
            s.read_exact(&mut b).await?;
            String::from_utf8(b).map_err(|_| err("socks5: bad domain"))?
        }
        _ => return Err(err("socks5: bad address type")),
    };
    Ok(format!("{host}:{}", s.read_u16().await?))
}
