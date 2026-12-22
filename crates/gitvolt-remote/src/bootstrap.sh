# The remote agent's bootstrap (docs/decisions/remote-agent.md, "Starting the agent"), run as
# `sh -c '<this>'` through ssh, `docker exec -i` or `podman exec -i`; its stdin and stdout are the
# app's pipe. `bootstrap::script` puts the app's values first:
#   V     the agent's version, which `--version` must answer ("" for any: a local build);
#   KX KA the folder keys of the x86_64 and aarch64 agents ("" when the app has none);
#   W     the folder: tmp (/tmp/gitvolt-<uid>), runtime ($XDG_RUNTIME_DIR/gitvolt), cache
#         (~/.cache/gitvolt-agent, only with the user's OK) or an absolute path the user named ("" for a Windows one);
#   KEEP  1 keeps the agent after the connection ends, 0 removes it;
#   SID   the app's connection, in hex ("" for none): an agent of the same one still running there is stopped.
#
# While it checks and sends the agent it holds a shared lock on the agent's folder (flock, when the remote has it), as
# the agent does once it runs, so an agent of the same version ending without being kept never removes the folder from
# under it: the agent takes that lock over (`--boot-lock 9`). Its `.boot-<pid>` mark says the same where there's no
# flock, and the agent removes it.
#
# `$1`, over ssh, is the Windows loader (`bootstrap::LOADER`): Git for Windows' sh, MSYS2's or Cygwin's as the login shell
# starts Windows PowerShell with it, as cmd and PowerShell do by themselves.
#
# It speaks in lines starting GITVOLT-BOOT, which the app reads until READY; then the agent takes
# its place and the pipe is the agent's:
#   NEED <arch> <formats>  send the agent: the app answers "<format> <size> <sha256>" and the bytes;
#   READY                  the agent starts next;
#   FAIL <reason> <detail> nothing was left behind; the exit status is 3.
#
# It travels as one line, each of these lines joined to the next by a space, so every line ends a
# command (`;`, `then`, `do`, `in`, `;;`, `{`, `|`, `&&`): every login shell (csh and fish too)
# passes one single-quoted line on. For the same reason there are no single quotes, backslashes or
# exclamation marks in it, and no comments after code.
#
# shellcheck shell=sh
# Word splitting of ls's, df's and sha256sum's answers is on purpose; ~ in a message is a message.
# shellcheck disable=SC2086,SC2046,SC2088
set -f;
umask 077;
say() { echo "GITVOLT-BOOT $*"; };
fail() { if [ -n "${mk:-}" ]; then rm -f "$mk"; fi; say "FAIL $*"; exit 3; };
for t in uname id head mkdir ls mv chmod rm wc; do
  command -v "$t" >/dev/null 2>&1 || fail tool "$t";
done;
os=$(uname -s); m=$(uname -m);
case "$os $m" in
  "Linux x86_64"|"Linux amd64") a=x86_64; k=$KX ;;
  "Linux aarch64"|"Linux arm64") a=aarch64; k=$KA ;;
  "MINGW"*|"MSYS"*|"CYGWIN"*) [ -n "${1:-}" ] || fail platform "$os $m"; exec powershell -NoProfile -NonInteractive -InputFormat None -Command "$1" ;;
  *) fail platform "$os $m" ;;
esac;
[ -n "$k" ] || fail noagent "$a";
case "$W" in
  tmp) b="/tmp/gitvolt-$(id -u)" ;;
  runtime) if [ -n "${XDG_RUNTIME_DIR:-}" ] && [ -d "$XDG_RUNTIME_DIR" ]; then b="$XDG_RUNTIME_DIR/gitvolt"; else b="/tmp/gitvolt-$(id -u)"; fi ;;
  cache) [ -n "${HOME:-}" ] || fail nofolder "~/.cache/gitvolt-agent"; mkdir -p "$HOME/.cache" 2>/dev/null; b="$HOME/.cache/gitvolt-agent" ;;
  "") fail nofolder "a Windows folder" ;;
  *) b="$W" ;;
esac;
full() { df -Pk "$b" 2>/dev/null | { read -r _; read -r _ _ _ f _; [ "${f:-99999999}" -lt 20480 ]; }; };
wfail() { if full; then fail space "$b"; fi; fail "$@"; };
if [ -e "$b" ] || [ -L "$b" ]; then :; else mkdir "$b" 2>/dev/null; fi;
[ -e "$b" ] || [ -L "$b" ] || fail nofolder "$b";
if [ -L "$b" ]; then fail folder "$b"; fi;
[ -d "$b" ] || fail folder "$b";
set -- $(ls -ldn "$b");
[ "${3:-}" = "$(id -u)" ] || fail folder "$b";
case "$1" in drwx------|drwx------.) ;; drwx------+) fail acl "$b" ;; *) fail folder "$b" ;; esac;
d="$b/agent-${V:-dev}-$k";
bin="$d/gitvolt-agent";
[ -d "$d" ] || mkdir "$d" 2>/dev/null || wfail nofolder "$d";
mk="$d/.boot-$$";
: > "$mk" 2>/dev/null || wfail nofolder "$d";
lk=;
if command -v flock >/dev/null 2>&1; then
  exec 9>>"$d/.lock"; flock -s 9 && lk=1;
  if [ -f "$mk" ]; then :; else mkdir "$d" 2>/dev/null; : > "$mk" || wfail nofolder "$d"; exec 9>>"$d/.lock"; flock -s 9 || lk=; fi;
fi;
p="$d/.probe-$$";
echo "exit 0" > "$p" 2>/dev/null || { rm -f "$p"; wfail nofolder "$d"; };
chmod 700 "$p"; "$p" >/dev/null 2>&1; s=$?; rm -f "$p";
if [ "$s" = 0 ]; then :; else rm -f "$mk" "$d/.lock"; mk=; rmdir "$d" 2>/dev/null; fail noexec "$b"; fi;
ok() {
  o=$("$bin" --version 2>&1) || return 1;
  if [ -n "$V" ]; then [ "$o" = "gitvolt-agent $V" ]; else case "$o" in "gitvolt-agent "*) ;; *) return 1 ;; esac; fi;
};
if [ -f "$bin" ] && ok; then :; else
  f=raw; command -v gzip >/dev/null 2>&1 && f="gzip $f"; command -v xz >/dev/null 2>&1 && f="xz $f";
  say "NEED $a $f";
  read -r fmt size sum || fail protocol "no answer to NEED";
  case "$fmt" in xz|gzip|raw) ;; *) fail protocol "unknown format $fmt" ;; esac;
  [ "$size" -gt 0 ] 2>/dev/null || fail protocol "bad size $size";
  t="$d/.upload-$$";
  gone() { rm -f "$t" "$t.part" "$mk"; exit 1; };
  trap gone HUP INT TERM PIPE;
  head -c "$size" > "$t.part" || { rm -f "$t.part"; wfail upload "writing it failed"; };
  [ "$(wc -c < "$t.part")" -eq "$size" ] || { rm -f "$t.part"; wfail upload "it arrived short"; };
  if command -v sha256sum >/dev/null 2>&1; then
    set -- $(sha256sum "$t.part");
    [ "$1" = "$sum" ] || { rm -f "$t.part"; fail upload "it arrived damaged (SHA-256)"; };
  fi;
  case "$fmt" in
    xz) xz -dc < "$t.part" > "$t" ;;
    gzip) gzip -dc < "$t.part" > "$t" ;;
    raw) mv -f "$t.part" "$t" ;;
  esac || { rm -f "$t" "$t.part"; wfail upload "unpacking it failed"; };
  rm -f "$t.part";
  { chmod 700 "$t" && mv -f "$t" "$bin"; } || { rm -f "$t"; wfail upload "moving it in place failed"; };
  trap - HUP INT TERM PIPE;
  ok || { rm -f "$bin" "$mk" "$d/.lock"; mk=; rmdir "$d" 2>/dev/null; fail start $o; };
fi;
set -- --stdio --root "$b";
if [ "$KEEP" = 1 ]; then :; else set -- "$@" --remove-on-exit; fi;
if [ -n "$SID" ]; then set -- "$@" --session "$SID"; fi;
if [ -n "$lk" ]; then set -- "$@" --boot-lock 9; fi;
say READY;
exec "$bin" "$@"
