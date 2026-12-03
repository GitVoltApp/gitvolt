#!/usr/bin/env bash
# Usage: scripts/package-version.sh  (`just package`, scripts/package-macos.sh)
#
# Prints the version a package build gets. Local builds: packaging/app.json's version with a build
# stamp, <version>+<UTC YYYYMMDDHHMM>.<short commit>, so each build is newer than the last and
# `apt install` replaces the installed one. Release builds set GITVOLT_RELEASE_VERSION, which must
# be a valid release version (scripts/version.py) equal to packaging/app.json's: the plain version.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
conf=$(dirname "$here")/packaging/app.json
v=$(jq -er .version "$conf")
if [ -n "${GITVOLT_RELEASE_VERSION:-}" ]; then
  python3 "$here/version.py" check "$GITVOLT_RELEASE_VERSION" || exit 1
  [ "$GITVOLT_RELEASE_VERSION" = "$v" ] || {
    echo "package-version: GITVOLT_RELEASE_VERSION=$GITVOLT_RELEASE_VERSION doesn't match packaging/app.json's $v" >&2
    exit 1
  }
  echo "$v"
else
  echo "$v+$(date -u +%Y%m%d%H%M).$(git -C "$here" rev-parse --short HEAD)"
fi
