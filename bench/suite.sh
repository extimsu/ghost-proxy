#!/bin/sh
# Runs inside the bench container (see run.sh). One proxy implementation per call:
#   suite.sh plain LABEL BIN            HTTP and SOCKS5 listeners, client -> proxy -> backend
#   suite.sh chain LABEL BIN TRANSPORT  client -> local proxy (http) -> socks5+TRANSPORT proxy -> backend
#                                       (TRANSPORT sshd: an sshd:// proxy instead)
# BIN is a ghost-proxy binary or "gost". CPUs: proxy 0-3, local proxy 4-7, client 8-11, backend 12-15.
set -u
kind=$1 label=$2 bin=$3 tr=${4:-}
W=/w OUT=/w/out/results/$label.jsonl SECS=${SECS:-10} AUTH=u:password-123
mkdir -p /w/out/results; : > "$OUT"
pkill loadgen; pkill ghost-proxy; pkill gost; sleep 0.5
[ -f /tmp/cert.pem ] || openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 \
  -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
  -keyout /tmp/key.pem -out /tmp/cert.pem 2>/dev/null
[ -f /tmp/ssh_host ] || ssh-keygen -q -t ed25519 -N "" -f /tmp/ssh_host
THREADS=4 taskset -c 12-15 $W/out/bin/loadgen server 127.0.0.1:9000 2>/dev/null &

# Both implementations log one line per tunnel; the logs go to a file, as in production.
start() { # cpus log args...
  cpus=$1 log=$2; shift 2
  taskset -c "$cpus" "$@" >/dev/null 2>"/tmp/$log" &
  echo $!
}
if [ "$kind" = plain ]; then
  if [ "$bin" = gost ]; then
    P=$(start 0-3 $label.log $W/out/bin/gost -L "http://$AUTH@127.0.0.1:18080" -L "socks5://$AUTH@127.0.0.1:11080")
  else
    P=$(start 0-3 $label.log env GHOST_AUTH=$AUTH $bin -L "http://127.0.0.1:18080?allowLocal=true" \
        -L "socks5://127.0.0.1:11080?allowLocal=true")
  fi
  C=$P
else
  # sshd is a scheme of its own (SSH port forwarding); the rest carry socks5.
  if [ "$tr" = sshd ]; then sch=sshd; else sch=socks5+$tr; fi
  if [ "$bin" = gost ]; then
    P=$(start 0-3 $label.srv.log $W/out/bin/gost -L "$sch://$AUTH@127.0.0.1:18443")
    sleep 0.5
    C=$(start 4-7 $label.cli.log $W/out/bin/gost -L "http://$AUTH@127.0.0.1:18080" -F "$sch://$AUTH@127.0.0.1:18443")
  else
    case $tr in tls | wss | mwss | h2 | quic) cert="certFile=/tmp/cert.pem&keyFile=/tmp/key.pem&" ca="?caFile=/tmp/cert.pem" ;;
      sshd) cert="privateKeyFile=/tmp/ssh_host&" ca="?insecureSkipHostKeyVerify=true" ;;
      *) cert="" ca="" ;; esac
    P=$(start 0-3 $label.srv.log env GHOST_AUTH=$AUTH $bin -L "$sch://127.0.0.1:18443?${cert}allowLocal=true")
    sleep 0.5
    C=$(start 4-7 $label.cli.log env GHOST_AUTH=$AUTH $bin -L "http://127.0.0.1:18080" -F "$sch://$AUTH@127.0.0.1:18443$ca")
  fi
fi
sleep 1

ticks() { awk '{print $14+$15}' /proc/$1/stat; }
mem() { awk -v k=$2 '$1==k":"{print $2}' /proc/$1/status; }
run() { # name mode port test conc [loadgen args]
  name=$1 mode=$2 port=$3 test=$4 conc=$5; shift 5
  p0=$(ticks $P); c0=$(ticks $C)
  r=$(THREADS=4 taskset -c 8-11 $W/out/bin/loadgen client $test --mode $mode --proxy 127.0.0.1:$port \
      --auth $AUTH --target 127.0.0.1:9000 --conc $conc --secs $SECS "$@" | tail -1)
  p1=$(ticks $P); c1=$(ticks $C)
  cores() { awk -v a=$1 -v b=$2 -v s=$SECS 'BEGIN{printf "%.2f", (b-a)/100/s}'; }
  echo "{\"label\":\"$label\",\"name\":\"$name\",\"proxy_cores\":$(cores $p0 $p1),\"local_cores\":$(cores $c0 $c1),\"rss_kb\":$(mem $P VmRSS),\"hwm_kb\":$(mem $P VmHWM),\"r\":$r}" >> "$OUT"
  sleep 1
}
if [ "$kind" = plain ]; then
  run cps-http     http   18080 cps  64
  run cps-socks5   socks5 11080 cps  64
  run rr-http      http   18080 rr   1000
  run rr-socks5    socks5 11080 rr   1000
  run bulk-http-1  http   18080 bulk 1 --size 2147483648
  run bulk-http-8  http   18080 bulk 8 --size 1073741824
  SECS=5 run idle-4000 http 18080 idle 4000
else
  run cps     http 18080 cps  64
  run rr      http 18080 rr   256
  run bulk-1  http 18080 bulk 1 --size 2147483648
  run bulk-8  http 18080 bulk 8 --size 1073741824
fi
kill $P $C 2>/dev/null; pkill loadgen
