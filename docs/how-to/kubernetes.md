# How to run ghost-proxy on Kubernetes

Recipes for the Helm chart in [`charts/ghost-proxy`](../../charts/ghost-proxy). New to the chart? Start
with the tutorial [Deploy on Kubernetes with Helm](../tutorials/kubernetes.md). Every value is listed
in [Helm chart values](../reference/helm-values.md). To understand what changes inside a cluster
(client IPs, Services, scaling), read [Running in Kubernetes](../explanation/kubernetes.md).

All examples install into the namespace `proxy` with the release name `gp`. The objects are then
called `gp-ghost-proxy`.

- [Install the chart](#install-the-chart)
- [Use your own credentials](#use-your-own-credentials)
- [Give several people their own password](#give-several-people-their-own-password)
- [Use the proxy as an egress gateway for other workloads](#use-the-proxy-as-an-egress-gateway-for-other-workloads)
- [Keep the proxy away from cluster-internal addresses](#keep-the-proxy-away-from-cluster-internal-addresses)
- [Expose the proxy to the internet with TLS](#expose-the-proxy-to-the-internet-with-tls)
- [Restart the pods when the certificate is renewed](#restart-the-pods-when-the-certificate-is-renewed)
- [Put a WebSocket listener behind an ingress controller](#put-a-websocket-listener-behind-an-ingress-controller)
- [Expose on a node port](#expose-on-a-node-port)
- [Send traffic through an upstream proxy](#send-traffic-through-an-upstream-proxy)
- [Forward TCP and UDP ports](#forward-tcp-and-udp-ports)
- [Use SOCKS5 UDP and BIND](#use-socks5-udp-and-bind)
- [Expose a service in the cluster through a remote server (rtcp)](#expose-a-service-in-the-cluster-through-a-remote-server-rtcp)
- [Scrape metrics with the Prometheus Operator](#scrape-metrics-with-the-prometheus-operator)
- [Restrict who can reach the proxy](#restrict-who-can-reach-the-proxy)
- [Run several replicas](#run-several-replicas)
- [Deploy with Argo CD or Flux](#deploy-with-argo-cd-or-flux)
- [Pin the image](#pin-the-image)
- [Upgrade, roll back and uninstall](#upgrade-roll-back-and-uninstall)
- [Debug a pod that does not start](#debug-a-pod-that-does-not-start)

## Install the chart

From the OCI registry (Helm 3.8 or later):

```sh
helm install gp oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.3.0 \
  -n proxy --create-namespace --wait
```

From a checkout of the repository:

```sh
helm install gp ./charts/ghost-proxy -n proxy --create-namespace --wait
```

Or from the `.tgz` attached to the [GitHub release](https://github.com/extimsu/ghost-proxy/releases):

```sh
helm install gp ghost-proxy-0.3.0.tgz -n proxy --create-namespace --wait
```

The defaults give you an HTTP proxy on port 8080 and a SOCKS5 proxy on port 1080. Both are reachable
only inside the cluster (a `ClusterIP` Service), and the user is `ghost` with a generated password.
Check the installation:

```sh
helm test gp -n proxy --logs
```

Read the credentials:

```sh
kubectl -n proxy get secret gp-ghost-proxy-auth -o jsonpath='{.data.GHOST_AUTH}' | base64 -d; echo
```

Keep your settings in a values file and pass it with `-f values.yaml` on every `install` and `upgrade`.

## Use your own credentials

Pick one of these three ways:

1. A Secret you manage, recommended. Create it with its value set to `user:password`:

   ```sh
   kubectl -n proxy create secret generic proxy-auth \
     --from-literal=GHOST_AUTH="alice:$(openssl rand -hex 16)"
   ```

   ```yaml
   auth:
     existingSecret: proxy-auth
     existingSecretKey: GHOST_AUTH   # the default
   ```

2. A password in the values file. It ends up in Helm's release Secret and in your values file:

   ```yaml
   auth:
     username: alice
     password: "a-long-random-password"
   ```

3. Nothing. A 32-character password is generated on install, kept across `helm upgrade`, and kept after
   `helm uninstall` (the Secret has `helm.sh/resource-policy: keep`). Delete it by hand if you want a
   new one:

   ```sh
   kubectl -n proxy delete secret gp-ghost-proxy-auth
   helm upgrade gp oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.3.0 -n proxy --reuse-values
   ```

The password must be 12 to 255 bytes. Changing it through the chart restarts the pods. If you change an
`existingSecret` yourself, restart them: `kubectl -n proxy rollout restart deploy/gp-ghost-proxy`.

## Give several people their own password

1. List the users. Passwords need at least 12 characters and no spaces:

   ```yaml
   auth:
     users:
       - name: alice
         password: "alice-long-password"
       - name: bob
         password: "bob-long-password-2"
   listeners:
     - name: http
       url: "http://:8080?authFile=/etc/ghost/users"
       port: 8080
     - name: socks5
       url: "socks5://:1080?authFile=/etc/ghost/users"
       port: 1080
   ```

   Or keep the file in your own Secret (key `users`, one `user password` pair per line, `#` starts a
   comment line) and set `auth.usersSecret: <name>` instead of `auth.users`.

2. Upgrade: `helm upgrade gp … -f values.yaml`.

A listener with `authFile=` accepts only those users. The `GHOST_AUTH` user from the previous recipe
still works on listeners without `authFile=`. The log line of every tunnel names the user:

```
10.244.0.11:55244 alice -> http://0.0.0.0:8080 -> example.com:443
```

`helm test` only runs against listeners without `authFile=`, because it logs in with `GHOST_AUTH`.

## Use the proxy as an egress gateway for other workloads

Point other pods at the Service. Most tools read the standard variables. Keep cluster-internal names
out of the proxy with `NO_PROXY`:

```yaml
# in the client Deployment
env:
  - name: PROXY_AUTH
    valueFrom:
      secretKeyRef: {name: gp-ghost-proxy-auth, key: GHOST_AUTH}   # the Secret must be in this namespace
  - name: HTTPS_PROXY
    value: "http://$(PROXY_AUTH)@gp-ghost-proxy.proxy.svc:8080"
  - name: HTTP_PROXY
    value: "http://$(PROXY_AUTH)@gp-ghost-proxy.proxy.svc:8080"
  - name: NO_PROXY
    value: ".svc,.cluster.local,10.0.0.0/8,localhost,127.0.0.1"
```

Secrets cannot be read across namespaces. Copy the Secret into the client's namespace, or give each
team its own user (previous recipe) and its own Secret.

Password characters such as `@`, `:` or `/` must be percent-encoded in a URL. A password from
`openssl rand -hex` never needs that.

## Keep the proxy away from cluster-internal addresses

By default ghost-proxy refuses loopback, link-local and cloud metadata addresses. Pod and Service IPs are
ordinary private addresses, so a client can reach them through the proxy unless you block them. On a
proxy that people outside the cluster use, block the private ranges:

```yaml
listeners:
  - name: http
    url: "http://:8080?bypass=private"
    port: 8080
```

`private` covers 10/8, 172.16/12, 192.168/16, 100.64/10 and fc00::/7. Check your cluster's pod and
Service CIDRs (`kubectl cluster-info dump | grep -m2 -E 'cluster-cidr|service-cluster-ip-range'`) and add
any that fall outside those ranges. For a longer list, use a rule file:

```yaml
rules:
  blocked.txt: |
    private
    .svc.cluster.local
    .internal
listeners:
  - name: http
    url: "http://:8080?bypass=/etc/ghost/rules/blocked.txt"
    port: 8080
```

Names are matched as the client sends them, and addresses are checked after DNS resolution. See
[Rules](../reference/rules.md). A blocked request gets `403 Forbidden` (HTTP) or reply `0x02` (SOCKS5).

## Expose the proxy to the internet with TLS

Use a `LoadBalancer` Service and let ghost-proxy terminate TLS. ghost-proxy then sees the real client IP,
so the brute-force lockout works per client. Behind an ingress controller it would not (see the next
recipes).

1. Install [cert-manager](https://cert-manager.io/docs/installation/helm/) and create an issuer.
   Because the proxy listens on its own ports, use a DNS-01 issuer. HTTP-01 needs port 80 routed to
   cert-manager's solver.
2. Configure TLS listeners and the certificate:

   ```yaml
   listeners:
     - name: https          # HTTPS proxy: curl -x https://user:pass@proxy.example.com:8443
       url: "https://:8443?certFile=/tls/tls.crt&keyFile=/tls/tls.key&bypass=private"
       port: 8443
     - name: wss            # SOCKS5 over WebSocket over TLS, for ghost-proxy / gost clients
       url: "socks5+wss://:8444?certFile=/tls/tls.crt&keyFile=/tls/tls.key&path=/api&bypass=private"
       port: 8444
   tls:
     certManager:
       enabled: true
       issuerRef: {kind: ClusterIssuer, name: letsencrypt-dns}
       dnsNames: [proxy.example.com]
   service:
     type: LoadBalancer
     externalTrafficPolicy: Local            # the default: keeps client IPs
     loadBalancerSourceRanges: [203.0.113.0/24]   # if you can
   tests:
     enabled: false                          # no plain http listener left to test
   ```

3. Install, wait for the external address and point DNS at it:

   ```sh
   kubectl -n proxy get svc gp-ghost-proxy -o jsonpath='{.status.loadBalancer.ingress[0]}'
   ```

4. Connect a client:

   ```sh
   curl -x "https://alice:$PASS@proxy.example.com:8443" https://example.com
   ghost-proxy -L http://127.0.0.1:8080 -F "socks5+wss://alice:$PASS@proxy.example.com:8444?path=/api"
   ```

To require client certificates as well (mutual TLS), add `&caFile=/tls/ca.crt` to the listener. A
cert-manager CA issuer puts its CA in `ca.crt`. Otherwise mount your CA with `extraVolumes` /
`extraVolumeMounts`. Issue client certificates from the same CA. See
[How to secure a proxy](security.md).

To serve on port 443, keep the container port at 1024 or above (the pod runs without capabilities)
and set the Service port with `servicePort`:

```yaml
listeners:
  - name: https
    url: "https://:8443?certFile=/tls/tls.crt&keyFile=/tls/tls.key"
    port: 8443
    servicePort: 443
```

## Restart the pods when the certificate is renewed

ghost-proxy reads its certificate files once, at startup. cert-manager renews 15 days before expiry
(`tls.certManager.renewBefore: 360h`) and updates the Secret, but the running pods keep the old
certificate. Restart them after each renewal. Choose one:

- [Reloader](https://github.com/stakater/Reloader) watches the Secret:

  ```yaml
  deploymentAnnotations:
    secret.reloader.stakater.com/reload: "gp-ghost-proxy-tls"
  ```

- A scheduled restart, more often than the renewal window. For example, a CronJob that runs
  `kubectl rollout restart deploy/gp-ghost-proxy` weekly, with a ServiceAccount allowed to `patch`
  that Deployment.

A restart cuts open tunnels. With `strategy.rollingUpdate.maxUnavailable: 0` (the default), new
connections always find a ready pod.

## Put a WebSocket listener behind an ingress controller

Use this when the proxy has to share port 443 with web sites on an ingress controller. The ingress
terminates TLS and forwards the WebSocket upgrade to a plain `ws://` or `mws://` listener.

1. Values (ingress-nginx shown):

   ```yaml
   listeners:
     - name: ws
       url: "mws://:8081?path=/tunnel&bypass=private"
       port: 8081
   ingress:
     enabled: true
     className: nginx
     listener: ws
     annotations:
       nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"
       nginx.ingress.kubernetes.io/proxy-send-timeout: "3600"
       cert-manager.io/cluster-issuer: letsencrypt     # if cert-manager issues the ingress certificate
     hosts:
       - host: proxy.example.com
         path: /tunnel                                  # the listener's path=
     tls:
       - secretName: proxy-example-com-tls
         hosts: [proxy.example.com]
   tests:
     enabled: false
   ```

   `mws://` is a bare WebSocket listener with multiplexing: it speaks HTTP and SOCKS5 (`auto`) inside each
   stream. The client must use the same transport as the listener: `mws` with `mws`/`mwss`, `ws` with
   `ws`/`wss`. A `ws` client against an `mws` listener gets `502` from its local proxy.

2. Connect a client. The ingress speaks TLS, so the client uses `mwss` against port 443:

   ```sh
   ghost-proxy -L http://127.0.0.1:8080 -F "http+mwss://alice:$PASS@proxy.example.com:443?path=/tunnel"
   ```

   Use `host=` when the address you dial is not the ingress host name:
   `…@203.0.113.7:443?path=/tunnel&host=proxy.example.com`.

3. Check it from outside. A plain `GET /tunnel` is not a WebSocket upgrade, and the listener answers
   `400`. Any other path answers `404` from the ingress.

**The catch: client IPs.** Behind an ingress, every connection comes from the controller's pod IP.
ghost-proxy's lockout (5 failed logins, then 60 seconds of refusal), its limit of 128 concurrent
handshakes per client and `admission=` all apply to that one address. Someone guessing passwords
therefore locks everyone out for a minute. Use strong passwords, watch
`ghost_listener_auth_failures_total`, and prefer the LoadBalancer recipe above when that matters. See
[Running in Kubernetes](../explanation/kubernetes.md).

## Expose on a node port

For clusters without a load balancer:

```yaml
service:
  type: NodePort
  nodePorts:
    http: 30080
    socks5: 30180
```

`externalTrafficPolicy: Local` (the default) keeps client IPs, but then only nodes that run a ghost-proxy
pod answer on the node port. Set it to `Cluster` to answer on every node, at the cost of seeing node IPs
as client addresses.

## Send traffic through an upstream proxy

Every connection leaves through a chain of upstream proxies, in order. Keep the hop credentials in a
Secret:

```sh
kubectl -n proxy create secret generic upstream \
  --from-literal=hop='socks5+wss://alice:secret-password@vps.example.com:443?path=/api'
```

```yaml
chain:
  - secretName: upstream
    key: hop
  # more hops, or a plain string without credentials:
  # - "http://10.0.0.5:3128"
```

The chart passes `-F "$(GHOST_CHAIN_0)"`, and Kubernetes fills it in from the Secret when the container
starts. Several nodes for one hop (failover) go in one URL: `socks5+wss://…@a.example.com:443,b.example.com:443?strategy=fifo`.
See [How to route traffic](routing.md).

An upstream with a private CA needs `caFile=`. Mount the CA:

```yaml
extraVolumes:
  - name: upstream-ca
    secret: {secretName: upstream-ca}
extraVolumeMounts:
  - name: upstream-ca
    mountPath: /upstream-ca
    readOnly: true
# hop URL: socks5+wss://…@vps.example.com:443?caFile=/upstream-ca/ca.crt
```

`udp://` listeners and `udp=true` do not work with a chain, and ghost-proxy refuses to start with that
combination.

## Forward TCP and UDP ports

```yaml
listeners:
  - name: postgres
    url: "tcp://:5432/db.internal.example:5432"
    port: 5432
  - name: dns
    url: "udp://:5353/1.1.1.1:53,8.8.8.8:53?ttl=30s"
    port: 5353
    protocol: UDP
tests:
  enabled: false
```

Forward listeners have no credentials. Restrict them with `admission=` (by client IP) or a
[network policy](#restrict-who-can-reach-the-proxy). For a port range such as `tcp://:8000-8009/…`,
the chart declares only `port`. Add the other ports to `extraPorts` so that the Service routes them.

## Use SOCKS5 UDP and BIND

```yaml
listeners:
  - name: socks5
    url: "socks5://:1080?udp=true&bind=true"
    port: 1080
```

- **UDP ASSOCIATE**: the relay socket opens on a random port of the pod IP, and the SOCKS5 reply
  tells the client that address. Clients inside the cluster reach pod IPs directly, so this works
  through the ClusterIP Service. Clients outside the cluster cannot reach a pod IP. Use
  `hostNetwork: true` (the relay ports then open on the node, which must be reachable), or use a
  `udp://` forward instead.
- **BIND**: the requested port opens on the pod. Clients inside the cluster can reach it on the pod IP.
  For a Service, list the port in `extraPorts`.

## Expose a service in the cluster through a remote server (rtcp)

`rtcp://` asks a remote SOCKS5 server (started with `bind=true`) to listen on a port and send the
connections back into the cluster.

```sh
kubectl -n proxy create secret generic vps \
  --from-literal=hop='socks5+tls://alice:secret-password@vps.example.com:1443'
```

```yaml
listeners:
  - name: expose-web
    url: "rtcp://:8080/web.default.svc:80"   # listens on vps.example.com:8080
chain:
  - secretName: vps
    key: hop
probes:
  listener: ""        # no local listener: no probes
tests:
  enabled: false
```

An `rtcp://` listener has no local port, so leave `port` out: no container port, Service port or probe is
created for it. The remote server runs `ghost-proxy -L 'socks5+tls://…:1443?bind=true&certFile=…&keyFile=…'`.
See [How to forward ports](forwarding.md).

## Scrape metrics with the Prometheus Operator

```yaml
metrics:
  enabled: true
  serviceMonitor:
    enabled: true
    labels:
      release: kube-prometheus-stack   # whatever your Prometheus selects on
  prometheusRule:
    enabled: true
    labels:
      release: kube-prometheus-stack
```

The endpoint is `http://gp-ghost-proxy.proxy.svc:9100/metrics`. It has no password, so do not expose
it. Without the operator, use the usual pod annotations:

```yaml
metrics:
  enabled: true
podAnnotations:
  prometheus.io/scrape: "true"
  prometheus.io/port: "9100"
```

Each pod is scraped on its own, and `sum by (listener)` adds the replicas up. Queries and alerts are in
[Metrics](../reference/metrics.md) and [How to operate ghost-proxy](operations.md).

## Restrict who can reach the proxy

With a CNI that enforces NetworkPolicy (Calico, Cilium, …):

```yaml
networkPolicy:
  enabled: true
  from:
    - namespaceSelector:
        matchLabels: {kubernetes.io/metadata.name: team-a}
    - podSelector:
        matchLabels: {app.kubernetes.io/name: prometheus}
      namespaceSelector:
        matchLabels: {kubernetes.io/metadata.name: monitoring}
```

The policy opens only the listener, `extraPorts` and metrics ports. To limit where the proxy itself may
connect, add `networkPolicy.egress` rules, and remember DNS:

```yaml
networkPolicy:
  egress:
    - to:
        - namespaceSelector: {}
          podSelector: {matchLabels: {k8s-app: kube-dns}}
      ports: [{port: 53, protocol: UDP}, {port: 53, protocol: TCP}]
    - to:
        - ipBlock: {cidr: 0.0.0.0/0, except: [10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16]}
```

For traffic from outside the cluster through a LoadBalancer, `loadBalancerSourceRanges` is the simpler
filter. `admission=` on a listener does the same inside ghost-proxy, when it sees real client IPs.

## Run several replicas

```yaml
replicaCount: 3
podDisruptionBudget:
  enabled: true
  minAvailable: 2
topologySpreadConstraints:
  - maxSkew: 1
    topologyKey: kubernetes.io/hostname
    whenUnsatisfiable: ScheduleAnyway
    labelSelector:
      matchLabels: {app.kubernetes.io/name: ghost-proxy}
```

Replicas share nothing. Each has its own lockout table, so a password guesser gets 5 attempts per
replica a minute. Each also tracks chain node health on its own, and has its own `climiter=`
and `limiter.in`/`limiter.out` budget: a 10 MB/s listener limit becomes 30 MB/s with three replicas.
Divide the limit by the replica count. A single tunnel stays on one pod for its whole life.

## Deploy with Argo CD or Flux

Argo CD renders charts with `helm template`, which cannot read the live Secret.
(Register `ghcr.io/extimsu/charts` in Argo CD as a Helm repository with OCI enabled.) A generated password
would change on every sync. Set `auth.existingSecret` (with a Secret from Sealed Secrets, External
Secrets, SOPS …) or `auth.password`.

```yaml
# Argo CD Application
spec:
  source:
    repoURL: ghcr.io/extimsu/charts
    chart: ghost-proxy
    targetRevision: 0.3.0
    helm:
      valuesObject:
        auth:
          existingSecret: proxy-auth
```

Flux's helm-controller installs with the Helm SDK, so `lookup` works and a generated password is kept:

```yaml
apiVersion: source.toolkit.fluxcd.io/v1
kind: OCIRepository
metadata: {name: ghost-proxy, namespace: proxy}
spec:
  interval: 1h
  url: oci://ghcr.io/extimsu/charts/ghost-proxy
  ref: {tag: 0.3.0}
---
apiVersion: helm.toolkit.fluxcd.io/v2
kind: HelmRelease
metadata: {name: gp, namespace: proxy}
spec:
  interval: 1h
  chartRef: {kind: OCIRepository, name: ghost-proxy}
  values:
    auth: {existingSecret: proxy-auth}
```

## Pin the image

```yaml
image:
  digest: sha256:…   # from: docker buildx imagetools inspect ghcr.io/extimsu/ghost-proxy:0.3.0
```

The release images are signed with build provenance. Verify them before pinning:
`gh attestation verify oci://ghcr.io/extimsu/ghost-proxy:0.3.0 -R extimsu/ghost-proxy`.

## Upgrade, roll back and uninstall

```sh
helm upgrade gp oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.3.0 -n proxy -f values.yaml --wait
helm history gp -n proxy
helm rollback gp 1 -n proxy --wait
helm uninstall gp -n proxy
kubectl -n proxy delete secret gp-ghost-proxy-auth   # kept on purpose by uninstall
```

The chart version always equals the ghost-proxy version. Read the
[CHANGELOG](../../CHANGELOG.md) before you upgrade. An upgrade replaces the pods one at a time, and open
tunnels on a replaced pod are cut: ghost-proxy exits as soon as it gets SIGTERM.

## Debug a pod that does not start

ghost-proxy checks its whole command line at startup. On a mistake it prints one line and exits with
code 2, and the pod ends up in `CrashLoopBackOff`:

```sh
kubectl -n proxy get pods
kubectl -n proxy logs deploy/gp-ghost-proxy --previous | head -1
# error: unknown parameter "bypas" in "http://:8080?bypas=private"
```

See what the chart passes to the binary:

```sh
helm get manifest gp -n proxy | grep -A30 'args:'
helm template gp ./charts/ghost-proxy -f values.yaml --show-only templates/deployment.yaml
```

Run the same arguments locally with `docker run --rm -e GHOST_AUTH=u:password-1234 ghcr.io/extimsu/ghost-proxy:0.3.0 <args>`.
Messages from the chart itself (before anything is installed) are listed in
[Helm chart values](../reference/helm-values.md#template-errors). Messages from ghost-proxy are in
[Errors](../reference/errors.md). The image has no shell, so `kubectl exec` does not work. Use
`kubectl -n proxy debug -it <pod> --image=busybox --target=ghost-proxy` for a shell that shares the
pod's network and process namespace.
