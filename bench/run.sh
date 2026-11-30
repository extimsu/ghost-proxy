#!/bin/sh
# Load tests for ghost-proxy. See bench/README.md.
#   bench/run.sh                 the working tree: plain proxies and tls/wss/mwss chains
#   SECS=30 bench/run.sh         longer runs
#   TRANSPORTS="tls kcp" bench/run.sh   only these chains (default: all)
#   EXTRA=/path/to/ghost-proxy bench/run.sh   also test another (static Linux) ghost-proxy binary
#   BASELINE=gost bench/run.sh   also test go-gost from the gogost/gost image
# Needs Docker with 16 CPUs (fewer works, but the CPU pinning then overlaps).
set -eu
cd "$(dirname "$0")"
B=$PWD R=$(cd .. && pwd)
rm -rf out/results; mkdir -p out/bin out/results  # this run only
docker volume create ghost-bench-cargo >/dev/null
docker volume create ghost-bench-target >/dev/null

build() { # source-dir binary-name output-name cargo-flags
  docker run --rm -v ghost-bench-cargo:/usr/local/cargo/registry -v ghost-bench-target:/tmp/t \
    -v "$1":/src:ro -v "$B/out/bin":/out \
    -w /src -e CARGO_TARGET_DIR=/tmp/t rust:1-alpine \
    sh -c "apk add -q musl-dev >/dev/null && cargo build -q --release $4 && cp /tmp/t/release/$2 /out/$3"
}
echo "building ghost-proxy and loadgen (static musl, as released)"
build "$R" ghost-proxy ghost-proxy --locked
build "$B/loadgen" loadgen loadgen --locked
if [ -n "${BASELINE:-}" ] && [ ! -x out/bin/gost ]; then
  c=$(docker create gogost/gost)
  docker cp -q "$c:/bin/gost" out/bin/gost
  docker rm "$c" >/dev/null
fi
[ -n "${EXTRA:-}" ] && cp "$EXTRA" out/bin/ghost-proxy-extra

# Own network namespace: the sysctls below apply to the container only.
docker rm -f ghost-bench >/dev/null 2>&1 || true
docker run -d --name ghost-bench --ulimit nofile=1048576:1048576 -v "$B":/w \
  --sysctl net.ipv4.ip_local_port_range="1024 65000" \
  --sysctl net.ipv4.ip_local_reserved_ports="9000,11080,18080,18443" \
  --sysctl net.ipv4.tcp_tw_reuse=1 --sysctl net.core.somaxconn=65535 \
  alpine:3 sleep infinity >/dev/null
trap 'docker rm -f ghost-bench >/dev/null' EXIT
docker exec ghost-bench apk add -q util-linux procps openssl openssh-keygen >/dev/null

s() { docker exec -e SECS="${SECS:-10}" ghost-bench sh /w/suite.sh "$@"; }
impls="ghost=/w/out/bin/ghost-proxy"
[ -n "${BASELINE:-}" ] && impls="$impls gost=gost"
[ -n "${EXTRA:-}" ] && impls="extra=/w/out/bin/ghost-proxy-extra $impls"
for i in $impls; do
  name=${i%%=*} bin=${i#*=}
  echo "$name: plain"; s plain "$name-plain" "$bin"
  for t in ${TRANSPORTS:-tls wss mwss h2 h2c quic kcp sshd}; do echo "$name: $t"; s chain "$name-$t" "$bin" "$t"; done
done
cat out/results/*.jsonl > out/results.jsonl
sh "$B/table.sh" out/results.jsonl
python3 "$B/chart.py" out/results.jsonl out/chart.svg && echo "chart: bench/out/chart.svg"
