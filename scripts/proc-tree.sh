#!/usr/bin/env bash
# Sourced by measure-mem.sh / measure-idle.sh. Prints (one per line) every PID that belongs to the running GitVolt: its
# app process and the workers it starts (PDFs and diagrams, `--render-worker`; videos), which are its children.
# GITVOLT_PID=<app pid> scopes it to that instance; without it, the newest process named gitvolt (a package's) or
# gitvolt-gpui (a build from target/) that isn't a worker.
gitvolt_role() {
  local cmd
  cmd=$(tr '\0' ' ' < "/proc/$1/cmdline" 2>/dev/null)
  case "$cmd" in
    *--render-worker*) echo "worker (PDF, diagram)" ;;
    *" --"*) echo "worker (${cmd#* --})" ;;
    *) echo "app" ;;
  esac
}

gitvolt_pids() {
  local main="" p
  if [ -n "${GITVOLT_PID:-}" ]; then
    [ -d "/proc/$GITVOLT_PID" ] || { echo "GITVOLT_PID=$GITVOLT_PID is not running" >&2; return 1; }
    main=$GITVOLT_PID
  else
    for p in $(pgrep -n -x gitvolt; pgrep -n -x gitvolt-gpui); do
      [ "$(gitvolt_role "$p")" = app ] && { main=$p; break; }
    done
  fi
  [ -n "$main" ] || { echo "no GitVolt process found" >&2; return 1; }
  desc() { local c; for c in $(pgrep -P "$1"); do echo "$c"; desc "$c"; done; }
  { echo "$main"; desc "$main"; } | awk '!seen[$0]++'
}
