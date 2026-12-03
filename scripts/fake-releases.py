#!/usr/bin/env python3
"""A fake GitHub for GitVolt's update check, on 127.0.0.1 only (scripts/test-update.sh, scripts/test-macos-upgrade.sh).

Usage: fake-releases.py <port> <dir> <tag>
Serves the releases of GitVoltApp/gitvolt where the app looks with GITVOLT_TEST_FORGE=http://127.0.0.1:<port>
(crates/gitvolt-gpui/src/updates.rs, `release_source`): one fictional release, <tag>, whose assets are the files in <dir>
(the package and its SHA256SUMS):
  GET /github/repos/GitVoltApp/gitvolt/releases                                   the API's list
  GET /github-releases/GitVoltApp/gitvolt/releases/download/<tag>/<name>          an asset
Every request is logged to stdout.
"""
import http.server
import json
import os
import sys

REPO = "GitVoltApp/gitvolt"


def main():
    port, folder, tag = int(sys.argv[1]), sys.argv[2], sys.argv[3]
    base = f"http://127.0.0.1:{port}"
    names = sorted(os.listdir(folder))
    release = {
        "tag_name": tag,
        "name": f"GitVolt {tag.lstrip('v')}",
        "body": "A **fictional** release for the update test.",
        "draft": False,
        "prerelease": False,
        "html_url": f"{base}/github-web/{REPO}/releases/tag/{tag}",
        "published_at": "2026-12-03T10:00:00Z",
        "assets": [
            {
                "name": n,
                "size": os.path.getsize(os.path.join(folder, n)),
                "browser_download_url": f"{base}/github-releases/{REPO}/releases/download/{tag}/{n}",
            }
            for n in names
        ],
    }
    download = f"/github-releases/{REPO}/releases/download/{tag}/"

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path == f"/github/repos/{REPO}/releases":
                body = json.dumps([release]).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif path.startswith(download) and path[len(download):] in names:
                file = os.path.join(folder, path[len(download):])
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Length", str(os.path.getsize(file)))
                self.end_headers()
                with open(file, "rb") as f:
                    while chunk := f.read(1 << 20):
                        self.wfile.write(chunk)
            else:
                self.send_error(404)

        def log_message(self, fmt, *args):
            print(f"fake-releases: {self.command} {self.path} -> {args[1] if len(args) > 1 else ''}", flush=True)

    http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()


if __name__ == "__main__":
    main()
