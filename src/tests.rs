//! Unit tests. Pure functions are tested directly; protocol code runs over in-memory
//! `duplex` pipes; listener-level behaviour runs over real loopback TCP.

use super::*;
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
    let mut n = node(listen);
    if n.tls {
        tls::setup_server(&mut n).unwrap();
    }
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    n.addr = l.local_addr().unwrap().to_string();
    let chain = chain
        .iter()
        .map(|c| {
            let mut c = node(c);
            if c.tls {
                tls::setup_client(&mut c).unwrap();
            }
            c
        })
        .collect();
    let addr = n.addr.clone();
    tokio::spawn(serve(l, Arc::new(n), Arc::new(chain)));
    addr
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
        upstream: mut u,
        ..
    } = res.unwrap();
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
    (within(socks5_serve(Box::new(server), n, &[])).await, client)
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
async fn socks5_serve_unsupported_commands_reply_7() {
    for cmd in [2u8, 3] {
        let mut input = vec![5, 1, 2];
        input.extend(userpass("u", "password-123"));
        input.extend([5, cmd, 0, 1, 127, 0, 0, 1, 0, 80]);
        let (res, mut c) = socks_req(&node("socks5://u:password-123@:0"), &input).await;
        assert!(res.err().unwrap().to_string().contains("unsupported command"));
        assert_eq!(read_n(&mut c, 14).await, [5, 2, 1, 0, 5, 7, 0, 1, 0, 0, 0, 0, 0, 0]);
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
        upstream: mut u,
        target,
        ..
    } = res.unwrap();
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
    let e = within(dial(std::slice::from_ref(&hop), "a.blocked.test:443", &policy))
        .await
        .err()
        .unwrap();
    assert!(is_denied(&e), "{e}");
    let e = within(dial(&[hop], "ok.test:443", &policy)).await.err().unwrap();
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
        &[node(&format!("http://u:wrong@{http}"))],
        "h:1",
        &Policy::default(),
    ))
    .await
    .err()
    .unwrap();
    assert!(e.to_string().contains("407"), "{e}");
    let closed = node(&format!("http://{}", closed_port().await));
    let e = within(dial(&[closed], "h:1", &Policy::default())).await.err().unwrap();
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
    let mut s = within(dial(&[hop], &echo, &Policy::default())).await.unwrap();
    echo_roundtrip(&mut s, b"in").await;
}

#[tokio::test]
async fn climiter_caps_concurrent_connections_per_listener() {
    let _l = LOOPBACK.read().await;
    let echo = echo_server().await;
    let proxy = spawn("http://u:password-123@:0?climiter=1", &[]).await;
    let hop = node(&format!("http://u:password-123@{proxy}"));
    let mut first = within(dial(std::slice::from_ref(&hop), &echo, &Policy::default()))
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
        if let Ok(mut s) = within(dial(std::slice::from_ref(&hop), &echo, &Policy::default())).await {
            echo_roundtrip(&mut s, b"2").await;
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ok, "slot was released");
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
        let e = within(dial(&[no_ca], "h:1", &Policy::default())).await.err().unwrap();
        assert!(e.to_string().contains("invalid peer certificate"), "{e}");
        // the certificate names "localhost", not 127.0.0.1
        let mut by_ip = node(&format!("https://u:p@{https}?caFile={}", c.cert));
        tls::setup_client(&mut by_ip).unwrap();
        let e = within(dial(&[by_ip], "h:1", &Policy::default())).await.err().unwrap();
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
            &[hop(&format!("&certFile={}&keyFile={}", client.cert, client.key))],
            &echo,
            &Policy::default(),
        ))
        .await
        .unwrap();
        echo_roundtrip(&mut s, b"mtls").await;
        // without a certificate, or with one the listener's caFile did not sign
        assert!(within(dial(&[hop("")], &echo, &Policy::default())).await.is_err());
        let stranger = TestCert::new(&["client"]);
        let with_stranger = hop(&format!("&certFile={}&keyFile={}", stranger.cert, stranger.key));
        assert!(within(dial(&[with_stranger], &echo, &Policy::default())).await.is_err());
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
