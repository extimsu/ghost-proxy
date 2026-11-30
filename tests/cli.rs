//! Black-box tests of the compiled binary: argument validation, exit codes, and a real
//! proxied connection followed by a clean SIGTERM shutdown.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_ghost-proxy");
const AUTH: &str = "alice:correct-horse-battery";

fn run(args: &[&str], auth: Option<&str>) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(args).env_remove("GHOST_AUTH");
    if let Some(a) = auth {
        cmd.env("GHOST_AUTH", a);
    }
    let child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let pid = child.id().to_string();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait_with_output().unwrap()));
    rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| {
        let _ = Command::new("kill").args(["-KILL", &pid]).status();
        panic!("{args:?} is still running after 10 s (it should have exited)")
    })
}

/// Asserts the process failed with exit code 2 and `msg` on stderr.
fn fails_with(args: &[&str], auth: Option<&str>, msg: &str) {
    let out = run(args, auth);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
    assert!(stderr.contains(msg), "{args:?}: expected {msg:?} in {stderr}");
    assert!(stderr.contains("Usage:"), "usage is printed after the error");
}

/// Spawns the binary and waits until every listener logged "listening"; returns the bound
/// addresses in -L order. Listen on port 0 so parallel tests never race for a port.
fn start(args: &[&str], auth: Option<&str>) -> (Child, mpsc::Receiver<String>, Vec<String>) {
    let mut cmd = Command::new(BIN);
    cmd.args(args).env_remove("GHOST_AUTH");
    if let Some(a) = auth {
        cmd.env("GHOST_AUTH", a);
    }
    let mut child = cmd.stderr(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let (tx, rx) = mpsc::channel();
    let stderr = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let listeners = args.iter().filter(|a| **a == "-L").count();
    let addrs = (0..listeners)
        .map(|_| {
            let line = rx
                .recv_timeout(Duration::from_secs(10))
                .expect("listener did not start");
            assert!(line.starts_with("listening "), "{line}");
            line.rsplit("://").next().unwrap().to_string()
        })
        .collect();
    (child, rx, addrs)
}

fn echo_server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for mut s in l.incoming().map_while(Result::ok) {
            std::thread::spawn(move || {
                let mut r = s.try_clone().unwrap();
                let _ = std::io::copy(&mut r, &mut s);
            });
        }
    });
    addr
}

fn read_head(s: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut b = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    String::from_utf8(head).unwrap()
}

#[test]
fn help_and_version() {
    for flag in ["-h", "--help"] {
        let out = run(&[flag], None);
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("Usage: ghost-proxy"));
    }
    for flag in ["-V", "--version"] {
        let out = run(&[flag], None);
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("ghost-proxy {}", env!("CARGO_PKG_VERSION"))
        );
    }
}

#[test]
fn argument_errors() {
    fails_with(&[], None, "at least one -L is required");
    fails_with(&["-x"], None, "unknown flag -x");
    fails_with(&["-L"], None, "-L needs a value");
    fails_with(&["-L", ":1", "-F"], Some(AUTH), "-F needs a value");
    fails_with(&["-L", "http://nohost"], None, "invalid host:port");
    fails_with(&["-L", "relay://:1"], Some(AUTH), "unsupported listener scheme relay");
    #[cfg(feature = "quic")]
    fails_with(
        &["-L", "quic://:1"],
        Some(AUTH),
        "quic://0.0.0.0:1 needs certFile= and keyFile=",
    );
    fails_with(
        &["-L", ":1", "-F", "tcp://h:1"],
        Some(AUTH),
        "unsupported chain scheme tcp",
    );
    fails_with(&["-L", "tcp://:1"], None, "tcp:// listener needs a /host:port target");
    fails_with(
        &["-L", "tcp://:1/nohost"],
        None,
        "tcp:// listener needs a /host:port target",
    );
}

#[test]
fn credentials_are_mandatory_and_validated() {
    for scheme in ["", "http://", "socks5://", "auto://"] {
        fails_with(&["-L", &format!("{scheme}:1")], None, "has no credentials");
    }
    fails_with(
        &["-L", ":1"],
        Some("short:12345678901"),
        "password must be 12-255 bytes",
    );
    fails_with(&["-L", "u:12345678901@:1"], None, "password must be 12-255 bytes");
    fails_with(
        &["-L", ":1"],
        Some(":correct-horse-battery"),
        "username must be 1-255 bytes",
    );
    fails_with(&["-L", ":1"], Some("no-colon"), "GHOST_AUTH must be user:pass");
    fails_with(&["-L", "u@:1"], None, "password must be");
    fails_with(&["-L", ":1"], Some("u:$argon2id$v=19$broken"), "not an argon2 hash");
}

#[test]
fn hash_prints_an_argon2id_hash_of_stdin() {
    let hash = |input: &str| {
        let mut c = Command::new(BIN)
            .arg("-hash")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        c.wait_with_output().unwrap()
    };
    let out = hash("correct-horse-battery\n");
    let h = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success() && h.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{h}"
    );
    assert_ne!(
        h,
        String::from_utf8(hash("correct-horse-battery").stdout).unwrap(),
        "salted"
    );
    assert_eq!(hash("too-short").status.code(), Some(2));
}

#[test]
fn tls_option_errors() {
    fails_with(&["-L", "auto+tls://:1"], Some(AUTH), "auto mode cannot use TLS");
    fails_with(
        &["-L", "http://:1?certFile=/c&keyFile=/k"],
        Some(AUTH),
        "certFile/keyFile/caFile need a TLS scheme",
    );
    fails_with(
        &["-L", ":1", "-F", "http://h:1?caFile=/c"],
        Some(AUTH),
        "certFile/keyFile/caFile need a TLS scheme",
    );
    fails_with(&["-L", "https://:1?certfile=/c"], Some(AUTH), "unknown parameter");
    if cfg!(feature = "tls") {
        fails_with(&["-L", "https://:1"], Some(AUTH), "needs certFile= and keyFile=");
        fails_with(
            &["-L", "https://:1?certFile=/nonexistent&keyFile=/k"],
            Some(AUTH),
            "/nonexistent",
        );
    } else {
        fails_with(
            &["-L", "https://:1?certFile=/c&keyFile=/k"],
            Some(AUTH),
            "built without TLS support",
        );
    }
}

#[test]
fn credential_length_limits_are_exact() {
    // Credentials that pass validation get as far as bind, which fails on a taken port.
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", taken.local_addr().unwrap());
    let (u, p) = ("u".repeat(255), "p".repeat(255));
    for ok in [
        format!("u:{}", "p".repeat(12)),
        format!("{u}:{}", "p".repeat(12)),
        format!("u:{p}"),
    ] {
        fails_with(&["-L", &addr], Some(&ok), "bind 127.0.0.1:");
    }
    fails_with(
        &["-L", &addr],
        Some(&format!("{u}u:{}", "p".repeat(12))),
        "username must be 1-255 bytes",
    );
    fails_with(
        &["-L", &addr],
        Some(&format!("u:{p}p")),
        "password must be 12-255 bytes",
    );
}

#[test]
fn parameters_are_checked_where_they_are_used() {
    fails_with(
        &["-L", "tcp://:1/h:2?bypass=10.0.0.0/8"],
        None,
        "bypass= is not valid on tcp:// listeners",
    );
    fails_with(
        &["-L", "tcp://:1/h:2?allowLocal=true"],
        None,
        "allowLocal= is not valid on tcp:// listeners",
    );
    fails_with(
        &["-L", ":1", "-F", "http://h:1?admission=1.2.3.4"],
        Some(AUTH),
        "admission= is not valid on chain nodes",
    );
    fails_with(
        &["-L", ":1", "-F", "http://h:1?limiter.in=1MB"],
        Some(AUTH),
        "limiter.in= is not valid on chain nodes",
    );
    fails_with(&["-L", "http://:1?bypass=10.0.0.0/33"], Some(AUTH), "bad prefix length");
    fails_with(&["-L", "http://:1?admission=bad/rule"], Some(AUTH), "bad rule");
    fails_with(
        &["-L", "http://:1?climiter=0"],
        Some(AUTH),
        "climiter: must be a positive number",
    );
    fails_with(&["-L", "http://:1?limiter.in=fast"], Some(AUTH), "bad size");
    fails_with(&["-L", "http://:1?allowLocal=yes"], Some(AUTH), "is not true or false");
    fails_with(&["-L", "http://:1?climiter=1&climiter=2"], Some(AUTH), "given twice");
    fails_with(
        &["-L", "http://:1?bypass=/nonexistent/rules.txt"],
        Some(AUTH),
        "/nonexistent/rules.txt",
    );
    fails_with(
        &["-L", "http://:1?strategy=fifo"],
        Some(AUTH),
        "strategy= is not valid on http:// listeners",
    );
    fails_with(
        &["-L", ":1", "-F", "http://h:1?climiter=1"],
        Some(AUTH),
        "climiter= is not valid on chain nodes",
    );
    fails_with(
        &["-L", "http://:1,:2"],
        Some(AUTH),
        "only -F chain nodes take several addresses",
    );
    fails_with(&["-L", ":1", "-metrics"], Some(AUTH), "-metrics needs a value");
    for (args, msg) in [
        (
            &["-L", "udp://:1/h:1", "-F", "http://h:1"][..],
            "only if its last hop is socks5://",
        ),
        (
            &["-L", "socks5://:1?udp=true", "-F", "socks5://h:1", "-F", "h:2"],
            "only if its last hop is socks5://",
        ),
        #[cfg(feature = "quic")]
        (
            &["-L", ":1", "-F", "h:1", "-F", "quic://h:2"],
            "a quic or kcp chain node must be in the first hop",
        ),
        #[cfg(feature = "kcp")]
        (
            &["-L", ":1", "-F", "h:1", "-F", "socks5+kcp://h:2"],
            "a quic or kcp chain node must be in the first hop",
        ),
        #[cfg(feature = "kcp")]
        (&["-L", "socks5+kcp://u:password-123@:1?kcp.mode=slow"], "kcp.mode"),
        #[cfg(feature = "kcp")]
        (&["-L", "u:password-123@:1?kcp.key=x"], "kcp.key"),
        #[cfg(feature = "ssh")]
        (&["-L", "sshd://u:password-123@:1"], "needs privateKeyFile="),
        #[cfg(feature = "ssh")]
        (
            &["-L", ":1", "-F", "sshd://h:22?insecureSkipHostKeyVerify=true"],
            "needs user@",
        ),
        #[cfg(feature = "ssh")]
        (
            &["-L", ":1", "-F", "sshd://u@h:22?privateKeyFile=/nonexistent"],
            "privateKeyFile /nonexistent",
        ),
        (&["-L", "sshd+tls://u:password-123@:1"], "sshd:// runs on TCP"),
        (&["-L", ":1", "-F", "sshd://u@h:22?authorizedKeys=x"], "authorizedKeys"),
        (
            &["-L", "rtcp://:1/h:1"],
            "rtcp:// needs a -F chain whose last hop is socks5://",
        ),
        (
            &["-L", "rtcp://:1/h:1", "-F", "http://h:1"],
            "rtcp:// needs a -F chain whose last hop is socks5://",
        ),
        (
            &["-L", "rtcp://:1/a:1,b:1", "-F", "socks5://h:1"],
            "rtcp:// takes a single /host:port target",
        ),
        (&["-L", "http://:1?udp=true"], "udp= is not valid on http:// listeners"),
        (
            &["-L", "tcp://:1/h:1?bind=true"],
            "bind= is not valid on tcp:// listeners",
        ),
        (
            &["-L", "udp://:1/h:1?climiter=1"],
            "climiter= is not valid on udp:// listeners",
        ),
        (&["-L", "udp://:1"], "udp:// listener needs a /host:port target"),
        (&["-L", "tcp://:1/h"], "tcp:// listener needs a /host:port target"),
        (&["-L", "tcp://:1-2000/h:1"], "larger than 1024"),
        (&["-L", ":1", "-F", "socks5://h:1-2"], "chain nodes take no port range"),
        (&["-L", "tcp+ws://:1/h:1"], "transports carry http, socks5 or auto only"),
        (&["-L", "ws://:1?host=x"], "host= is not valid on ws:// listeners"),
        (&["-L", "http://:1?path=/x"], "path= is not valid on http:// listeners"),
        (
            &["-L", ":1", "-F", "socks5://h:1?path=/x"],
            "path= is not valid on chain nodes",
        ),
        (&["-L", "socks5+obfs4://:1"], "unknown transport \"obfs4\""),
        (&["-L", "tls://:1"], "unsupported listener scheme tls"),
    ] {
        fails_with(args, Some(AUTH), msg);
    }
}

/// A file in the temp directory, removed on drop.
struct TempFile(std::path::PathBuf);

impl TempFile {
    fn new(name: &str, content: &str) -> TempFile {
        let p = std::env::temp_dir().join(format!("ghost-proxy-cli-{}-{name}", std::process::id()));
        std::fs::write(&p, content).unwrap();
        TempFile(p)
    }
    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn auth_file_users_are_validated() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();
    let with = |f: &TempFile| format!("http://{addr}?authFile={}", f.path());
    let ok = TempFile::new(
        "ok",
        "# user password\nalice correct-horse-battery\nbob p#ss-with-hash\n",
    );
    fails_with(&["-L", &with(&ok)], None, "bind 127.0.0.1:"); // valid: got as far as bind
    let short = TempFile::new("short", "alice correct-horse-battery\nbob short\n");
    fails_with(
        &["-L", &with(&short)],
        None,
        "password must be 12-255 bytes (user \"bob\")",
    );
    let twice = TempFile::new("twice", "alice correct-horse-battery\nalice correct-horse-battery\n");
    fails_with(&["-L", &with(&twice)], None, "user \"alice\" is listed twice");
    let bad = TempFile::new("bad", "alice\n");
    fails_with(&["-L", &with(&bad)], None, ":1: expected \"user password\"");
    let empty = TempFile::new("empty", "# nobody\n");
    fails_with(&["-L", &with(&empty)], None, "no users");
    fails_with(
        &["-L", "http://:1?authFile=/nonexistent/users"],
        None,
        "/nonexistent/users",
    );
}

#[test]
fn metrics_endpoint_reports_listeners_and_chain_nodes() {
    let (mut child, logs, addrs) = start(
        &[
            "-L",
            "http://127.0.0.1:0",
            "-F",
            "socks5://127.0.0.1:1,127.0.0.1:2",
            "-metrics",
            "127.0.0.1:0",
        ],
        Some(AUTH),
    );
    let line = logs.recv_timeout(Duration::from_secs(10)).unwrap();
    let addr = line
        .strip_prefix("metrics http://")
        .and_then(|l| l.strip_suffix("/metrics"));
    let addr = addr.unwrap_or_else(|| panic!("{line}"));
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(b"GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 200 OK"), "{out}");
    for want in [
        format!("ghost_listener_connections_total{{listener=\"http://{}\"}} 0", addrs[0]),
        "ghost_chain_node_up{hop=\"1\",node=\"socks5://127.0.0.1:2\"} 1".to_string(),
    ] {
        assert!(out.lines().any(|l| l == want), "missing {want:?} in\n{out}");
    }
    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn bind_failure_exits_2() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap().to_string();
    fails_with(&["-L", &format!("http://{addr}")], Some(AUTH), &format!("bind {addr}"));
}

#[test]
fn tcp_forward_needs_no_credentials() {
    let echo = echo_server();
    let (mut child, _logs, addrs) = start(&["-L", &format!("tcp://127.0.0.1:0/{echo}")], None);
    let mut s = TcpStream::connect(&addrs[0]).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(b"fwd").unwrap();
    let mut buf = [0u8; 3];
    s.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"fwd");
    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn proxies_traffic_logs_it_and_stops_cleanly_on_sigterm() {
    let echo = echo_server();
    let (mut child, logs, addrs) = start(
        &[
            "-L",
            "http://127.0.0.1:0?allowLocal=true",
            "-L",
            "socks5://127.0.0.1:0",
            "-L",
            "http://127.0.0.1:0",
        ],
        Some(AUTH),
    );
    let (http, socks) = (&addrs[0], &addrs[1]);
    assert!(!http.ends_with(":0"), "the log shows the port the OS assigned: {http}");

    // HTTP CONNECT with GHOST_AUTH credentials
    let mut s = TcpStream::connect(http).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    // alice:correct-horse-battery
    write!(
        s,
        "CONNECT {echo} HTTP/1.1\r\nProxy-Authorization: Basic YWxpY2U6Y29ycmVjdC1ob3JzZS1iYXR0ZXJ5\r\n\r\n"
    )
    .unwrap();
    assert_eq!(read_head(&mut s), "HTTP/1.1 200 Connection established\r\n\r\n");
    s.write_all(b"hello").unwrap();
    let mut buf = [0u8; 5];
    s.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"hello");
    let line = logs.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(line.contains(&format!(" alice -> http://{http} -> {echo}")), "{line}");

    // wrong password is refused and logged
    let mut s = TcpStream::connect(socks).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(&[5, 1, 2, 1, 5, b'a', b'l', b'i', b'c', b'e', 2, b'n', b'o'])
        .unwrap();
    let mut reply = [0u8; 4];
    s.read_exact(&mut reply).unwrap();
    assert_eq!(reply, [5, 2, 1, 1]);
    let line = logs.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(line.ends_with("socks5: authentication failed"), "{line}");

    // without allowLocal=true a proxy does not reach its own host
    let mut s = TcpStream::connect(&addrs[2]).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "CONNECT {echo} HTTP/1.1\r\nProxy-Authorization: Basic YWxpY2U6Y29ycmVjdC1ob3JzZS1iYXR0ZXJ5\r\n\r\n"
    )
    .unwrap();
    assert!(read_head(&mut s).starts_with("HTTP/1.1 403 Forbidden\r\n"));
    let line = logs.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(line.ends_with("destination not allowed"), "{line}");
    let logged: String = std::iter::from_fn(|| logs.try_recv().ok()).collect();
    assert!(
        !logged.contains("correct-horse-battery"),
        "passwords never appear in logs"
    );

    // SIGTERM (what `docker stop` sends) exits 0 at once
    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait().unwrap()).unwrap());
    let status = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("did not exit after SIGTERM");
    assert!(status.success(), "{status}");
}
