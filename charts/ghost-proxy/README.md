# ghost-proxy Helm chart

Deploys [ghost-proxy](https://github.com/extimsu/ghost-proxy): an HTTP / SOCKS5 proxy, tunnel
(TLS, WebSocket, HTTP/2, QUIC, KCP, SSH) and port forwarder in a static binary of about 6 MB.

```sh
helm install gp oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.3.1 -n proxy --create-namespace --wait
helm test gp -n proxy --logs
kubectl -n proxy get secret gp-ghost-proxy-auth -o jsonpath='{.data.GHOST_AUTH}' | base64 -d; echo
```

The defaults give you an HTTP proxy on 8080 and a SOCKS5 proxy on 1080, reachable inside the cluster,
with a generated password. The pod runs as non-root on a read-only root filesystem with no
capabilities, which meets the Pod Security Standards `restricted` profile.

Listeners and chain hops are ghost-proxy's own `-L` / `-F` URLs:

```yaml
listeners:
  - name: https
    url: "https://:8443?certFile=/tls/tls.crt&keyFile=/tls/tls.key&bypass=private"
    port: 8443
    servicePort: 443
chain:
  - secretName: upstream      # a Secret key holding "socks5+wss://user:pass@vps.example.com:443"
    key: hop
tls:
  certManager:
    enabled: true
    issuerRef: {kind: ClusterIssuer, name: letsencrypt-dns}
    dnsNames: [proxy.example.com]
service:
  type: LoadBalancer
metrics:
  enabled: true
  serviceMonitor: {enabled: true}
  grafanaDashboard: {enabled: true}   # for the Grafana sidecar of kube-prometheus-stack
```

Documentation:

- [Tutorial: deploy on Kubernetes with Helm](../../docs/tutorials/kubernetes.md)
- [How to run ghost-proxy on Kubernetes](../../docs/how-to/kubernetes.md): credentials, users, TLS,
  LoadBalancer, ingress, chains, forwarding, Prometheus, network policies, GitOps
- [Helm chart values](../../docs/reference/helm-values.md): every value, rendered objects, errors
- [Running in Kubernetes](../../docs/explanation/kubernetes.md): client IPs, probes, replicas

The chart version always equals the ghost-proxy version.
