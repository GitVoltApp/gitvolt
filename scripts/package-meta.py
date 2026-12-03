#!/usr/bin/env python3
"""The Linux packages' generated metadata, written by `just package` before the build.

Subcommands (errors go to stderr with exit status 2):
  metainfo <template> <CHANGELOG.md> <out>  the AppStream metainfo: the template with its
                                            <releases/> filled from the changelog's dated
                                            "## [<version>] - <YYYY-MM-DD>" sections (newest
                                            first, version and date) and @TAG@ replaced by the
                                            newest one's tag (v<version>), which pins the
                                            screenshot's URL to a release
  copyright <LICENSE> <out>                 /usr/share/doc/gitvolt/copyright in Debian's
                                            machine-readable format (DEP-5), with LICENSE's text
"""
import re
import sys
from xml.sax.saxutils import quoteattr

REPO = "https://github.com/GitVoltApp/gitvolt"
RELEASE = re.compile(r"## \[(\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?)\] - (\d{4}-\d{2}-\d{2})\s*")


class Fail(Exception):
    pass


def read(path):
    try:
        with open(path, encoding="utf-8") as f:
            return f.read()
    except OSError as e:
        raise Fail(f"can't read {path}: {e.strerror}")


def write(path, text):
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def releases(changelog):
    found = [m.groups() for line in changelog.split("\n") if (m := RELEASE.fullmatch(line))]
    if not found:
        raise Fail('the changelog has no dated "## [<version>] - <YYYY-MM-DD>" section')
    return found


def metainfo(template, changelog):
    rels = releases(changelog)
    if template.count("<releases/>") != 1 or "@TAG@" not in template:
        raise Fail("the template needs one <releases/> and a @TAG@")
    items = "".join(f"\n    <release version={quoteattr(v)} date={quoteattr(d)}/>" for v, d in rels)
    return template.replace("<releases/>", f"<releases>{items}\n  </releases>").replace("@TAG@", f"v{rels[0][0]}")


def mit(license_text):
    """LICENSE's copyright holder line and its text as a DEP-5 license paragraph's body."""
    m = re.search(r"^Copyright \(c\) (.+)$", license_text, re.M)
    if not license_text.startswith("MIT License") or not m:
        raise Fail("LICENSE isn't the MIT license with a 'Copyright (c) <year> <holder>' line")
    body = license_text.split(m.group(0), 1)[1].strip("\n")
    return m.group(1), "\n".join(f" {line}" if line.strip() else " ." for line in body.split("\n"))


def copyright(license_text):
    holder, text = mit(license_text)
    return f"""Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: GitVolt
Upstream-Contact: {REPO}/issues
Source: {REPO}
Comment: The binary also contains Rust crates (Zed's GPUI among them) and data from npm packages
 (grammars, editor themes, icons, the editor font, emoji) under their own licenses; each one,
 with its copyright lines and license text, is listed in THIRD-PARTY-NOTICES-rust.txt and
 THIRD-PARTY-NOTICES-assets.txt in this directory.

Files: *
Copyright: {holder}
License: MIT

License: MIT
{text}
"""


def main(argv):
    cmd, args = (argv[1], argv[2:]) if len(argv) > 1 else ("", [])
    if cmd == "metainfo" and len(args) == 3:
        write(args[2], metainfo(read(args[0]), read(args[1])))
    elif cmd == "copyright" and len(args) == 2:
        write(args[1], copyright(read(args[0])))
    else:
        raise Fail(__doc__.split("Subcommands")[1])


if __name__ == "__main__":
    try:
        main(sys.argv)
    except Fail as e:
        print(f"package-meta: {e}", file=sys.stderr)
        sys.exit(2)
