# Rules

`bypass=` and `admission=` take a rule list. The same language is used for destinations
(`bypass=` on a listener), for split routing (`bypass=` on a chain node) and for client addresses
(`admission=`).

## Syntax

```ebnf
rule-list = [ "~" ] ( rules | file ) ;
rules     = rule { "," rule } ;
file      = ( "/" | "./" | "../" ) path ;
```

| Form | Meaning |
|---|---|
| `a,b,c` | A blacklist: matching items are refused (`bypass=` on a listener, `admission=`) or go around the hop (`bypass=` on a chain node). |
| `~a,b,c` | A whitelist: only matching items are allowed, or only matching targets use the hop. |
| `/etc/ghost/rules.txt`, `./rules.txt`, `../rules.txt` | Read the rules from a file, at startup. Relative paths are relative to the working directory. |
| `~/etc/ghost/allow.txt` | A whitelist read from `/etc/ghost/allow.txt`. The `~` is the whitelist marker, not the home directory. |

In a file, each line holds one rule or several separated by commas. A `#` starts a comment that
runs to the end of the line; empty lines are ignored. Spaces around rules are ignored.

```
# /etc/ghost/blocked.txt
private          # RFC 1918, CGNAT, IPv6 ULA
.doubleclick.net
203.0.113.0/24, 2001:db8::/32
```

A list (or file) without a single rule is the error `empty rule list`.

## Rules

| Rule | Matches |
|---|---|
| `203.0.113.7` | That IPv4 address |
| `2001:db8::1`, `[2001:db8::1]` | That IPv6 address |
| `10.0.0.0/8`, `2001:db8::/32` | That network. The prefix length is at most 32 (IPv4) or 128 (IPv6). |
| `private` | `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7`. Case-insensitive. |
| `example.com` | Exactly that name |
| `*.example.com` | Every subdomain of `example.com` (`a.example.com`, `a.b.example.com`), not the name itself |
| `.example.com` | The name and every subdomain |

Matching details:

- Names are compared case-insensitively, and a trailing dot is ignored on both sides
  (`example.com.` equals `example.com`).
- A name rule may contain letters, digits, `-`, `.` and `_`. Anything else is `bad rule "…"`.
- An IPv4-mapped IPv6 address (`::ffff:203.0.113.7`) is the IPv4 address, both in rules and in what
  is checked, so IPv4 rules cannot be sidestepped with it.
- `private` does not include loopback or link-local; those are covered by the
  [local-address rule](#destination-policy) of proxy listeners.
- A name rule matches only names, and an address rule matches only addresses. Whether a name
  rule can match an address that the name resolves to depends on where the rule is used; see below.

Errors:

| Message | Cause |
|---|---|
| `bypass: bad rule "bad!"` | A rule that is neither an address, a network, `private` nor a valid name |
| `bypass: bad prefix length in "10.0.0.0/40"` | A prefix longer than the address, or not a number |
| `bypass: empty rule list` | Nothing but `~`, commas, comments or blank lines |
| `bypass: /etc/ghost/rules.txt: No such file or directory (os error 2)` | The file cannot be read |

(`admission:` instead of `bypass:` for `admission=`.)

## What is matched where

| Use | Matched against | Names | Addresses |
|---|---|---|---|
| `bypass=` on a proxy listener, no chain | the requested host, and each address it resolves to | match the requested name | match IP literals and every resolved address |
| `bypass=` on a proxy listener, with a chain | the requested host only (the last hop resolves names) | match the requested name | match IP literals only |
| `bypass=` on a chain node | the requested host only | match the requested name | match IP literals only |
| `admission=` | the client's source IP address | never match | match |

## Destination policy

Every destination a client of a **proxy listener** asks for (HTTP `CONNECT` or absolute URI,
SOCKS5 `CONNECT`, every SOCKS5 UDP datagram) is checked before anything is sent to it.

1. **The proxy host itself is off limits**, unless the listener has `allowLocal=true`:

   | Range | What it is |
   |---|---|
   | `127.0.0.0/8`, `::1` | loopback |
   | `0.0.0.0/8`, `::` | "this host" (`0.0.0.0` reaches local services on Linux) |
   | `169.254.0.0/16`, `fe80::/10` | link-local, which includes the cloud metadata service `169.254.169.254` |
   | `fd00:ec2::254` | the AWS metadata service over IPv6 |
   | `100.100.100.200` | the Alibaba Cloud metadata service |

2. **`bypass=` rules** then refuse matching destinations or, with `~`, everything else.

**Without a chain**, the name is resolved first and every resolved address is checked against
both rules. Only addresses that pass are dialled, so a name that resolves to a refused address (DNS
rebinding, or a public name pointing at `127.0.0.1`) is refused too. A destination is refused when
none of its addresses passes.

**Through a chain**, the chain's last hop resolves names, so only the name or IP literal the client
sent is checked against `bypass=`, and rule 1 does not apply: the host that would be reached is the
last hop, and that hop enforces its own policy. If a chain node's `bypass=` sends a destination
around the chain, the connection is direct and both rules apply again in full.

A refused destination:

| | |
|---|---|
| HTTP client | `403 Forbidden` |
| SOCKS5 client | reply `0x02` (connection not allowed by ruleset) |
| SOCKS5 UDP datagram | dropped |
| Log | `<client>: <host:port>: destination not allowed` (TCP only) |
| Metric | `ghost_listener_denied_total` |
| Lockout | not counted as a failed login |
| Failover | not retried, not blamed on a chain node |

Forward listeners (`tcp://`, `udp://`, `rtcp://`) have no destination policy: the administrator
chose the target.
