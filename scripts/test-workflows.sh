#!/usr/bin/env bash
# Self-test for .github/workflows/: every action pinned by commit with its version as a comment,
# every workflow starting from no permissions (each job asks for what it needs, never write-all),
# every checkout without persisted credentials, no pull_request_target, no secret but the
# workflow's own token and, in the jobs that build the .dmg or sign the upgrade check's 9.9.9, the
# macOS signing certificate's two (nor all of them, through secrets[...] or toJSON(secrets)) and no forced
# refspec (+HEAD:, +refs/); the site's deploy only from main and its downloads never force-pushed, nor started by
# the remote agent's releases; the app's release refusing unpinned agents (packaging/agent.json) in each of its three
# builds, building no agent and taking only v<version> tags; the agent's own release line (agent-release.yml) on
# agent/v* tags, its version checked, a pre-release below 1.0 and never the latest; then actionlint (with shellcheck
# on the run: scripts) over the release and site workflows, when it's installed.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
wf=$(cd "$here/../.github/workflows" && pwd)
fail() { echo "test-workflows: FAIL: $*" >&2; exit 1; }

for f in "$wf"/*.yml; do
  name=$(basename "$f")
  grep -qx 'permissions: {}' "$f" || fail "$name: no top-level 'permissions: {}'"
  if grep -qE '^[[:space:]]*permissions:[[:space:]]*write-all' "$f"; then fail "$name: a job asks for write-all"; fi
  unpinned=$(grep -nE '^[[:space:]]*(- )?uses:' "$f" | grep -vE 'uses: [A-Za-z0-9_.-]+/[A-Za-z0-9_./-]+@[0-9a-f]{40} # [^ ]+$' || true)
  [ -z "$unpinned" ] || fail "$name: actions not pinned by commit with a version comment: $unpinned"
  checkouts=$(grep -cE 'uses: actions/checkout@' "$f" || true)
  unpersisted=$(grep -cE '^[[:space:]]*persist-credentials: false$' "$f" || true)
  [ "$checkouts" = "$unpersisted" ] || fail "$name: $checkouts checkouts, $unpersisted with persist-credentials: false"
  if grep -q 'pull_request_target' "$f"; then fail "$name: pull_request_target runs fork code with a write token"; fi
  allowed='secrets\.GITHUB_TOKEN'
  case $name in release.yml) allowed+='|secrets\.MACOS_CERTIFICATE_(P12|PASSWORD)' ;; esac
  others=$(grep -oE 'secrets\.[A-Za-z0-9_]+' "$f" | grep -vxE "$allowed" || true)
  [ -z "$others" ] || fail "$name: secrets other than GITHUB_TOKEN: $others"
  if grep -qiE 'secrets[[:space:]]*\[|tojson\([[:space:]]*secrets' "$f"; then fail "$name: reads secrets by index or all at once"; fi
  if grep -qE '[[:space:]]["'"'"']?\+(HEAD|refs/)' "$f"; then fail "$name: pushes a forced refspec (+HEAD: or +refs/)"; fi
done

site=$wf/site.yml
release=$wf/site-release.yml
[ -f "$site" ] && [ -f "$release" ] || fail "site.yml or site-release.yml is missing"
grep -q "if: github.ref == 'refs/heads/main'" "$site" || fail "site.yml: the deploy isn't limited to main"
grep -q 'name: github-pages' "$site" || fail "site.yml: the deploy isn't in the github-pages environment"
if grep -qE 'pull_request' "$site" "$release"; then fail "the site's workflows run on pull requests"; fi
grep -q 'gh workflow run site.yml --ref main' "$release" || fail "site-release.yml: doesn't start the deploy on main"
if grep -qE 'push .*(-f|--force)' "$release"; then fail "site-release.yml: force-pushes"; fi

grep -qF "if: github.event_name != 'release' || !startsWith(github.event.release.tag_name, 'agent/')" "$release" ||
  fail "site-release.yml: an agent release would rewrite the site's downloads"

rel=$wf/release.yml
if grep -qE 'gitvolt-agent|GITVOLT_AGENT_SHA256SUMS|needs: \[plan, agent' "$rel"; then fail "release.yml: builds or ships the agent (agent-release.yml does)"; fi
[ "$(grep -c '^        run: scripts/check-agent-pins.sh' "$rel")" = 3 ] ||
  fail "release.yml: the Linux build (before and after) and the macOS one don't all check the agent's pins"
grep -qF 'packaging/agent.json | ConvertFrom-Json' "$rel" || fail "release.yml: the Windows build doesn't check the agent's pins"
[ "$(grep -c "GITVOLT_DRY_RUN: \${{ needs.plan.outputs.tag == '' && '1' || '' }}" "$rel")" = 3 ] ||
  fail "release.yml: placeholder pins must only be let through in a dry run"
grep -qF 'if (n ~ /^v[0-9]/) print n' "$rel" || fail "release.yml: main's run would take an agent/v* tag for the app's"

agent=$wf/agent-release.yml
[ -f "$agent" ] || fail "agent-release.yml is missing"
grep -qF "tags: ['agent/v*']" "$agent" || fail "agent-release.yml: doesn't run on agent/v* tags"
grep -qF 'crates/gitvolt-agent/Cargo.toml' "$agent" || fail "agent-release.yml: doesn't check the tag against the agent's version"
grep -qF 'case $v in 0.*) pre=true ;; esac' "$agent" || fail "agent-release.yml: an agent below 1.0 isn't a pre-release"
[ "$(grep -c -- '--latest=false' "$agent")" = 2 ] || fail "agent-release.yml: an agent release could become the latest release"
grep -qF 'title="GitVolt remote agent $VERSION"' "$agent" || fail "agent-release.yml: the release isn't named for the agent"
for target in unknown-linux-musl pc-windows-msvc; do
  grep -qF "TARGET: \${{ matrix.arch }}-$target" "$agent" || fail "agent-release.yml: builds no $target agent"
done
grep -qF 'needs: [plan, agent, agent-windows]' "$agent" || fail "agent-release.yml: could publish without an agent built"
grep -qF 'RUSTFLAGS: -C target-feature=+crt-static' "$agent" || fail "agent-release.yml: the Windows agents need the Visual C++ runtime"
grep -qF 'cargo test --locked -p gitvolt-agent --target "$TARGET" --test bootstrap_windows' "$agent" ||
  fail "agent-release.yml: packs the Windows agents without starting them through their bootstrap"
if grep -qE 'GitVolt_|\.dmg|\.msi|packaging/app.json' "$agent"; then fail "agent-release.yml: touches the app's packages"; fi

if command -v actionlint >/dev/null 2>&1; then
  actionlint "$site" "$release" "$rel" "$agent"
else
  echo "test-workflows: actionlint isn't installed; skipped linting the release and site workflows"
fi
echo "test-workflows: OK"
rerun=$wf/rerun-failed.yml
[ -f "$rerun" ] || fail "rerun-failed.yml is missing"
grep -q 'run_attempt == 1' "$rerun" || fail "rerun-failed.yml: re-runs more than a first attempt"
if grep -q 'actions/checkout' "$rerun"; then fail "rerun-failed.yml: checks code out with a write token"; fi
