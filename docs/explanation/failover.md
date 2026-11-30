# Failover and load balancing

A chain hop can list several interchangeable nodes (`-F 'socks5+wss://a:443,b:443'`), and a
`tcp://` or `udp://` forward can list several targets (`tcp://:2222/a:22,b:22`). This page
explains how Ghost-Proxy picks one, how it decides that one is broken, and why some failures are
retried while others are not. For the parameters see the [routing how-to](../how-to/routing.md)
and the [parameters reference](../reference/parameters.md).

## The selector

Each hop (and each multi-target forward) has a *selector*: the list of its choices, and for each
one, how many times in a row it has failed and when it last failed. It lives in memory, starts
empty at startup, and is not shared between processes.

A choice is **available** unless it has failed `maxFails` times in a row (default 1) and its last
failure was less than `failTimeout` ago (default 30 seconds). One success resets its count to
zero.

To pick, the selector computes a starting point from the **strategy**, then takes the first
available choice from there on, wrapping around:

| Strategy | Start | Effect |
|---|---|---|
| `round` (default, alias `rr`) | the next one after the previous pick | spreads connections evenly over the available nodes |
| `random` (alias `rand`) | a random one | spreads them randomly |
| `fifo` (alias `ha`) | always the first | the first node does all the work while it is available; the others are standbys, in order |

If *no* choice is available, the selector picks by strategy anyway. A hop whose nodes are all
resting is therefore still tried, rather than failing every connection for 30 seconds: when the
whole upstream had a short outage, the first connection after it comes back succeeds.

`failTimeout` is a rest period, not a health check. Nothing probes a resting node in the
background; it simply becomes a candidate again once the time has passed, and the next connection
that picks it finds out whether it is back. Until then, its `ghost_chain_node_up` metric is `0`.

## One connection through a chain

For each new tunnel, Ghost-Proxy picks one node in every hop, then tries to build the tunnel
through those nodes, hop by hop (see [how chaining works](architecture.md#how-chaining-works)).
If that fails, it works out whose fault it was, marks that node as failed, and tries again with
new picks. The selector now skips the failed node, so the retry goes through another one.

```
attempt 1:  hop 1 → A (picked)     hop 2 → X (picked)     ✗ A did not answer   → A failed
attempt 2:  hop 1 → B (A resting)  hop 2 → X              ✓ tunnel built       → B, X succeeded
```

There are at most as many attempts as the largest hop has nodes, and never more than 3, so a
client waits for at most three failed tries. Every attempt starts from the first hop again,
because a tunnel cannot be repaired in the middle: the connection through the earlier hops is
already committed to the node that failed.

## Who is to blame

The important part of failover is not retrying, but retrying for the right reason. A failure can
be the fault of a node, of the node after it, or of nobody in the chain:

| What happened | Blamed | Retried |
|---|---|---|
| connecting to the first hop's node failed or timed out | that node | yes |
| TLS, WebSocket, HTTP/2, QUIC, KCP or SSH setup with a node failed | that node | yes |
| a node rejected our credentials, or spoke the protocol wrong | that node | yes |
| a node answered, but could not reach the *next hop's* node | the next hop's node | yes |
| the last hop answered, but could not reach the *destination* | nobody | no |
| a hop refused the destination by its rules (`403`, SOCKS5 `0x02`) | nobody | no |

Two rules explain the table.

**A node that answers and says "I cannot reach the next one" is working.** When hop 1's node A
reports that it cannot connect to hop 2's node X, A did its job: it is X that is unreachable
(from A, at least). Blaming A would take a healthy node out of service, and with `fifo` move all
traffic to a standby for no reason. So X is marked.

**A destination that is down or forbidden is not the chain's fault.** If the last hop cannot
connect to `example.com:443`, or refuses it by policy, every other node would get the same answer.
Retrying would make the client wait three times as long for the same error, and marking the node
would punish it for a problem it does not have. So the error goes straight back to the client
(`502` or `403` over HTTP, the matching SOCKS5 reply code), and the selector is not touched.

This is why `ghost_chain_node_failures_total` is a useful alert signal: it only rises when a node
of yours is misbehaving, not when users visit broken sites.

## Forwards with several targets

`tcp://:2222/a:22,b:22` uses the same selector and parameters for its targets. Each new connection
picks a target; if connecting to it fails, the target is marked and the next one is tried, up to
3 targets. A target that is refused by policy is not retried. Through a chain, a target that
fails because of a chain node also counts against the target: the chain has retried already, and
the forward cannot tell the two apart.

`udp://:53/a:53,b:53` picks a target per client session. UDP has no connection to fail, so a
target only counts as failed when it cannot be resolved or a socket to it cannot be set up (with
a chain: when the UDP tunnel through the chain cannot be opened). A DNS
server that silently drops your queries is not detected; for that, use a single target or a
resolver that does its own failover.

## Bypass on a hop

`bypass=` on a chain node (`-F 'socks5://a:1080?bypass=*.lan'`) makes matching destinations skip
that hop *and every hop after it*: the tunnel is built through the hops before it only, or
directly when it is the first hop. This is gost's behaviour, and it is what you want for the
common case: "everything goes through the VPN, except the local network". A `~` makes it an allow
list: *only* matching destinations use the hop.

It is checked against the destination's name (or IP literal) as the client sent it, before any
DNS lookup. It does not apply to BIND (`rtcp://`), which always needs the whole chain: the port is
opened on the last hop.

## Why there is no active health check

Some proxies probe their upstreams in the background. Ghost-Proxy does not, for three reasons.
A probe that connects successfully proves little about whether a tunnel through the node works
(the node may reject the credentials, or fail to reach the next hop). Probes cost traffic and
show up in the upstream's logs. And real connections already provide the signal, more often than
any probe would, whenever there is traffic to care about. The cost is that the first connection
after an outage may be the one that finds out, and it is retried on another node anyway.

## Choosing the parameters

- **Two servers, one primary:** `strategy=fifo`. Traffic stays on the first unless it breaks.
- **Several equal servers:** the default `round`. Use `random` when several Ghost-Proxy instances
  share the same upstreams and you want to avoid them stepping in lockstep.
- **A flaky network** where single failures are normal: raise `maxFails` (say, 3) so one lost
  connection does not take a node out.
- **Slow recovery** (a server that reboots in two minutes): raise `failTimeout` so the standby is
  used until the primary is really back, instead of every 30 seconds one connection trying it.

## Further reading

- [Tutorial: an encrypted chain with failover](../tutorials/encrypted-chain.md) shows all of this
  happening.
- [Metrics reference](../reference/metrics.md): `ghost_chain_node_up`, `_connections_total`,
  `_failures_total`.
