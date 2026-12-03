#!/usr/bin/env bash
# Usage (as root, in a throwaway container with the GPUI package installed): gpui-launch-check.sh [user] [shot.png]
#
# The installed GitVolt (the GPUI build) started headless, as a normal user (default `tester`, created if missing), on its
# own Xvfb at 1600x900: it must open its window within 60 s and still be running 10 s later, with WM_CLASS `gitvolt` (what
# the desktop entry's StartupWMClass names), and must have used GitVolt's own folders (~/.cache/gitvolt/logs), never the
# `gitvolt-gpui` ones of a build run from target/. Its log and, with a second argument, a screenshot (xwd, converted when
# ImageMagick or netpbm is there) are kept. Needs Xvfb, xwininfo, xprop and xwd (Debian: xvfb x11-utils x11-apps; Fedora:
# xorg-x11-server-Xvfb xwininfo xprop xwd; Arch: xorg-server-xvfb xorg-xwininfo xorg-xprop xorg-xwd), and a Vulkan or EGL
# driver (Mesa's software ones do). Used by check-arch-pkg.sh --gpui, check-rpm-pkg.sh --gpui and test-gpui-upgrade.sh.
set -euo pipefail
user=${1:-tester}
shot=${2:-}
fail() { echo "gpui-launch-check: FAIL: $*" >&2; [ -f /tmp/gitvolt-run.log ] && tail -n 30 /tmp/gitvolt-run.log >&2; exit 1; }
id "$user" >/dev/null 2>&1 || useradd -m "$user"
home=$(getent passwd "$user" | cut -d: -f6)
runtime=/tmp/runtime-$user
mkdir -p "$runtime" && chown "$user" "$runtime" && chmod 700 "$runtime"
Xvfb :77 -screen 0 1600x900x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
xvfb=$!
trap 'kill "$xvfb" 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do xwininfo -display :77 -root >/dev/null 2>&1 && break; sleep 0.1; done
xwininfo -display :77 -root >/dev/null 2>&1 || fail "Xvfb didn't start: $(cat /tmp/xvfb.log)"
runuser -u "$user" -- env -i HOME="$home" USER="$user" PATH=/usr/local/bin:/usr/bin:/bin DISPLAY=:77 \
  XDG_RUNTIME_DIR="$runtime" LANG=C.UTF-8 gitvolt >/tmp/gitvolt-run.log 2>&1 &
app=$!
win=
for _ in $(seq 1 120); do
  kill -0 "$app" 2>/dev/null || { wait "$app" && rc=0 || rc=$?; fail "GitVolt exited (status $rc) before its window opened"; }
  # By its class: on Linux the window has no title (no title bar options there).
  win=$(xwininfo -display :77 -root -tree 2>/dev/null | awk '/\("gitvolt" "gitvolt"\)/ { print $1; exit }')
  [ -n "$win" ] && break
  sleep 0.5
done
[ -n "$win" ] || fail "no GitVolt window within 60 s"
sleep 10
kill -0 "$app" 2>/dev/null || fail "GitVolt exited within 10 s of opening its window"
class=$(xprop -display :77 -id "$win" WM_CLASS)
echo "window $win: $(xwininfo -display :77 -id "$win" | awk '/geometry/ { print $2 }'), $class"
[[ $class == *'"gitvolt", "gitvolt"'* ]] || fail "WM_CLASS isn't gitvolt: $class"
if [ -n "$shot" ]; then
  xwd -display :77 -root -silent > /tmp/shot.xwd
  if command -v magick >/dev/null; then magick /tmp/shot.xwd "$shot"
  elif command -v convert >/dev/null; then convert /tmp/shot.xwd "$shot"
  elif command -v xwdtopnm >/dev/null && command -v pnmtopng >/dev/null; then xwdtopnm /tmp/shot.xwd 2>/dev/null | pnmtopng > "$shot"
  else cp /tmp/shot.xwd "${shot%.*}.xwd"; fi
  echo "screenshot: $shot"
fi
kill "$app"
wait "$app" 2>/dev/null || true
grep -Ei "error while loading shared libraries|cannot open shared object|panicked" /tmp/gitvolt-run.log && fail "the run's log has errors"
[ -d "$home/.cache/gitvolt/logs" ] || fail "no ~/.cache/gitvolt/logs: not GitVolt's own folders"
for d in "$home/.config/gitvolt-gpui" "$home/.cache/gitvolt-gpui" "$home/.local/share/gitvolt-gpui"; do
  [ ! -e "$d" ] || fail "$d exists: the build isn't the packaged one (GITVOLT_PACKAGED)"
done
echo "gpui-launch-check: OK (window, WM_CLASS gitvolt, GitVolt's own folders)"
