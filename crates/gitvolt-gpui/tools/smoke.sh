#!/usr/bin/env bash
# The CI's smoke run (.github/workflows/gpui-platforms.yml), on macOS, Windows (Git Bash) and Linux (X11): a small
# fictional repository, a debug build on it with folders of its own (`GITVOLT_DEV_DIRS`), a script (`GITVOLT_SCRIPT`,
# bench.rs) through its views, and the screen at each `shot` (`GITVOLT_SHOT_CMD`: smoke-shot.sh, or smoke-shot.ps1 on
# Windows). With a harness, a second run against its fake forge on 127.0.0.1: an account, then a merge request.
# It fails only when the app doesn't start, crashes or hangs (its exit code, a panic in its log, the time limit); a
# picture that's missing or wrong is for whoever reads them.
#   smoke.sh <gitvolt-gpui> <out dir> [gitvolt-harness]
set -u
here=$(cd "$(dirname "$0")" && pwd)
bin=$1
[ -f "$bin.exe" ] && bin=$bin.exe
bin=$(cd "$(dirname "$bin")" && pwd)/$(basename "$bin")
mkdir -p "$2"
out=$(cd "$2" && pwd)
harness=${3:-}
limit=${SMOKE_SECS:-240}
work=$(mktemp -d "${TMPDIR:-/tmp}/gitvolt-smoke.XXXXXX")
windows=; command -v cygpath >/dev/null && windows=1
# What the app and Windows' own tools take: C:\... under Git Bash.
native() { if [ -n "$windows" ]; then cygpath -w "$1"; else printf '%s\n' "$1"; fi; }
py=
for p in python3 python; do command -v "$p" >/dev/null && "$p" -c '' 2>/dev/null && { py=$p; break; }; done
note() { echo "smoke: $*"; echo "- $*" >>"$out/summary.md"; }
: >"$out/summary.md"
failed=0

# The repository: two branches, Markdown, a CSV, a picture, and changes not committed. Dated an hour apart, so the
# graph's order is always this one: the script selects rows by their place.
repo=$work/harbour
git init -q -b main "$repo"
g() { git -C "$repo" "$@"; }
g config user.name 'Ada Harbour'
g config user.email ada@example.com
g config core.autocrlf false
n=0
commit() {
  n=$((n + 1))
  local at; at=$(printf '2026-03-01T%02d:00:00+00:00' $((8 + n)))
  g add -A
  GIT_AUTHOR_NAME=$1 GIT_AUTHOR_EMAIL=$2 GIT_AUTHOR_DATE=$at GIT_COMMITTER_DATE=$at g commit -q -m "$3"
}
mkdir -p "$repo/src"
printf '# Harbour\n\nThe harbour log: tides, lights and ferries.\n' >"$repo/README.md"
cat >"$repo/src/beam.rs" <<'RS'
/// The lighthouse beam.
pub struct Beam {
    pub angle: f32,
}

impl Beam {
    pub fn new() -> Self {
        Beam { angle: 0.0 }
    }
}
RS
commit 'Ada Harbour' ada@example.com 'Start the harbour log'
printf 'day,high,low\nMon,06:10,12:25\nTue,06:55,13:10\nWed,07:40,13:55\n' >"$repo/tides.csv"
cat >"$repo/notes.md" <<'MD'
# Visitor notes

The ferry leaves from the **east pier**.

- Tickets at the kiosk
- Bikes go on the lower deck

| Ferry | Leaves |
|-------|--------|
| Gull  | 09:00  |
| Tern  | 14:30  |
MD
commit 'Bo Lantern' bo@example.com 'Chart the tides'
g switch -q -c feature/lights
cat >"$repo/src/beam.rs" <<'RS'
/// The lighthouse beam: how far round it is, and how fast it turns.
pub struct Beam {
    pub angle: f32,
    pub speed: f32,
}

impl Beam {
    pub fn new(speed: f32) -> Self {
        Beam { angle: 0.0, speed }
    }
}
RS
commit 'Bo Lantern' bo@example.com 'Add the lighthouse beam'
cat >"$repo/src/beam.rs" <<'RS'
/// The lighthouse beam: how far round it is, and how fast it turns.
pub struct Beam {
    pub angle: f32,
    pub speed: f32,
}

impl Beam {
    pub fn new(speed: f32) -> Self {
        Beam { angle: 0.0, speed }
    }

    /// Turns the beam on by `secs` seconds, once round every 360 degrees.
    pub fn tick(&mut self, secs: f32) {
        self.angle = (self.angle + self.speed * secs) % 360.0;
    }
}
RS
commit 'Bo Lantern' bo@example.com 'Time the beam'
g switch -q main
if [ -n "$py" ]; then
  "$py" - "$(native "$repo/map.png")" <<'PY'
import struct, sys, zlib
w, h = 320, 200
def px(x, y):
    sea = (30, 90 + y // 4, 160)
    land = (90, 140, 70)
    return land if (x - 220) ** 2 + (y - 80) ** 2 < 3600 or x < 40 else sea
raw = b''.join(b'\0' + bytes(c for x in range(w) for c in px(x, y)) for y in range(h))
chunk = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
open(sys.argv[1], 'wb').write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))
PY
else
  note "no Python: the map is a placeholder"
  printf 'no picture\n' >"$repo/map.png"
fi
commit 'Ada Harbour' ada@example.com 'Add the harbour map'
cat >"$repo/notes.md" <<'MD'
# Visitor notes

The ferry leaves from the **east pier**, and on Sundays from the west one.

- Tickets at the kiosk, or on board
- Bikes go on the lower deck
- Dogs on a lead

| Ferry | Leaves |
|-------|--------|
| Gull  | 09:00  |
| Tern  | 14:30  |
| Puffin | 18:15 |

> The last ferry doesn't wait.
MD
commit 'Ada Harbour' ada@example.com 'Rewrite the visitor notes'
printf 'day,high,low\nMon,06:10,12:25\nTue,06:55,13:10\nWed,07:40,13:55\nThu,08:25,14:40\nFri,09:10,15:25\n' >"$repo/tides.csv"
commit 'Bo Lantern' bo@example.com 'Update the tide table'
g tag v0.1.0
printf '\nOpen from April to October.\n' >>"$repo/README.md"
printf 'Paint the north mooring posts\n' >"$repo/todo.txt"

# The app on <repo> with <script>, its own folders, and a time limit: 0 if it ran its script and quit cleanly.
run() {
  local name=$1 repo=$2 script=$3 dirs=$work/dirs-$1 log=$out/$1.log taker
  mkdir -p "$dirs/config/gitvolt-gpui" "$dirs/data" "$dirs/cache"
  # No fetches, update checks or avatars from anywhere.
  echo '{"version":2,"gravatar":false,"updateCheck":false,"fetchIntervalSecs":0,"forgeAvatars":false}' >"$dirs/config/gitvolt-gpui/settings.json"
  if [ -n "$windows" ]; then
    taker="powershell -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File $(native "$here/smoke-shot.ps1")"
  else
    taker=$here/smoke-shot.sh
  fi
  (
    GITVOLT_DEV_DIRS=$(native "$dirs") GITVOLT_OPEN=$(native "$repo") GITVOLT_SCRIPT=$(native "$script")
    export GITVOLT_DEV_DIRS GITVOLT_OPEN GITVOLT_SCRIPT GITVOLT_SHOT_CMD=$taker
    export XDG_CONFIG_HOME=$dirs/config XDG_DATA_HOME=$dirs/data XDG_CACHE_HOME=$dirs/cache
    export GITVOLT_NO_AVATARS=1 GITVOLT_NO_BACKGROUND_FETCH=1 RUST_BACKTRACE=1
    exec "$bin"
  ) >"$log" 2>&1 &
  local pid=$! s=0
  (
    while kill -0 "$pid" 2>/dev/null; do
      sleep 1; s=$((s + 1))
      if [ "$s" -ge "$limit" ]; then
        echo "smoke: still running after ${limit}s, stopped" >>"$log"
        : >"$work/$name.hung"
        kill "$pid" 2>/dev/null; sleep 5; kill -9 "$pid" 2>/dev/null
        # Git Bash's pid is a stand-in for the Windows process.
        [ -n "$windows" ] && taskkill //F //T //IM "$(basename "$bin")" >/dev/null 2>&1
        exit
      fi
    done
  ) &
  local dog=$!
  wait "$pid"
  local code=$?
  kill "$dog" 2>/dev/null
  wait "$dog" 2>/dev/null
  [ -d "$dirs/cache/gitvolt-gpui/logs" ] && cp -R "$dirs/cache/gitvolt-gpui/logs" "$out/$name-logs"
  if [ -f "$work/$name.hung" ]; then
    note "$name: hung (no quit within ${limit}s)"; return 1
  elif [ "$code" -ne 0 ]; then
    note "$name: exited with $code"; return 1
  elif grep -q 'panicked at' "$log"; then
    note "$name: panicked (see $name.log)"; return 1
  fi
  note "$name: ran its script and quit"
}

# A runner's screen is 1024x768; the app's first size is 1600x900.
if [ -n "$windows" ]; then
  powershell -NoProfile -ExecutionPolicy Bypass -File "$(native "$here/smoke-shot.ps1")" -Resolution 1920x1080 || true
fi

shot() { echo "shot $(native "$out/$1.png")"; }
# The rows: 0 the changes not committed, 1 Update the tide table, 2 Rewrite the visitor notes, 3 Add the harbour map,
# 4 Time the beam, 5 Add the lighthouse beam, 6 Chart the tides, 7 Start the harbour log.
cat >"$work/views.txt" <<EOF
wait 2500
$(shot 01-graph)
dump
select 4
wait 1200
open 0
wait 2500
cmd diff.mode.inline
wait 1200
$(shot 02-diff-inline)
cmd diff.mode.split
wait 1200
$(shot 03-diff-split)
dump
select 2
wait 1200
open 0
wait 3000
$(shot 04-markdown)
select 1
wait 1200
open 0
wait 2500
$(shot 05-csv)
select 3
wait 1200
open 0
wait 2500
$(shot 06-image)
select 0
wait 1500
open 0
wait 2000
$(shot 07-wip)
dump
show settings=Appearance
wait 1500
$(shot 08-settings-appearance)
show settings=Graph
wait 1200
$(shot 09-settings-graph)
key escape
wait 1000
cmd help.shortcuts
wait 1500
$(shot 10-shortcuts)
key escape
wait 800
dump
quit
EOF
run views "$repo" "$work/views.txt" || failed=1

# The fake forge (the harness's, 127.0.0.1 only, its fictional seed): its sync fixture named as group/project on its
# GitLab, an account by the settings page with the seed's fake token, then merge request !12.
if [ -n "$harness" ]; then
  [ -f "$harness.exe" ] && harness=$harness.exe
  port=${SMOKE_FORGE_PORT:-7491}
  "$harness" serve --port "$port" >"$out/harness.log" 2>&1 &
  hpid=$!
  base=
  for _ in $(seq 1 100); do
    base=$(curl -sf "http://127.0.0.1:$port/test/forge/base" 2>/dev/null) && break
    sleep 0.2
  done
  forge_repo=$("$harness" fixture sync "$(native "$work/forge")" 2>>"$out/harness.log")
  if [ -n "$base" ] && [ -n "$forge_repo" ]; then
    [ -n "$windows" ] && forge_repo=$(cygpath -u "$forge_repo")
    git -C "$forge_repo" remote set-url origin https://gitlab.example.com/group/project.git
    # Nothing goes anywhere: a fetch or push fails at once.
    git -C "$forge_repo" config protocol.https.allow never
    cat >"$work/forge.txt" <<EOF
wait 2000
show settings=Accounts
wait 1500
clickon account-add-first
wait 800
type glpat-FAKE-e2e-ada
wait 500
clickon account-submit
wait 3000
$(shot 11-forge-account)
key escape
wait 4000
$(shot 12-forge-list)
clickon side:mr:12
wait 4000
$(shot 13-merge-request)
dump
quit
EOF
    export GITVOLT_TEST_FORGE=$base
    run forge "$forge_repo" "$work/forge.txt" || failed=1
  else
    note "forge: skipped, the harness didn't start (harness.log)"
  fi
  kill "$hpid" 2>/dev/null
  wait "$hpid" 2>/dev/null
else
  note "forge: skipped, no harness given"
fi

shots=$(find "$out" -maxdepth 1 -name '*.png' | wc -l | tr -d ' ')
note "$shots screenshots"
rm -rf "$work"
exit "$failed"
