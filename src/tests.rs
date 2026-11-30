//! Unit tests. Pure functions are tested directly; protocol code runs over in-memory
//! `duplex` pipes; listener-level behaviour runs over real loopback TCP.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use tokio::io::{DuplexStream, duplex};
use tokio::sync::RwLock;

// ---------- helpers ----------

/// Tests that change what 127.0.0.1 may do (ban it, fill its handshake slots) or fill the
/// lockout table hold this exclusively; tests that connect to a `serve()` listener or need
/// record_fail() to record hold it shared.
static LOOPBACK: RwLock<()> = RwLock::const_new(());

/// Fails the test instead of hanging it when a (mutated or buggy) exchange never ends.
async fn within<T>(f: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), f)
        .await
        .expect("step did not finish within 10 s")
}

/// A parsed node. Listeners may reach the loopback test servers; the policy tests turn
/// `deny_local` back on.
fn node(s: &str) -> Node {
    let mut n = Node::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"));
    n.policy.deny_local = false;
    n
}

/// Start `serve()` for `listen` (port replaced by a free one) with the given chain; returns its address.
async fn spawn(listen: &str, chain: &[String]) -> String {
    spawn_full(listen, chain).await.0
}

/// `spawn`, also returning the listener and its chain (for their counters).
async fn spawn_full(listen: &str, chain: &[String]) -> (String, Arc<Node>, Arc<Vec<Hop>>) {
    let mut n = node(listen);
    if n.tls {
        tls::setup_server(&mut n).unwrap();
    }
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    n.addr = l.local_addr().unwrap().to_string();
    let chain: Vec<Hop> = chain
        .iter()
        .map(|c| {
            let mut c = node(c);
            if c.tls {
                tls::setup_client(&mut c).unwrap();
            }
            Hop::new(c)
        })
        .collect();
    let (n, chain) = (Arc::new(n), Arc::new(chain));
    tokio::spawn(serve(l, n.clone(), chain.clone()));
    (n.addr.clone(), n, chain)
}

/// A TCP echo server; returns its address.
async fn echo_server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    addr
}

/// An address where nothing listens (connection refused).
async fn closed_port() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().to_string()
}

async fn read_head<S: AsyncRead + Unpin>(s: &mut S) -> String {
    within(async {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        String::from_utf8(head).unwrap()
    })
    .await
}

async fn read_to_string(mut s: DuplexStream) -> String {
    let mut out = Vec::new();
    within(s.read_to_end(&mut out)).await.unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

/// Feed `request` to http_serve() over an in-memory pipe.
async fn http_req(n: &Node, request: &[u8]) -> (io::Result<Session>, DuplexStream) {
    let (mut client, server) = duplex(1 << 20);
    client.write_all(request).await.unwrap();
    (within(http_serve(Box::new(server), n, &[])).await, client)
}

async fn echo_roundtrip(s: &mut (impl AsyncRead + AsyncWrite + Unpin), msg: &[u8]) {
    s.write_all(msg).await.unwrap();
    let mut buf = vec![0u8; msg.len()];
    within(s.read_exact(&mut buf)).await.unwrap();
    assert_eq!(buf, msg);
}

const AUTH: &str = "Proxy-Authorization: Basic dTpwYXNzd29yZC0xMjM="; // u:password-123

// ---------- node URL parsing ----------

#[test]
fn parse_defaults_to_auto_on_all_interfaces() {
    let n = node(":8080");
    assert_eq!(
        (n.scheme.as_str(), n.tls, n.addr.as_str()),
        ("auto", false, "0.0.0.0:8080")
    );
    assert!(n.auth.is_none() && n.target.is_none() && n.params.is_empty());
}

#[test]
fn parse_schemes_and_aliases() {
    for (url, scheme, tls, name) in [
        ("http://:1", "http", false, "http"),
        ("HTTP://:1", "http", false, "http"),
        ("socks://:1", "socks5", false, "socks5"),
        ("socks5://:1", "socks5", false, "socks5"),
        ("auto://:1", "auto", false, "auto"),
        ("tcp://:1/h:2", "tcp", false, "tcp"),
        ("https://:1", "http", true, "https"),
        ("http+tls://:1", "http", true, "https"),
        ("socks5+tls://:1", "socks5", true, "socks5+tls"),
        ("SOCKS+TLS://:1", "socks5", true, "socks5+tls"),
    ] {
        let n = node(url);
        assert_eq!(
            (n.scheme.as_str(), n.tls, n.name().as_str()),
            (scheme, tls, name),
            "{url}"
        );
    }
}

#[test]
fn parse_credentials() {
    // split at the last '@', then at the first ':'
    let n = node("socks5://u:p@ss:w@rd@:1080");
    assert_eq!(n.auth, Some(("u".into(), "p@ss:w@rd".into())));
    // no ':' means an empty password
    assert_eq!(node("http://alice@:1").auth, Some(("alice".into(), "".into())));
    // not URL-decoded
    assert_eq!(node("http://a:%40@:1").auth.unwrap().1, "%40");
    // 255 bytes is the SOCKS5 limit
    let max = "x".repeat(255);
    assert!(Node::parse(&format!("http://{max}:{max}@:1")).is_ok());
    assert!(
        Node::parse(&format!("http://{max}x:p@:1"))
            .unwrap_err()
            .contains("too long")
    );
    assert!(
        Node::parse(&format!("http://u:{max}x@:1"))
            .unwrap_err()
            .contains("too long")
    );
}

#[test]
fn parse_hosts_and_ports() {
    assert_eq!(node("http://127.0.0.1:8080").addr, "127.0.0.1:8080");
    assert_eq!(node("http://[::1]:8080").addr, "[::1]:8080");
    assert_eq!(node("http://[::]:0").addr, "[::]:0");
    assert_eq!(node("http://proxy.example.com:65535").addr, "proxy.example.com:65535");
    for bad in [
        "http://nohost",
        "http://h:",
        "http://h:65536",
        "http://h:port",
        "http://",
        "",
    ] {
        assert!(Node::parse(bad).unwrap_err().contains("invalid host:port"), "{bad:?}");
    }
}

#[test]
fn parse_tcp_target() {
    let n = node("tcp://:2222/10.0.0.5:22");
    assert_eq!(
        (n.addr.as_str(), n.target.as_deref()),
        ("0.0.0.0:2222", Some("10.0.0.5:22"))
    );
    assert_eq!(node("tcp://:2222/").target, None);
    assert_eq!(node("tcp://:2222/[::1]:22").target.as_deref(), Some("[::1]:22"));
}

#[test]
fn parse_query_parameters() {
    let n = node("https://u:p?x@[::1]:8443?certFile=/c.pem&keyFile=/k.pem");
    assert_eq!(
        n.auth.as_ref().unwrap().1,
        "p?x",
        "'?' inside the password is not a query"
    );
    assert_eq!(
        (n.param("cert"), n.param("key"), n.param("ca")),
        (Some("/c.pem"), Some("/k.pem"), None)
    );
    // gost v2 short names are aliases
    let n = node("https://h:1?cert=/a&key=/b&ca=/c");
    assert_eq!(
        (n.param("cert"), n.param("key"), n.param("ca")),
        (Some("/a"), Some("/b"), Some("/c"))
    );
    assert_eq!(node("https://h:1?caFile=/ca.pem").param("ca"), Some("/ca.pem"));
    assert!(node("https://h:1?").params.is_empty());
    assert!(node("https://h:1?&&").params.is_empty());
    // typos fail loudly instead of being ignored
    assert!(
        Node::parse("https://h:1?certfile=x")
            .unwrap_err()
            .contains("unknown parameter")
    );
    assert!(
        Node::parse("https://h:1?cert_file=x")
            .unwrap_err()
            .contains("unknown parameter")
    );
    assert!(
        Node::parse("https://h:1?certFile")
            .unwrap_err()
            .contains("bad parameter")
    );
}

#[test]
fn auth_token_is_base64_of_user_colon_pass() {
    assert_eq!(node("http://u:p@:1").auth_token().as_deref(), Some("dTpw"));
    assert_eq!(
        node("http://u:password-123@:1").auth_token().as_deref(),
        Some("dTpwYXNzd29yZC0xMjM=")
    );
    assert_eq!(node("http://:1").auth_token(), None);
}

#[test]
fn cleartext_passwords_are_spotted() {
    let open = |u: &str| cleartext(&Node::parse(u).unwrap());
    for u in [
        "http://:8080",
        "socks5://0.0.0.0:1080",
        "ws://10.0.0.5:80",
        "socks5://vps.example.com:1080",
        "http://[2001:db8::1]:3128",
    ] {
        assert!(open(u), "{u} is cleartext");
    }
    for u in [
        "http://127.0.0.1:8080",
        "socks5://localhost:1080",
        "http://[::1]:8080",
        "https://:8443",
        "socks5+wss://vps:443",
    ] {
        assert!(!open(u), "{u} is not cleartext");
    }
    #[cfg(feature = "h2")]
    assert!(open("socks5+h2c://vps:80") && !open("socks5+h2://vps:443"));
    #[cfg(feature = "quic")]
    assert!(!open("socks5+quic://vps:443"));
    #[cfg(feature = "kcp")]
    {
        assert!(open("socks5+kcp://vps:8388"), "no key: a key everyone knows");
        assert!(!open("socks5+kcp://vps:8388?kcp.key=secret"));
        assert!(open("socks5+kcp://vps:8388?kcp.key=secret&kcp.crypt=none"));
    }
}

#[test]
fn split_host_port_cases() {
    assert_eq!(split_host_port("example.com:443"), Some(("example.com", 443)));
    assert_eq!(split_host_port("1.2.3.4:0"), Some(("1.2.3.4", 0)));
    assert_eq!(split_host_port("[2001:db8::1]:8080"), Some(("2001:db8::1", 8080)));
    assert_eq!(split_host_port(":80"), Some(("", 80)));
    for bad in ["example.com", "h:", "h:-1", "h:70000", "h:8o"] {
        assert_eq!(split_host_port(bad), None, "{bad}");
    }
}

// ---------- helpers: base64, constant-time compare ----------

#[test]
fn base64_rfc4648_vectors() {
    for (input, want) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg=="),
        ("fooba", "Zm9vYmE="),
        ("foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(base64(input.as_bytes()), want, "{input:?}");
    }
    assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
}

#[test]
fn ct_eq_cases() {
    assert!(ct_eq(b"secret", b"secret"));
    assert!(ct_eq(b"", b""));
    for given in [&b"secreT"[..], b"secre", b"secretx", b"", b"\0\0\0\0\0\0", b"SECRET"] {
        assert!(!ct_eq(given, b"secret"), "{given:?}");
    }
    assert!(!ct_eq(b"x", b""));
}

// ---------- brute-force lockout (TEST-NET addresses: no clash with loopback tests) ----------

#[test]
fn ban_key_groups_clients() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    assert_eq!(ban_key(ip("192.0.2.7")), ip("192.0.2.7"));
    assert_ne!(ban_key(ip("192.0.2.7")), ban_key(ip("192.0.2.8")));
    // one IPv6 /64 is one client
    assert_eq!(ban_key(ip("2001:db8:1:2:aaaa::1")), ip("2001:db8:1:2::"));
    assert_eq!(
        ban_key(ip("2001:db8:1:2::1")),
        ban_key(ip("2001:db8:1:2:ffff:ffff:ffff:ffff"))
    );
    assert_ne!(ban_key(ip("2001:db8:1:2::1")), ban_key(ip("2001:db8:1:3::1")));
    // IPv4-mapped IPv6 counts as the IPv4 address
    assert_eq!(ban_key(ip("::ffff:192.0.2.7")), ip("192.0.2.7"));
}

#[test]
fn lockout_bans_after_max_failures() {
    let _l = LOOPBACK.blocking_read();
    let ip: IpAddr = "198.51.100.1".parse().unwrap();
    for _ in 0..MAX_AUTH_FAILS - 1 {
        record_fail(ip);
        assert!(!banned(ip));
    }
    record_fail(ip);
    assert!(banned(ip));
    assert!(!banned("198.51.100.2".parse().unwrap()), "other clients are unaffected");
}

#[test]
fn lockout_covers_the_whole_ipv6_64() {
    let _l = LOOPBACK.blocking_read();
    for _ in 0..MAX_AUTH_FAILS {
        record_fail("2001:db8:5::1".parse().unwrap());
    }
    assert!(banned("2001:db8:5::beef".parse().unwrap()));
    assert!(!banned("2001:db8:6::1".parse().unwrap()));
}

#[test]
fn lockout_expires_after_ban_time() {
    let _l = LOOPBACK.blocking_read();
    let ip: IpAddr = "198.51.100.3".parse().unwrap();
    let long_ago = Instant::now().checked_sub(BAN_TIME + Duration::from_secs(1)).unwrap();
    lock(&FAILS).insert(ip, (MAX_AUTH_FAILS, long_ago));
    assert!(!banned(ip));
    assert!(!lock(&FAILS).contains_key(&ip), "expired entries are removed");
}

#[test]
fn lockout_counter_restarts_after_a_quiet_period() {
    let _l = LOOPBACK.blocking_read();
    let ip: IpAddr = "198.51.100.4".parse().unwrap();
    let long_ago = Instant::now().checked_sub(BAN_TIME + Duration::from_secs(1)).unwrap();
    lock(&FAILS).insert(ip, (MAX_AUTH_FAILS - 1, long_ago));
    record_fail(ip);
    assert_eq!(lock(&FAILS)[&ip].0, 1);
    assert!(!banned(ip));
}

#[test]
fn lockout_table_prunes_expired_clients_when_full() {
    let _l = LOOPBACK.blocking_write();
    let fill = |i: u32| IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i)); // 10.0.0.0/8
    let long_ago = Instant::now().checked_sub(BAN_TIME + Duration::from_secs(1)).unwrap();
    let mut m = lock(&FAILS);
    let before = m.len();
    for i in 0..MAX_TRACKED_CLIENTS as u32 {
        m.insert(fill(i), (1, long_ago));
    }
    drop(m);
    let ip: IpAddr = "198.51.100.9".parse().unwrap();
    record_fail(ip);
    let m = lock(&FAILS);
    assert_eq!(m.get(&ip).map(|e| e.0), Some(1), "recorded after pruning");
    assert!(m.len() <= before + 1, "expired entries were pruned");
}

#[test]
fn lockout_table_stops_tracking_new_clients_when_full_of_live_entries() {
    let _l = LOOPBACK.blocking_write();
    let fill = |i: u32| IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i));
    let mut m = lock(&FAILS);
    let room = MAX_TRACKED_CLIENTS.saturating_sub(m.len()) as u32;
    for i in 0..room {
        m.insert(fill(i), (1, Instant::now()));
    }
    drop(m);
    let ip: IpAddr = "198.51.100.10".parse().unwrap();
    record_fail(ip);
    let mut m = lock(&FAILS);
    assert!(!m.contains_key(&ip), "memory stays bounded under a distributed attack");
    m.retain(|k, _| !matches!(k, IpAddr::V4(v4) if v4.octets()[0] == 10));
}

#[test]
fn handshake_slots_are_limited_per_client_and_released_on_drop() {
    let ip: IpAddr = "192.0.2.1".parse().unwrap();
    let slots: Vec<_> = (0..MAX_HANDSHAKES_PER_IP)
        .map(|_| HandshakeSlot::take(ip).unwrap())
        .collect();
    assert!(HandshakeSlot::take(ip).is_none());
    assert!(
        HandshakeSlot::take("192.0.2.2".parse().unwrap()).is_some(),
        "other clients are unaffected"
    );
    drop(slots);
    assert!(!lock(&HANDSHAKES).contains_key(&ip), "the counter is removed at zero");
    assert!(HandshakeSlot::take(ip).is_some());
}

#[test]
fn handshake_slots_group_ipv6_by_64() {
    let _held: Vec<_> = (0..MAX_HANDSHAKES_PER_IP)
        .map(|i| HandshakeSlot::take(format!("2001:db8:7::{i:x}").parse().unwrap()).unwrap())
        .collect();
    assert!(HandshakeSlot::take("2001:db8:7::ffff".parse().unwrap()).is_none());
}

// ---------- SOCKS5 addresses ----------

#[test]
fn encode_addr_types() {
    let enc = |t: &str| {
        let mut b = Vec::new();
        encode_addr(&mut b, t).map(|_| b)
    };
    assert_eq!(enc("1.2.3.4:80").unwrap(), [1, 1, 2, 3, 4, 0, 80]);
    let v6 = enc("[::1]:443").unwrap();
    assert_eq!((v6[0], v6.len(), &v6[17..]), (4, 19, &[1u8, 187][..]));
    assert_eq!(v6[16], 1);
    assert_eq!(enc("ab.cd:258").unwrap(), [3, 5, b'a', b'b', b'.', b'c', b'd', 1, 2]);
    assert!(enc(&format!("{}:1", "a".repeat(255))).is_ok());
    assert!(
        enc(&format!("{}:1", "a".repeat(256)))
            .unwrap_err()
            .to_string()
            .contains("too long")
    );
    assert!(enc("noport").unwrap_err().to_string().contains("bad address"));
}

#[tokio::test]
async fn read_addr_types() {
    assert_eq!(
        read_addr(&mut &[1u8, 2, 3, 4, 0, 80][..], 1).await.unwrap(),
        "1.2.3.4:80"
    );
    let mut v6 = [0u8; 18];
    v6[15] = 1;
    v6[17] = 22;
    assert_eq!(read_addr(&mut &v6[..], 4).await.unwrap(), "[::1]:22");
    assert_eq!(
        read_addr(&mut &[3u8, b'a', b'.', b'b', 1, 0][..], 3).await.unwrap(),
        "a.b:256"
    );
    assert!(
        read_addr(&mut &[0u8, 0, 0][..], 9)
            .await
            .unwrap_err()
            .to_string()
            .contains("bad address type")
    );
    assert!(
        read_addr(&mut &[2u8, 0xff, 0xfe, 0, 1][..], 3)
            .await
            .unwrap_err()
            .to_string()
            .contains("bad domain")
    );
    assert!(read_addr(&mut &[1u8, 2][..], 1).await.is_err(), "truncated input");
}

#[tokio::test]
async fn encode_then_read_addr_roundtrips() {
    for t in ["10.0.0.1:65535", "[2001:db8::42]:8443", "example.com:443"] {
        let mut b = Vec::new();
        encode_addr(&mut b, t).unwrap();
        assert_eq!(read_addr(&mut &b[1..], b[0]).await.unwrap(), t);
    }
}

// ---------- chain client: HTTP CONNECT ----------

#[tokio::test]
async fn http_connect_sends_credentials_and_accepts_200() {
    let (mut a, mut b) = duplex(1 << 16);
    let server = tokio::spawn(async move {
        let head = read_head(&mut b).await;
        b.write_all(b"HTTP/1.1 200 Connection established\r\n\r\nTUNNEL")
            .await
            .unwrap();
        (head, b)
    });
    within(http_connect(
        &mut a,
        &node("http://u:password-123@h:1"),
        "example.com:443",
    ))
    .await
    .unwrap();
    let (head, _b) = within(server).await.unwrap();
    assert!(
        head.starts_with("CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n"),
        "{head}"
    );
    assert!(head.contains(&format!("{AUTH}\r\n")), "{head}");
    // bytes after the response head belong to the tunnel and must not be swallowed
    let mut rest = [0u8; 6];
    a.read_exact(&mut rest).await.unwrap();
    assert_eq!(&rest, b"TUNNEL");
}

#[tokio::test]
async fn http_connect_without_credentials_sends_no_auth_header() {
    let (mut a, mut b) = duplex(1 << 16);
    let server = tokio::spawn(async move {
        let head = read_head(&mut b).await;
        b.write_all(b"HTTP/1.0 200 OK\r\nX: y\r\n\r\n").await.unwrap();
        head
    });
    within(http_connect(&mut a, &node("http://h:1"), "h2:2")).await.unwrap();
    assert!(
        !server
            .await
            .unwrap()
            .to_ascii_lowercase()
            .contains("proxy-authorization")
    );
}

#[tokio::test]
async fn http_connect_rejects_non_200() {
    for status in [
        "HTTP/1.1 407 Proxy Authentication Required",
        "HTTP/1.1 502 Bad Gateway",
        "HTTP/1.1 2000 x",
        "garbage",
    ] {
        let (mut a, mut b) = duplex(1 << 16);
        let resp = format!("{status}\r\n\r\n");
        tokio::spawn(async move {
            read_head(&mut b).await;
            b.write_all(resp.as_bytes()).await.unwrap();
            b
        });
        let e = within(http_connect(&mut a, &node("http://h:1"), "t:1"))
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("refused") && e.contains(status), "{e}");
    }
}

#[tokio::test]
async fn http_connect_rejects_oversized_response_head() {
    let (mut a, mut b) = duplex(1 << 20);
    tokio::spawn(async move {
        read_head(&mut b).await;
        b.write_all(format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD as usize)).as_bytes())
            .await
            .unwrap();
        b
    });
    let e = within(http_connect(&mut a, &node("http://h:1"), "t:1"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("too large"), "{e}");
}

/// A CONNECT response head of exactly `len` bytes.
fn response_head(len: usize) -> Vec<u8> {
    let fixed = "HTTP/1.1 200 OK\r\nX: \r\n\r\n".len();
    format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "a".repeat(len - fixed)).into_bytes()
}

#[tokio::test]
async fn http_connect_head_limit_is_exactly_16_kib() {
    for (len, ok) in [(16 * 1024, true), (16 * 1024 + 1, false)] {
        let (mut a, mut b) = duplex(1 << 20);
        tokio::spawn(async move {
            read_head(&mut b).await;
            b.write_all(&response_head(len)).await.unwrap();
            b
        });
        let res = within(http_connect(&mut a, &node("http://h:1"), "t:1")).await;
        assert_eq!(res.is_ok(), ok, "{len}-byte head: {res:?}");
    }
}

#[tokio::test]
async fn http_connect_fails_on_early_eof() {
    let (mut a, mut b) = duplex(1 << 16);
    tokio::spawn(async move {
        read_head(&mut b).await;
        b.write_all(b"HTTP/1.1 200").await.unwrap();
    });
    assert!(http_connect(&mut a, &node("http://h:1"), "t:1").await.is_err());
}

// ---------- chain client: SOCKS5 ----------

#[tokio::test]
async fn socks5_connect_without_auth_wire_format() {
    let (mut a, mut b) = duplex(1 << 16);
    let server = tokio::spawn(async move {
        let mut greet = [0u8; 3];
        b.read_exact(&mut greet).await.unwrap();
        b.write_all(&[5, 0]).await.unwrap();
        let mut req = [0u8; 4 + 1 + 11 + 2];
        b.read_exact(&mut req).await.unwrap();
        b.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
        (greet, req, b)
    });
    within(socks5_connect(&mut a, &node("socks5://h:1"), "example.com:443"))
        .await
        .unwrap();
    let (greet, req, _b) = within(server).await.unwrap();
    assert_eq!(greet, [5, 1, 0]);
    assert_eq!(&req[..5], &[5, 1, 0, 3, 11]);
    assert_eq!(&req[5..16], b"example.com");
    assert_eq!(&req[16..], &443u16.to_be_bytes());
}

#[tokio::test]
async fn socks5_connect_with_auth_wire_format() {
    let (mut a, mut b) = duplex(1 << 16);
    let server = tokio::spawn(async move {
        let mut greet = [0u8; 3];
        b.read_exact(&mut greet).await.unwrap();
        b.write_all(&[5, 2]).await.unwrap();
        let mut auth = [0u8; 1 + 1 + 5 + 1 + 6];
        b.read_exact(&mut auth).await.unwrap();
        b.write_all(&[1, 0]).await.unwrap();
        let mut req = [0u8; 10];
        b.read_exact(&mut req).await.unwrap();
        // bound address as a domain name: must be consumed fully
        b.write_all(&[5, 0, 0, 3, 3, b'x', b'.', b'y', 0, 1]).await.unwrap();
        b.write_all(b"DATA").await.unwrap();
        (greet, auth, req, b)
    });
    within(socks5_connect(
        &mut a,
        &node("socks5://alice:s3cret@h:1"),
        "10.0.0.1:22",
    ))
    .await
    .unwrap();
    let (greet, auth, req, _b) = within(server).await.unwrap();
    assert_eq!(greet, [5, 1, 2]);
    assert_eq!(&auth, b"\x01\x05alice\x06s3cret");
    assert_eq!(req, [5, 1, 0, 1, 10, 0, 0, 1, 0, 22]);
    let mut data = [0u8; 4];
    a.read_exact(&mut data).await.unwrap();
    assert_eq!(&data, b"DATA");
}

#[tokio::test]
async fn socks5_connect_errors() {
    async fn run(n: &str, replies: &'static [u8]) -> String {
        let (mut a, mut b) = duplex(1 << 16);
        tokio::spawn(async move {
            b.write_all(replies).await.unwrap();
            let mut sink = vec![0u8; 1024];
            while b.read(&mut sink).await.unwrap_or(0) > 0 {}
        });
        within(socks5_connect(&mut a, &node(n), "t:1"))
            .await
            .unwrap_err()
            .to_string()
    }
    assert!(run("socks5://h:1", &[5, 0xff]).await.contains("auth method rejected"));
    assert!(
        run("socks5://u:p@h:1", &[5, 0]).await.contains("auth method rejected"),
        "no-auth offered to a client with credentials"
    );
    assert!(
        run("socks5://u:p@h:1", &[5, 2, 1, 1])
            .await
            .contains("authentication failed")
    );
    assert!(
        run("socks5://h:1", &[5, 0, 5, 5, 0, 1])
            .await
            .contains("failed (code 5)")
    );
    assert!(
        run("socks5://h:1", &[5, 0, 5, 0, 0, 9])
            .await
            .contains("bad address type")
    );
}

// ---------- HTTP listener (over an in-memory pipe) ----------

#[tokio::test]
async fn http_serve_missing_credentials_is_407_but_not_a_failed_attempt() {
    let (res, client) = http_req(&node("http://u:password-123@:0"), b"CONNECT h:1 HTTP/1.1\r\n\r\n").await;
    let e = res.err().unwrap();
    assert_ne!(e.kind(), io::ErrorKind::PermissionDenied);
    let resp = read_to_string(client).await;
    assert!(resp.starts_with("HTTP/1.1 407 "), "{resp}");
    assert!(
        resp.contains("Proxy-Authenticate: Basic realm=\"ghost-proxy\""),
        "{resp}"
    );
}

#[tokio::test]
async fn http_serve_wrong_credentials_is_407_and_a_failed_attempt() {
    for header in [
        "Proxy-Authorization: Basic dTp3cm9uZw==",
        "Proxy-Authorization: Basic dTpwYXNzd29yZC0xMjM=x",
    ] {
        let (res, client) = http_req(
            &node("http://u:password-123@:0"),
            format!("CONNECT h:1 HTTP/1.1\r\n{header}\r\n\r\n").as_bytes(),
        )
        .await;
        assert_eq!(res.err().unwrap().kind(), io::ErrorKind::PermissionDenied, "{header}");
        assert!(read_to_string(client).await.starts_with("HTTP/1.1 407 "));
    }
}

#[tokio::test]
async fn http_serve_other_auth_schemes_and_empty_tokens_are_treated_as_missing() {
    // nothing was guessed, so none of these count towards the lockout
    for header in [
        "Proxy-Authorization: Bearer dTpwYXNzd29yZC0xMjM=",
        "Proxy-Authorization: Basic ",
        "Proxy-Authorization:",
    ] {
        let (res, client) = http_req(
            &node("http://u:password-123@:0"),
            format!("CONNECT h:1 HTTP/1.1\r\n{header}\r\n\r\n").as_bytes(),
        )
        .await;
        assert_ne!(res.err().unwrap().kind(), io::ErrorKind::PermissionDenied, "{header}");
        assert!(read_to_string(client).await.starts_with("HTTP/1.1 407 "));
    }
}

#[tokio::test]
async fn http_serve_auth_header_and_scheme_are_case_insensitive() {
    let echo = echo_server().await;
    let req = format!("CONNECT {echo} HTTP/1.1\r\nproxy-AUTHORIZATION:   bAsIc dTpwYXNzd29yZC0xMjM=  \r\n\r\n");
    let (res, mut client) = http_req(&node("http://u:password-123@:0"), req.as_bytes()).await;
    let target = res.unwrap().target;
    assert_eq!(target, echo);
    assert_eq!(
        read_head(&mut client).await,
        "HTTP/1.1 200 Connection established\r\n\r\n"
    );
}

#[tokio::test]
async fn http_serve_rejects_smuggling_vectors_before_auth() {
    for line in [
        "X: a\rTransfer-Encoding: chunked",
        "X: a\r", // CR right before CRLF used to be trimmed away silently
        "X: a\0b",
        "X: a\x7fb",
        "X: a\x01b",
        " folded",
        "\tfolded",
    ] {
        let (res, client) = http_req(
            &node("http://u:password-123@:0"),
            format!("GET http://h/ HTTP/1.1\r\n{line}\r\n\r\n").as_bytes(),
        )
        .await;
        assert!(res.err().unwrap().to_string().contains("malformed"), "{line:?}");
        assert!(read_to_string(client).await.starts_with("HTTP/1.1 400 "), "{line:?}");
    }
}

#[tokio::test]
async fn http_serve_allows_tabs_inside_header_values() {
    let (res, client) = http_req(
        &node("http://u:password-123@:0"),
        b"CONNECT h:1 HTTP/1.1\r\nX-Tab: a\tb\r\n\r\n",
    )
    .await;
    assert!(res.is_err());
    assert!(
        read_to_string(client).await.starts_with("HTTP/1.1 407 "),
        "a tab is legal, so this reaches the auth check"
    );
}

#[tokio::test]
async fn http_serve_rejects_oversized_and_truncated_heads() {
    let big = format!("GET http://h/ HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD as usize));
    let (res, _c) = http_req(&node("http://:0"), big.as_bytes()).await;
    assert!(res.err().unwrap().to_string().contains("oversized"));

    let (mut client, server) = duplex(1 << 16);
    client
        .write_all(b"GET http://h/ HTTP/1.1\r\nHost: h\r\n")
        .await
        .unwrap();
    client.shutdown().await.unwrap();
    let e = http_serve(Box::new(server), &node("http://:0"), &[])
        .await
        .err()
        .unwrap();
    assert!(e.to_string().contains("truncated"));

    let (res, _c) = http_req(&node("http://:0"), b"\r\n").await;
    assert!(res.err().unwrap().to_string().contains("empty request"));

    // a lone CR at EOF does not end the head
    let (mut client, server) = duplex(1 << 16);
    client.write_all(b"GET http://h/ HTTP/1.1\r\n\r").await.unwrap();
    client.shutdown().await.unwrap();
    let e = within(http_serve(Box::new(server), &node("http://:0"), &[]))
        .await
        .err()
        .unwrap();
    assert!(e.to_string().contains("truncated"), "{e}");
}

/// A plain-HTTP request head of exactly `len` bytes for a closed port.
fn request_head(len: usize) -> Vec<u8> {
    let fixed = "GET http://127.0.0.1:1/ HTTP/1.1\r\nX: \r\n\r\n".len();
    format!(
        "GET http://127.0.0.1:1/ HTTP/1.1\r\nX: {}\r\n\r\n",
        "a".repeat(len - fixed)
    )
    .into_bytes()
}

#[tokio::test]
async fn http_serve_head_limit_is_exactly_16_kib() {
    // within the limit the head is parsed and the request is dialled (closed port -> 502)
    let (res, client) = http_req(&node("http://:0"), &request_head(16 * 1024)).await;
    assert!(res.is_err());
    assert!(read_to_string(client).await.starts_with("HTTP/1.1 502 "));
    let (res, _c) = http_req(&node("http://:0"), &request_head(16 * 1024 + 1)).await;
    assert!(res.err().unwrap().to_string().contains("oversized"));
}

#[tokio::test]
async fn http_serve_rejects_unsupported_request_forms() {
    for req in [
        "GET https://h/ HTTP/1.1",
        "GET /origin-form HTTP/1.1",
        "GET ftp://h/ HTTP/1.1",
    ] {
        let (res, client) = http_req(&node("http://:0"), format!("{req}\r\n\r\n").as_bytes()).await;
        assert!(res.err().unwrap().to_string().contains("unsupported request"), "{req}");
        assert!(read_to_string(client).await.starts_with("HTTP/1.1 400 "), "{req}");
    }
}

#[tokio::test]
async fn http_serve_connect_tunnels_including_early_bytes() {
    let echo = echo_server().await;
    // payload sent right behind the head (TLS ClientHello in real life) must reach the target
    let req = format!("CONNECT {echo} HTTP/1.1\r\n{AUTH}\r\n\r\nEARLY");
    let (res, mut client) = http_req(&node("http://u:password-123@:0"), req.as_bytes()).await;
    let Session {
        client: mut c,
        upstream: Upstream::Tcp(mut u),
        ..
    } = res.unwrap()
    else {
        panic!()
    };
    tokio::spawn(async move { copy_bidirectional_with_sizes(&mut c, &mut u, COPY_BUF, COPY_BUF).await });
    assert_eq!(
        read_head(&mut client).await,
        "HTTP/1.1 200 Connection established\r\n\r\n"
    );
    let mut early = [0u8; 5];
    client.read_exact(&mut early).await.unwrap();
    assert_eq!(&early, b"EARLY");
    echo_roundtrip(&mut client, b"more data").await;
}

#[tokio::test]
async fn http_serve_unreachable_target_is_502() {
    let dead = closed_port().await;
    let (res, client) = http_req(
        &node("http://:0"),
        format!("CONNECT {dead} HTTP/1.1\r\n\r\n").as_bytes(),
    )
    .await;
    assert!(res.is_err());
    assert!(read_to_string(client).await.starts_with("HTTP/1.1 502 "));
}

#[tokio::test]
async fn http_serve_plain_http_rewrites_to_origin_form_and_strips_hop_headers() {
    let up = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up.local_addr().unwrap().to_string();
    let upstream = tokio::spawn(async move {
        let (mut s, _) = up.accept().await.unwrap();
        let head = read_head(&mut s).await;
        let mut body = [0u8; 4];
        s.read_exact(&mut body).await.unwrap();
        (head, body)
    });
    let req = format!(
        "POST http://{up_addr}/p/a?q=1 HTTP/1.1\r\nHost: {up_addr}\r\n{AUTH}\r\nProxy-Connection: keep-alive\r\n\
         Connection: keep-alive\r\nKeep-Alive: timeout=5\r\nX-Custom: kept\r\nContent-Length: 4\r\n\r\nBODY"
    );
    let (res, _client) = http_req(&node("http://u:password-123@:0"), req.as_bytes()).await;
    let target = res.unwrap().target;
    assert_eq!(target, up_addr);
    let (head, body) = within(upstream).await.unwrap();
    assert!(head.starts_with("POST /p/a?q=1 HTTP/1.1\r\n"), "{head}");
    assert!(
        head.contains(&format!("Host: {up_addr}\r\n")) && head.contains("X-Custom: kept\r\n"),
        "{head}"
    );
    assert!(head.contains("Content-Length: 4\r\n"), "{head}");
    let lower = head.to_ascii_lowercase();
    for gone in [
        "proxy-authorization",
        "proxy-connection",
        "keep-alive",
        "connection: keep-alive",
    ] {
        assert!(!lower.contains(gone), "{gone} leaked: {head}");
    }
    assert!(head.ends_with("Connection: close\r\n\r\n"), "{head}");
    assert_eq!(&body, b"BODY");
}

#[tokio::test]
async fn http_serve_plain_http_without_path_requests_root() {
    let up = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up.local_addr().unwrap().to_string();
    let upstream = tokio::spawn(async move { read_head(&mut up.accept().await.unwrap().0).await });
    let (res, _client) = http_req(
        &node("http://:0"),
        format!("GET http://{up_addr} HTTP/1.0\r\n\r\n").as_bytes(),
    )
    .await;
    res.unwrap();
    assert!(within(upstream).await.unwrap().starts_with("GET / HTTP/1.0\r\n"));
}

// ---------- SOCKS5 listener (over an in-memory pipe) ----------

async fn socks_req(n: &Node, input: &[u8]) -> (io::Result<Session>, DuplexStream) {
    let (mut client, server) = duplex(1 << 16);
    client.write_all(input).await.unwrap();
    (
        within(socks5_serve(
            Box::new(server),
            n,
            &[],
            (ip("127.0.0.1"), ip("127.0.0.1")),
        ))
        .await,
        client,
    )
}

async fn read_n(c: &mut DuplexStream, n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    within(c.read_exact(&mut b)).await.unwrap();
    b
}

fn userpass(u: &str, p: &str) -> Vec<u8> {
    let mut m = vec![1, u.len() as u8];
    m.extend(u.as_bytes());
    m.push(p.len() as u8);
    m.extend(p.as_bytes());
    m
}

#[tokio::test]
async fn socks5_serve_rejects_other_versions() {
    let (res, _c) = socks_req(&node("socks5://u:password-123@:0"), &[4, 1, 0]).await;
    assert!(res.err().unwrap().to_string().contains("unsupported version 4"));
}

#[tokio::test]
async fn socks5_serve_requires_username_password_method() {
    for methods in [&[5u8, 1, 0][..], &[5, 0], &[5, 2, 0, 1]] {
        let (res, mut c) = socks_req(&node("socks5://u:password-123@:0"), methods).await;
        assert!(res.err().unwrap().to_string().contains("no acceptable auth method"));
        assert_eq!(read_n(&mut c, 2).await, [5, 0xff]);
    }
}

#[tokio::test]
async fn socks5_serve_wrong_credentials_are_a_failed_attempt() {
    for (u, p, ver) in [
        ("u", "wrong", 1),
        ("x", "password-123", 1),
        ("", "", 1),
        ("u", "password-123", 2),
    ] {
        let mut input = vec![5, 1, 2];
        let mut auth = userpass(u, p);
        auth[0] = ver;
        input.extend(auth);
        let (res, mut c) = socks_req(&node("socks5://u:password-123@:0"), &input).await;
        assert_eq!(
            res.err().unwrap().kind(),
            io::ErrorKind::PermissionDenied,
            "{u}:{p} v{ver}"
        );
        assert_eq!(read_n(&mut c, 4).await, [5, 2, 1, 1]);
    }
}

#[tokio::test]
async fn socks5_serve_bind_and_udp_need_enabling_and_other_commands_reply_7() {
    for (cmd, code, msg) in [
        (2u8, 2, "bind=true"),
        (3, 2, "udp=true"),
        (9, 7, "unsupported command 9"),
    ] {
        let mut input = vec![5, 1, 2];
        input.extend(userpass("u", "password-123"));
        input.extend([5, cmd, 0, 1, 127, 0, 0, 1, 0, 80]);
        let (res, mut c) = socks_req(&node("socks5://u:password-123@:0"), &input).await;
        let e = res.err().unwrap();
        assert!(e.to_string().contains(msg), "{e}");
        assert_eq!(is_denied(&e), code == 2);
        assert_eq!(read_n(&mut c, 14).await, [5, 2, 1, 0, 5, code, 0, 1, 0, 0, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn socks5_serve_connect_success_and_tunnel() {
    let echo = echo_server().await;
    let mut input = vec![5, 2, 0, 2];
    input.extend(userpass("u", "password-123"));
    input.push(5);
    input.push(1);
    input.push(0);
    encode_addr(&mut input, &echo).unwrap();
    let (res, mut c) = socks_req(&node("socks5://u:password-123@:0"), &input).await;
    let Session {
        client: mut s,
        upstream: Upstream::Tcp(mut u),
        target,
        ..
    } = res.unwrap()
    else {
        panic!()
    };
    assert_eq!(target, echo);
    tokio::spawn(async move { copy_bidirectional_with_sizes(&mut s, &mut u, COPY_BUF, COPY_BUF).await });
    assert_eq!(read_n(&mut c, 14).await, [5, 2, 1, 0, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    echo_roundtrip(&mut c, b"hello over socks").await;
}

#[tokio::test]
async fn socks5_serve_without_auth_uses_method_0() {
    let echo = echo_server().await;
    let mut input = vec![5, 1, 0, 5, 1, 0];
    encode_addr(&mut input, &echo).unwrap();
    let (res, mut c) = socks_req(&node("socks5://:0"), &input).await;
    res.unwrap();
    assert_eq!(read_n(&mut c, 12).await, [5, 0, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn socks5_serve_unreachable_target_replies_5() {
    let dead = closed_port().await;
    let mut input = vec![5, 1, 0, 5, 1, 0];
    encode_addr(&mut input, &dead).unwrap();
    let (res, mut c) = socks_req(&node("socks5://:0"), &input).await;
    assert!(res.is_err());
    assert_eq!(read_n(&mut c, 12).await, [5, 0, 5, 5, 0, 1, 0, 0, 0, 0, 0, 0]);
}

// ---------- rules, destination policy, users, limits ----------

/// A file in the temp directory, removed on drop.
struct TempFile(std::path::PathBuf);

impl TempFile {
    fn new(content: &str) -> TempFile {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = env::temp_dir().join(format!("ghost-proxy-unit-{}-{n}", std::process::id()));
        std::fs::write(&p, content).unwrap();
        TempFile(p)
    }
    fn path(&self) -> String {
        self.0.display().to_string()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[test]
fn rules_match_addresses_networks_and_keywords() {
    let r = Rules::parse("1.2.3.4, 10.0.0.0/8,2001:db8::/32,[2001:db9::1],private").unwrap();
    assert!(!r.whitelist);
    for hit in [
        "1.2.3.4",
        "10.255.0.1",
        "2001:db8::42",
        "2001:db9::1",
        "192.168.1.1",
        "172.31.255.255",
        "fd12::1",
    ] {
        assert!(r.hit_ip(ip(hit)), "{hit}");
    }
    for miss in ["1.2.3.5", "11.0.0.1", "2001:db9::2", "172.32.0.1", "8.8.8.8"] {
        assert!(!r.hit_ip(ip(miss)), "{miss}");
    }
    // IPv4-mapped IPv6 is the IPv4 address
    assert!(r.hit_ip(ip("::ffff:10.1.2.3")));
    assert!(r.hit_host("[::ffff:1.2.3.4]") && r.hit_host("1.2.3.4") && !r.hit_host("1.2.3.5"));
    // /0 matches its whole family only
    let all4 = Rules::parse("0.0.0.0/0").unwrap();
    assert!(all4.hit_ip(ip("8.8.8.8")) && !all4.hit_ip(ip("::1")));
}

#[test]
fn rules_match_domain_names() {
    let r = Rules::parse("exact.com,*.sub.com,.both.com").unwrap();
    assert!(r.hit_host("exact.com") && r.hit_host("EXACT.com.") && !r.hit_host("a.exact.com"));
    assert!(r.hit_host("a.sub.com") && r.hit_host("a.b.sub.com") && !r.hit_host("sub.com"));
    assert!(r.hit_host("both.com") && r.hit_host("x.both.com"));
    assert!(
        !r.hit_host("notboth.com") && !r.hit_host("xexact.com"),
        "suffix must start at a dot"
    );
}

#[test]
fn rules_parse_whitelists_files_and_errors() {
    assert!(Rules::parse("~10.0.0.0/8").unwrap().whitelist);
    let f = TempFile::new("# comment\n10.0.0.0/8\n\n  example.com  \n*.lan, 192.168.0.1\n");
    let r = Rules::parse(&f.path()).unwrap();
    assert!(
        r.hit_ip(ip("10.1.1.1")) && r.hit_host("example.com") && r.hit_host("nas.lan") && r.hit_ip(ip("192.168.0.1"))
    );
    assert!(Rules::parse(&format!("~{}", f.path())).unwrap().whitelist);
    // relative paths too (tests run in the package root)
    let rel = format!("./target/ghost-proxy-rules-{}", std::process::id());
    std::fs::write(&rel, "example.org\n").unwrap();
    let parsed = Rules::parse(&rel);
    let _ = std::fs::remove_file(&rel);
    assert!(parsed.unwrap().hit_host("example.org"));
    assert!(
        Rules::parse("../nonexistent-rules")
            .unwrap_err()
            .contains("../nonexistent-rules")
    );
    for (bad, msg) in [
        ("10.0.0.0/33", "bad prefix length"),
        ("::/129", "bad prefix length"),
        ("10.0.0.0/x", "bad prefix length"),
        ("example.com/8", "bad rule"),
        ("bad rule", "bad rule"),
        ("a*b.com", "bad rule"),
        ("*.", "bad rule"),
        (".", "bad rule"),
        ("", "empty rule list"),
        ("~", "empty rule list"),
        ("/nonexistent/rules", "/nonexistent/rules"),
    ] {
        let e = Rules::parse(bad).unwrap_err();
        assert!(e.contains(msg), "{bad:?}: {e}");
    }
}

#[test]
fn local_addresses_cover_the_proxy_host_and_cloud_metadata() {
    for local in [
        "127.0.0.1",
        "127.9.9.9",
        "::1",
        "0.0.0.0",
        "0.1.2.3",
        "::",
        "169.254.169.254",
        "fe80::1",
        "::ffff:127.0.0.1",
        "fd00:ec2::254",
        "100.100.100.200",
    ] {
        assert!(is_local(ip(local)), "{local}");
    }
    for public in [
        "8.8.8.8",
        "10.0.0.1",
        "192.168.1.1",
        "2001:db8::1",
        "fd00:ec2::253",
        "100.100.100.201",
    ] {
        assert!(!is_local(ip(public)), "{public}");
    }
}

#[test]
fn policy_combines_local_denial_and_bypass_rules() {
    let open = Policy::default();
    assert!(open.allows("localhost", Some(ip("127.0.0.1"))));
    let local = Policy {
        deny_local: true,
        bypass: None,
    };
    assert!(!local.allows("localhost", Some(ip("127.0.0.1"))));
    assert!(local.allows("example.com", Some(ip("93.184.216.34"))));
    assert!(
        local.allows("127.0.0.1", None),
        "through a chain the last hop decides about its own host"
    );

    let black = Policy {
        deny_local: true,
        bypass: Some(Rules::parse("blocked.com,10.0.0.0/8").unwrap()),
    };
    assert!(!black.allows("blocked.com", None) && !black.allows("blocked.com", Some(ip("8.8.8.8"))));
    assert!(
        !black.allows("rebind.evil", Some(ip("10.0.0.5"))),
        "a name resolving into a denied network"
    );
    assert!(black.allows("ok.com", Some(ip("8.8.8.8"))) && black.allows("ok.com", None));

    let white = Policy {
        deny_local: false,
        bypass: Some(Rules::parse("~.corp.com,10.0.0.0/8").unwrap()),
    };
    assert!(white.allows("git.corp.com", None) && white.allows("git.corp.com", Some(ip("8.8.8.8"))));
    assert!(
        white.allows("intranet", Some(ip("10.1.1.1"))),
        "a name resolving into an allowed network"
    );
    assert!(
        !white.allows("intranet", None),
        "names cannot be resolved here when going through a chain"
    );
    assert!(!white.allows("example.com", Some(ip("8.8.8.8"))));
}

#[test]
fn admission_rules() {
    let black = Rules::parse("203.0.113.0/24").unwrap();
    assert!(!black.admits(ip("203.0.113.7")) && black.admits(ip("198.51.100.1")));
    let white = Rules::parse("~203.0.113.0/24").unwrap();
    assert!(white.admits(ip("203.0.113.7")) && !white.admits(ip("198.51.100.1")));
    assert!(white.admits(ip("::ffff:203.0.113.7")));
}

#[test]
fn parse_proxy_listeners_deny_local_by_default() {
    for s in [":1", "http://:1", "socks5://:1", "https://:1"] {
        assert!(Node::parse(s).unwrap().policy.deny_local, "{s}");
    }
    assert!(!Node::parse("http://:1?allowLocal=true").unwrap().policy.deny_local);
    assert!(Node::parse("http://:1?allowLocal=0").unwrap().policy.deny_local);
    assert!(
        !Node::parse("tcp://:1/h:2").unwrap().policy.deny_local,
        "forward targets are chosen by the admin"
    );
}

#[test]
fn parse_limits_and_parameter_errors() {
    let n =
        Node::parse("http://:1?limiter.in=1MB&limiter.out=512KiB&limiter.conn.in=10k&limiter.conn.out=100&climiter=3")
            .unwrap();
    assert!(n.limits.listener_in.is_some() && n.limits.listener_out.is_some());
    assert_eq!((n.limits.conn_in, n.limits.conn_out), (Some(10 << 10), Some(100)));
    assert_eq!(n.limits.conns.unwrap().available_permits(), 3);
    assert_eq!(
        n.keys,
        [
            "limiter.in",
            "limiter.out",
            "limiter.conn.in",
            "limiter.conn.out",
            "climiter"
        ]
    );
    for (bad, msg) in [
        ("http://:1?climiter=1&climiter=2", "given twice"),
        ("http://:1?climiter=0", "positive number"),
        ("http://:1?climiter=x", "positive number"),
        ("http://:1?limiter.in=0", "bad size"),
        ("http://:1?limiter.in=1TB", "bad size"),
        ("http://:1?limiter.out=99999999999999999999", "bad size"),
        ("http://:1?allowLocal=yes", "not true or false"),
        ("http://:1?admission=", "empty rule list"),
    ] {
        let e = Node::parse(bad).unwrap_err();
        assert!(e.contains(msg), "{bad}: {e}");
    }
}

#[test]
fn parse_size_units() {
    for (v, n) in [
        ("100", 100),
        ("100B", 100),
        ("2k", 2048),
        ("2KB", 2048),
        ("2KiB", 2048),
        ("3MB", 3 << 20),
        ("1G", 1 << 30),
    ] {
        assert_eq!(parse_size(v), Ok(n), "{v}");
    }
    for bad in ["", "MB", "1.5MB", "-1", "0", "10 MB", "1XB"] {
        assert!(parse_size(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn hashed_passwords_log_in_and_are_never_passwords_themselves() {
    let h = crate::passwd::hash(b"correct-horse-battery").unwrap();
    assert!(
        crate::passwd::is_hash(&h) && crate::passwd::check_hash(&h).is_ok(),
        "{h}"
    );
    let f = TempFile::new(&format!("alice {h}\nbob plain-password-12\n"));
    let n = node(&format!("http://:1?authFile={}", f.path()));
    let login = |u: &'static str, p: &'static str| n.login(u.as_bytes(), p.as_bytes());
    assert_eq!(login("alice", "correct-horse-battery").await.as_deref(), Some("alice"));
    assert_eq!(
        login("alice", "correct-horse-battery").await.as_deref(),
        Some("alice"),
        "cached"
    );
    assert_eq!(login("alice", "correct-horse-batterY").await, None);
    assert_eq!(
        n.login(b"alice", h.as_bytes()).await,
        None,
        "the hash is not the password"
    );
    assert_eq!(login("bob", "plain-password-12").await.as_deref(), Some("bob"));
    assert_eq!(login("mallory", "correct-horse-battery").await, None, "unknown user");
    assert_eq!(
        login("bob", "correct-horse-battery").await,
        None,
        "alice's password is not bob's"
    );
    // HTTP Basic: a hashed user has no precomputed token, not even an empty one
    assert_eq!(n.user_by_token(""), None);
    for (cred, who) in [
        ("alice:correct-horse-battery".to_string(), Some("alice")),
        (format!("alice:{h}"), None),
        ("bob:plain-password-12".to_string(), Some("bob")),
    ] {
        assert_eq!(n.login_basic(&base64(cred.as_bytes())).await.as_deref(), who, "{cred}");
    }
    assert_eq!(n.login_basic("not base64!").await, None);
    for bad in [
        "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$",
        "$argon2id$nonsense",
        "$argon2x$v=19$m=1,t=1,p=1$c2FsdHNhbHQ$aGFzaA",
    ] {
        assert!(crate::passwd::check_hash(bad).is_err(), "{bad}");
    }
}

#[test]
fn unbase64_inverts_base64_and_rejects_the_rest() {
    for s in ["", "a", "ab", "abc", "abcd", "u:p#ss:word", "\u{0}\u{ff}"] {
        assert_eq!(unbase64(&base64(s.as_bytes())).as_deref(), Some(s.as_bytes()), "{s:?}");
    }
    for bad in ["a", "abc", "ab=c", "a===", "ab==cd==", "ab!d", "YQ=\n"] {
        assert_eq!(unbase64(bad), None, "{bad:?}");
    }
}

#[test]
fn auth_file_adds_users() {
    let f = TempFile::new("# user password\nalice correct-horse-battery\n\nbob p#ss-word-with-hash\n");
    let n = node(&format!("http://carol:password-carol@:1?authFile={}", f.path()));
    let names: Vec<&str> = n.users.iter().map(|(u, _)| u.as_str()).collect();
    assert_eq!(names, ["carol", "alice", "bob"]);
    assert_eq!(n.user_by_password(b"bob", b"p#ss-word-with-hash"), Some("bob"));
    assert_eq!(
        n.user_by_password(b"bob", b"correct-horse-battery"),
        None,
        "passwords are per user"
    );
    assert_eq!(n.user_by_token(&base64(b"alice:correct-horse-battery")), Some("alice"));
    assert_eq!(n.user_by_token(&base64(b"alice:p#ss-word-with-hash")), None);
    for (content, msg) in [
        ("alice\n", ":1: expected \"user password\""),
        ("ok pass-pass-pass\na b c\n", ":2: expected"),
        ("# nobody\n", "no users"),
    ] {
        let f = TempFile::new(content);
        let e = Node::parse(&format!("http://:1?authFile={}", f.path())).unwrap_err();
        assert!(e.contains(msg), "{content:?}: {e}");
    }
}

#[tokio::test]
async fn http_and_socks5_serve_each_user_and_report_who() {
    let f = TempFile::new("alice correct-horse-battery\nbob battery-staple-horse\n");
    let echo = echo_server().await;
    let n = node(&format!("http://:0?authFile={}", f.path()));
    for (user, pass) in [("alice", "correct-horse-battery"), ("bob", "battery-staple-horse")] {
        let tok = base64(format!("{user}:{pass}").as_bytes());
        let req = format!("CONNECT {echo} HTTP/1.1\r\nProxy-Authorization: Basic {tok}\r\n\r\n");
        let (res, _c) = http_req(&n, req.as_bytes()).await;
        assert_eq!(res.unwrap().user.as_deref(), Some(user));

        let mut input = vec![5, 1, 2];
        input.extend(userpass(user, pass));
        input.extend([5, 1, 0, 1, 127, 0, 0, 1]);
        input.extend(echo.rsplit(':').next().unwrap().parse::<u16>().unwrap().to_be_bytes());
        let (res, _c) = socks_req(&n, &input).await;
        assert_eq!(res.unwrap().user.as_deref(), Some(user));
    }
    let tok = base64(b"alice:battery-staple-horse");
    let req = format!("CONNECT {echo} HTTP/1.1\r\nProxy-Authorization: Basic {tok}\r\n\r\n");
    let (res, _c) = http_req(&n, req.as_bytes()).await;
    assert_eq!(res.err().unwrap().kind(), io::ErrorKind::PermissionDenied);
}

#[tokio::test]
async fn proxies_refuse_their_own_host_with_403_and_socks5_code_2() {
    let echo = echo_server().await;
    let mut n = node("http://u:password-123@:0");
    n.policy.deny_local = true;
    for target in [echo.clone(), echo.replace("127.0.0.1", "localhost")] {
        let req = format!("CONNECT {target} HTTP/1.1\r\n{AUTH}\r\n\r\n");
        let (res, client) = http_req(&n, req.as_bytes()).await;
        let e = res.err().unwrap();
        assert!(
            is_denied(&e) && e.kind() != io::ErrorKind::PermissionDenied,
            "not an auth failure: {e}"
        );
        assert!(
            read_to_string(client).await.starts_with("HTTP/1.1 403 Forbidden\r\n"),
            "{target}"
        );
    }
    let mut input = vec![5, 1, 2];
    input.extend(userpass("u", "password-123"));
    input.extend([5, 1, 0, 1, 127, 0, 0, 1]);
    input.extend(echo.rsplit(':').next().unwrap().parse::<u16>().unwrap().to_be_bytes());
    let (res, mut client) = socks_req(&n, &input).await;
    assert!(is_denied(&res.err().unwrap()));
    assert_eq!(read_n(&mut client, 4).await, [5, 2, 1, 0]);
    assert_eq!(
        read_n(&mut client, 2).await,
        [5, 2],
        "reply code 2: not allowed by ruleset"
    );
}

#[tokio::test]
async fn bypass_rules_refuse_targets_by_name_before_dialing_a_chain() {
    let policy = Policy {
        deny_local: false,
        bypass: Some(Rules::parse("*.blocked.test").unwrap()),
    };
    // the hop is a closed port: a denied target is refused without trying to reach it
    let hop = node(&format!("http://{}", closed_port().await));
    let e = within(dial(&[hop.clone().into()], "a.blocked.test:443", &policy))
        .await
        .err()
        .unwrap();
    assert!(is_denied(&e), "{e}");
    let e = within(dial(&[hop.into()], "ok.test:443", &policy)).await.err().unwrap();
    assert!(!is_denied(&e), "{e}");
}

#[test]
fn bucket_paces_to_its_rate() {
    let b = Bucket::new(1000);
    assert_eq!(b.take(1000), Duration::ZERO, "one second's burst is free");
    let wait = b.take(500);
    assert!(
        wait > Duration::from_millis(450) && wait <= Duration::from_millis(500),
        "{wait:?}"
    );
    let wait = b.take(500);
    assert!(
        wait > Duration::from_millis(950) && wait <= Duration::from_secs(1),
        "{wait:?}"
    );
    // it refills at the rate, up to one second's worth
    let b = Bucket::new(10_000);
    b.take(10_000);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(b.take(1_000), Duration::ZERO, "~2000 bytes came back");
    std::thread::sleep(Duration::from_millis(1_200));
    let wait = b.take(11_000);
    assert!(
        wait > Duration::from_millis(50) && wait <= Duration::from_millis(100),
        "capped at a second: {wait:?}"
    );
}

#[tokio::test]
async fn relay_limits_bandwidth_and_keeps_data_intact() {
    let (mut client, c) = duplex(1 << 20);
    let (u, mut upstream) = duplex(1 << 20);
    let limits = Limits {
        conn_in: Some(200 << 10),
        ..Default::default()
    };
    let relayed = tokio::spawn(async move { relay(Box::new(c), Box::new(u), &limits).await });
    let data: Vec<u8> = (0..400u32 << 10).map(|i| (i % 251) as u8).collect();
    let start = Instant::now();
    let sent = data.clone();
    tokio::spawn(async move {
        client.write_all(&sent).await.unwrap();
        client.shutdown().await.unwrap();
        client // keep the read side open
    });
    let mut got = Vec::new();
    within(upstream.read_to_end(&mut got)).await.unwrap();
    let took = start.elapsed();
    assert!(got == data, "data intact");
    // 200 KiB free burst, then 200 KiB at 200 KiB/s
    assert!(took >= Duration::from_millis(800), "took {took:?}");
    drop(upstream);
    let (up, down) = within(relayed).await.unwrap().unwrap();
    assert_eq!((up, down), (400 << 10, 0));
}

// ---------- listeners over real TCP ----------

#[tokio::test]
async fn tune_enables_nodelay_and_keepalive() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
    tune(&s);
    let sock = SockRef::from(&s);
    assert!(s.nodelay().unwrap());
    assert!(sock.keepalive().unwrap());
    assert_eq!(sock.tcp_keepalive_time().unwrap(), Duration::from_secs(60));
    assert_eq!(sock.tcp_keepalive_interval().unwrap(), Duration::from_secs(10));
    assert_eq!(sock.tcp_keepalive_retries().unwrap(), 3);
    #[cfg(target_os = "linux")]
    assert_eq!(sock.tcp_user_timeout().unwrap(), Some(Duration::from_secs(90)));
}

#[tokio::test]
async fn auto_mode_serves_http_and_socks5_on_one_port() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let auto = spawn("u:password-123@:0", &[]).await;
    let mut s = TcpStream::connect(&auto).await.unwrap();
    within(http_connect(
        &mut s,
        &node(&format!("http://u:password-123@{auto}")),
        &echo,
    ))
    .await
    .unwrap();
    let mut s = TcpStream::connect(&auto).await.unwrap();
    within(socks5_connect(
        &mut s,
        &node(&format!("socks5://u:password-123@{auto}")),
        &echo,
    ))
    .await
    .unwrap();
    echo_roundtrip(&mut s, b"auto").await;
}

#[tokio::test]
async fn tcp_forward_through_a_mixed_chain() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let http = spawn("http://u:p@:0", &[]).await;
    let socks = spawn("socks5://u:p@:0", &[]).await;
    let tcp = spawn(
        &format!("tcp://:0/{echo}"),
        &[format!("socks5://u:p@{socks}"), format!("http://u:p@{http}")],
    )
    .await;
    let mut s = TcpStream::connect(&tcp).await.unwrap();
    echo_roundtrip(&mut s, b"ping").await;
    // a large transfer arrives intact
    let data: Vec<u8> = (0..4_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let (mut r, mut w) = s.into_split();
    let sent = data.clone();
    let writer = tokio::spawn(async move { w.write_all(&sent).await.unwrap() });
    let mut got = vec![0u8; data.len()];
    r.read_exact(&mut got).await.unwrap();
    writer.await.unwrap();
    assert!(got == data);
}

#[tokio::test]
async fn tcp_forward_to_unreachable_target_closes_the_client() {
    let _l = LOOPBACK.read().await;
    let tcp = spawn(&format!("tcp://:0/{}", closed_port().await), &[]).await;
    let mut s = TcpStream::connect(&tcp).await.unwrap();
    assert!(s.read_u8().await.is_err());
}

#[tokio::test]
async fn chain_reports_a_refusing_hop() {
    let _l = LOOPBACK.read().await;
    let http = spawn("http://u:p@:0", &[]).await;
    let e = within(dial(
        &[node(&format!("http://u:wrong@{http}")).into()],
        "h:1",
        &Policy::default(),
    ))
    .await
    .err()
    .unwrap();
    assert!(e.to_string().contains("407"), "{e}");
    let closed = node(&format!("http://{}", closed_port().await));
    let e = within(dial(&[closed.into()], "h:1", &Policy::default()))
        .await
        .err()
        .unwrap();
    assert_eq!(e.kind(), io::ErrorKind::ConnectionRefused);
}

#[tokio::test]
async fn lockout_refuses_even_correct_credentials() {
    let _l = LOOPBACK.write().await;
    let echo = echo_server().await;
    let socks = spawn("socks5://u:password-123@:0", &[]).await;
    let good = node(&format!("socks5://u:password-123@{socks}"));
    let bad = node(&format!("socks5://u:nope@{socks}"));
    for _ in 0..MAX_AUTH_FAILS {
        assert!(
            within(socks5_connect(
                &mut TcpStream::connect(&socks).await.unwrap(),
                &bad,
                &echo
            ))
            .await
            .is_err()
        );
    }
    tokio::time::sleep(Duration::from_millis(50)).await; // the server records the failure after replying
    assert!(
        within(socks5_connect(
            &mut TcpStream::connect(&socks).await.unwrap(),
            &good,
            &echo
        ))
        .await
        .is_err()
    );
    lock(&FAILS).remove(&ban_key("127.0.0.1".parse().unwrap()));
    within(socks5_connect(
        &mut TcpStream::connect(&socks).await.unwrap(),
        &good,
        &echo,
    ))
    .await
    .unwrap();
}

#[tokio::test]
async fn handshake_limit_drops_extra_connections_from_one_client() {
    let _l = LOOPBACK.write().await;
    let auto = spawn("u:password-123@:0", &[]).await;
    // idle connections never finish their handshake
    let mut idle = Vec::new();
    for _ in 0..MAX_HANDSHAKES_PER_IP {
        idle.push(TcpStream::connect(&auto).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut extra = TcpStream::connect(&auto).await.unwrap();
    let n = timeout(Duration::from_secs(5), extra.read(&mut [0u8; 1]))
        .await
        .unwrap();
    assert!(matches!(n, Ok(0) | Err(_)), "the extra connection is closed at once");
    drop(idle);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut s = TcpStream::connect(&auto).await.unwrap();
    s.write_all(b"GET http://h/ HTTP/1.1\r\n\r\n").await.unwrap();
    assert!(
        read_head(&mut s).await.starts_with("HTTP/1.1 407 "),
        "slots are free again"
    );
}

// ---------- TLS ----------

#[tokio::test]
async fn admission_drops_clients_before_the_handshake() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let refused = spawn("http://u:password-123@:0?admission=127.0.0.0/8", &[]).await;
    let mut s = TcpStream::connect(&refused).await.unwrap();
    let mut b = [0u8; 1];
    assert_eq!(within(s.read(&mut b)).await.unwrap(), 0, "closed without a word");
    let admitted = spawn("http://u:password-123@:0?admission=~127.0.0.1", &[]).await;
    let hop = node(&format!("http://u:password-123@{admitted}"));
    let mut s = within(dial(&[hop.into()], &echo, &Policy::default())).await.unwrap();
    echo_roundtrip(&mut s, b"in").await;
}

#[tokio::test]
async fn climiter_caps_concurrent_connections_per_listener() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let proxy = spawn("http://u:password-123@:0?climiter=1", &[]).await;
    let hop = node(&format!("http://u:password-123@{proxy}"));
    let mut first = within(dial(&[hop.clone().into()], &echo, &Policy::default()))
        .await
        .unwrap();
    echo_roundtrip(&mut first, b"1").await;
    let mut s = TcpStream::connect(&proxy).await.unwrap();
    let mut b = [0u8; 1];
    assert_eq!(within(s.read(&mut b)).await.unwrap(), 0, "the second one is closed");
    drop(first);
    // the slot frees once the first connection ends
    let mut ok = false;
    for _ in 0..50 {
        if let Ok(mut s) = within(dial(&[hop.clone().into()], &echo, &Policy::default())).await {
            echo_roundtrip(&mut s, b"2").await;
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ok, "slot was released");
}

// ---------- chain hops with several nodes, chain bypass, metrics ----------

#[test]
fn parse_hops_with_several_nodes() {
    let n = node("socks5://u:p@a:1,b:2,[::1]:3?strategy=fifo&maxFails=2&failTimeout=1500ms&bypass=*.lan");
    assert_eq!(n.addrs, ["a:1", "b:2", "[::1]:3"]);
    assert_eq!(n.addr, "a:1");
    assert_eq!(
        (n.strategy, n.max_fails, n.fail_timeout),
        (Strategy::Fifo, 2, Duration::from_millis(1500))
    );
    let d = node("http://h:1");
    assert_eq!(
        (d.strategy, d.max_fails, d.fail_timeout),
        (Strategy::Round, 1, Duration::from_secs(30))
    );
    for (v, st) in [
        ("round", Strategy::Round),
        ("rr", Strategy::Round),
        ("random", Strategy::Random),
        ("rand", Strategy::Random),
        ("fifo", Strategy::Fifo),
        ("ha", Strategy::Fifo),
    ] {
        assert_eq!(node(&format!("http://h:1?strategy={v}")).strategy, st);
    }
    for (bad, msg) in [
        ("http://a:1,b", "invalid host:port"),
        ("http://a:1,", "invalid host:port"),
        ("http://h:1?strategy=hash", "not round, random or fifo"),
        ("http://h:1?maxFails=0", "positive number"),
        ("http://h:1?failTimeout=5x", "bad duration"),
    ] {
        let e = Node::parse(bad).unwrap_err();
        assert!(e.contains(msg), "{bad}: {e}");
    }
    let hop = Hop::new(n);
    assert_eq!(
        hop.nodes.iter().map(|n| n.addr.as_str()).collect::<Vec<_>>(),
        ["a:1", "b:2", "[::1]:3"]
    );
    assert!(
        hop.nodes
            .iter()
            .all(|n| n.addrs.len() == 1 && n.auth == Some(("u".into(), "p".into())))
    );
    assert!(
        !Arc::ptr_eq(&hop.nodes[0].stats, &hop.nodes[1].stats),
        "each node counts on its own"
    );
}

#[test]
fn parse_duration_units() {
    for (v, d) in [
        ("0", 0),
        ("7", 7000),
        ("7s", 7000),
        ("250ms", 250),
        ("2m", 120_000),
        ("1h", 3_600_000),
    ] {
        assert_eq!(parse_duration(v), Ok(Duration::from_millis(d)), "{v}");
    }
    for bad in ["", "s", "1.5s", "-1s", "10 s", "1d", "99999999999999999999h"] {
        assert!(parse_duration(bad).is_err(), "{bad}");
    }
}

fn hop_of(n: usize, params: &str) -> Hop {
    let addrs: Vec<String> = (1..=n).map(|i| format!("h{i}:1")).collect();
    Hop::new(node(&format!("http://{}?{params}", addrs.join(","))))
}

#[test]
fn hop_strategies_pick_nodes() {
    let round = hop_of(3, "strategy=round");
    assert_eq!((0..6).map(|_| round.pick()).collect::<Vec<_>>(), [0, 1, 2, 0, 1, 2]);
    let fifo = hop_of(3, "strategy=fifo");
    assert!((0..5).all(|_| fifo.pick() == 0));
    let random = hop_of(3, "strategy=random");
    let mut seen = [0; 3];
    for _ in 0..300 {
        seen[random.pick()] += 1;
    }
    assert!(seen.iter().all(|&c| c > 50), "roughly uniform: {seen:?}");
}

#[test]
fn hop_skips_failed_nodes_until_fail_timeout() {
    let h = hop_of(3, "strategy=fifo&failTimeout=100ms");
    h.failed(0);
    assert!(!h.available(0) && h.available(1));
    assert_eq!(h.pick(), 1);
    h.failed(1);
    assert_eq!(h.pick(), 2);
    h.failed(2);
    assert_eq!(h.pick(), 0, "all down: use them anyway, by strategy");
    std::thread::sleep(Duration::from_millis(120));
    assert!(h.available(0) && h.available(1), "back after failTimeout");
    h.failed(0);
    assert!(!h.available(0), "one more failure takes it out again");
    h.succeeded(0);
    assert!(h.available(0), "a success resets the count");
    assert_eq!(h.nodes[0].stats.errors.load(Relaxed), 2);
    assert_eq!(h.nodes[0].stats.conns.load(Relaxed), 1);

    let tolerant = hop_of(2, "strategy=fifo&maxFails=2");
    tolerant.failed(0);
    assert!(tolerant.available(0), "maxFails=2 allows one failure");
    tolerant.failed(0);
    assert!(!tolerant.available(0));
    // with every node down, round robin and random still pick a node that exists
    for strategy in ["round", "random"] {
        let h = hop_of(3, &format!("strategy={strategy}"));
        (0..3).for_each(|i| h.failed(i));
        assert!((0..20).all(|_| h.pick() < 3), "{strategy}");
    }
    let all_down = hop_of(3, "strategy=round");
    (0..3).for_each(|i| all_down.failed(i));
    assert_eq!((0..4).map(|_| all_down.pick()).collect::<Vec<_>>(), [0, 1, 2, 0]);
    // round robin goes around unavailable nodes too
    let round = hop_of(3, "strategy=round");
    round.failed(1);
    assert_eq!((0..4).map(|_| round.pick()).collect::<Vec<_>>(), [0, 2, 2, 0]);
}

#[test]
fn hop_bypass_rules() {
    let black = Hop::new(node("http://h:1?bypass=.lan,10.0.0.0/8"));
    assert!(black.skips("nas.lan") && black.skips("10.1.2.3") && !black.skips("example.com"));
    let white = Hop::new(node("http://h:1?bypass=~.corp.com"));
    assert!(!white.skips("git.corp.com") && white.skips("example.com"));
    assert!(!Hop::new(node("http://h:1")).skips("anything"));
}

#[tokio::test]
async fn dial_fails_over_to_another_node_and_remembers() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let good = spawn("http://u:password-123@:0", &[]).await;
    let dead = closed_port().await;
    let chain = [Hop::new(node(&format!(
        "http://u:password-123@{dead},{good}?strategy=fifo"
    )))];
    let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
    echo_roundtrip(&mut s, b"via the second node").await;
    let stat = |i: usize| {
        (
            chain[0].nodes[i].stats.errors.load(Relaxed),
            chain[0].nodes[i].stats.conns.load(Relaxed),
        )
    };
    assert_eq!((stat(0), stat(1)), ((1, 0), (0, 1)));
    // the dead node is now skipped without being tried
    within(dial(&chain, &echo, &Policy::default())).await.unwrap();
    assert_eq!((stat(0), stat(1)), ((1, 0), (0, 2)));
}

#[tokio::test]
async fn dial_fails_over_when_a_node_rejects_our_credentials() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let other = spawn("http://u:other-password@:0", &[]).await;
    let good = spawn("http://u:password-123@:0", &[]).await;
    let chain = [Hop::new(node(&format!(
        "http://u:password-123@{other},{good}?strategy=fifo"
    )))];
    let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
    echo_roundtrip(&mut s, b"407 is the node's problem").await;
    assert!(!chain[0].available(0));
}

#[tokio::test]
async fn dial_blames_the_next_hop_when_a_hop_cannot_reach_it() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let first = spawn("http://u:password-123@:0", &[]).await;
    let good = spawn("socks5://u:password-123@:0", &[]).await;
    let dead = closed_port().await;
    let chain = [
        Hop::new(node(&format!("http://u:password-123@{first}"))),
        Hop::new(node(&format!("socks5://u:password-123@{dead},{good}?strategy=fifo"))),
    ];
    let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
    echo_roundtrip(&mut s, b"x").await;
    assert_eq!(chain[0].nodes[0].stats.errors.load(Relaxed), 0, "the first hop is fine");
    assert_eq!(
        chain[1].nodes[0].stats.errors.load(Relaxed),
        1,
        "it could not reach the dead node"
    );
    assert!(!chain[1].available(0));
}

#[tokio::test]
async fn dial_does_not_blame_nodes_for_an_unreachable_or_refused_target() {
    let _l = LOOPBACK.read().await;
    let (a, b) = (
        spawn("http://u:password-123@:0", &[]).await,
        spawn("http://u:password-123@:0", &[]).await,
    );
    let chain = [Hop::new(node(&format!("http://u:password-123@{a},{b}?strategy=fifo")))];
    let e = within(dial(&chain, &closed_port().await, &Policy::default()))
        .await
        .err()
        .unwrap();
    assert_eq!(e.kind(), io::ErrorKind::ConnectionRefused, "{e}");
    assert!(chain[0].available(0) && chain[0].nodes[0].stats.errors.load(Relaxed) == 0);
    assert_eq!(chain[0].nodes[1].stats.errors.load(Relaxed), 0, "and no second attempt");
    // a hop that refuses the target by policy: 403 / SOCKS5 code 2 come back as denied
    let echo = echo_server().await;
    for scheme in ["http", "socks5"] {
        let strict = spawn(&format!("{scheme}://u:password-123@:0?bypass=127.0.0.1"), &[]).await;
        let chain = [Hop::new(node(&format!("{scheme}://u:password-123@{strict}")))];
        let e = within(dial(&chain, &echo, &Policy::default())).await.err().unwrap();
        assert!(is_denied(&e), "{scheme}: {e}");
        assert!(chain[0].available(0), "{scheme}: not the node's fault");
    }
}

#[tokio::test]
async fn chain_bypass_sends_matching_targets_around_the_hop() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    // the hop is dead: reaching the echo server proves the target went around it
    let dead = closed_port().await;
    for rule in ["127.0.0.1", "~10.0.0.0/8"] {
        let chain = [Hop::new(node(&format!("http://{dead}?bypass={rule}")))];
        let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
        echo_roundtrip(&mut s, rule.as_bytes()).await;
    }
    let chain = [Hop::new(node(&format!("http://{dead}?bypass=10.0.0.0/8")))];
    assert!(
        within(dial(&chain, &echo, &Policy::default())).await.is_err(),
        "not bypassed: uses the dead hop"
    );
    // a later hop's bypass cuts the chain there; earlier hops still apply
    let proxy = spawn("http://u:password-123@:0", &[]).await;
    let chain = [
        Hop::new(node(&format!("http://u:password-123@{proxy}"))),
        Hop::new(node(&format!("http://{dead}?bypass=127.0.0.1"))),
    ];
    let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
    echo_roundtrip(&mut s, b"cut").await;
    assert_eq!(chain[0].nodes[0].stats.conns.load(Relaxed), 1);
    // going around the chain still applies the listener's own destination policy
    let strict = Policy {
        deny_local: true,
        bypass: None,
    };
    let chain = [Hop::new(node(&format!("http://{dead}?bypass=127.0.0.1")))];
    assert!(is_denied(&within(dial(&chain, &echo, &strict)).await.err().unwrap()));
}

#[tokio::test]
async fn health_check_connections_are_not_handshake_errors() {
    let _l = LOOPBACK.read().await; // a ban on 127.0.0.1 would drop the request uncounted
    let (addr, n, _chain) = spawn_full("http://u:password-123@:0", &[]).await;
    for _ in 0..3 {
        drop(TcpStream::connect(&addr).await.unwrap()); // a TCP probe: connect, close
    }
    let mut s = TcpStream::connect(&addr).await.unwrap();
    s.write_all(b"x").await.unwrap(); // a real, broken request
    drop(s);
    for _ in 0..100 {
        if n.stats.errors.load(Relaxed) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        n.stats.errors.load(Relaxed),
        1,
        "only the request that sent bytes failed"
    );
}

#[tokio::test]
async fn listener_counters_track_tunnels_bytes_and_failures() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let (addr, n, chain) = spawn_full("http://u:password-123@:0?bypass=10.0.0.1", &[]).await;
    let stat = |c: &AtomicU64| c.load(Relaxed);
    let mut s = TcpStream::connect(&addr).await.unwrap();
    s.write_all(format!("CONNECT {echo} HTTP/1.1\r\n{AUTH}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    assert!(read_head(&mut s).await.starts_with("HTTP/1.1 200"));
    echo_roundtrip(&mut s, b"12345").await;
    assert_eq!((stat(&n.stats.conns), stat(&n.stats.active)), (1, 1));
    assert_eq!(
        (stat(&n.stats.bytes_in), stat(&n.stats.bytes_out)),
        (5, 5),
        "counted while the tunnel is open"
    );
    drop(s);
    for (req, what) in [
        (
            format!("CONNECT {echo} HTTP/1.1\r\nProxy-Authorization: Basic eDp5\r\n\r\n"),
            "auth",
        ),
        (format!("CONNECT 10.0.0.1:80 HTTP/1.1\r\n{AUTH}\r\n\r\n"), "denied"),
    ] {
        let mut s = TcpStream::connect(&addr).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        read_head(&mut s).await;
        let mut rest = Vec::new();
        within(s.read_to_end(&mut rest)).await.unwrap();
        let _ = what;
    }
    let mut ok = false;
    for _ in 0..100 {
        ok = stat(&n.stats.active) == 0 && stat(&n.stats.errors) == 2;
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ok, "the tunnel closed and both failures were counted");
    assert_eq!((stat(&n.stats.auth_fails), stat(&n.stats.denied)), (1, 1));
    lock(&FAILS).remove(&ban_key("127.0.0.1".parse().unwrap()));

    let text = render(std::slice::from_ref(&n), &[(String::new(), chain.clone())]);
    let l = format!("listener=\"http://{addr}\"");
    for line in [
        format!("ghost_listener_connections_total{{{l}}} 1"),
        format!("ghost_listener_connections_active{{{l}}} 0"),
        format!("ghost_listener_handshake_errors_total{{{l}}} 2"),
        format!("ghost_listener_auth_failures_total{{{l}}} 1"),
        format!("ghost_listener_denied_total{{{l}}} 1"),
        format!("ghost_listener_received_bytes_total{{{l}}} 5"),
        format!("ghost_listener_sent_bytes_total{{{l}}} 5"),
        format!("ghost_build_info{{version=\"{}\"}} 1", env!("CARGO_PKG_VERSION")),
        "# TYPE ghost_listener_connections_total counter".to_string(),
        "# TYPE ghost_listener_connections_active gauge".to_string(),
        "# TYPE process_start_time_seconds gauge".to_string(),
    ] {
        assert!(text.lines().any(|t| t == line), "missing {line:?} in\n{text}");
    }
    let value = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.parse::<f64>().ok())
            .unwrap_or(-1.0)
    };
    assert!(value("process_start_time_seconds") > 1.7e9, "{text}");
    if cfg!(target_os = "linux") {
        assert!(value("process_resident_memory_bytes") > 1e6, "{text}");
        assert!(value("process_cpu_seconds_total") >= 0.0, "{text}");
        assert!(value("process_open_fds") >= 3.0, "{text}");
        assert!(value("process_max_fds") >= value("process_open_fds"), "{text}");
    }
}

#[tokio::test]
async fn listener_counts_connections_dropped_before_the_handshake() {
    let _l = LOOPBACK.read().await;
    let (addr, n, _) = spawn_full("http://u:password-123@:0?admission=127.0.0.0/8", &[]).await;
    let mut s = TcpStream::connect(&addr).await.unwrap();
    let mut b = [0u8; 1];
    assert_eq!(within(s.read(&mut b)).await.unwrap(), 0);
    assert_eq!(n.stats.dropped.load(Relaxed), 1);
}

#[tokio::test]
async fn counted_streams_count_bytes_and_pass_flush_and_shutdown_through() {
    use std::pin::Pin;
    use tokio::io::ReadBuf;
    let stats = Arc::new(Stats::default());
    let (a, mut peer) = duplex(1024);
    let mut c = Counted {
        inner: Box::new(tokio::io::BufWriter::new(a)),
        stats: stats.clone(),
    };
    // flush reaches the buffered stream underneath
    c.write_all(b"buffered").await.unwrap();
    c.flush().await.unwrap();
    let mut got = [0u8; 8];
    within(peer.read_exact(&mut got)).await.unwrap();
    assert_eq!(&got, b"buffered");
    // a read into a partly filled buffer counts only the new bytes
    peer.write_all(b"abc").await.unwrap();
    let mut storage = [0u8; 16];
    let mut buf = ReadBuf::new(&mut storage);
    buf.put_slice(b"xyz12");
    within(std::future::poll_fn(|cx| Pin::new(&mut c).poll_read(cx, &mut buf)))
        .await
        .unwrap();
    assert_eq!(buf.filled(), b"xyz12abc");
    assert_eq!((stats.bytes_in.load(Relaxed), stats.bytes_out.load(Relaxed)), (3, 8));
    // shutdown reaches the peer as EOF
    c.shutdown().await.unwrap();
    let mut rest = Vec::new();
    within(peer.read_to_end(&mut rest)).await.unwrap();
    assert!(rest.is_empty());
}

#[test]
fn metrics_render_chain_nodes_and_escape_labels() {
    let chain = Arc::new(vec![
        Hop::new(node("socks5://a:1,b:2?strategy=fifo")),
        Hop::new(node("https://c:3")),
    ]);
    chain[0].failed(0);
    chain[0].succeeded(1);
    let named = render(&[], &[("c0".into(), chain.clone())]);
    assert!(named.contains("ghost_chain_node_up{chain=\"c0\",hop=\"1\",node=\"socks5://a:1\"}"));
    let text = render(&[], &[(String::new(), chain)]);
    for line in [
        "ghost_chain_node_up{hop=\"1\",node=\"socks5://a:1\"} 0",
        "ghost_chain_node_up{hop=\"1\",node=\"socks5://b:2\"} 1",
        "ghost_chain_node_up{hop=\"2\",node=\"https://c:3\"} 1",
        "ghost_chain_node_failures_total{hop=\"1\",node=\"socks5://a:1\"} 1",
        "ghost_chain_node_connections_total{hop=\"1\",node=\"socks5://b:2\"} 1",
        "# TYPE ghost_chain_node_up gauge",
    ] {
        assert!(text.lines().any(|t| t == line), "missing {line:?} in\n{text}");
    }
    // every sample of a family follows its own TYPE line
    let types: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("# TYPE ghost_")).collect();
    assert_eq!(types.len(), 12);
    let mut n = node("http://h:1");
    n.addr = "a\"b\\c\nd".into();
    let text = render(&[Arc::new(n)], &[]);
    assert!(text.contains("listener=\"http://a\\\"b\\\\c\\nd\""), "{text}");
}

#[tokio::test]
async fn metrics_endpoint_serves_metrics_and_404_elsewhere() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(serve_metrics(l, Arc::new(vec![]), Arc::default()));
    let get = |path: &'static str| async move {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut out = String::new();
        within(s.read_to_string(&mut out)).await.unwrap();
        out
    };
    let ok = get("/metrics").await;
    assert!(
        ok.starts_with("HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4\r\n"),
        "{ok}"
    );
    let body = ok.split("\r\n\r\n").nth(1).unwrap();
    assert!(ok.contains(&format!("Content-Length: {}\r\n", body.len())));
    assert!(body.starts_with("# HELP ghost_build_info"));
    assert!(get("/metrics?x=1").await.starts_with("HTTP/1.1 200 OK"));
    for other in ["/", "/metricsx", "/other"] {
        assert!(get(other).await.starts_with("HTTP/1.1 404 Not Found"), "{other}");
    }
}

// ---------- port ranges, several targets, UDP, BIND / rtcp ----------

#[test]
fn parse_port_ranges_and_target_lists() {
    let n = node("tcp://:8000-8002/10.0.0.1:9000-9002?climiter=5");
    assert_eq!((n.ports, n.target_ports), (Some((8000, 8002)), Some((9000, 9002))));
    let ns = n.expand().unwrap();
    let pairs: Vec<_> = ns
        .iter()
        .map(|n| (n.addr.as_str(), n.target.as_deref().unwrap()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("0.0.0.0:8000", "10.0.0.1:9000"),
            ("0.0.0.0:8001", "10.0.0.1:9001"),
            ("0.0.0.0:8002", "10.0.0.1:9002")
        ]
    );
    assert!(
        Arc::ptr_eq(
            ns[0].limits.conns.as_ref().unwrap(),
            ns[2].limits.conns.as_ref().unwrap()
        ),
        "limits are shared"
    );
    assert!(!Arc::ptr_eq(&ns[0].stats, &ns[1].stats), "counters are per port");
    assert!(
        ns.iter()
            .all(|n| n.ports.is_none() && n.target_ports.is_none() && n.addrs == [n.addr.clone()])
    );
    // one target for every port of the range
    let ns = node("http://127.0.0.1:7000-7001").expand().unwrap();
    assert_eq!(
        ns.iter().map(|n| n.addr.as_str()).collect::<Vec<_>>(),
        ["127.0.0.1:7000", "127.0.0.1:7001"]
    );
    let ns = node("tcp://:1-2/h:22").expand().unwrap();
    assert!(ns.iter().all(|n| n.target.as_deref() == Some("h:22")));
    assert_eq!(node("tcp://:1/h:22").expand().unwrap().len(), 1);
    let ns = node("tcp://:1-2/a:1,b:1").expand().unwrap();
    assert!(
        ns.iter().all(|n| n.targets == ["a:1", "b:1"]),
        "every port fails over between the targets"
    );

    let n = node("tcp://:2222/a:22,b:22,[::1]:22?strategy=fifo");
    assert_eq!(n.targets, ["a:22", "b:22", "[::1]:22"]);
    assert_eq!(n.target.as_deref(), Some("a:22"));
    let n = node("udp://:53/1.1.1.1:53?ttl=5s");
    assert_eq!((n.scheme.as_str(), n.ttl), ("udp", Duration::from_secs(5)));
    assert_eq!(node("udp://:53/h:53").ttl, Duration::from_secs(60));
    let n = node("socks5://u:p@:1080?udp=true&bind=1");
    assert!(n.udp && n.bind);

    for (bad, msg) in [
        ("tcp://:1-2,:5/a:1", "port range cannot be combined"),
        ("tcp://:1-2/a:1-2,b:1", "port range cannot be combined"),
        ("tcp://:1/a:1-3", "needs a listen port range"),
        ("tcp://:1-2/a:1-3", "differ in size"),
        ("tcp://:1-1025/a:1", "larger than 1024"),
    ] {
        let e = Node::parse(bad).and_then(Node::expand).unwrap_err();
        assert!(e.contains(msg), "{bad}: {e}");
    }
    assert_eq!(node("tcp://:1-1024/a:1").expand().unwrap().len(), 1024);
    assert!(
        Node::parse("tcp://:5-3/a:1").is_err(),
        "a backwards range is not a port"
    );
}

#[tokio::test]
async fn udp_target_success_resets_its_failures() {
    let n = node("udp://:0/127.0.0.1:9,127.0.0.1:9?maxFails=2&strategy=fifo");
    let sel = n.target_sel.as_ref().unwrap();
    sel.failed(0);
    assert!(crate::forward::udp_connect(&n, &[]).await.is_ok());
    sel.failed(0);
    assert!(sel.available(0), "one failure since the last success");
}

#[tokio::test]
async fn tcp_forward_fails_over_between_targets() {
    let _l = LOOPBACK.read().await;
    let (dead, echo) = (closed_port().await, echo_server().await);
    let addr = spawn(&format!("tcp://:0/{dead},{echo}?strategy=fifo"), &[]).await;
    for _ in 0..2 {
        let mut s = TcpStream::connect(&addr).await.unwrap();
        echo_roundtrip(&mut s, b"second target").await;
    }
    let addr = spawn(&format!("tcp://:0/{dead},{dead}"), &[]).await;
    let mut s = TcpStream::connect(&addr).await.unwrap();
    let mut b = [0u8; 1];
    assert_eq!(within(s.read(&mut b)).await.unwrap(), 0, "no target: closed");
    // a target the chain refuses by policy is not the target's fault and is not retried
    let strict = spawn("http://u:password-123@:0?bypass=127.0.0.1", &[]).await;
    let (addr, n, chain) = spawn_full(
        &format!("tcp://:0/{echo},{echo}?strategy=fifo"),
        &[format!("http://u:password-123@{strict}")],
    )
    .await;
    let mut s = TcpStream::connect(&addr).await.unwrap();
    assert_eq!(within(s.read(&mut b)).await.unwrap(), 0);
    let mut ok = false;
    for _ in 0..100 {
        ok = n.stats.denied.load(Relaxed) == 1;
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ok);
    assert!(n.target_sel.as_ref().unwrap().available(0));
    assert_eq!(chain[0].nodes[0].stats.conns.load(Relaxed), 0);
}

#[test]
fn tcp_forward_target_selection_remembers_failures() {
    let n = node("tcp://:1/a:1,b:1?strategy=fifo");
    let sel = n.target_sel.as_ref().unwrap();
    sel.failed(0);
    assert_eq!(sel.pick(), 1);
    let ns = node("tcp://:1-2/a:1-2").expand().unwrap();
    ns[0].target_sel.as_ref().unwrap().failed(0);
    assert!(
        ns[1].target_sel.as_ref().unwrap().available(0),
        "each port has its own target state"
    );
}

async fn udp_echo() -> SocketAddr {
    let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let a = s.local_addr().unwrap();
    tokio::spawn(async move {
        let mut b = [0u8; 2048];
        while let Ok((n, from)) = s.recv_from(&mut b).await {
            let _ = s.send_to(&b[..n], from).await;
        }
    });
    a
}

/// SOCKS5 greeting + auth + one request; returns the control connection and the reply address.
async fn socks5_cmd(addr: &str, cmd: u8, target: &str) -> (TcpStream, io::Result<String>) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut m = vec![5, 1, 2];
    m.extend(userpass("u", "password-123"));
    m.extend([5, cmd, 0]);
    encode_addr(&mut m, target).unwrap();
    s.write_all(&m).await.unwrap();
    let mut r = [0u8; 4];
    within(s.read_exact(&mut r)).await.unwrap();
    assert_eq!(r, [5, 2, 1, 0]);
    let res = within(socks5_reply(&mut s, "test")).await;
    (s, res)
}

fn udp_packet(target: &str, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0, 0, 0];
    encode_addr(&mut p, target).unwrap();
    p.extend(data);
    p
}

#[tokio::test]
async fn udp_goes_through_a_chain_in_a_udp_tunnel() {
    let _l = LOOPBACK.read().await;
    let echo = udp_echo().await;
    let (exit, exit_node, _) = spawn_full("socks5://u:password-123@:0?udp=true", &[]).await;
    let mid = spawn("http://u:password-123@:0", &[]).await;
    let chain = vec![
        format!("http://u:password-123@{mid}"),
        format!("socks5://u:password-123@{exit}"),
    ];

    // udp:// forwarding through http -> socks5
    let hops: Arc<Vec<Hop>> = Arc::new(chain.iter().map(|c| Hop::new(node(c))).collect());
    let n = Arc::new(node(&format!("udp://127.0.0.1:0/{echo}")));
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    tokio::spawn(udp_serve(sock, n.clone(), hops));
    let c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut b = [0u8; 2048];
    for msg in [&b"one"[..], b"two", &[7u8; 1400]] {
        c.send_to(msg, addr).await.unwrap();
        let (k, from) = within(c.recv_from(&mut b)).await.unwrap();
        assert_eq!((&b[..k], from), (msg, addr));
    }
    assert_eq!(n.stats.conns.load(Relaxed), 1, "one session, one tunnel");
    assert_eq!(exit_node.stats.conns.load(Relaxed), 1);
    assert_eq!(exit_node.stats.bytes_in.load(Relaxed), 1406);

    // SOCKS5 UDP ASSOCIATE on a listener with the same chain
    let front = spawn("socks5://u:password-123@:0?udp=true", &chain).await;
    let (_ctrl, relay) = socks5_cmd(&front, UDP_ASSOCIATE, "0.0.0.0:0").await;
    let relay: SocketAddr = relay.unwrap().parse().unwrap();
    c.send_to(&udp_packet(&format!("localhost:{}", echo.port()), b"named"), relay)
        .await
        .unwrap();
    let (k, _) = within(c.recv_from(&mut b)).await.unwrap();
    assert_eq!(
        &b[..k],
        &udp_packet(&echo.to_string(), b"named")[..],
        "resolved at the exit"
    );
}

#[tokio::test]
async fn socks5_udp_tunnel_frames_datagrams_on_the_stream() {
    let _l = LOOPBACK.read().await;
    let echo = udp_echo().await.to_string();
    let addr = spawn("socks5://u:password-123@:0?udp=true&bypass=127.0.0.9", &[]).await;
    let (mut s, bound) = socks5_cmd(&addr, UDP_TUN, "0.0.0.0:0").await;
    bound.unwrap();
    let mut b = vec![0u8; 65536];
    for msg in [&b"x"[..], &[1u8; 2000]] {
        write_dgram(&mut s, &echo, msg).await.unwrap();
        let (from, n) = within(read_dgram(&mut s, &mut b)).await.unwrap();
        assert_eq!((from.as_str(), &b[..n]), (echo.as_str(), msg));
    }
    // a denied destination is dropped, the tunnel stays up
    write_dgram(&mut s, "127.0.0.9:9", b"no").await.unwrap();
    write_dgram(&mut s, &echo, b"still").await.unwrap();
    let (_, n) = within(read_dgram(&mut s, &mut b)).await.unwrap();
    assert_eq!(&b[..n], b"still");

    let off = spawn("socks5://u:password-123@:0", &[]).await;
    let (_s, r) = socks5_cmd(&off, UDP_TUN, "0.0.0.0:0").await;
    assert!(is_denied(&r.unwrap_err()), "needs udp=true");
    let (_s, r) = socks5_cmd(&addr, UDP_TUN, "0.0.0.0:5000").await;
    assert!(r.is_err(), "bind mode is not supported");
}

#[tokio::test]
async fn socks5_udp_associate_relays_datagrams_while_the_client_is_connected() {
    let _l = LOOPBACK.read().await;
    let echo = udp_echo().await;
    let (addr, n, _) = spawn_full("socks5://u:password-123@:0?udp=true&bypass=127.0.0.9", &[]).await;
    let (ctrl, relay) = socks5_cmd(&addr, UDP_ASSOCIATE, "0.0.0.0:0").await;
    let relay: SocketAddr = relay.unwrap().parse().unwrap();
    assert_eq!(relay.ip(), ip("127.0.0.1"), "on the address the client connected to");
    let c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut b = [0u8; 2048];
    for msg in [&b"one"[..], b"two"] {
        c.send_to(&udp_packet(&echo.to_string(), msg), relay).await.unwrap();
        let (k, from) = within(c.recv_from(&mut b)).await.unwrap();
        assert_eq!(from, relay);
        assert_eq!(
            &b[..k],
            &udp_packet(&echo.to_string(), msg)[..],
            "the reply names its source"
        );
    }
    // a name works too; a fragment, a denied destination, and a stranger are dropped
    c.send_to(&udp_packet(&format!("localhost:{}", echo.port()), b"named"), relay)
        .await
        .unwrap();
    let (k, _) = within(c.recv_from(&mut b)).await.unwrap();
    assert!(b[..k].ends_with(b"named"));
    let mut frag = udp_packet(&echo.to_string(), b"frag");
    frag[2] = 1;
    c.send_to(&frag, relay).await.unwrap();
    c.send_to(&udp_packet("127.0.0.9:9", b"denied"), relay).await.unwrap();
    let stranger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    stranger
        .send_to(&udp_packet(&echo.to_string(), b"not mine"), relay)
        .await
        .unwrap();
    // a datagram from an address the client never sent to is not passed on
    stranger.send_to(b"spoofed reply", relay).await.unwrap();
    c.send_to(&udp_packet(&echo.to_string(), b"last"), relay).await.unwrap();
    let (k, _) = within(c.recv_from(&mut b)).await.unwrap();
    assert!(
        b[..k].ends_with(b"last"),
        "only the echo of 'last' arrives: {:?}",
        &b[..k]
    );
    assert!(
        timeout(Duration::from_millis(100), stranger.recv_from(&mut b))
            .await
            .is_err()
    );
    // replies are let through from every address the client sent to, not only the latest
    let (p1, p2) = (
        UdpSocket::bind("127.0.0.1:0").await.unwrap(),
        UdpSocket::bind("127.0.0.1:0").await.unwrap(),
    );
    let mut up = None; // destinations see the relay's outgoing socket and answer it
    for p in [&p1, &p2] {
        c.send_to(&udp_packet(&p.local_addr().unwrap().to_string(), b"hi"), relay)
            .await
            .unwrap();
        up = Some(within(p.recv_from(&mut b)).await.unwrap().1);
    }
    let up = up.unwrap();
    assert_ne!(up, relay, "a separate socket faces the destinations");
    stranger.send_to(b"spoofed reply", up).await.unwrap(); // never sent to: dropped
    p1.send_to(b"from p1", up).await.unwrap();
    let (k, _) = within(c.recv_from(&mut b)).await.unwrap();
    assert_eq!(
        &b[..k],
        &udp_packet(&p1.local_addr().unwrap().to_string(), b"from p1")[..]
    );
    assert_eq!(n.stats.denied.load(Relaxed), 1);
    assert_eq!(n.stats.bytes_in.load(Relaxed), (3 + 3 + 5 + 4 + 2 + 2) as u64);
    assert_eq!((n.stats.conns.load(Relaxed), n.stats.active.load(Relaxed)), (1, 1));
    // closing the TCP connection ends the association
    drop(ctrl);
    let mut done = false;
    for _ in 0..100 {
        done = n.stats.active.load(Relaxed) == 0;
        if done {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(done);
    c.send_to(&udp_packet(&echo.to_string(), b"late"), relay).await.unwrap();
    assert!(timeout(Duration::from_millis(100), c.recv_from(&mut b)).await.is_err());
}

#[tokio::test]
async fn socks5_udp_associate_with_a_client_port_only_accepts_that_port() {
    let _l = LOOPBACK.read().await;
    let echo = udp_echo().await;
    let addr = spawn("socks5://u:password-123@:0?udp=true", &[]).await;
    let c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (_ctrl, relay) = socks5_cmd(&addr, UDP_ASSOCIATE, &c.local_addr().unwrap().to_string()).await;
    let relay: SocketAddr = relay.unwrap().parse().unwrap();
    let mut b = [0u8; 2048];
    other
        .send_to(&udp_packet(&echo.to_string(), b"x"), relay)
        .await
        .unwrap();
    assert!(
        timeout(Duration::from_millis(100), other.recv_from(&mut b))
            .await
            .is_err()
    );
    c.send_to(&udp_packet(&echo.to_string(), b"y"), relay).await.unwrap();
    assert!(within(c.recv_from(&mut b)).await.is_ok());
}

#[tokio::test]
async fn socks5_bind_waits_for_a_connection_and_relays_it() {
    let _l = LOOPBACK.read().await;
    let (addr, n, _) = spawn_full("socks5://u:password-123@:0?bind=true", &[]).await;
    // two waiters for the same requested address share one port
    let (mut w1, bound) = socks5_cmd(&addr, BIND, "127.0.0.1:0").await;
    let bound = bound.unwrap();
    let (mut w2, bound2) = socks5_cmd(&addr, BIND, "127.0.0.1:0").await;
    assert_eq!(bound2.unwrap(), bound);
    let mut ws = Vec::new();
    for _ in 0..2 {
        let mut c = TcpStream::connect(&bound).await.unwrap();
        c.write_all(b"hello").await.unwrap();
        ws.push((c.local_addr().unwrap().to_string(), c));
    }
    let mut got = Vec::new();
    for w in [&mut w1, &mut w2] {
        let from = within(socks5_reply(w, "second")).await.unwrap();
        let mut b = [0u8; 5];
        within(w.read_exact(&mut b)).await.unwrap();
        assert_eq!(&b, b"hello");
        w.write_all(from.as_bytes()).await.unwrap();
        got.push(from);
    }
    got.sort();
    let mut want: Vec<String> = ws.iter().map(|(a, _)| a.clone()).collect();
    want.sort();
    assert_eq!(got, want, "the second reply names the connecting peer");
    for (a, c) in &mut ws {
        let mut b = vec![0u8; a.len()];
        within(c.read_exact(&mut b)).await.unwrap();
        assert_eq!(&b, a.as_bytes(), "each connection reached its own waiter");
    }
    assert_eq!(n.stats.conns.load(Relaxed), 2);
}

#[tokio::test]
async fn socks5_bind_errors() {
    let _l = LOOPBACK.read().await;
    let addr = spawn("socks5://u:password-123@:0?bind=true", &[]).await;
    let (_, r) = socks5_cmd(&addr, BIND, "localhost:0").await;
    assert!(r.unwrap_err().to_string().contains("code 1"));
    // a port another user holds cannot be taken over
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_, r) = socks5_cmd(&addr, BIND, &taken.local_addr().unwrap().to_string()).await;
    assert!(r.unwrap_err().to_string().contains("code 1"));
    let w = BindWaiter::open("127.0.0.1:0", "alice").unwrap();
    let port = w.addr().to_string();
    assert!(BindWaiter::open(&port, "bob").is_err(), "bob cannot share alice's port");
    assert!(
        BindWaiter::open(&port, "alice").is_err(),
        "the key is the requested address"
    );
}

#[tokio::test]
async fn bind_port_stays_open_for_the_grace_period_without_waiters() {
    tokio::time::pause();
    let w = BindWaiter::open("127.0.0.1:0", "grace").unwrap();
    let key = ("grace".to_string(), "127.0.0.1:0".to_string());
    drop(w);
    let open = || lock(&BINDS).contains_key(&key);
    tokio::time::sleep(BIND_GRACE - Duration::from_millis(1)).await;
    assert!(open());
    let w2 = BindWaiter::open("127.0.0.1:0", "grace").unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(open(), "a waiter is back: the first grace timer leaves it open");
    drop(w2);
    tokio::time::sleep(BIND_GRACE + Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
    assert!(!open());
}

#[tokio::test]
async fn dial_bind_needs_a_socks5_last_hop() {
    for chain in [vec![], vec![Hop::new(node("http://h:1"))]] {
        let e = dial_bind(&chain, "0.0.0.0:1").await.err().unwrap();
        assert!(e.to_string().contains("socks5"), "{e}");
    }
}

#[tokio::test]
async fn rtcp_forwards_connections_from_the_last_hop_back_to_the_target() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let server = spawn("socks5://u:password-123@:0?bind=true", &[]).await;
    let remote = closed_port().await;
    let n = Arc::new(node(&format!("rtcp://{remote}/{echo}")));
    // bypass= does not apply to BIND: the port must open on the last hop, not here
    let chain = Arc::new(vec![Hop::new(node(&format!(
        "socks5://u:password-123@{server}?bypass=127.0.0.1"
    )))]);
    rtcp_serve(n.clone(), chain).await;
    let mut s = None;
    for _ in 0..200 {
        if let Ok(c) = TcpStream::connect(&remote).await {
            s = Some(c);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut s = s.expect("the remote port opened");
    echo_roundtrip(&mut s, b"back through the tunnel").await;
    let mut more = Vec::new();
    for i in 0..8 {
        let mut c = TcpStream::connect(&remote).await.unwrap();
        echo_roundtrip(&mut c, format!("burst {i}").as_bytes()).await;
        more.push(c);
    }
    assert_eq!(n.stats.conns.load(Relaxed), 9);
}

#[tokio::test]
async fn udp_forward_relays_per_client_and_expires_idle_sessions() {
    let _l = LOOPBACK.read().await;
    let echo = udp_echo().await;
    let mut n = node(&format!("udp://127.0.0.1:0/{echo}?ttl=200ms"));
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    n.addr = addr.to_string();
    let n = Arc::new(n);
    tokio::spawn(udp_serve(sock, n.clone(), Default::default()));
    let (a, b) = (
        UdpSocket::bind("127.0.0.1:0").await.unwrap(),
        UdpSocket::bind("127.0.0.1:0").await.unwrap(),
    );
    let mut buf = [0u8; 64];
    for (c, msg) in [(&a, &b"from a"[..]), (&b, b"from b"), (&a, b"a again")] {
        c.send_to(msg, addr).await.unwrap();
        let (k, from) = within(c.recv_from(&mut buf)).await.unwrap();
        assert_eq!((&buf[..k], from), (msg, addr));
    }
    assert_eq!((n.stats.conns.load(Relaxed), n.stats.active.load(Relaxed)), (2, 2));
    assert_eq!(n.stats.bytes_in.load(Relaxed), 19);
    // traffic keeps a session alive past ttl; silence ends it
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        a.send_to(b"k", addr).await.unwrap();
        within(a.recv_from(&mut buf)).await.unwrap();
    }
    assert_eq!(n.stats.conns.load(Relaxed), 2, "a's session lived on");
    let mut ok = false;
    for _ in 0..100 {
        ok = n.stats.active.load(Relaxed) == 0;
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ok, "both sessions expired");
    a.send_to(b"new", addr).await.unwrap();
    within(a.recv_from(&mut buf)).await.unwrap();
    assert_eq!(n.stats.conns.load(Relaxed), 3);
}

#[tokio::test]
async fn udp_forward_admission() {
    let _l = LOOPBACK.read().await;
    let echo = udp_echo().await;
    let n = Arc::new(node(&format!("udp://127.0.0.1:0/{echo}?admission=~10.0.0.0/8")));
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    tokio::spawn(udp_serve(sock, n.clone(), Default::default()));
    let c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    c.send_to(b"x", addr).await.unwrap();
    let mut b = [0u8; 8];
    assert!(timeout(Duration::from_millis(100), c.recv_from(&mut b)).await.is_err());
    assert_eq!(n.stats.dropped.load(Relaxed), 1);
}

// ---------- WebSocket and multiplexing transports ----------

#[tokio::test]
async fn listeners_speak_only_their_own_protocol() {
    let _l = LOOPBACK.read().await;
    let http = spawn("http://u:password-123@:0", &[]).await;
    let mut s = TcpStream::connect(&http).await.unwrap();
    s.write_all(b"\x05\x01\x02\r\n\r\n").await.unwrap();
    assert!(
        read_head(&mut s).await.starts_with("HTTP/1.1 400"),
        "SOCKS5 bytes to an HTTP listener"
    );
    let socks = spawn("socks5://u:password-123@:0", &[]).await;
    let mut s = TcpStream::connect(&socks).await.unwrap();
    s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut out = Vec::new();
    let _ = within(s.read_to_end(&mut out)).await; // closed, or reset over the unread request
    assert!(out.is_empty(), "HTTP to a SOCKS5 listener: {out:?}");
}

#[test]
fn sha1_and_websocket_accept_key() {
    let hex = |b: [u8; 20]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    assert_eq!(hex(ws::sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    assert_eq!(hex(ws::sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
    // 56 bytes: the padding needs a second block
    let two_blocks = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    assert_eq!(hex(ws::sha1(two_blocks)), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
    assert_eq!(hex(ws::sha1(&[b'a'; 1000])), "291e9a6c66994949b57ba5e650361e98fc36b1ba");
    // RFC 6455 section 1.3
    assert_eq!(
        ws::accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
    assert_ne!(ws::random_bytes::<16>(), ws::random_bytes::<16>());
}

fn ws_pair() -> (ws::WsStream, ws::WsStream) {
    let (a, b) = duplex(1 << 20);
    (
        ws::WsStream::new(Box::new(a), true),
        ws::WsStream::new(Box::new(b), false),
    )
}

#[tokio::test]
async fn websocket_frames_carry_bytes_both_ways_at_every_length() {
    let (mut c, mut s) = ws_pair();
    for len in [0usize, 1, 125, 126, 127, 65535, 65536, 200_000] {
        let data: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
        for client_sends in [true, false] {
            let (from, to) = if client_sends {
                (&mut c, &mut s)
            } else {
                (&mut s, &mut c)
            };
            from.write_all(&data).await.unwrap();
            from.flush().await.unwrap();
            let mut got = vec![0u8; len];
            within(to.read_exact(&mut got)).await.unwrap();
            assert!(got == data, "{len} bytes");
        }
    }
}

/// A raw frame: FIN + opcode, optional mask, payload.
fn raw_frame(op: u8, mask: Option<[u8; 4]>, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0x80 | op];
    let m = if mask.is_some() { 0x80 } else { 0 };
    match payload.len() {
        n @ 0..=125 => f.push(m | n as u8),
        n @ 126..=0xffff => {
            f.push(m | 126);
            f.extend((n as u16).to_be_bytes());
        }
        n => {
            f.push(m | 127);
            f.extend((n as u64).to_be_bytes());
        }
    }
    match mask {
        Some(k) => {
            f.extend(k);
            f.extend(payload.iter().enumerate().map(|(i, b)| b ^ k[i % 4]));
        }
        None => f.extend(payload),
    }
    f
}

#[tokio::test]
async fn websocket_server_reads_masked_fragments_answers_pings_and_closes() {
    let (mut peer, b) = duplex(1 << 16);
    let mut s = ws::WsStream::new(Box::new(b), false);
    let k = Some([1, 2, 3, 4]);
    let mut input = raw_frame(2, k, b"hello ");
    input[0] &= 0x7f; // not FIN: a continuation follows
    input.extend(raw_frame(9, k, b"are you there"));
    input.extend(raw_frame(0, k, b"world"));
    input.extend(raw_frame(10, k, b"unsolicited pong"));
    input.extend(raw_frame(1, k, b"!")); // text frames are data too
    input.extend(raw_frame(8, k, &1000u16.to_be_bytes()));
    // dribble it in a byte at a time: frames can arrive in any pieces
    tokio::spawn(async move {
        for b in input {
            peer.write_all(&[b]).await.unwrap();
            tokio::task::yield_now().await;
        }
        let mut answer = vec![0u8; 2 + 13 + 2 + 2];
        peer.read_exact(&mut answer).await.unwrap();
        answer
    });
    let mut got = Vec::new();
    within(s.read_to_end(&mut got)).await.unwrap();
    assert_eq!(got, b"hello world!");
}

#[tokio::test]
async fn websocket_replies_to_ping_with_pong_and_to_close_with_close() {
    let (mut peer, b) = duplex(1 << 16);
    let mut s = ws::WsStream::new(Box::new(b), false);
    let k = Some([9, 8, 7, 6]);
    let mut input = raw_frame(9, k, b"ping!");
    input.extend(raw_frame(8, k, &1001u16.to_be_bytes()));
    peer.write_all(&input).await.unwrap();
    let mut got = Vec::new();
    within(s.read_to_end(&mut got)).await.unwrap();
    assert!(got.is_empty());
    let mut answer = vec![0u8; 2 + 5 + 2 + 2];
    within(peer.read_exact(&mut answer)).await.unwrap();
    assert_eq!(
        answer,
        [
            raw_frame(10, None, b"ping!"),
            raw_frame(8, None, &1001u16.to_be_bytes())
        ]
        .concat()
    );
    // a ping is answered while the stream waits for data, even if nobody writes to it; a control
    // payload that arrives in pieces does not swallow the frame after it
    let (mut peer, b) = duplex(1 << 16);
    let mut s = ws::WsStream::new(Box::new(b), false);
    let reader = tokio::spawn(async move {
        let mut b = [0u8; 4];
        s.read_exact(&mut b).await.map(|_| b)
    });
    let ping = raw_frame(9, k, b"split ping");
    peer.write_all(&ping[..9]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    peer.write_all(&[&ping[9..], &raw_frame(2, k, b"data")[..]].concat())
        .await
        .unwrap();
    let mut pong = vec![0u8; 2 + 10];
    within(peer.read_exact(&mut pong)).await.unwrap();
    assert_eq!(pong, raw_frame(10, None, b"split ping"));
    assert_eq!(&within(reader).await.unwrap().unwrap(), b"data");
    // flush writes out what a full connection held back
    let (mut peer, b) = duplex(64);
    let mut c = ws::WsStream::new(Box::new(b), true);
    let reader = tokio::spawn(async move {
        let mut got = vec![0u8; 4 + 4 + 1000];
        peer.read_exact(&mut got).await.map(|_| got)
    });
    c.write_all(&[7u8; 1000]).await.unwrap();
    c.flush().await.unwrap();
    let got = within(reader).await.unwrap().unwrap();
    assert_eq!(got[..2], [0x82, 0x80 | 126]);
    drop(c);
    // our own shutdown sends a close frame (and only one)
    let (mut peer, b) = duplex(1 << 16);
    let mut c = ws::WsStream::new(Box::new(b), true);
    c.shutdown().await.unwrap();
    let mut out = Vec::new();
    within(peer.read_to_end(&mut out)).await.unwrap();
    assert_eq!(
        (out.len(), out[0], out[1]),
        (2 + 4 + 2, 0x88, 0x82),
        "masked close from the client"
    );
}

#[tokio::test]
async fn websocket_rejects_protocol_violations() {
    for (client_side, frame, msg) in [
        (false, raw_frame(2, None, b"x"), "masking"),        // the client must mask
        (true, raw_frame(2, Some([1; 4]), b"x"), "masking"), // the server must not
        (
            false,
            [&[0xc2u8][..], &raw_frame(2, Some([1; 4]), b"x")[1..]].concat(),
            "reserved bits",
        ),
        (false, raw_frame(3, Some([1; 4]), b"x"), "opcode 3"),
        (false, raw_frame(9, Some([1; 4]), &[0; 126]), "opcode 9"), // control frames are short
        (
            false,
            [&[0x09u8][..], &raw_frame(9, Some([1; 4]), b"x")[1..]].concat(),
            "opcode 9",
        ), // and not fragmented
    ] {
        let (mut peer, b) = duplex(1 << 16);
        let mut s = ws::WsStream::new(Box::new(b), client_side);
        peer.write_all(&frame).await.unwrap();
        let mut buf = [0u8; 8];
        let e = within(s.read(&mut buf)).await.unwrap_err();
        assert!(e.to_string().contains(msg), "{e}");
    }
    // EOF inside a frame is an error; between frames it is the end of the stream
    let (mut peer, b) = duplex(1 << 16);
    let mut s = ws::WsStream::new(Box::new(b), false);
    peer.write_all(&raw_frame(2, Some([1; 4]), b"abcdef")[..8])
        .await
        .unwrap();
    drop(peer);
    let mut out = Vec::new();
    assert_eq!(
        within(s.read_to_end(&mut out)).await.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

async fn ws_handshake(request: &str, path: &str) -> (io::Result<()>, String) {
    let (mut peer, b) = duplex(1 << 16);
    peer.write_all(request.as_bytes()).await.unwrap();
    let res = within(ws::accept(Box::new(b), path)).await.map(drop);
    let mut head = vec![0u8; 512];
    let n = within(peer.read(&mut head)).await.unwrap();
    (res, String::from_utf8_lossy(&head[..n]).into_owned())
}

#[tokio::test]
async fn websocket_server_handshake() {
    let good = "GET /ws?x=1 HTTP/1.1\r\nHost: h\r\nUpgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\n\
                Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
    let (res, head) = ws_handshake(good, "/ws").await;
    res.unwrap();
    assert_eq!(
        head,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n"
    );
    for (req, path, status) in [
        (good.to_string(), "/other", "404"),
        (good.replacen("GET", "POST", 1), "/ws", "404"),
        (good.replace("Upgrade: WebSocket\r\n", ""), "/ws", "400"),
        (good.replace("keep-alive, Upgrade", "keep-alive"), "/ws", "400"),
        (good.replace("Version: 13", "Version: 8"), "/ws", "400"),
        (
            good.replace("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n", ""),
            "/ws",
            "400",
        ),
    ] {
        let (res, head) = ws_handshake(&req, path).await;
        assert!(
            res.is_err() && head.starts_with(&format!("HTTP/1.1 {status} ")),
            "{req:?}: {head}"
        );
    }
    let (mut peer, b) = duplex(1 << 16);
    peer.write_all(&[b'a'; MAX_HEAD as usize + 1]).await.unwrap();
    assert!(
        within(ws::accept(Box::new(b), "/ws"))
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("too large")
    );
}

#[tokio::test]
async fn websocket_client_handshake_checks_the_answer() {
    for (answer, ok) in [("101", true), ("200", false), ("101-badkey", false)] {
        let (mut peer, b) = duplex(1 << 16);
        let server = tokio::spawn(async move {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(peer.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap();
            let key = head
                .lines()
                .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
                .unwrap();
            let accept = if answer == "101-badkey" {
                "x".to_string()
            } else {
                ws::accept_key(key)
            };
            let status = if answer == "200" {
                "200 OK"
            } else {
                "101 Switching Protocols"
            };
            peer.write_all(format!("HTTP/1.1 {status}\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").as_bytes())
                .await
                .unwrap();
            (head, peer)
        });
        let res = within(ws::connect(Box::new(b), "example.com:443", "/tunnel")).await;
        let (head, _peer) = server.await.unwrap();
        assert!(
            head.starts_with("GET /tunnel HTTP/1.1\r\nHost: example.com:443\r\nUpgrade: websocket\r\n"),
            "{head}"
        );
        assert_eq!(res.is_ok(), ok, "{answer}");
    }
}

fn mux_pair() -> (Arc<mux::Session>, Arc<mux::Session>) {
    let (a, b) = duplex(1 << 20);
    (
        mux::Session::new(Box::new(a), true),
        mux::Session::new(Box::new(b), false),
    )
}

#[tokio::test]
async fn mux_streams_are_independent_and_end_with_fin() {
    let (client, server) = mux_pair();
    let echo = tokio::spawn(async move {
        while let Some(mut s) = server.accept().await {
            tokio::spawn(async move {
                let mut data = Vec::new();
                s.read_to_end(&mut data).await.unwrap();
                s.write_all(&data).await.unwrap();
                s.shutdown().await.unwrap();
            });
        }
    });
    let mut jobs = Vec::new();
    for i in 0..8u8 {
        let client = client.clone();
        jobs.push(tokio::spawn(async move {
            let mut s = client.open().await.unwrap();
            let data: Vec<u8> = (0..300_000).map(|j| (j as u8) ^ i).collect();
            s.write_all(&data).await.unwrap();
            s.shutdown().await.unwrap();
            let mut back = Vec::new();
            s.read_to_end(&mut back).await.unwrap();
            assert!(back == data, "stream {i}");
        }));
    }
    for j in jobs {
        within(j).await.unwrap();
    }
    assert!(!client.is_closed());
    drop(client);
    echo.abort();
}

/// Raw smux v1 frame.
fn smux(cmd: u8, sid: u32, data: &[u8]) -> Vec<u8> {
    let mut f = vec![1, cmd];
    f.extend((data.len() as u16).to_le_bytes());
    f.extend(sid.to_le_bytes());
    f.extend(data);
    f
}

#[tokio::test]
async fn mux_wire_format_matches_smux_v1() {
    let (a, mut peer) = duplex(1 << 16);
    let client = mux::Session::new(Box::new(a), true);
    let mut s1 = client.open().await.unwrap();
    let mut s3 = client.open().await.unwrap();
    s1.write_all(b"one").await.unwrap();
    s3.shutdown().await.unwrap();
    let want = [smux(0, 1, b""), smux(0, 3, b""), smux(2, 1, b"one"), smux(1, 3, b"")].concat();
    let mut got = vec![0u8; want.len()];
    within(peer.read_exact(&mut got)).await.unwrap();
    assert_eq!(got, want, "SYN with odd ids, PSH, FIN; little-endian length and id");
    // data for stream 1, a NOP, data for an unknown stream, then FIN: s1 reads it and ends
    peer.write_all(
        &[
            smux(2, 1, b"back"),
            smux(3, 0, b""),
            smux(2, 99, b"lost"),
            smux(1, 1, b""),
        ]
        .concat(),
    )
    .await
    .unwrap();
    let mut back = Vec::new();
    within(s1.read_to_end(&mut back)).await.unwrap();
    assert_eq!(back, b"back");
    // SYN from a server is ignored by a client (more than its accept queue holds), and an empty
    // PSH is not the end of a stream
    let mut s5 = client.open().await.unwrap();
    let mut syn = [0u8; 8];
    within(peer.read_exact(&mut syn)).await.unwrap();
    assert_eq!(syn.to_vec(), smux(0, 5, b""));
    let mut junk: Vec<u8> = (0..100).flat_map(|i| smux(0, 2 * i + 2, b"")).collect();
    junk.extend(smux(2, 5, b""));
    junk.extend(smux(2, 5, b"after"));
    peer.write_all(&junk).await.unwrap();
    let mut b5 = [0u8; 5];
    within(s5.read_exact(&mut b5)).await.unwrap();
    assert_eq!(&b5, b"after");
    s5.shutdown().await.unwrap();
    within(peer.read_exact(&mut syn)).await.unwrap();
    assert_eq!(syn.to_vec(), smux(1, 5, b""));
    // dropping a stream that was not shut down sends its FIN
    drop(s1);
    let mut fin = [0u8; 8];
    within(peer.read_exact(&mut fin)).await.unwrap();
    assert_eq!(fin.to_vec(), smux(1, 1, b""));
    // a frame with another version ends the session: open streams see EOF
    peer.write_all(&[2, 2, 0, 0, 3, 0, 0, 0]).await.unwrap();
    let mut rest = Vec::new();
    within(s3.read_to_end(&mut rest)).await.unwrap();
    for _ in 0..100 {
        if client.is_closed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(client.is_closed());
    assert!(client.open().await.is_err());
}

#[tokio::test]
async fn mux_server_refuses_streams_beyond_the_limit_and_unknown_commands() {
    let (b, mut peer) = duplex(1 << 20);
    let server = mux::Session::new(Box::new(b), false);
    let mut frames = Vec::new();
    for sid in 0..=mux::MAX_STREAMS as u32 {
        frames.extend(smux(0, 2 * sid + 1, b""));
    }
    peer.write_all(&frames).await.unwrap();
    let mut held = Vec::new();
    for _ in 0..mux::MAX_STREAMS {
        held.push(within(server.accept()).await.unwrap());
    }
    let over = 2 * mux::MAX_STREAMS as u32 + 1;
    let mut fin = [0u8; 8];
    within(peer.read_exact(&mut fin)).await.unwrap();
    assert_eq!(fin.to_vec(), smux(1, over, b""), "one stream too many is refused");
    peer.write_all(&smux(7, 1, b"")).await.unwrap();
    assert!(
        within(server.accept()).await.is_none(),
        "an unknown command ends the session"
    );
}

#[tokio::test]
async fn mux_keepalive_sends_nops_and_times_out_a_silent_peer() {
    tokio::time::pause();
    let (a, mut peer) = duplex(1 << 16);
    let client = mux::Session::new(Box::new(a), true);
    let mut nop = [0u8; 8];
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_secs(10)).await;
        within(peer.read_exact(&mut nop)).await.unwrap();
        assert_eq!(nop.to_vec(), smux(3, 0, b""), "a NOP every 10 s");
    }
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert!(client.is_closed(), "nothing heard for 30 s");
}

#[tokio::test]
async fn mux_pool_shares_one_session_and_replaces_a_dead_one() {
    let pool = mux::Pool::default();
    let dials = Arc::new(AtomicU64::new(0));
    let peers = Arc::new(Mutex::new(Vec::new()));
    let dial = || {
        let (dials, peers) = (dials.clone(), peers.clone());
        async move {
            dials.fetch_add(1, Relaxed);
            let (a, b) = duplex(1 << 16);
            lock(&peers).push(b);
            Ok::<Stream, io::Error>(Box::new(a))
        }
    };
    let _s1 = pool.stream(dial).await.unwrap();
    let _s2 = pool.stream(dial).await.unwrap();
    assert_eq!(dials.load(Relaxed), 1);
    lock(&peers).clear(); // the connection dies
    let mut ok = false;
    for _ in 0..100 {
        if pool.stream(dial).await.is_ok() && dials.load(Relaxed) == 2 {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(ok, "a new session after the old one closed");
    let failing = || async { Err::<Stream, _>(err("refused")) };
    let pool = mux::Pool::default();
    assert!(pool.stream(failing).await.is_err());
}

#[test]
fn parse_websocket_transports() {
    for (url, scheme, t, tls, name) in [
        ("ws://:1", "auto", Transport::Ws, false, "ws"),
        ("wss://:1", "auto", Transport::Ws, true, "wss"),
        ("mws://:1", "auto", Transport::Mws, false, "mws"),
        ("mwss://:1", "auto", Transport::Mws, true, "mwss"),
        ("socks5+ws://:1", "socks5", Transport::Ws, false, "socks5+ws"),
        ("socks+mwss://:1", "socks5", Transport::Mws, true, "socks5+mwss"),
        ("http+wss://:1", "http", Transport::Ws, true, "http+wss"),
        ("https://:1", "http", Transport::Tcp, true, "https"),
        ("http+tls://:1", "http", Transport::Tcp, true, "https"),
        ("socks5+tls://:1", "socks5", Transport::Tcp, true, "socks5+tls"),
        ("tcp://:1/h:1", "tcp", Transport::Tcp, false, "tcp"),
    ] {
        let n = node(url);
        assert_eq!(
            (n.scheme.as_str(), n.transport, n.tls, n.name().as_str()),
            (scheme, t, tls, name),
            "{url}"
        );
        assert_eq!(n.ws_path, "/ws");
    }
    let n = node("ws://h:1?path=/tunnel&host=cdn.example.com");
    assert_eq!(
        (n.ws_path.as_str(), n.ws_host.as_deref()),
        ("/tunnel", Some("cdn.example.com"))
    );
    assert_eq!(node("ws://h:1?ws.path=/a&ws.host=b").ws_path, "/a");
    for (bad, msg) in [
        ("socks5+obfs4://:1", "unknown transport \"obfs4\""),
        ("ws://:1?path=ws", "must start with /"),
    ] {
        let e = Node::parse(bad).unwrap_err();
        assert!(e.contains(msg), "{bad}: {e}");
    }
    assert_eq!(node("auto+tls://:1").name(), "auto+tls");
    let hop = Hop::new(node("socks5+mws://a:1,b:1"));
    assert!(
        !Arc::ptr_eq(&hop.nodes[0].mux, &hop.nodes[1].mux),
        "each node has its own session"
    );
}

#[tokio::test]
async fn proxies_over_websocket_and_mux_transports() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    for scheme in ["ws", "mws", "socks5+ws", "http+ws", "socks5+mws", "http+mws"] {
        let server = spawn(&format!("{scheme}://u:password-123@:0?path=/t"), &[]).await;
        let proto = if scheme.starts_with("socks5") { "socks5" } else { "http" };
        let t = scheme.rsplit('+').next().unwrap();
        let chain = [Hop::new(node(&format!(
            "{proto}+{t}://u:password-123@{server}?path=/t"
        )))];
        for i in 0..3 {
            let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
            echo_roundtrip(&mut s, format!("{scheme} {i}").as_bytes()).await;
        }
    }
    // auto over WebSocket serves both protocols
    let server = spawn("ws://u:password-123@:0", &[]).await;
    for proto in ["http", "socks5"] {
        let chain = [Hop::new(node(&format!("{proto}+ws://u:password-123@{server}")))];
        let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
        echo_roundtrip(&mut s, proto.as_bytes()).await;
    }
    // the wrong path is refused by the server and blamed on the node
    let chain = [Hop::new(node(&format!("ws://u:password-123@{server}?path=/nope")))];
    let e = within(dial(&chain, &echo, &Policy::default())).await.err().unwrap();
    assert!(e.to_string().contains("404"), "{e}");
    assert!(!chain[0].available(0));
}

#[tokio::test]
async fn mws_connections_share_one_tcp_connection() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let (server, sn, _) = spawn_full("socks5+mws://u:password-123@:0", &[]).await;
    // count TCP connections with a tcp:// forward in front of the server
    let (front, fwd, _) = spawn_full(&format!("tcp://:0/{server}"), &[]).await;
    let chain = [Hop::new(node(&format!("socks5+mws://u:password-123@{front}")))];
    let mut open = Vec::new();
    for i in 0..5 {
        let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
        echo_roundtrip(&mut s, format!("stream {i}").as_bytes()).await;
        open.push(s);
    }
    assert_eq!(fwd.stats.conns.load(Relaxed), 1, "one TCP connection");
    assert_eq!(sn.stats.conns.load(Relaxed), 5, "five tunnels");
    drop(open);
    let mut ok = false;
    for _ in 0..100 {
        ok = sn.stats.active.load(Relaxed) == 0;
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ok, "closing the streams ends the tunnels, the session stays");
    assert_eq!(fwd.stats.active.load(Relaxed), 1);
    // a wrong password on one stream counts as a failed attempt but leaves the session up
    let bad = [Hop::new(node(&format!("socks5+mws://u:wrong-password@{front}")))];
    assert!(within(dial(&bad, &echo, &Policy::default())).await.is_err());
    assert_eq!(sn.stats.auth_fails.load(Relaxed), 1);
    lock(&FAILS).remove(&ban_key("127.0.0.1".parse().unwrap()));
    let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
    echo_roundtrip(&mut s, b"still there").await;
}

#[tokio::test]
async fn locked_out_client_gets_no_new_streams_on_an_open_mws_session() {
    let _l = LOOPBACK.write().await;
    let echo = echo_server().await;
    let (server, sn, _) = spawn_full("socks5+mws://u:password-123@:0", &[]).await;
    let chain = [Hop::new(node(&format!("socks5+mws://u:password-123@{server}")))];
    let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
    echo_roundtrip(&mut s, b"session up").await;
    let ip = "127.0.0.1".parse().unwrap();
    for _ in 0..MAX_AUTH_FAILS {
        record_fail(ip); // as if wrong passwords came in on other streams
    }
    let refused = within(dial(&chain, &echo, &Policy::default())).await;
    lock(&FAILS).remove(&ban_key(ip));
    assert!(refused.is_err(), "a new stream from a locked-out client is dropped");
    assert_eq!(sn.stats.dropped.load(Relaxed), 1);
    echo_roundtrip(&mut s, b"open tunnels stay").await;
}

#[tokio::test]
async fn mws_through_an_earlier_hop_uses_its_own_session() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let first = spawn("http://u:password-123@:0", &[]).await;
    let (second, sn, _) = spawn_full("socks5+mws://u:password-123@:0", &[]).await;
    let chain = [
        Hop::new(node(&format!("http://u:password-123@{first}"))),
        Hop::new(node(&format!("socks5+mws://u:password-123@{second}"))),
    ];
    for i in 0..2 {
        let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
        echo_roundtrip(&mut s, format!("two hops {i}").as_bytes()).await;
    }
    assert_eq!(sn.stats.conns.load(Relaxed), 2);
}

#[cfg(feature = "kcp")]
#[tokio::test]
async fn kcp_tunnels_are_smux_streams_of_one_session() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    for q in ["kcp.key=k1", "kcp.key=k2&kcp.crypt=none&kcp.nocomp=true&kcp.mode=fast3"] {
        let mut n = node(&format!("socks5+kcp://u:password-123@127.0.0.1:0?{q}"));
        let sock = UdpSocket::bind(&n.addr).await.unwrap();
        n.addr = sock.local_addr().unwrap().to_string();
        let n = Arc::new(n);
        tokio::spawn(crate::kcp::serve(sock, n.clone(), Arc::default()));
        let chain = [Hop::new(node(&format!("socks5+kcp://u:password-123@{}?{q}", n.addr)))];
        let mut open = Vec::new();
        for i in 0..3 {
            let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
            echo_roundtrip(&mut s, format!("kcp {i}").as_bytes()).await;
            open.push(s);
        }
        let big: Vec<u8> = (0..2 << 20).map(|i| (i % 251) as u8).collect();
        let (mut r, mut w) = tokio::io::split(open.pop().unwrap());
        let sent = big.clone();
        let writer = tokio::spawn(async move { w.write_all(&sent).await.unwrap() });
        let mut got = vec![0u8; big.len()];
        within(r.read_exact(&mut got)).await.unwrap();
        writer.await.unwrap();
        assert!(got == big);
        assert_eq!(n.stats.conns.load(Relaxed), 3);
    }
    // a wrong key is silence, not a tunnel
    let mut n = node("socks5+kcp://u:password-123@127.0.0.1:0?kcp.key=right");
    let sock = UdpSocket::bind(&n.addr).await.unwrap();
    n.addr = sock.local_addr().unwrap().to_string();
    tokio::spawn(crate::kcp::serve(sock, Arc::new(n.clone()), Arc::default()));
    let chain = [Hop::new(node(&format!(
        "socks5+kcp://u:password-123@{}?kcp.key=wrong",
        n.addr
    )))];
    let r = tokio::time::timeout(Duration::from_secs(2), dial(&chain, &echo, &Policy::default())).await;
    assert!(!matches!(r, Ok(Ok(_))));
}

#[cfg(feature = "h2")]
#[tokio::test]
async fn h2c_tunnels_share_one_connection_and_honour_path() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    for (listen, path) in [
        ("socks5+h2c://u:password-123@:0", ""),
        ("auto+h2c://u:password-123@:0?path=/t", "?path=/t"),
    ] {
        let (server, sn, _) = spawn_full(listen, &[]).await;
        let (front, fwd, _) = spawn_full(&format!("tcp://:0/{server}"), &[]).await;
        let chain = [Hop::new(node(&format!("socks5+h2c://u:password-123@{front}{path}")))];
        let mut open = Vec::new();
        for i in 0..5 {
            let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
            echo_roundtrip(&mut s, format!("stream {i}").as_bytes()).await;
            open.push(s);
        }
        // a big transfer through one stream, past the flow-control windows
        let big = vec![7u8; 3 << 20];
        let (mut r, mut w) = tokio::io::split(open.pop().unwrap());
        let sent = big.clone();
        let writer = tokio::spawn(async move { w.write_all(&sent).await.unwrap() });
        let mut got = vec![0u8; big.len()];
        within(r.read_exact(&mut got)).await.unwrap();
        writer.await.unwrap();
        assert!(got == big);
        assert_eq!(fwd.stats.conns.load(Relaxed), 1, "{listen}: one TCP connection");
        assert_eq!(sn.stats.conns.load(Relaxed), 5, "{listen}: five tunnels");
    }
    // the wrong path, or none where one is set, is refused per stream
    let server = spawn("socks5+h2c://u:password-123@:0?path=/t", &[]).await;
    for path in ["", "?path=/other"] {
        let chain = [Hop::new(node(&format!("socks5+h2c://u:password-123@{server}{path}")))];
        let e = within(dial(&chain, &echo, &Policy::default())).await.err().unwrap();
        assert!(e.to_string().contains("400"), "{e}");
    }
}

#[cfg(feature = "h2")]
#[tokio::test]
async fn h2c_through_an_earlier_hop() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let first = spawn("http://u:password-123@:0", &[]).await;
    let (second, sn, _) = spawn_full("h2c://u:password-123@:0", &[]).await;
    let chain = [
        Hop::new(node(&format!("http://u:password-123@{first}"))),
        Hop::new(node(&format!("h2c://u:password-123@{second}"))),
    ];
    for i in 0..2 {
        let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
        echo_roundtrip(&mut s, format!("two hops {i}").as_bytes()).await;
    }
    assert_eq!(sn.stats.conns.load(Relaxed), 2);
    assert_eq!(node("h2c://:1").name(), "h2c");
    assert_eq!(node("socks5+h2://:1").name(), "socks5+h2");
}

#[cfg(feature = "tls")]
mod tls_tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
    use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};

    /// A self-signed leaf certificate in a temporary directory, removed on drop.
    struct TestCert {
        dir: std::path::PathBuf,
        cert: String,
        key: String,
    }

    impl TestCert {
        fn new(names: &[&str]) -> TestCert {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = env::temp_dir().join(format!(
                "ghost-proxy-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let ck =
                rcgen::generate_simple_self_signed(names.iter().map(|n| n.to_string()).collect::<Vec<_>>()).unwrap();
            let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
            std::fs::write(&cert, ck.cert.pem()).unwrap();
            std::fs::write(&key, ck.signing_key.serialize_pem()).unwrap();
            let s = |p: std::path::PathBuf| p.display().to_string();
            TestCert {
                cert: s(cert),
                key: s(key),
                dir,
            }
        }

        fn listener(&self, scheme_auth: &str) -> String {
            format!("{scheme_auth}:0?certFile={}&keyFile={}", self.cert, self.key)
        }

        fn client_config(&self, versions: &[&'static rustls::SupportedProtocolVersion]) -> Arc<ClientConfig> {
            let mut roots = RootCertStore::empty();
            for c in CertificateDer::pem_file_iter(&self.cert).unwrap() {
                roots.add(c.unwrap()).unwrap();
            }
            Arc::new(
                ClientConfig::builder_with_protocol_versions(versions)
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            )
        }
    }

    impl Drop for TestCert {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn local(addr: &str) -> String {
        addr.replace("127.0.0.1", "localhost")
    }

    #[cfg(feature = "quic")]
    #[tokio::test]
    async fn quic_tunnels_are_streams_of_one_connection() {
        let _l = LOOPBACK.read().await;
        let c = TestCert::new(&["localhost"]);
        let echo = echo_server().await;
        let mut n = node(&format!(
            "socks5+quic://u:password-123@127.0.0.1:0?certFile={}&keyFile={}",
            c.cert, c.key
        ));
        tls::setup_server(&mut n).unwrap();
        let ep = crate::quic::listen(&n).unwrap();
        n.addr = ep.local_addr().unwrap().to_string();
        let n = Arc::new(n);
        tokio::spawn(crate::quic::serve(ep, n.clone(), Arc::default()));
        let mut hop = node(&format!(
            "socks5+quic://u:password-123@{}?caFile={}",
            local(&n.addr),
            c.cert
        ));
        tls::setup_client(&mut hop).unwrap();
        let chain = [Hop::new(hop)];
        let mut open = Vec::new();
        for i in 0..3 {
            let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
            echo_roundtrip(&mut s, format!("quic {i}").as_bytes()).await;
            open.push(s);
        }
        let big = vec![9u8; 4 << 20];
        let (mut r, mut w) = tokio::io::split(open.pop().unwrap());
        let sent = big.clone();
        let writer = tokio::spawn(async move { w.write_all(&sent).await.unwrap() });
        let mut got = vec![0u8; big.len()];
        within(r.read_exact(&mut got)).await.unwrap();
        writer.await.unwrap();
        assert!(got == big);
        assert_eq!(n.stats.conns.load(Relaxed), 3);
        let conn = chain[0].nodes[0].quic.clone();
        drop(open);
        let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
        echo_roundtrip(&mut s, b"same connection").await;
        assert!(Arc::ptr_eq(&conn, &chain[0].nodes[0].quic));
    }

    #[tokio::test]
    async fn chain_through_wss_and_mwss_hops() {
        let _l = LOOPBACK.read().await;
        let c = TestCert::new(&["localhost"]);
        let echo = echo_server().await;
        for scheme in [
            "wss://u:p@",
            "socks5+wss://u:p@",
            "mwss://u:p@",
            "socks5+mwss://u:p@",
            #[cfg(feature = "h2")]
            "h2://u:p@",
            #[cfg(feature = "h2")]
            "socks5+h2://u:p@",
        ] {
            let server = spawn(&c.listener(scheme), &[]).await;
            let proto = if scheme.starts_with("socks5") { "" } else { "http+" };
            let tcp = spawn(
                &format!("tcp://:0/{echo}"),
                &[format!("{proto}{scheme}{}?caFile={}", local(&server), c.cert)],
            )
            .await;
            for i in 0..2 {
                let mut s = TcpStream::connect(&tcp).await.unwrap();
                echo_roundtrip(&mut s, format!("{scheme} {i}").as_bytes()).await;
            }
        }
        // without the CA the hop fails at TLS, before any WebSocket
        let server = spawn(&c.listener("wss://u:p@"), &[]).await;
        let mut n = node(&format!("http+wss://u:p@{}", local(&server)));
        tls::setup_client(&mut n).unwrap();
        let e = within(dial(&[Hop::new(n)], &echo, &Policy::default()))
            .await
            .err()
            .unwrap();
        assert!(e.to_string().contains("tls"), "{e}");
    }

    #[tokio::test]
    async fn chain_through_https_and_socks5_tls_hops() {
        let _l = LOOPBACK.read().await;
        let c = TestCert::new(&["localhost"]);
        let echo = echo_server().await;
        let https = spawn(&c.listener("https://u:p@"), &[]).await;
        let stls = spawn(&c.listener("socks5+tls://u:p@"), &[]).await;
        let tcp = spawn(
            &format!("tcp://:0/{echo}"),
            &[
                format!("https://u:p@{}?caFile={}", local(&https), c.cert),
                format!("socks5+tls://u:p@{}?caFile={}", local(&stls), c.cert),
            ],
        )
        .await;
        let mut s = TcpStream::connect(&tcp).await.unwrap();
        echo_roundtrip(&mut s, b"through two TLS hops").await;
    }

    #[tokio::test]
    async fn chain_rejects_untrusted_certificate_and_wrong_name() {
        let _l = LOOPBACK.read().await;
        let c = TestCert::new(&["localhost"]);
        let https = spawn(&c.listener("https://u:p@"), &[]).await;
        let mut no_ca = node(&format!("https://u:p@{}", local(&https)));
        tls::setup_client(&mut no_ca).unwrap();
        let e = within(dial(&[no_ca.into()], "h:1", &Policy::default()))
            .await
            .err()
            .unwrap();
        assert!(e.to_string().contains("invalid peer certificate"), "{e}");
        // the certificate names "localhost", not 127.0.0.1
        let mut by_ip = node(&format!("https://u:p@{https}?caFile={}", c.cert));
        tls::setup_client(&mut by_ip).unwrap();
        let e = within(dial(&[by_ip.into()], "h:1", &Policy::default()))
            .await
            .err()
            .unwrap();
        assert!(e.to_string().contains("invalid peer certificate"), "{e}");
    }

    #[tokio::test]
    async fn tls_listener_speaks_tls13_only() {
        let _l = LOOPBACK.read().await;
        let c = TestCert::new(&["localhost"]);
        let https = spawn(&c.listener("https://u:password-123@"), &[]).await;
        let name = || ServerName::try_from("localhost").unwrap();

        let tls12 = tokio_rustls::TlsConnector::from(c.client_config(&[&rustls::version::TLS12]));
        assert!(
            tls12
                .connect(name(), TcpStream::connect(&https).await.unwrap())
                .await
                .is_err()
        );

        let tls13 = tokio_rustls::TlsConnector::from(c.client_config(&[&rustls::version::TLS13]));
        let mut s = tls13
            .connect(name(), TcpStream::connect(&https).await.unwrap())
            .await
            .unwrap();
        assert_eq!(s.get_ref().1.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
        assert_eq!(s.get_ref().1.alpn_protocol(), None, "client offered no ALPN");
        s.write_all(b"CONNECT h:1 HTTP/1.1\r\n\r\n").await.unwrap();
        assert!(
            read_head(&mut s).await.starts_with("HTTP/1.1 407 "),
            "auth still applies inside TLS"
        );
    }

    #[tokio::test]
    async fn tls_listener_rejects_plaintext_clients() {
        let _l = LOOPBACK.read().await;
        let c = TestCert::new(&["localhost"]);
        let https = spawn(&c.listener("https://u:password-123@"), &[]).await;
        let mut s = TcpStream::connect(&https).await.unwrap();
        s.write_all(b"CONNECT h:1 HTTP/1.1\r\n\r\n").await.unwrap();
        let mut buf = Vec::new();
        let _ = timeout(Duration::from_secs(5), s.read_to_end(&mut buf)).await.unwrap();
        assert!(!buf.starts_with(b"HTTP/"), "no plaintext HTTP answer from a TLS port");
    }

    #[test]
    fn alpn_is_http11_for_http_only() {
        let c = TestCert::new(&["localhost"]);
        let mut h = node(&c.listener("https://"));
        tls::setup_server(&mut h).unwrap();
        assert_eq!(h.server_tls.unwrap().alpn_protocols, [b"http/1.1".to_vec()]);
        let mut s = node(&c.listener("socks5+tls://"));
        tls::setup_server(&mut s).unwrap();
        assert!(s.server_tls.unwrap().alpn_protocols.is_empty());
        let mut hop = node("https://h:1");
        tls::setup_client(&mut hop).unwrap();
        assert_eq!(hop.client_tls.unwrap().alpn_protocols, [b"http/1.1".to_vec()]);
    }

    #[tokio::test]
    async fn mutual_tls_requires_a_client_certificate_signed_by_ca_file() {
        let _l = LOOPBACK.read().await;
        let (server, client) = (TestCert::new(&["localhost"]), TestCert::new(&["client"]));
        let echo = echo_server().await;
        let listen = format!("{}&caFile={}", server.listener("https://u:password-123@"), client.cert);
        let proxy = local(&spawn(&listen, &[]).await);
        let hop = |extra: &str| {
            let mut n = node(&format!("https://u:password-123@{proxy}?caFile={}{extra}", server.cert));
            tls::setup_client(&mut n).unwrap();
            n
        };
        let mut s = within(dial(
            &[hop(&format!("&certFile={}&keyFile={}", client.cert, client.key)).into()],
            &echo,
            &Policy::default(),
        ))
        .await
        .unwrap();
        echo_roundtrip(&mut s, b"mtls").await;
        // without a certificate, or with one the listener's caFile did not sign
        assert!(
            within(dial(&[hop("").into()], &echo, &Policy::default()))
                .await
                .is_err()
        );
        let stranger = TestCert::new(&["client"]);
        let with_stranger = hop(&format!("&certFile={}&keyFile={}", stranger.cert, stranger.key));
        assert!(
            within(dial(&[with_stranger.into()], &echo, &Policy::default()))
                .await
                .is_err()
        );
    }

    #[test]
    fn tls_setup_errors() {
        let c = TestCert::new(&["localhost"]);
        let server_err = |url: String| tls::setup_server(&mut node(&url)).unwrap_err();
        let client_err = |url: String| tls::setup_client(&mut node(&url)).unwrap_err();
        assert!(server_err("https://:0".into()).contains("needs certFile= and keyFile="));
        assert!(server_err(format!("https://:0?certFile={}", c.cert)).contains("needs certFile= and keyFile="));
        assert!(
            server_err(format!(
                "https://:0?certFile={}&keyFile={}&caFile=/nonexistent.pem",
                c.cert, c.key
            ))
            .contains("/nonexistent.pem")
        );
        assert!(
            server_err(format!("https://:0?certFile=/nonexistent.pem&keyFile={}", c.key)).contains("/nonexistent.pem")
        );
        assert!(
            server_err(format!("https://:0?certFile={}&keyFile=/nonexistent.pem", c.cert)).contains("/nonexistent.pem")
        );
        let empty = c.dir.join("empty.pem").display().to_string();
        std::fs::write(&empty, "").unwrap();
        assert!(server_err(format!("https://:0?certFile={empty}&keyFile={}", c.key)).contains("no certificates"));
        // cert and key swapped: the "certificate" file holds no certificate
        assert!(server_err(format!("https://:0?certFile={}&keyFile={}", c.key, c.cert)).contains("no certificates"));
        // a key that does not belong to the certificate
        let other = TestCert::new(&["localhost"]);
        assert!(!server_err(format!("https://:0?certFile={}&keyFile={}", c.cert, other.key)).is_empty());
        assert!(client_err(format!("https://h:1?certFile={}", c.cert)).contains("go together"));
        assert!(client_err(format!("https://h:1?keyFile={}", c.key)).contains("go together"));
        assert!(client_err(format!("https://h:1?caFile={empty}")).contains("no certificates"));
        assert!(client_err("https://h:1?caFile=/nonexistent.pem".into()).contains("/nonexistent.pem"));
    }
}

// ---------- config files ----------

#[cfg(feature = "yaml")]
#[test]
fn config_file_maps_gost_services_and_chains_onto_nodes() {
    let s = crate::config::from_str(
        r#"
services:
- name: proxy
  addr: ":8080"
  bypass: no-ads
  limiter: lim
  climiter: cl
  handler:
    type: socks5
    auther: users
    chain: out
    metadata: {udp: true}
  listener:
    type: wss
    metadata: {path: /tunnel}
- name: fwd
  addr: 127.0.0.1:2222
  admission: lan
  handler: {type: tcp}
  listener: {type: tcp}
  forwarder:
    nodes: [{name: a, addr: "10.0.0.5:22"}, {addr: "10.0.0.6:22"}]
    selector: {strategy: fifo, maxFails: 2, failTimeout: 10s}
chains:
- name: out
  hops:
  - name: hop-0
    selector: {strategy: rand}
    nodes:
    - name: a
      addr: a.example:443
      connector: {type: socks5, auth: {username: alice, password: "p@ss:w/rd?&x"}}
      dialer: {type: mwss, metadata: {path: /m}}
    - addr: b.example:8080
  - shared
hops:
- name: shared
  nodes: [{addr: "c.example:1080", connector: {type: http}}]
authers:
- name: users
  auths: [{username: u1, password: password-123}, {username: u2, password: password-456}]
bypasses:
- name: no-ads
  matchers: [".ads.example", "10.0.0.0/8"]
admissions:
- name: lan
  whitelist: true
  matchers: [192.168.0.0/16]
limiters:
- name: lim
  limits: ["$ 10MB 20MB", "$$ 1MB"]
climiters:
- name: cl
  limits: ["$ 100"]
metrics: {addr: ":9000", path: /metrics}
log: {level: info}
"#,
    )
    .unwrap();
    assert_eq!(s.metrics.as_deref(), Some(":9000"));
    let (p, c) = &s.listen[0];
    assert_eq!(
        (p.name(), p.addr.as_str(), p.ws_path.as_str()),
        ("socks5+wss".into(), "0.0.0.0:8080", "/tunnel")
    );
    assert!(p.udp);
    assert_eq!(p.users.len(), 2);
    assert!(p.policy.bypass.as_ref().is_some_and(|r| r.hit_host("x.ads.example")));
    assert!(p.limits.listener_in.is_some() && p.limits.listener_out.is_some());
    assert_eq!(p.limits.conn_in, Some(1 << 20));
    assert!(p.limits.conn_out.is_none() && p.limits.conns.is_some());
    let (name, hops) = &s.chains[*c];
    assert_eq!(name, "out");
    assert_eq!(hops.len(), 2);
    let a = &hops[0][0];
    assert_eq!(
        (a.name(), a.ws_path.as_str(), a.strategy),
        ("socks5+mwss".into(), "/m", Strategy::Random)
    );
    assert_eq!(
        a.auth,
        Some(("alice".into(), "p@ss:w/rd?&x".into())),
        "credentials are not URL-parsed"
    );
    assert_eq!(hops[0][1].name(), "http");
    assert_eq!(
        (hops[1][0].name(), hops[1][0].addr.as_str()),
        ("http".into(), "c.example:1080")
    );
    let (f, c) = &s.listen[1];
    assert_eq!(*c, 0, "no chain");
    assert_eq!(f.targets, ["10.0.0.5:22", "10.0.0.6:22"]);
    assert_eq!(
        (f.strategy, f.max_fails, f.fail_timeout),
        (Strategy::Fifo, 2, Duration::from_secs(10))
    );
    assert!(
        f.admission
            .as_ref()
            .is_some_and(|r| r.admits(ip("192.168.1.1")) && !r.admits(ip("10.0.0.1")))
    );
    let hop = Hop::group(hops[0].clone());
    assert_eq!(hop.nodes.len(), 2);
}

#[cfg(all(feature = "yaml", feature = "kcp"))]
#[test]
fn config_file_maps_sshd_and_kcp() {
    let s = crate::config::from_str(
        r#"
services:
- addr: ":2222"
  handler: {type: sshd, auth: {username: u, password: password-123}}
  listener: {type: sshd, metadata: {privateKeyFile: /k/host}}
- addr: ":8388"
  handler: {type: socks5, auth: {username: u, password: password-123}}
  listener: {type: kcp, metadata: {kcp.key: s3cret}}
chains:
- name: c
  hops:
  - nodes:
    - addr: jump.example:22
      connector: {type: sshd}
      dialer: {type: sshd, auth: {username: me, password: pw}, metadata: {hostKey: "SHA256:abc"}}
"#,
    )
    .unwrap();
    let (ssh, kcp) = (&s.listen[0].0, &s.listen[1].0);
    assert_eq!((ssh.scheme.as_str(), ssh.users.len()), ("sshd", 1));
    assert!(ssh.params.contains(&("privateKeyFile".into(), "/k/host".into())));
    assert_eq!(kcp.name(), "socks5+kcp");
    let hop = &s.chains[1].1[0][0];
    assert_eq!(hop.scheme, "sshd");
    assert_eq!(hop.auth, Some(("me".into(), "pw".into())));
    let e = crate::config::from_str("services:\n- addr: :1\n  handler: {type: sshd}\n  listener: {type: tls}\n");
    assert!(e.err().unwrap().contains("sshd listener"));
}

#[cfg(feature = "yaml")]
#[test]
fn config_file_errors_name_the_place() {
    for (bad, msg) in [
        (
            "services: [{addr: ':1', handler: {type: ss}}]",
            "services[0].handler: handler type \"ss\"",
        ),
        (
            "services: [{addr: ':1', handler: {chain: nope}}]",
            "services[0]: no chain named \"nope\"",
        ),
        (
            "services: [{addr: ':1', foo: 1}]",
            "services[0]: \"foo\" is not supported",
        ),
        ("services: [{handler: {type: http}}]", "services[0].addr is required"),
        ("api: {addr: ':1'}", "the file: \"api\" is not supported"),
        ("services: [{addr: ':1', bypass: x}]", "no bypasses entry named \"x\""),
        (
            "services: [{addr: ':1', handler: {type: udp}, listener: {type: tcp}}]",
            "needs a udp listener",
        ),
        (
            "services: [{addr: ':1', handler: {metadata: {nope: 1}}}]",
            "unknown parameter \"nope\"",
        ),
        ("chains: [{name: c, hops: [{name: h}]}]", "no hops entry named \"h\""),
        ("metrics: {path: /m}", "only /metrics"),
        (
            "limiters: [{name: l, limits: ['1.2.3.4 1MB']}]\nservices: [{addr: ':1', limiter: l}]",
            "only $ and $$",
        ),
        ("services: [{addr: 'u:p@:1'}]", "handler.auth"),
        ("services: {addr: 1}", "services: expected a list"),
    ] {
        let e = crate::config::from_str(bad)
            .err()
            .unwrap_or_else(|| panic!("{bad} parsed"));
        assert!(e.contains(msg), "{bad}: {e}");
    }
}

#[cfg(feature = "ssh")]
mod ssh_tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    // test-only keys: the host key of the sshd listener, and a user key
    const HOST_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\nQyNTUxOQAAACAacL8qD12pkJaIuud5WeWsiuRT62j++CvBJ+h1WEnfZAAAAIiTOXpEkzl6\nRAAAAAtzc2gtZWQyNTUxOQAAACAacL8qD12pkJaIuud5WeWsiuRT62j++CvBJ+h1WEnfZA\nAAAED1vsimwv4890waHDwh5gdM4D75SJ96H2FHzloEWtI+3xpwvyoPXamQloi653lZ5ayK\n5FPraP74K8En6HVYSd9kAAAABHRlc3QB\n-----END OPENSSH PRIVATE KEY-----\n";
    const HOST_PUB: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBpwvyoPXamQloi653lZ5ayK5FPraP74K8En6HVYSd9k test";
    const HOST_FP: &str = "SHA256:ehx23DJOXbO6L81lb3ZL8yS/goz/Ptd+Q9Ia2Cqbg40";
    const USER_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\nQyNTUxOQAAACD3r1vQ+KAMKDWDOityRPTSvTnyLcgN+sHQ6xLjHRr7PQAAAIiC2yDDgtsg\nwwAAAAtzc2gtZWQyNTUxOQAAACD3r1vQ+KAMKDWDOityRPTSvTnyLcgN+sHQ6xLjHRr7PQ\nAAAED8ZPuTAxHCe/vf1fjqGh4KTWVSezIKqcJThh91O5zjtvevW9D4oAwoNYM6K3JE9NK9\nOfItyA36wdDrEuMdGvs9AAAABHRlc3QB\n-----END OPENSSH PRIVATE KEY-----\n";
    const USER_PUB: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPevW9D4oAwoNYM6K3JE9NK9OfItyA36wdDrEuMdGvs9 test";

    fn files() -> std::path::PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = env::temp_dir().join(format!(
            "ghost-proxy-ssh-{}-{}",
            std::process::id(),
            N.fetch_add(1, Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (f, v) in [("host", HOST_KEY), ("user", USER_KEY), ("authorized", USER_PUB)] {
            std::fs::write(dir.join(f), v).unwrap();
        }
        std::fs::write(dir.join("known_hosts"), format!("[127.0.0.1]:{{port}} {HOST_PUB}\n")).unwrap();
        dir
    }

    async fn sshd(q: &str) -> (String, Arc<Node>, std::path::PathBuf) {
        let d = files();
        let mut n = Node::parse(&format!(
            "sshd://u:password-123@127.0.0.1:0?privateKeyFile={}&authorizedKeys={}{q}",
            d.join("host").display(),
            d.join("authorized").display()
        ))
        .unwrap();
        crate::ssh::setup(&mut n, true).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        n.addr = l.local_addr().unwrap().to_string();
        let n = Arc::new(n);
        tokio::spawn(serve(l, n.clone(), Arc::default()));
        (n.addr.clone(), n, d)
    }

    fn hop(url: &str) -> Result<Hop, String> {
        let mut c = node(url);
        crate::ssh::setup(&mut c, false)?;
        Ok(Hop::new(c))
    }

    #[tokio::test]
    async fn sshd_forwards_channels_on_one_connection() {
        let _l = LOOPBACK.read().await;
        let echo = echo_server().await;
        let (addr, n, d) = sshd("&allowLocal=true").await;
        let port = split_host_port(&addr).unwrap().1;
        std::fs::write(d.join("known_hosts"), format!("[127.0.0.1]:{port} {HOST_PUB}\n")).unwrap();
        let user_key = d.join("user").display().to_string();
        let known = d.join("known_hosts").display().to_string();
        for url in [
            format!("sshd://u:password-123@{addr}?hostKey={HOST_FP}"),
            format!("sshd://u:password-123@{addr}?hostKey={HOST_PUB}"),
            format!("sshd://u:password-123@{addr}?hostKey={}", HOST_FP.replace('+', "%2B")),
            format!("sshd://u:password-123@{addr}?hostKey={}", HOST_PUB.replace(' ', "%20")),
            format!("sshd://u@{addr}?privateKeyFile={user_key}&hostKeyFile={known}"),
            format!("sshd://u:wrong-pass@{addr}?privateKeyFile={user_key}&insecureSkipHostKeyVerify=true"),
        ] {
            let chain = [hop(&url).unwrap()];
            let mut open = Vec::new();
            for i in 0..3 {
                let mut s = within(dial(&chain, &echo, &Policy::default()))
                    .await
                    .unwrap_or_else(|e| panic!("{url}: {e}"));
                echo_roundtrip(&mut s, format!("ssh {i}").as_bytes()).await;
                open.push(s);
            }
        }
        assert_eq!(n.stats.conns.load(Relaxed), 18);
        // the same connection carries a big transfer
        let chain = [hop(&format!("sshd://u:password-123@{addr}?hostKey={HOST_FP}")).unwrap()];
        let big: Vec<u8> = (0..2 << 20).map(|i| (i % 251) as u8).collect();
        let (mut r, mut w) = tokio::io::split(within(dial(&chain, &echo, &Policy::default())).await.unwrap());
        let sent = big.clone();
        let writer = tokio::spawn(async move { w.write_all(&sent).await.unwrap() });
        let mut got = vec![0u8; big.len()];
        within(r.read_exact(&mut got)).await.unwrap();
        writer.await.unwrap();
        assert!(got == big);
        // through an HTTP hop in front
        let (front, _, _) = spawn_full("http://u:password-123@:0?allowLocal=true", &[]).await;
        let chain = [
            Hop::new(node(&format!("http://u:password-123@{front}"))),
            hop(&format!("sshd://u:password-123@{addr}?hostKey={HOST_FP}")).unwrap(),
        ];
        let mut s = within(dial(&chain, &echo, &Policy::default())).await.unwrap();
        echo_roundtrip(&mut s, b"behind http").await;
    }

    #[tokio::test]
    async fn sshd_refuses_bad_keys_logins_and_targets() {
        let _l = LOOPBACK.read().await;
        let echo = echo_server().await;
        let (addr, n, _) = sshd("").await;
        let echo = &echo;
        let fails = |url: String| async move {
            let chain = [hop(&url).unwrap()];
            within(dial(&chain, echo, &Policy::default()))
                .await
                .err()
                .map(|e| e.to_string())
        };
        // another host key
        let other = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        assert!(
            fails(format!("sshd://u:password-123@{addr}?hostKey={other}"))
                .await
                .is_some()
        );
        // no known_hosts entry
        let d = files();
        let empty = d.join("none").display().to_string();
        assert!(
            fails(format!("sshd://u:password-123@{addr}?hostKeyFile={empty}"))
                .await
                .is_some()
        );
        // a wrong password
        let e = fails(format!("sshd://u:wrong-pass@{addr}?hostKey={HOST_FP}"))
            .await
            .unwrap();
        assert!(e.contains("authentication failed"), "{e}");
        assert!(n.stats.auth_fails.load(Relaxed) >= 1);
        // the listener's policy: no loopback without allowLocal
        let e = fails(format!("sshd://u:password-123@{addr}?hostKey={HOST_FP}"))
            .await
            .unwrap();
        assert!(e.contains("ConnectFailed"), "{e}");
        assert!(
            hop(&format!("sshd://{addr}?insecureSkipHostKeyVerify=true"))
                .unwrap_err()
                .contains("needs user@")
        );
    }
}
