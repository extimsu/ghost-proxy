# Tutorial: deploy on Kubernetes with Helm

In this tutorial you install ghost-proxy into a Kubernetes cluster with its Helm chart, use it from your
machine, check it with `helm test`, and then change its configuration: block cluster-internal
addresses and turn on metrics. It takes about fifteen minutes.

You will use [kind](https://kind.sigs.k8s.io/) to get a throwaway cluster on your machine. Any other
cluster works too. Skip step 1, and use a namespace you are allowed to create.

## What you need

- Docker (or another container runtime that kind supports)
- [kind](https://kind.sigs.k8s.io/docs/user/quick-start/#installation) 0.20 or later
- [kubectl](https://kubernetes.io/docs/tasks/tools/)
- [Helm](https://helm.sh/docs/intro/install/) 3.8 or later
- curl

## Step 1: create a cluster

```sh
kind create cluster --name ghost-tutorial --wait 120s
```

The last lines of the output are:

```
Set kubectl context to "kind-ghost-tutorial"
You can now use your cluster with:

kubectl cluster-info --context kind-ghost-tutorial
```

kubectl now talks to the new cluster.

## Step 2: install the chart

```sh
helm install proxy oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.2.0 \
  -n proxy --create-namespace --wait
```

Helm pulls the chart from the GitHub container registry. It creates the namespace `proxy` and waits until
the pod is ready, then prints the release notes:

```
NAME: proxy
NAMESPACE: proxy
STATUS: deployed
REVISION: 1
NOTES:
ghost-proxy 0.2.0 is running as proxy-ghost-proxy in namespace proxy.

Listeners:
  http: http://:8080
  socks5: socks5://:1080

1. Get the credentials (user:password):
…
```

Look at what was created:

```sh
kubectl -n proxy get pods,svc
```

```
NAME                                     READY   STATUS    RESTARTS   AGE
pod/proxy-ghost-proxy-8574476ff8-mzhzg   1/1     Running   0          13s

NAME                        TYPE        CLUSTER-IP     EXTERNAL-IP   PORT(S)             AGE
service/proxy-ghost-proxy   ClusterIP   10.96.50.233   <none>        8080/TCP,1080/TCP   13s
```

There is one pod, with an HTTP proxy on port 8080 and a SOCKS5 proxy on port 1080, and a Service in
front of it. The Service is of type `ClusterIP`, so the proxy is reachable only from inside the cluster.

## Step 3: get the password

ghost-proxy never runs without a password. The chart generated one and stored it in a Secret:

```sh
export GHOST_AUTH=$(kubectl -n proxy get secret proxy-ghost-proxy-auth \
  -o jsonpath='{.data.GHOST_AUTH}' | base64 -d)
echo "$GHOST_AUTH"
```

```
ghost:3kQ9…(32 characters)
```

The user is `ghost`. The password stays the same when you upgrade the release later.

## Step 4: use the proxy from your machine

Forward the two ports to your machine. Leave this running in a second terminal:

```sh
kubectl -n proxy port-forward svc/proxy-ghost-proxy 8080:8080 1080:1080
```

```
Forwarding from 127.0.0.1:8080 -> 8080
Forwarding from [::1]:8080 -> 8080
Forwarding from 127.0.0.1:1080 -> 1080
Forwarding from [::1]:1080 -> 1080
```

If port 8080 or 1080 is already taken on your machine, use other local ports, such as `18080:8080`,
and change the commands below to match.

Back in the first terminal, send a request through the HTTP proxy:

```sh
curl -sI -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com | head -3
```

```
HTTP/1.1 200 Connection established

HTTP/2 200
```

The first line is the proxy saying the tunnel is open. The `HTTP/2 200` comes from example.com, through
the tunnel. Now the same through SOCKS5:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x "socks5h://$GHOST_AUTH@127.0.0.1:1080" https://example.com
```

```
200
```

And once more without the password:

```sh
curl -sI -x http://127.0.0.1:8080 http://example.com | head -2
```

```
HTTP/1.1 407 Proxy Authentication Required
Proxy-Authenticate: Basic realm="ghost-proxy"
```

The proxy refuses to work without credentials.

## Step 5: read the log

```sh
kubectl -n proxy logs deploy/proxy-ghost-proxy
```

```
listening http://0.0.0.0:8080
listening socks5://0.0.0.0:1080
127.0.0.1:39660 ghost -> http://0.0.0.0:8080 -> example.com:443
127.0.0.1:45200 ghost -> socks5://0.0.0.0:1080 -> example.com:443
127.0.0.1:39698: http: proxy authentication required
```

There is one line per tunnel: the client address, the user, the listener and the destination. The
client address is `127.0.0.1` because `kubectl port-forward` connects from inside the pod. A failed
request gets a line with the reason.

The kubelet checks the pod every few seconds by opening a TCP connection to port 8080. Those checks send
nothing and leave no lines in the log.

## Step 6: let Helm test the installation

```sh
helm test proxy -n proxy --logs
```

```
TEST SUITE:     proxy-ghost-proxy-test
Phase:          Succeeded

POD LOGS: proxy-ghost-proxy-test
without credentials: 000 407 (want 407)
with credentials: 200 200
```

The test started a curl pod in the cluster. It checked that the proxy refuses a request without the
password, then fetched `https://kubernetes.default.svc/version` through it with the password.

## Step 7: change the configuration

So far, anyone with the password could use the proxy to reach every service inside the cluster. That
includes the Kubernetes API you just fetched. Block the private address ranges, and turn on metrics
while you are at it. Stop the port-forward (Ctrl-C in its terminal), then create `values.yaml`:

```yaml
listeners:
  - name: http
    url: "http://:8080?bypass=private"
    port: 8080
  - name: socks5
    url: "socks5://:1080?bypass=private"
    port: 1080
metrics:
  enabled: true
```

Each listener is the same `-L` URL you would give ghost-proxy on the command line. `bypass=private`
refuses destinations in 10/8, 172.16/12, 192.168/16, 100.64/10 and fc00::/7, and kind puts pods and
Services in those ranges. Apply it:

```sh
helm upgrade proxy oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.2.0 \
  -n proxy -f values.yaml --wait
```

```
Release "proxy" has been upgraded. Happy Helming!
…
REVISION: 2
```

Helm replaced the pod. Start the port-forward again, with the metrics port this time:

```sh
kubectl -n proxy port-forward svc/proxy-ghost-proxy 8080:8080 9100:9100
```

## Step 8: watch the rule work

```sh
curl -sI -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com | head -1
curl -sI -x "http://$GHOST_AUTH@127.0.0.1:8080" https://kubernetes.default.svc | head -1
curl -sI -x "http://$GHOST_AUTH@127.0.0.1:8080" http://10.96.0.1 | head -1
```

```
HTTP/1.1 200 Connection established
HTTP/1.1 403 Forbidden
HTTP/1.1 403 Forbidden
```

The internet is still reachable. The cluster is not, whether you ask by name or by address: ghost-proxy
resolves the name first and checks the address it would connect to. The log says why:

```sh
kubectl -n proxy logs deploy/proxy-ghost-proxy | tail -2
```

```
127.0.0.1:40126: kubernetes.default.svc:443: destination not allowed
127.0.0.1:40140: 10.96.0.1:80: destination not allowed
```

Now look at the metrics:

```sh
curl -s 127.0.0.1:9100/metrics | grep -E '^ghost_(build_info|listener_(connections|denied)_total\{listener="http)'
```

```
ghost_build_info{version="0.2.0"} 1
ghost_listener_connections_total{listener="http://0.0.0.0:8080"} 1
ghost_listener_denied_total{listener="http://0.0.0.0:8080"} 2
```

One tunnel was opened and two requests were denied, as you just saw. Prometheus can scrape this endpoint.
The chart can also create a ServiceMonitor and alert rules for you.

Run the test once more:

```sh
helm test proxy -n proxy --logs | tail -2
```

```
without credentials: 000 407 (want 407)
with credentials: 000 403
```

It still passes. The Kubernetes API is now out of bounds, and the 403 proves that the login worked
and the rule did its job.

## Step 9: clean up

Stop the port-forward, then delete the cluster:

```sh
kind delete cluster --name ghost-tutorial
```

On a real cluster, use `helm uninstall proxy -n proxy` instead. The password Secret is kept on purpose,
so that a reinstall gets the same password. Delete it with
`kubectl -n proxy delete secret proxy-ghost-proxy-auth`.

## What you did

You installed ghost-proxy with Helm and used it over HTTP and SOCKS5 with a generated password. You
let `helm test` check it, then reconfigured it with a values file to keep clients out of the cluster
network and to expose metrics.

## Next steps

- [How to run ghost-proxy on Kubernetes](../how-to/kubernetes.md): your own credentials, several users,
  TLS with cert-manager, a LoadBalancer or an ingress, upstream chains, Prometheus, network policies.
- [Helm chart values](../reference/helm-values.md): every setting of the chart.
- [Running in Kubernetes](../explanation/kubernetes.md): client IPs, Services and what replicas share.
- [Tutorial: an encrypted chain with failover](encrypted-chain.md): what a client outside the
  cluster would use.
