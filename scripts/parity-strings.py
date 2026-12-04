#!/usr/bin/env python3
"""Every user-visible string the web UI defines, looked up in the native app: the misses are parity candidates.

Usage: parity-strings.py [REPO [OUT.md]]    (defaults: this repository, target/parity-strings.md)
       parity-strings.py --self-check

Collected from ui/src (no tests, test helpers, generated files or the demo): JSX attributes and object keys that carry
text (tooltip, label, aria-label, title, placeholder, content, description, note, hint, disabledReason, empty, message,
tip...), toast/show calls, and JSX text between tags. Template literals keep their static parts; the longest one is what's
searched. Each is looked up in the native crates' sources (gitvolt-gpui, and the strings gitvolt-core and gitvolt-forge
return) and the native app's text assets (the Keyboard Shortcuts list): exact, then with quotes, apostrophes, case and
ellipses normalised ("near": a wording difference), else missing.

scripts/parity-strings-known.txt lists the misses already looked at and kept as they are, one `path: string` a line (the
path may be a glob, the string is the one the report shows), so a run shows only what's new. A known line that matches
nothing any more is reported as stale: drop it.
"""
import fnmatch
import html
import re
import sys
from pathlib import Path

KEYS = r"tooltip|label|aria-label|ariaLabel|title|placeholder|content|description|note|hint|disabledReason|empty|message|tip|blockedTip|body|detail"
ATTR = re.compile(r"\b(" + KEYS + r")\s*[=:]\s*\{?\s*(?=['\"`])")
CALL = re.compile(r"\b(toast|show|showToast|say)\(\s*(?=['\"`])")
JSXTEXT = re.compile(r"(?<![=-])>([^<>{}\n]*[A-Za-z]{3,}[^<>{}\n]*)<")  # not an arrow's >


def skip_file(p: Path) -> bool:
    s = str(p)
    return p.name.startswith("test") or any(
        x in s for x in (".test.", "/gen/", "/demo/", "/e2e", "Testing.", "testing.", ".stories.")
    )


def skip_quoted(t: str, i: int) -> int:
    """Past the '...' or "..." string at `i`."""
    q, i = t[i], i + 1
    while i < len(t) and t[i] != q:
        i += 2 if t[i] == "\\" else 1
    return i + 1


def skip_expr(t: str, i: int) -> int:
    """Past the `}` that closes the `${` before `i`, over the strings and templates inside."""
    depth = 1
    while i < len(t):
        c = t[i]
        if c in "'\"":
            i = skip_quoted(t, i)
            continue
        if c == "`":
            i = scan_template(t, i)[0]
            continue
        depth += {"{": 1, "}": -1}.get(c, 0)
        i += 1
        if depth == 0:
            break
    return i


def scan_template(t: str, i: int) -> tuple[int, list[str]]:
    """The template literal at `i`: where it ends, and its static parts (between its `${...}`s)."""
    parts, i = [""], i + 1
    while i < len(t):
        c = t[i]
        if c == "\\":
            parts[-1] += t[i : i + 2]
            i += 2
        elif c == "`":
            return i + 1, parts
        elif t.startswith("${", i):
            i = skip_expr(t, i + 2)
            parts.append("")
        else:
            parts[-1] += c
            i += 1
    return i, parts


def literal(t: str, i: int) -> tuple[str, list[str]]:
    """The string literal at `i` as written, and its static parts."""
    if t[i] == "`":
        end, parts = scan_template(t, i)
    else:
        end = skip_quoted(t, i)
        parts = [t[i + 1 : end - 1]]
    return t[i + 1 : end - 1], parts


def statics(parts: list[str]) -> list[str]:
    unescaped = (re.sub(r"\\(.)", lambda m: "\n" if m.group(1) == "n" else m.group(1), x) for x in parts)
    return [p for p in (x.strip(" ,.:;()") for x in unescaped) if p]


def norm(s: str) -> str:
    s = s.replace("’", "'").replace("‘", "'").replace("“", '"').replace("”", '"')
    s = s.replace("…", "...").replace("—", "-").replace("–", "-").replace("\\'", "'")
    return re.sub(r"\s+", " ", s).strip().lower()


def looks_textual(s: str) -> bool:
    if len(s) < 4 or not re.search(r"[A-Za-z]{3}", s):
        return False
    if re.fullmatch(r"[a-z][A-Za-z0-9]*([.-][A-Za-z0-9]+)+", s):  # ids, css classes, keys
        return False
    if re.fullmatch(r"[a-z]+([A-Z][a-z]+)+", s):  # camelCase identifiers
        return False
    if s.startswith(("http", "/", "./", "#", "--", "var(", "rgb", "data-")) or "=>" in s:
        return False
    return True


def web_strings(repo: Path):
    """`(path, line, kind, probe, raw)` for each text the web UI defines."""
    for p in sorted((repo / "ui/src").rglob("*")):
        if p.suffix not in (".ts", ".tsx") or skip_file(p):
            continue
        text = p.read_text(errors="ignore")
        found = [(m.start(), m.group(1), *literal(text, m.end())) for m in (*ATTR.finditer(text), *CALL.finditer(text))]
        if p.suffix == ".tsx":
            for m in JSXTEXT.finditer(text):
                t = html.unescape(m.group(1))
                # Prose only: TypeScript between angle brackets (generics, comparisons) isn't.
                if re.search(r"[=()\[\];|?]|=>|&&|\.\w", t) or not re.match(r"\s*[A-Za-z'’\"]", t):
                    continue
                found.append((m.start(1), "jsx", t, [t]))
        for pos, kind, raw, pieces in found:
            parts = [x for x in statics(pieces) if looks_textual(x)]
            if parts:
                yield str(p.relative_to(repo)), text.count("\n", 0, pos) + 1, kind, max(parts, key=len), raw


def native_text(repo: Path) -> str:
    files = []
    for d in ("crates/gitvolt-gpui/src", "crates/gitvolt-core/src", "crates/gitvolt-forge/src"):
        files += (repo / d).rglob("*.rs")
    files += (repo / "crates/gitvolt-gpui/assets").glob("*.json")
    text = "\n".join(p.read_text(errors="ignore") for p in files)
    # Rust and JSON escapes: a web "it's" or "\"" matches the source's.
    return text + "\n" + text.replace('\\"', '"').replace("\\n", "\n")


def read_known(path: Path) -> list[tuple[str, str]]:
    if not path.exists():
        return []
    out = []
    for line in path.read_text().splitlines():
        line = line.strip()
        if line and not line.startswith("#"):
            where, _, what = line.partition(": ")
            out.append((where.strip(), what.strip()))
    return out


def run(repo: Path, out: Path) -> None:
    native = native_text(repo)
    native_norm = norm(native)
    known = read_known(repo / "scripts/parity-strings-known.txt")
    used = set()
    rows = []
    for path, line, kind, probe, raw in web_strings(repo):
        if probe in native:
            status = "ok"
        elif norm(probe) in native_norm:
            status = "near"
        else:
            status = "missing"
        if status != "ok":
            hit = next((k for k in known if fnmatch.fnmatch(path, k[0]) and norm(k[1]) == norm(probe)), None)
            if hit:
                used.add(hit)
                status = "known"
        rows.append((status, path, line, kind, probe, raw))

    count = {s: sum(r[0] == s for r in rows) for s in ("ok", "near", "missing", "known")}
    stale = [k for k in known if k not in used]
    out.parent.mkdir(parents=True, exist_ok=True)
    with out.open("w") as f:
        f.write(
            f"# Web strings not in the native app\n\n{len(rows)} strings: {count['ok']} found, {count['near']} near "
            f"(quotes, case or ellipsis differ), {count['missing']} missing, {count['known']} known "
            "(scripts/parity-strings-known.txt).\n\n"
            "Each line: the web file's line, the kind of text, and the string looked for (for a known line: "
            "`path: string`).\n"
        )
        for title, status in (("Missing", "missing"), ("Near", "near")):
            f.write(f"\n## {title}\n")
            last = None
            for s, path, line, kind, probe, raw in rows:
                if s != status:
                    continue
                if path != last:
                    f.write(f"\n### {path}\n\n")
                    last = path
                shown = raw if len(raw) <= 160 else raw[:157] + "..."
                f.write(f"- {line} `{kind}`: {probe!r}" + (f" (in {shown!r})" if shown != probe else "") + "\n")
        if stale:
            f.write("\n## Stale known lines\n\n" + "".join(f"- `{w}: {s}`\n" for w, s in stale))
    print(
        f"{len(rows)} strings: {count['ok']} found, {count['near']} near, {count['missing']} missing, "
        f"{count['known']} known, {len(stale)} stale known lines -> {out}"
    )


def self_check() -> None:
    assert literal("`Pushed ${a}, bottom first`", 0)[1] == ["Pushed ", ", bottom first"]
    t = "`${e ? `${e} ` : ''}Its token is deleted.` x"
    assert statics(literal(t, 0)[1]) == ["Its token is deleted"]
    assert literal("'it\\'s' x", 0)[0] == "it\\'s"
    assert statics(literal("'it\\'s' x", 0)[1]) == ["it's"]
    assert norm("Can’t  open…") == "can't open..."
    assert looks_textual("Close the window")
    assert not looks_textual("tab-bar.btn") and not looks_textual("camelCase") and not looks_textual("http://x")
    assert skip_file(Path("ui/src/forge/testMrs.ts")) and skip_file(Path("ui/src/a/B.test.tsx"))
    assert not skip_file(Path("ui/src/forge/MrView.tsx"))
    print("parity-strings: self-check ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-check"]:
        self_check()
    else:
        root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent
        run(root, Path(sys.argv[2]) if len(sys.argv) > 2 else root / "target/parity-strings.md")
