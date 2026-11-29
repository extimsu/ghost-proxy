#!/bin/sh
# table.sh RESULTS.jsonl: one Markdown row per test (needs jq).
jq -rs '
  ["test", "impl", "rate/s", "MiB/s", "p50 ms", "p99 ms", "errors", "proxy cores", "local cores", "peak RSS MB"],
  ["---", "---", "---:", "---:", "---:", "---:", "---:", "---:", "---:", "---:"],
  (sort_by((.label | sub("^[^-]*-"; "")), .name)[] |
    [(.label | sub("^[^-]*-"; "")) + " " + .name, (.label | sub("-.*"; "")),
     (.r.rate | floor), (.r.mib_s | floor), .r.p50_ms, .r.p99_ms, .r.err,
     .proxy_cores, .local_cores, ((.hwm_kb // 0) / 1024 | floor)])
  | "| " + (map(tostring) | join(" | ")) + " |"' "$1"
