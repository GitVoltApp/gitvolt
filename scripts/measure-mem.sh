#!/usr/bin/env bash
# Usage: ./measure-mem.sh — total PSS (MB) of GitVolt and its workers (`just bench`; proc-tree.sh finds them). A
# process whose smaps_rollup can't be read is printed as "PSS unreadable", not counted as 0; the total says how many.
# RSS is printed for every row as a cross-check (it double-counts shared pages: an upper bound, not comparable to PSS).
set -euo pipefail
. "$(dirname "$0")/proc-tree.sh"
pids=$(gitvolt_pids) || { echo "measure-mem.sh: no GitVolt process found" >&2; exit 1; }
if [ -z "$pids" ]; then
  echo "measure-mem.sh: no GitVolt process found" >&2
  exit 1
fi
total=0; missing=0; rss_total=0
for p in $pids; do
  rss=$(awk '/^VmRSS:/ {print $2}' "/proc/$p/status" 2>/dev/null || echo 0)
  rss_total=$((rss_total + ${rss:-0}))
  if kb=$(awk '/^Pss:/ {print $2}' "/proc/$p/smaps_rollup" 2>/dev/null) && [ -n "$kb" ]; then
    total=$((total + kb)); pss="${kb}kB"
  else
    missing=$((missing + 1)); pss="PSS unreadable"
  fi
  echo "$p [$(gitvolt_role "$p")] PSS=$pss RSS=${rss}kB"
done
echo "total PSS: $((total / 1024)) MB ($missing process(es) with unreadable PSS not included); sum RSS: $((rss_total / 1024)) MB"
