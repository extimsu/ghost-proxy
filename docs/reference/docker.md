# Docker image and Helm chart

## Release artifacts

Every release tag `vX.Y.Z` publishes:

| Artifact | Where |
|---|---|
| Binaries for `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` (static), `x86_64-apple-darwin`, `aarch64-apple-darwin` | GitHub release, as `ghost-proxy-vX.Y.Z-<target>.tar.gz` with `README.md`, `LICENSE`, `CHANGELOG.md` |
| Checksums | `SHA256SUMS` on the release |
| Build provenance | GitHub attestations: `gh attestation verify <file> -R extimsu/ghost-proxy` |
| Container image | `ghcr.io/extimsu/ghost-proxy`, see below |
| Helm chart | `oci://ghcr.io/extimsu/charts/ghost-proxy`, and `ghost-proxy-X.Y.Z.tgz` on the release |

## Image

| Property | Value |
|---|---|
| Name | `ghcr.io/extimsu/ghost-proxy` |
| Tags | `0.3.1` (exact), `0.3` (latest patch of 0.3), `latest` (latest release) |
| Platforms | `linux/amd64`, `linux/arm64` |
| Base | `scratch`: the static musl binary and nothing else (no shell, no package manager, no CA bundle needed: root CAs are compiled in) |
| Size | about 6 MB |
| User | `65534:65534` (nobody) |
| Entrypoint | `/ghost-proxy` |
| Default command | `-L :8080` (needs `-e GHOST_AUTH=user:password`) |
| Exposed ports | `8080`, `1080` (documentation only; publish what you use) |
| Health check | none in the image; it has no tools to run one. Use a TCP check on a proxy listener: connections that send nothing are not logged. |
| Supply chain | SBOM and SLSA provenance (`mode=max`) attached by BuildKit; a GitHub build provenance attestation pushed to the registry |

The release image is built from the release binaries (`.github/Dockerfile.release`), not compiled
again.

```sh
docker run --rm -e GHOST_AUTH="me:$(openssl rand -hex 16)" -p 127.0.0.1:8080:8080 \
  ghcr.io/extimsu/ghost-proxy:0.2.1 -L http://:8080
gh attestation verify oci://ghcr.io/extimsu/ghost-proxy:0.2.1 -R extimsu/ghost-proxy
```

Because the container runs as a non-root user, listen on ports above 1024 inside the container and
map them with `-p` / `ports:`. Files given in parameters (`certFile=`, `authFile=`, rule files)
must be readable by user `65534`.

## Dockerfile

The top-level `Dockerfile` builds an image from the checkout:

| Property | Value |
|---|---|
| Build stage | `rust:1-alpine` with `musl-dev`; `cargo build --release --locked`; the cargo registry and `target/` are BuildKit cache mounts |
| Build argument | `CARGO_FLAGS`, passed to `cargo build`. `--no-default-features` leaves out TLS, HTTP/2, QUIC, KCP, SSH and config files (a binary of about 1.2 MB; nodes that need them then refuse to start); see [Cargo features](schemes.md#cargo-features) |
| Runtime stage | `scratch`, the same user, entrypoint, command and ports as the release image |

```sh
docker build -t ghost-proxy .
docker build -t ghost-proxy:notls --build-arg CARGO_FLAGS=--no-default-features .
docker run --rm -p 127.0.0.1:8080:8080 -e GHOST_AUTH ghost-proxy -L http://:8080
```

## docker-compose.yml

| Key | Value | Purpose |
|---|---|---|
| `build` | `.` (commented `args: { CARGO_FLAGS: "--no-default-features" }` for a build without TLS) | Build from the checkout |
| `image` | `ghost-proxy:latest` | Tag for the locally built image |
| `restart` | `unless-stopped` | Restart after crashes and host reboots |
| `environment` | `GHOST_AUTH: ${GHOST_AUTH:?set GHOST_AUTH=user:password in .env}` | Credentials from `.env`; Compose refuses to start without them |
| `command` | `["-L", "http://:8080", "-L", "socks5://:1080"]` | The proxy configuration |
| `ports` | `127.0.0.1:8080:8080`, `127.0.0.1:1080:1080` | Reachable from the host only |
| `read_only` | `true` | Read-only root filesystem |
| `cap_drop` | `[ALL]` | No Linux capabilities |
| `security_opt` | `no-new-privileges:true` | Blocks privilege escalation |

## Helm chart

The chart in `charts/ghost-proxy` deploys the image to Kubernetes (1.25 or later). The chart
version equals the application version.

```sh
helm install gp oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.2.1 \
  -n proxy --create-namespace
helm test gp -n proxy
```

| Resource | Created |
|---|---|
| `Deployment` | always: one container, the listeners as `-L` arguments, the chain as `-F` |
| `Secret` (`GHOST_AUTH`) | unless `auth.existingSecret` is set; a generated password is kept across upgrades |
| `Secret` (users) | with `auth.users`, mounted at `/etc/ghost/users` for `authFile=` |
| `ConfigMap` (rules) | with `rules`, mounted at `/etc/ghost/rules/` for `bypass=` / `admission=` |
| `Service` | unless `service.enabled=false`: one port per listener, plus `metrics` |
| `ServiceAccount` | unless `serviceAccount.create=false`; no API token mounted |
| `Certificate` | with `tls.certManager.enabled` (cert-manager); its Secret, or `tls.secretName`, is mounted at `/tls` |
| `Ingress` | with `ingress.enabled`, for a `ws://` or `mws://` listener |
| `NetworkPolicy`, `PodDisruptionBudget` | when enabled |
| `ServiceMonitor`, `PrometheusRule` | with `metrics.enabled` and the Prometheus Operator |
| test `Pod` | for `helm test`: checks the `407` and a request through the first `http` or `auto` listener that uses `GHOST_AUTH` (none: no test) |

Every value: [Helm values](helm-values.md). Deployment recipes:
[Deploy to Kubernetes](../how-to/kubernetes.md).
