#!/usr/bin/env bash
# Self-test for scripts/notices.py (the license notices of `just licenses`) on synthetic inputs:
# the Rust notices grouped by license with each text once and every crate's copyright lines.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
helper="$here/notices.py"
fail() { echo "test-licenses: FAIL: $*" >&2; exit 1; }
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT

# --- Rust: cargo-about's JSON -> THIRD-PARTY-NOTICES-rust.txt
mit_body='Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND.'
python3 - "$work/about.json" "$mit_body" <<'EOF'
import json, sys
out, mit = sys.argv[1], sys.argv[2]
def crate(name, version, authors=()):
    return {"name": name, "version": version, "authors": list(authors), "license": "MIT"}
def lic(id_, name, text, crates, source="LICENSE"):
    return {"id": id_, "name": name, "text": text, "first_of_kind": True, "source_path": "/r/" + source,
            "used_by": [{"crate": c, "path": None} for c in crates]}
alpha, beta, gamma = crate("alpha", "1.0.0"), crate("beta", "0.2.1"), crate("gamma", "3.0.0", ["Gamma Devs"])
ring = crate("ringish", "0.17.0")
data = {
  "overview": [],
  "crates": [],
  "licenses": [
    lic("MIT", "MIT License", "MIT License\n\nCopyright (c) 2020 Alpha Author\n\n" + mit, [alpha]),
    # The same text, re-wrapped, with another copyright line: still one MIT text in the output.
    lic("MIT", "MIT License", "Copyright 2019-2021 Beta Team\n" + mit.replace("\n", " "), [beta]),
    # No copyright line at all: the crate's authors are listed instead.
    lic("MIT", "MIT License", mit, [gamma]),
    lic("ISC", "ISC License", "Copyright (c) 2015 Ring Folks\n\nPermission to use, copy, modify ISC.", [ring]),
    lic("Apache-2.0", "Apache License 2.0", "Apache License\nVersion 2.0\n\nAPPENDIX\n   Copyright [yyyy] [name of copyright owner]\n", [ring]),
    # A license header found in a source file: only its comment block, not the code.
    lic("BSD-3-Clause", "BSD 3-Clause", "#![allow(clippy::all)]\nuse crate::x;\n// Copied from upstream\n// Copyright 2014 Upstream Devs\n//\n// Redistribution and use in source and binary forms are permitted.\n\npub fn escape_into() {}\n", [ring], "src/copied.rs"),
  ],
}
json.dump(data, open(out, "w"))
EOF
python3 "$helper" rust "$work/about.json" "$work/rust.txt"
out=$(cat "$work/rust.txt")
grep -q 'third-party' <<<"$out" || fail "no header"
grep -Eq '^ *MIT +3$' <<<"$out" || fail "summary lacks MIT 3: $out"
grep -Eq '^ *ISC +1$' <<<"$out" || fail "summary lacks ISC 1"
grep -Eq '^ *Apache-2.0 +1$' <<<"$out" || fail "summary lacks Apache-2.0 1"
[ "$(grep -c 'Permission is hereby granted' <<<"$out")" = 1 ] || fail "the MIT text isn't printed exactly once: $out"
grep -qxF '  Copyright (c) 2020 Alpha Author' <<<"$out" || fail "alpha's copyright line"
grep -qxF '  Copyright 2019-2021 Beta Team' <<<"$out" || fail "beta's copyright line"
grep -qxF 'gamma 3.0.0' <<<"$out" || fail "gamma listed"
grep -qF 'Gamma Devs' <<<"$out" || fail "gamma's authors when it has no copyright line"
grep -qF 'APPENDIX' <<<"$out" || fail "the Apache text is missing"
grep -qxF '  Copyright [yyyy] [name of copyright owner]' <<<"$out" && fail "Apache's placeholder taken as a copyright line"
grep -qxF 'ringish 0.17.0' <<<"$out" || fail "ringish listed"
grep -qxF 'Redistribution and use in source and binary forms are permitted.' <<<"$out" || fail "the source file's license header"
grep -qxF '  Copyright 2014 Upstream Devs' <<<"$out" || fail "the source header's copyright line"
grep -qE 'escape_into|clippy|use crate' <<<"$out" && fail "code from a source file in the notices: $out"
# Most-used license first.
first=$(grep -m1 -E '^(MIT|ISC|Apache-2.0) \(' <<<"$out")
[[ $first == 'MIT (3 crates)' ]] || fail "MIT isn't the first section: $first"

echo "test-licenses: OK"
