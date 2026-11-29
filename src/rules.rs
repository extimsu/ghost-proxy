//! Address rules: `bypass=` (where clients may connect) and `admission=` (who may connect).
//!
//! A rule list is a blacklist; a leading `~` makes it a whitelist. A value starting with
//! `/` or `./` is a file with one rule per line (`#` comments). Rules:
//!   1.2.3.4  2001:db8::1          one address
//!   10.0.0.0/8  2001:db8::/32     a network
//!   private                       10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7
//!   example.com                   that name only
//!   *.example.com                 its subdomains only
//!   .example.com                  the name and its subdomains

use crate::*;

#[derive(Debug, Clone, Default)]
pub struct Rules {
    pub whitelist: bool,
    nets: Vec<(IpAddr, u8)>,
    names: Vec<Name>,
}

#[derive(Debug, Clone)]
struct Name {
    name: String,
    exact: bool,
    subdomains: bool,
}

const PRIVATE: &[&str] = &[
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "100.64.0.0/10",
    "fc00::/7",
];

impl Rules {
    pub fn parse(spec: &str) -> Result<Rules, String> {
        let (whitelist, spec) = match spec.strip_prefix('~') {
            Some(s) => (true, s),
            None => (false, spec),
        };
        let text = if spec.starts_with('/') || spec.starts_with("./") || spec.starts_with("../") {
            std::fs::read_to_string(spec).map_err(|e| format!("{spec}: {e}"))?
        } else {
            spec.to_string()
        };
        let mut r = Rules {
            whitelist,
            ..Default::default()
        };
        for rule in text.lines().map(|l| l.split('#').next().unwrap_or("").trim()) {
            for rule in rule.split(',').map(str::trim).filter(|r| !r.is_empty()) {
                r.add(rule)?;
            }
        }
        if r.nets.is_empty() && r.names.is_empty() {
            return Err("empty rule list".into());
        }
        Ok(r)
    }

    fn add(&mut self, rule: &str) -> Result<(), String> {
        if rule.eq_ignore_ascii_case("private") {
            for p in PRIVATE {
                self.add(p)?;
            }
            return Ok(());
        }
        let (ip, bits) = match rule.split_once('/') {
            Some((ip, bits)) => (ip, Some(bits)),
            None => (rule, None),
        };
        if let Ok(ip) = ip.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
            let ip = canonical(ip);
            let max = if ip.is_ipv4() { 32 } else { 128 };
            let bits = match bits {
                Some(b) => b
                    .parse()
                    .ok()
                    .filter(|&b| b <= max)
                    .ok_or(format!("bad prefix length in {rule:?}"))?,
                None => max,
            };
            self.nets.push((ip, bits));
            return Ok(());
        }
        let name = rule.to_ascii_lowercase();
        let (name, exact, subdomains) = if let Some(n) = name.strip_prefix("*.") {
            (n, false, true)
        } else if let Some(n) = name.strip_prefix('.') {
            (n, true, true)
        } else {
            (name.as_str(), true, false)
        };
        let ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_';
        if name.is_empty() || !name.chars().all(ok) {
            return Err(format!("bad rule {rule:?}"));
        }
        self.names.push(Name {
            name: name.trim_end_matches('.').to_string(),
            exact,
            subdomains,
        });
        Ok(())
    }

    pub fn hit_ip(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        self.nets.iter().any(|&(net, bits)| in_net(ip, net, bits))
    }

    /// `host` is a name or an IP literal (IPv6 with or without brackets).
    pub fn hit_host(&self, host: &str) -> bool {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bare.parse::<IpAddr>() {
            return self.hit_ip(ip);
        }
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.names.iter().any(|n| {
            (n.exact && host == n.name)
                || (n.subdomains && host.len() > n.name.len() && host.ends_with(&n.name) && {
                    host.as_bytes()[host.len() - n.name.len() - 1] == b'.'
                })
        })
    }

    /// Whether a client address may connect (`admission=`).
    pub fn admits(&self, ip: IpAddr) -> bool {
        self.hit_ip(ip) == self.whitelist
    }
}

/// IPv4-mapped IPv6 (::ffff:a.b.c.d) is the IPv4 address, so rules cannot be sidestepped with it.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

fn in_net(ip: IpAddr, net: IpAddr, bits: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let mask = u32::MAX.checked_shl(32 - bits as u32).unwrap_or(0);
            a.to_bits() & mask == n.to_bits() & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let mask = u128::MAX.checked_shl(128 - bits as u32).unwrap_or(0);
            a.to_bits() & mask == n.to_bits() & mask
        }
        _ => false,
    }
}

/// Addresses on the proxy host itself or its cloud metadata service: loopback, link-local
/// (169.254.169.254 lives there), "this host" (0.0.0.0/8, ::), and the IPv6 / Alibaba
/// metadata addresses outside link-local.
pub fn is_local(ip: IpAddr) -> bool {
    match canonical(ip) {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_link_local() || v4.octets()[0] == 0 || v4 == Ipv4Addr::new(100, 100, 100, 200)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unicast_link_local()
                || v6 == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
        }
    }
}

/// Where a listener's clients may connect. The default allows everything; proxy
/// listeners turn on `deny_local` unless started with `allowLocal=true`.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    pub bypass: Option<Rules>,
    pub deny_local: bool,
}

impl Policy {
    /// `ip` is the resolved address when dialing directly; through a chain the last hop
    /// resolves names, so only the name (or IP literal) can be checked.
    pub fn allows(&self, host: &str, ip: Option<IpAddr>) -> bool {
        if self.deny_local && ip.is_some_and(is_local) {
            return false;
        }
        match &self.bypass {
            None => true,
            Some(r) => (r.hit_host(host) || ip.is_some_and(|ip| r.hit_ip(ip))) == r.whitelist,
        }
    }
}

/// An error that means "refused by policy": answered with 403 / SOCKS5 code 2, not 502.
#[derive(Debug)]
pub struct Denied(pub String);

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Denied {}

pub fn denied(msg: String) -> io::Error {
    io::Error::other(Denied(msg))
}

pub fn is_denied(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|i| i.is::<Denied>())
}
