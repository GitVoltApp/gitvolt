#!/usr/bin/env python3
"""Usage: scripts/agent-pins.py check [file] | current [file] | sums [file] | write <version> <SHA256SUMS> [file]

The remote agent the app pins (packaging/agent.json, docs/releasing.md): one agent version and its
release assets' SHA-256s, which a packaged build carries (gitvolt-core's updates/agent.rs): four for
Linux, and from 0.2.0 two for Windows (both or neither: 0.1.0 has none, and the app then offers no
Windows remotes).

- check: the file is pinned: a plain version and a 64-digit hex digest for each of its assets,
  nothing else. Placeholder digests fail it, saying how to pin; the release workflow runs it.
- current: the pinned version is crates/gitvolt-agent's own. An older one lacks what the app's code and
  changelog may already count on (0.1.0 has no Windows agents); `just release` runs it.
- sums: the pins as sha256sum lines, for scripts/check-agent-pins.sh.
- write: the file from the published release's SHA256SUMS (`just pin-agent <version>`); it must list
  exactly the assets of <version>. It says when remoteExperimental.ts's REMOTE_WINDOWS must follow.
Errors exit with status 1 before anything is written.
"""
import json
import os
import re
import sys
import tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# GITVOLT_AGENT_PINS: another file (scripts/test-agent-pins.sh's).
DEFAULT = os.environ.get("GITVOLT_AGENT_PINS") or os.path.join(ROOT, "packaging", "agent.json")
VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?")
DIGEST = re.compile(r"[0-9a-f]{64}")
COMMENT = ("The remote agent this app sends (its own release line, agent/v<version>), and its release assets' "
           "SHA-256s. Written by `just pin-agent <version>` from the published release's SHA256SUMS; see "
           "docs/releasing.md.")


class Fail(Exception):
    pass


def linux(version):
    return sorted(f"gitvolt-agent-{version}-linux-{arch}.{ext}" for arch in ("x86_64", "aarch64") for ext in ("xz", "gz"))


def all_assets(version):
    return sorted(linux(version) + [f"gitvolt-agent-{version}-windows-{arch}.gz" for arch in ("x86_64", "aarch64")])


def complete(names, version):
    return sorted(names) in (linux(version), all_assets(version))


def check_version(version):
    if not isinstance(version, str) or not VERSION.fullmatch(version):
        raise Fail(f"{version!r} isn't a plain agent version (like 0.1.0)")


def shown(path):
    rel = os.path.relpath(path, ROOT)
    return path if rel.startswith("..") else rel


def load(path):
    try:
        with open(path, encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError) as e:
        raise Fail(f"can't read {path}: {e}")
    if not isinstance(data, dict) or not isinstance(data.get("sha256"), dict):
        raise Fail(f"{shown(path)}: expected {{\"version\": ..., \"sha256\": {{...}}}}")
    version = data.get("version")
    check_version(version)
    if not complete(data["sha256"], version):
        raise Fail(f"{shown(path)} names {sorted(data['sha256'])}, not agent {version}'s assets")
    if not all(isinstance(h, str) and DIGEST.fullmatch(h) for h in data["sha256"].values()):
        raise Fail(f"{shown(path)} has placeholder digests: publish agent/v{version}, then run `just pin-agent {version}` "
                   "and commit it")
    return version, data["sha256"]


def check_current(path):
    version, _ = load(path)
    with open(os.path.join(ROOT, "crates", "gitvolt-agent", "Cargo.toml"), "rb") as f:
        crate = tomllib.load(f)["package"]["version"]
    if version != crate:
        raise Fail(f"{shown(path)} pins agent {version}, but crates/gitvolt-agent is {crate}: publish agent/v{crate}, "
                   f"then run `just pin-agent {crate}` and commit it")


def write(version, sums_path, path):
    check_version(version)
    sums = {}
    try:
        lines = open(sums_path, encoding="utf-8").read().splitlines()
    except OSError as e:
        raise Fail(f"can't read {sums_path}: {e}")
    for line in lines:
        if not line.strip():
            continue
        parts = line.split(None, 1)
        if len(parts) != 2 or not DIGEST.fullmatch(parts[0].lower()):
            raise Fail(f"{sums_path}: not a sha256sum line: {line!r}")
        sums[parts[1].strip().lstrip("*")] = parts[0].lower()
    if not complete(sums, version):
        raise Fail(f"{sums_path} lists {sorted(sums)}, not agent {version}'s assets")
    text = json.dumps({"comment": COMMENT, "version": version, "sha256": dict(sorted(sums.items()))}, indent=2) + "\n"
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        f.write(text)
    os.replace(tmp, path)
    load(path)
    print(f"agent-pins: {shown(path)} pins agent {version}")
    if sorted(sums) == all_assets(version):
        print("agent-pins: it has Windows agents: set REMOTE_WINDOWS to true in ui/src/open/remoteExperimental.ts")


def main(argv):
    if len(argv) >= 2 and argv[1] in ("check", "current", "sums") and len(argv) <= 3:
        path = argv[2] if len(argv) == 3 else DEFAULT
        if argv[1] == "current":
            return check_current(path)
        version, pins = load(path)
        if argv[1] == "check":
            print(f"agent-pins: {shown(path)} pins agent {version}")
        else:
            for name in sorted(pins):
                print(f"{pins[name]}  {name}")
    elif len(argv) in (4, 5) and argv[1] == "write":
        write(argv[2], argv[3], argv[4] if len(argv) == 5 else DEFAULT)
    else:
        raise Fail(__doc__.splitlines()[0])


if __name__ == "__main__":
    try:
        main(sys.argv)
    except Fail as e:
        print(f"agent-pins: {e}", file=sys.stderr)
        sys.exit(1)
