# Reference: Helm chart values

Every value of the `ghost-proxy` chart (chart version 0.2.1, app version 0.2.1). The defaults are in
[`charts/ghost-proxy/values.yaml`](../../charts/ghost-proxy/values.yaml); how to use them is in
[How to run ghost-proxy on Kubernetes](../how-to/kubernetes.md).

```sh
helm show values oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.2.1
```

- [Chart facts](#chart-facts)
- [Image](#image)
- [Listeners and chain](#listeners-and-chain)
- [Credentials](#credentials)
- [TLS](#tls)
- [Rule files](#rule-files)
- [Metrics](#metrics)
- [Service](#service)
- [Ingress](#ingress)
- [Pods and scheduling](#pods-and-scheduling)
- [Security context and probes](#security-context-and-probes)
- [Network policy](#network-policy)
- [Escape hatches](#escape-hatches)
- [helm test](#helm-test)
- [Rendered objects](#rendered-objects)
- [Mount paths](#mount-paths)
- [Template errors](#template-errors)

## Chart facts

| Field | Value |
|---|---|
| Chart | `oci://ghcr.io/extimsu/charts/ghost-proxy`; also attached to each GitHub release as `ghost-proxy-<version>.tgz` |
| `version` / `appVersion` | Always equal to the ghost-proxy version. CI and the release workflow both check this. |
| `kubeVersion` | `>=1.25.0-0` |
| Optional CRDs | `cert-manager.io/v1` Certificate (`tls.certManager.enabled`); `monitoring.coreos.com/v1` ServiceMonitor and PrometheusRule (`metrics.serviceMonitor.enabled`, `metrics.prometheusRule.enabled`) |

## Image

| Key | Type | Default | Meaning |
|---|---|---|---|
| `image.repository` | string | `ghcr.io/extimsu/ghost-proxy` | Image repository. |
| `image.tag` | string | `""` | Tag. Empty means the chart's `appVersion`. |
| `image.digest` | string | `""` | `sha256:…`. Takes precedence over `tag`: the image becomes `repository@digest`. |
| `image.pullPolicy` | string | `IfNotPresent` | |
| `imagePullSecrets` | list | `[]` | `[{name: …}]`, for a private mirror. |
| `nameOverride` | string | `""` | Replaces the chart name in object names. |
| `fullnameOverride` | string | `""` | Replaces the whole object name (default `<release>-ghost-proxy`, or `<release>` when the release name already contains `ghost-proxy`). |

## Listeners and chain

### `listeners`

A list. Each entry becomes one `-L` flag, in order. Default:

```yaml
listeners:
  - name: http
    url: "http://:8080"
    port: 8080
  - name: socks5
    url: "socks5://:1080"
    port: 1080
```

| Field | Required | Meaning |
|---|---|---|
| `name` | yes | Container port name and Service port name. A Kubernetes port name: lowercase letters, digits and `-`, at most 15 characters, unique. |
| `url` | yes | The `-L` node URL, exactly as on the command line ([node URL syntax](node-url.md), [parameters](parameters.md)). It must not contain credentials (`user:pass@`). Use [`auth`](#credentials) instead. |
| `port` | no | The port in `url`. It becomes the `containerPort`, a Service port (unless `service: false`) and a NetworkPolicy port. Leave it out for a listener with no local port: an `rtcp://` listener listens on the last chain hop. |
| `servicePort` | no | The Service port, if it differs from `port`, e.g. `443` in front of container port `8443`. The `nodePort` and the probes are not affected. |
| `protocol` | no | `TCP` (default) or `UDP`. Use `UDP` for `udp://` listeners. |
| `service` | no | `false` keeps the port off the Service. The container port stays. |

Notes:

- A port range (`tcp://:8000-8009/…`) opens several ports, but the chart declares only `port`. List the other ports in [`extraPorts`](#escape-hatches) if a Service must reach them.
- TCP probes use the first TCP listener with a `port` (see [`probes`](#security-context-and-probes)).
- A listener with `authFile=` accepts only the users in that file. `GHOST_AUTH` applies to the listeners without credentials of their own.

### `chain`

A list. Each entry becomes one `-F` flag, in order. An entry is either a URL string or a Secret reference:

```yaml
chain:
  - "socks5+wss://vps.example.com:443?path=/api"     # a URL
  - secretName: upstream                             # a Secret key holding the URL
    key: hop
```

| Form | Rendered as |
|---|---|
| string | `-F "<string>"` in the container args (visible to anyone who can read the Deployment) |
| `{secretName, key}` | env `GHOST_CHAIN_<index>` from that Secret key, and `-F "$(GHOST_CHAIN_<index>)"`, which Kubernetes expands at container start |

An entry that is neither a string nor has both `secretName` and `key` fails with `chain[<i>]: give a URL string, or secretName and key`.

## Credentials

| Key | Type | Default | Meaning |
|---|---|---|---|
| `auth.existingSecret` | string | `""` | Use this Secret for `GHOST_AUTH` instead of creating one. |
| `auth.existingSecretKey` | string | `GHOST_AUTH` | Its key. The value is `user:password` (password 12–255 bytes, or its argon2id hash). |
| `auth.username` | string | `ghost` | User name for the generated Secret. Must not contain `:`. |
| `auth.password` | string | `""` | Password for the generated Secret, at least 12 characters. Empty: 32 random letters and digits, generated on install. |
| `auth.users` | list | `[]` | `[{name, password}]`. Rendered into the Secret `<fullname>-users` (key `users`) in gost's `user password` format and mounted at `/etc/ghost/users`. Names and passwords must not contain spaces. Passwords must be at least 12 characters, or be an argon2id hash from `ghost-proxy -hash` ([password hashes](parameters.md#password-hashes)). |
| `auth.usersSecret` | string | `""` | Mount this existing Secret (key `users`) at `/etc/ghost/users` instead of rendering `auth.users`. |

The generated Secret `<fullname>-auth`:

- has the key `GHOST_AUTH`;
- has the annotation `helm.sh/resource-policy: keep`, so it survives `helm uninstall` and a reinstall gets the same password;
- keeps a generated password across `helm upgrade`, because the chart reads the live Secret with `lookup`. `helm template` and tools that render with it (Argo CD) cannot look the Secret up, so they generate a new password on every render. Set `auth.password` or `auth.existingSecret` there.

To use the users, add `authFile=/etc/ghost/users` to a listener URL.

## TLS

| Key | Type | Default | Meaning |
|---|---|---|---|
| `tls.secretName` | string | `""` | A `kubernetes.io/tls` Secret mounted at `/tls` (`tls.crt`, `tls.key`, and `ca.crt` if present). |
| `tls.certManager.enabled` | bool | `false` | Render a cert-manager `Certificate` whose Secret is `<fullname>-tls`, mounted at `/tls`. Ignored for the mount if `tls.secretName` is set. |
| `tls.certManager.issuerRef` | map | `{kind: ClusterIssuer, name: ""}` | The issuer. `name` is required when enabled. |
| `tls.certManager.dnsNames` | list | `[]` | Names in the certificate. |
| `tls.certManager.ipAddresses` | list | `[]` | IP addresses in the certificate, for clients that dial an IP. At least one of `dnsNames` / `ipAddresses` is required. |
| `tls.certManager.duration` | duration | `2160h` | Certificate lifetime (90 days). |
| `tls.certManager.renewBefore` | duration | `360h` | Renew this long before expiry (15 days). |

The Certificate uses an ECDSA P-256 key, `rotationPolicy: Always`, usage `server auth`.

Mounting the Secret does not configure a listener. Reference the files in the URL:
`https://:8443?certFile=/tls/tls.crt&keyFile=/tls/tls.key`, plus `&caFile=/tls/ca.crt` for client certificates.
ghost-proxy reads certificates at startup only. See [renewal](../how-to/kubernetes.md#restart-the-pods-when-the-certificate-is-renewed).

## Rule files

| Key | Type | Default | Meaning |
|---|---|---|---|
| `rules` | map | `{}` | File name → contents. Rendered into the ConfigMap `<fullname>-rules` and mounted at `/etc/ghost/rules/<file name>`. |

Use them with `bypass=/etc/ghost/rules/<file>` or `admission=/etc/ghost/rules/<file>` (`~/etc/ghost/rules/<file>` for a whitelist). The file format is in [Rules](rules.md).

## Metrics

| Key | Type | Default | Meaning |
|---|---|---|---|
| `metrics.enabled` | bool | `false` | Add `-metrics :<port>`, a container port and a Service port named `metrics`. |
| `metrics.port` | int | `9100` | |
| `metrics.serviceMonitor.enabled` | bool | `false` | Render a ServiceMonitor (port `metrics`, path `/metrics`). Needs `metrics.enabled`. |
| `metrics.serviceMonitor.interval` | duration | `30s` | |
| `metrics.serviceMonitor.scrapeTimeout` | duration | `10s` | |
| `metrics.serviceMonitor.labels` | map | `{}` | Extra labels, e.g. `release: kube-prometheus-stack` so that Prometheus selects it. |
| `metrics.prometheusRule.enabled` | bool | `false` | Render a PrometheusRule with the alerts below. Needs `metrics.enabled`. |
| `metrics.prometheusRule.labels` | map | `{}` | Extra labels for the rule selector. |
| `metrics.prometheusRule.nodeDownFor` | duration | `10m` | `for:` of `GhostProxyChainNodeFailing`. |
| `metrics.prometheusRule.authFailureRate` | number | `1` | Threshold of `GhostProxyAuthFailures`, failed logins per second. |
| `metrics.grafanaDashboard.enabled` | bool | `false` | Render the ConfigMap `<fullname>-dashboard` with the [Grafana dashboard](../how-to/operations.md#use-the-grafana-dashboard) under the key `ghost-proxy.json`. Needs `metrics.enabled`. |
| `metrics.grafanaDashboard.labels` | map | `{grafana_dashboard: "1"}` | The label Grafana's dashboard sidecar looks for (kube-prometheus-stack's default). |
| `metrics.grafanaDashboard.annotations` | map | `{}` | E.g. `grafana_folder: Proxies`, when the sidecar sets `folderAnnotation`. |
| `metrics.grafanaDashboard.namespace` | string | `""` | The ConfigMap's namespace. The sidecar watches only Grafana's namespace unless it is told otherwise; empty means the release namespace. |

Alerts (all filtered to the release namespace):

| Alert | Expression | For | Severity |
|---|---|---|---|
| `GhostProxyChainNodeFailing` | `increase(ghost_chain_node_failures_total[10m]) > 0 and increase(ghost_chain_node_connections_total[10m]) == 0` | `nodeDownFor` | warning |
| `GhostProxyHopDown` | `max by (pod, hop) (ghost_chain_node_up) == 0`: every node of a hop resting at once | 1m | critical |
| `GhostProxyAuthFailures` | `sum by (pod, listener) (rate(ghost_listener_auth_failures_total[5m])) > authFailureRate` | 10m | warning |

`ghost_chain_node_up` returns to 1 each time a node's `failTimeout` ends, even if the node is still
dead, so a single node's `up == 0` cannot carry a `for:`. The first alert looks at failures without
successes instead.

The metrics endpoint has no authentication. Keep it inside the cluster.
The metric families are listed in [Metrics](metrics.md).

## Service

| Key | Type | Default | Meaning |
|---|---|---|---|
| `service.enabled` | bool | `true` | |
| `service.type` | string | `ClusterIP` | `ClusterIP`, `NodePort` or `LoadBalancer`. |
| `service.annotations` | map | `{}` | e.g. cloud load balancer settings. |
| `service.labels` | map | `{}` | |
| `service.externalTrafficPolicy` | string | `Local` | Set on `NodePort` and `LoadBalancer` Services only. `Local` keeps the client source IP, which the lockout, `admission=` and the logs rely on. `Cluster` hides it behind a node IP. |
| `service.loadBalancerIP` | string | `""` | For `LoadBalancer`, on providers that support it. |
| `service.loadBalancerSourceRanges` | list | `[]` | CIDRs allowed to reach a `LoadBalancer`. NOTES warns when this is empty. |
| `service.nodePorts` | map | `{}` | Listener name → fixed node port, for `NodePort` / `LoadBalancer`. |
| `service.ipFamilyPolicy` | string | `""` | `SingleStack`, `PreferDualStack`, `RequireDualStack`. |
| `service.ipFamilies` | list | `[]` | `[IPv4, IPv6]`. |

Service ports: one per listener with `port` (named like the listener, protocol from `protocol`), one per `extraPorts` entry, and `metrics` when enabled.

## Ingress

For `ws://` / `mws://` listeners behind an ingress controller that terminates TLS.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `ingress.enabled` | bool | `false` | |
| `ingress.className` | string | `""` | `ingressClassName`. |
| `ingress.annotations` | map | `{}` | e.g. ingress-nginx timeouts (see below). |
| `ingress.listener` | string | `ws` | Name of the listener to route to. It must exist and its URL must be `ws://` or `mws://` (optionally with `http+`, `socks5+` or `auto+`). |
| `ingress.hosts` | list | `[{host: proxy.example.com, path: /ws}]` | One rule per host. `path` (default `/ws`) must equal the listener's `path=`; it is routed with `pathType: Exact`. |
| `ingress.tls` | list | `[]` | Standard Ingress `tls` entries. |

For ingress-nginx, keep long-lived tunnels open with:

```yaml
nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"
nginx.ingress.kubernetes.io/proxy-send-timeout: "3600"
```

Behind an ingress, ghost-proxy sees the controller's pod IP as the client address.
See [Running in Kubernetes](../explanation/kubernetes.md).

## Pods and scheduling

| Key | Type | Default | Meaning |
|---|---|---|---|
| `replicaCount` | int | `1` | Replicas share no state (lockout table, chain node health, mux sessions). |
| `revisionHistoryLimit` | int | `5` | |
| `strategy` | map | RollingUpdate, `maxUnavailable: 0`, `maxSurge: 1` | Deployment strategy. |
| `podDisruptionBudget.enabled` | bool | `false` | |
| `podDisruptionBudget.minAvailable` | int/string | `1` | |
| `hostNetwork` | bool | `false` | Run in the node's network namespace: every listener port, the SOCKS5 UDP relay ports and BIND ports open on the node. Each listener also gets a `hostPort`. `dnsPolicy` defaults to `ClusterFirstWithHostNet`. |
| `dnsPolicy` | string | `""` | Pod DNS policy. |
| `resources` | map | requests `cpu: 50m`, `memory: 16Mi`; limits `memory: 256Mi` | |
| `deploymentAnnotations` | map | `{}` | On the Deployment, e.g. `secret.reloader.stakater.com/reload`. |
| `podAnnotations` | map | `{}` | On the pod template. |
| `podLabels` | map | `{}` | |
| `priorityClassName` | string | `""` | |
| `terminationGracePeriodSeconds` | int | `10` | ghost-proxy exits at once on SIGTERM. Open tunnels are cut. |
| `nodeSelector`, `tolerations`, `affinity`, `topologySpreadConstraints` | | empty | Passed through. |
| `serviceAccount.create` | bool | `true` | |
| `serviceAccount.name` | string | `""` | Default `<fullname>`, or `default` when not created. |
| `serviceAccount.annotations` | map | `{}` | |
| `serviceAccount.automountServiceAccountToken` | bool | `false` | ghost-proxy never talks to the Kubernetes API. |

The pod template carries `checksum/auth` and `checksum/rules` annotations: changing credentials or rule files through the chart restarts the pods.

## Security context and probes

| Key | Default |
|---|---|
| `podSecurityContext` | `runAsNonRoot: true`, `runAsUser: 65534`, `runAsGroup: 65534`, `fsGroup: 65534`, `seccompProfile: RuntimeDefault` |
| `securityContext` | `allowPrivilegeEscalation: false`, `readOnlyRootFilesystem: true`, `capabilities.drop: [ALL]` |

These defaults meet the Pod Security Standards `restricted` profile. Ports below 1024 need `NET_BIND_SERVICE`, so keep container ports at 1024 or above and map low ports on the Service.

| Key | Default | Meaning |
|---|---|---|
| `probes.listener` | `""` | Name of the listener to probe. Empty: the first TCP listener with a `port`. No such listener: no probes. |
| `probes.liveness` | `initialDelaySeconds: 2`, `periodSeconds: 20`, `timeoutSeconds: 3`, `failureThreshold: 3` | Merged into a `tcpSocket` liveness probe. |
| `probes.readiness` | `initialDelaySeconds: 1`, `periodSeconds: 10`, `timeoutSeconds: 3`, `failureThreshold: 2` | Merged into a `tcpSocket` readiness probe. |

The probes are TCP connects. The image is `FROM scratch`, so there is nothing to exec, and the proxy has no HTTP health endpoint. A proxy listener drops a connection that closes without sending a byte without logging it, so probes do not fill the log.

## Network policy

| Key | Type | Default | Meaning |
|---|---|---|---|
| `networkPolicy.enabled` | bool | `false` | Render a NetworkPolicy for the pods. |
| `networkPolicy.from` | list | `[]` | Ingress `from` peers. Empty: any source, but only to the listener, extra and metrics ports. |
| `networkPolicy.egress` | list | `[]` | Egress rules. Empty: egress is not restricted (`Egress` is left out of `policyTypes`). Remember DNS (UDP and TCP 53 to kube-dns) when you restrict egress. |

## Escape hatches

| Key | Type | Meaning |
|---|---|---|
| `extraPorts` | list | `[{name, port, protocol}]`: extra container and Service ports, e.g. the ports remote clients open with BIND (`rtcp://` against this server) or the other ports of a port range. |
| `extraArgs` | list | Appended to the args after `-L`, `-F` and `-metrics`. |
| `extraEnv` | list | Extra container env entries. |
| `extraVolumes` / `extraVolumeMounts` | list | Extra volumes, e.g. a CA bundle for `caFile=` on a chain node. |

## helm test

| Key | Default | Meaning |
|---|---|---|
| `tests.enabled` | `true` | Render the test pod `<fullname>-test` (hook `test`, deleted before the next test run). |
| `tests.image` | `curlimages/curl:8.17.0` | |
| `tests.url` | `https://kubernetes.default.svc/version` | Fetched through the proxy. Any HTTP answer passes, including a 403 from a `bypass=` rule. |

The test uses the first `http://` or `auto` listener (no TLS, no WebSocket transport) with a `port` and without `authFile=`. It checks that a request without credentials gets 407, and that a request with `GHOST_AUTH` gets an HTTP answer. If there is no such listener, no test pod is rendered.

## Rendered objects

| Object | Name | When |
|---|---|---|
| Deployment | `<fullname>` | always |
| Secret | `<fullname>-auth` | `auth.existingSecret` empty |
| Secret | `<fullname>-users` | `auth.users` set and `auth.usersSecret` empty |
| ConfigMap | `<fullname>-rules` | `rules` set |
| Service | `<fullname>` | `service.enabled` |
| ServiceAccount | `<fullname>` | `serviceAccount.create` |
| Ingress | `<fullname>` | `ingress.enabled` |
| Certificate | `<fullname>` (Secret `<fullname>-tls`) | `tls.certManager.enabled` |
| ServiceMonitor | `<fullname>` | `metrics.enabled` and `metrics.serviceMonitor.enabled` |
| PrometheusRule | `<fullname>` | `metrics.enabled` and `metrics.prometheusRule.enabled` |
| ConfigMap | `<fullname>-dashboard` (in `metrics.grafanaDashboard.namespace`) | `metrics.enabled` and `metrics.grafanaDashboard.enabled` |
| PodDisruptionBudget | `<fullname>` | `podDisruptionBudget.enabled` |
| NetworkPolicy | `<fullname>` | `networkPolicy.enabled` |
| Pod (test hook) | `<fullname>-test` | `tests.enabled` and a suitable listener |

## Mount paths

| Path | Source |
|---|---|
| `/tls/tls.crt`, `/tls/tls.key`, `/tls/ca.crt` | `tls.secretName` or the cert-manager Secret |
| `/etc/ghost/users` | `auth.users` or `auth.usersSecret` (key `users`) |
| `/etc/ghost/rules/<file>` | `rules` |

## Template errors

`helm install` / `helm template` stop with these messages:

| Message | Cause |
|---|---|
| `listeners: at least one listener is required` | `listeners` is empty. |
| `listeners: every listener needs a name` | An entry has no `name`. |
| `listeners.<name>: url is required` | An entry has no `url`. |
| `listeners.<name>: put credentials in auth (GHOST_AUTH or users), not in the URL` | `user:pass@` in a listener URL. |
| `chain[<i>]: give a URL string, or secretName and key` | A chain entry is a map without both keys. |
| `auth.username is required (or set auth.existingSecret)` | |
| `auth.username cannot contain ':'` | |
| `auth.password must be at least 12 characters` | |
| `auth.users: every user needs a name without spaces` | |
| `auth.users.<name>: the password must be at least 12 characters, without spaces` | |
| `tls.certManager.issuerRef.name is required` | |
| `tls.certManager: set dnsNames or ipAddresses` | |
| `ingress.listener: no listener named "<name>"` | |
| `ingress.listener <name>: must be a ws:// or mws:// listener (the ingress terminates TLS)` | |

Everything else (parameter names, values, TLS files) is checked by ghost-proxy itself at startup. A bad value shows up as a pod in `CrashLoopBackOff` whose log holds the message from [Errors](errors.md). The process exits with code 2.
