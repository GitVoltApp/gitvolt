//! "Open old/new preview in browser" on an HTML diff: a stored version of the page is the core's read-only copy in the open
//! cache (`open_copy`), and the files it uses by relative URL go beside it, read from the same revision at their paths in
//! the repository, so the browser shows it as the web's rendered view does (`diff/htmlAssets.ts`, `diff/pageDoc.ts`): the
//! same references, resolved by the same rules (`resolveRepoPath`), within its count and size. A working-tree page opens in
//! place, its files already beside it. Only the repository is read: never an `http(s):`, `file:` or other URL, a path from
//! the file system's root, or one that climbs above the repository's.

use crate::backend::Backends;
use crate::md::safe::{find_ci, read_tag};
use gitvolt_core::api::{Reply, Request};
use gitvolt_core::payload::BlobSource;
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::LazyLock;

/// The web's `MAX_PAGE_ASSETS` and `MAX_PAGE_ASSET_BYTES`: past them, the rest are left out.
pub(crate) const MAX_PAGE_ASSETS: usize = 32;
pub(crate) const MAX_PAGE_ASSET_BYTES: usize = 8 * 1024 * 1024;

/// Elements and their attributes that load a single file (`URL_ATTRS`).
const URL_ATTRS: &[(&str, &str)] = &[
    ("script", "src"),
    ("img", "src"),
    ("source", "src"),
    ("video", "src"),
    ("video", "poster"),
    ("audio", "src"),
    ("track", "src"),
    ("iframe", "src"),
    ("frame", "src"),
    ("embed", "src"),
    ("object", "data"),
    ("input", "src"),
];
/// What the HTML parser reads as text up to its end tag: no tags in it.
const RAW_TEXT: &[&str] = &["script", "style", "xmp", "iframe", "noembed", "noframes", "textarea", "title"];

/// `<link rel>`s that fetch a file for the page (`LINK_FETCHES`).
static LINK_FETCHES: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)\b(stylesheet|icon|preload|modulepreload|manifest|apple-touch-icon)\b").expect("a pattern")
});
/// The `<script type>`s a browser runs (`RUNS`); none, or an empty one, runs too. Any other holds data.
static RUNS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^(module|(application|text)/(x-)?(ecmascript|javascript)|text/javascript1\.[0-5]|text/(jscript|livescript))$").expect("a pattern")
});
/// CSS's `url(…)` and `@import "…"` (`CSS_URL`; Rust's patterns have no back-references, so each quote is its own branch).
static CSS_URL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(?i)url\(\s*"([^"]+)"\s*\)|url\(\s*'([^']+)'\s*\)|url\(\s*([^'")\s]+)\s*\)|@import\s+"([^"]+)"|@import\s+'([^']+)'"#).expect("a pattern")
});
static SCHEME: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?i)^[a-z][a-z0-9+.-]*:").expect("a pattern"));

/// The files a stylesheet names, as written.
pub(crate) fn css_refs(css: &str) -> Vec<String> {
    CSS_URL
        .captures_iter(css)
        .filter_map(|c| c.iter().skip(1).flatten().next().map(|m| m.as_str().to_string()))
        .collect()
}

/// Every file URL a page names, as written, in document order (`fileUrls`): scripts', stylesheets', images' (with
/// `srcset`), media's, frames', SVG's `<image>` and `<use>`, and its CSS's, in `<style>` and `style=""`.
pub(crate) fn page_refs(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = html[i..].find('<').map(|a| i + a) {
        let rest = &html[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            i = comment.find("-->").map_or(html.len(), |e| at + 4 + e + 3);
            continue;
        }
        if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            i = at + 1;
            continue;
        }
        let (tag, attrs, _, end) = read_tag(html, at + 1);
        i = end.max(at + 1);
        let get = |name: &str| attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        let code = tag != "script"
            || RUNS.is_match(get("type").and_then(|t| t.split(';').next()).unwrap_or("").trim())
            || get("type").is_none_or(|t| t.trim().is_empty());
        for (t, a) in URL_ATTRS {
            if *t == tag
                && code
                && let Some(v) = get(a)
            {
                out.push(v.to_string());
            }
        }
        if tag == "image" || tag == "use" {
            out.extend(get("href").or(get("xlink:href")).map(str::to_string));
        }
        if tag == "link" && LINK_FETCHES.is_match(get("rel").unwrap_or("")) {
            out.extend(get("href").map(str::to_string));
        }
        if (tag == "img" || tag == "source")
            && let Some(set) = get("srcset")
        {
            out.extend(set.split(',').filter_map(|s| s.split_whitespace().next()).map(str::to_string));
        }
        if let Some(style) = get("style") {
            out.extend(css_refs(style));
        }
        if RAW_TEXT.contains(&tag.as_str()) {
            let close = find_ci(&html[i..], &format!("</{tag}")).map_or(html.len(), |e| i + e);
            if tag == "style" {
                out.extend(css_refs(&html[i..close]));
            }
            i = close;
        }
    }
    out
}

/// `%XX`s decoded, as `decodeURIComponent`; `None` for a malformed one or bytes that aren't UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The repository path `href` names from the file `from` (`resolveRepoPath`), for a relative reference only: `None` for
/// a fragment, a URL with a scheme (`https:`, `file:`, `data:`, `C:`), a protocol-relative or a root one (`//host`,
/// `/style.css`: the browser would read those from the network or the file system's root), a malformed escape, or a
/// path that climbs above the repository.
pub(crate) fn resolve(from: &str, href: &str) -> Option<String> {
    let u = href.trim();
    if u.is_empty() || u.starts_with(['#', '/', '\\']) || SCHEME.is_match(u) {
        return None;
    }
    let path = u.split(['?', '#']).next().unwrap_or("");
    let mut out: Vec<String> = from.split('/').filter(|s| !s.is_empty() && *s != ".").map(str::to_string).collect();
    out.pop();
    for raw in path.split('/') {
        let seg = percent_decode(raw)?;
        if seg.contains(['/', '\\', '\0']) {
            return None;
        }
        match seg.as_str() {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            _ => out.push(seg),
        }
    }
    (!out.is_empty()).then(|| out.join("/"))
}

/// The core's open cache, as `main.rs` gives it to the `Api`.
pub(crate) fn open_cache() -> Option<std::path::PathBuf> {
    gitvolt_core::paths::cache_base().map(|c| c.join(crate::APP_DIR).join("open"))
}

fn is_css(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("css"))
}

/// The folder in the open cache the core writes a stored version of a file to (`open_copy::write_copy`'s key): its
/// object's or commit's id, cut to 12 hex digits. `None` for a side that isn't stored.
pub(crate) fn copy_key(side: &BlobSource) -> Option<String> {
    let id = match side {
        BlobSource::Object { oid } => oid,
        BlobSource::AtCommit { commit } => commit,
        _ => return None,
    };
    (id.len() >= 12 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id[..12].to_ascii_lowercase())
}

/// The relative files of the page `html`, at `page` in the repository, read from `revision` and written beside the page's
/// copy (`<cache>/<key>/<their paths>`, read-only, as the copy is): stylesheets' own files too, each once, the page never
/// over itself, up to the web's count and bytes. A file that isn't there, or can't be read, is skipped. Returns the paths
/// written.
pub(crate) async fn export_assets(
    api: &Backends,
    repo: u32,
    page: &str,
    html: &str,
    revision: &BlobSource,
    cache: &Path,
    key: &str,
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::from([page.to_string()]);
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut want = |from: &str, refs: Vec<String>, queue: &mut VecDeque<String>| {
        for r in refs {
            if let Some(p) = resolve(from, &r)
                && seen.insert(p.clone())
            {
                queue.push_back(p);
            }
        }
    };
    want(page, page_refs(html), &mut queue);
    let (mut written, mut bytes) = (Vec::new(), 0);
    while let Some(path) = queue.pop_front() {
        if written.len() >= MAX_PAGE_ASSETS {
            break;
        }
        let Ok(Reply::Bytes(data)) =
            api.call(Request::BlobBytes { repo, path: path.clone(), side: revision.clone() }).await
        else {
            continue;
        };
        if bytes + data.len() > MAX_PAGE_ASSET_BYTES {
            break;
        }
        if is_css(&path) {
            want(&path, css_refs(&String::from_utf8_lossy(&data)), &mut queue);
        }
        let (cache, key, at) = (cache.to_path_buf(), key.to_string(), path.clone());
        let len = data.len();
        let done =
            tokio::task::spawn_blocking(move || gitvolt_core::open_copy::write_copy(&cache, &key, &at, &data)).await;
        if matches!(done, Ok(Ok(_))) {
            bytes += len;
            written.push(path);
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_page_names_its_files_as_the_web_reads_them() {
        let html = r#"<!DOCTYPE html><html><head>
<link rel="stylesheet" href="style.css"><link rel="icon" href="img/icon.png"><link rel="canonical" href="other.html">
<script src="app.js"></script><script type="application/json" src="data.json"></script>
<style>body { background: url('img/bg.png') } @import "print.css";</style>
<!-- <img src="commented.png"> -->
</head><body>
<img src="img/a.png" srcset="img/a-2x.png 2x, img/a-3x.png 3x"><picture><source srcset="img/b.webp"></picture>
<video src="media/demo.webm" poster="media/poster.jpg"><track src="media/subs.vtt"></video>
<div style="background-image: url(img/tile.png)"></div><svg><use href="icons.svg#x"/></svg>
<script>document.write('<img src="from-script.png">')</script>
<a href="next.html">Next</a>
</body></html>"#;
        assert_eq!(
            page_refs(html),
            [
                "style.css",
                "img/icon.png",
                "app.js",
                "img/bg.png",
                "print.css",
                "img/a.png",
                "img/a-2x.png",
                "img/a-3x.png",
                "img/b.webp",
                "media/demo.webm",
                "media/poster.jpg",
                "media/subs.vtt",
                "img/tile.png",
                "icons.svg#x"
            ],
            "a link's target, a data script, a comment's and a script's text aren't files it loads"
        );
        assert_eq!(
            css_refs(r#"@import 'base.css'; a { b: url("f/x.woff2") } c { d: url( y.png ) }"#),
            ["base.css", "f/x.woff2", "y.png"]
        );
    }

    #[test]
    fn only_paths_inside_the_repository_resolve() {
        assert_eq!(resolve("site/index.html", "style.css").as_deref(), Some("site/style.css"));
        assert_eq!(resolve("site/index.html", "./img/a%20b.png?v=2#top").as_deref(), Some("site/img/a b.png"));
        assert_eq!(resolve("site/pages/a.html", "../../shared/x.css").as_deref(), Some("shared/x.css"));
        for out in ["../../x.css", "../../../etc/passwd"] {
            assert_eq!(resolve("site/index.html", out), None, "{out} climbs above the repository");
        }
        for not_relative in [
            "https://cdn.example.com/x.css",
            "//cdn.example.com/x.css",
            "/style.css",
            "file:///etc/passwd",
            "data:image/png;base64,AA",
            "C:/x.css",
            "#top",
            "",
            "a%2Fb.css",
            "a%zz.css",
            "\\\\host\\share",
        ] {
            assert_eq!(resolve("site/index.html", not_relative), None, "{not_relative:?}");
        }
    }

    #[test]
    fn a_copys_folder_is_its_stored_ids() {
        assert_eq!(
            copy_key(&BlobSource::Object { oid: "ABCDEF0123456789".repeat(3) }).as_deref(),
            Some("abcdef012345")
        );
        assert_eq!(copy_key(&BlobSource::AtCommit { commit: "c".repeat(40) }).as_deref(), Some("cccccccccccc"));
        assert_eq!(copy_key(&BlobSource::Worktree { worktree: "/w".into() }), None);
        assert_eq!(copy_key(&BlobSource::Object { oid: "../x".into() }), None);
    }

    /// The old version of a page, its stylesheet changed since: the files written are that revision's, at their paths,
    /// the stylesheet's own font too; nothing above the repository, nothing remote.
    #[test]
    fn a_stored_page_takes_its_revisions_files_along() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let fx = crate::write::testing::Fixture::new().await;
            fx.write("site/index.html", "<link rel=stylesheet href=\"css/style.css\"><img src=\"../logo.png\"><img src=\"https://cdn.example.com/a.png\"><img src=\"/abs.png\"><img src=\"missing.png\">");
            fx.write("site/css/style.css", "@import 'base.css'; body { font-family: F; src: url(../fonts/f.woff2) }");
            fx.write("site/css/base.css", "p { color: teal }");
            fx.write("site/fonts/f.woff2", "font v1");
            fx.write("logo.png", "logo v1");
            fx.git(&["add", "."]);
            fx.git(&["commit", "-qm", "Page"]);
            let old = fx.git(&["rev-parse", "HEAD"]);
            fx.write("site/css/style.css", "body { color: red }");
            fx.write("logo.png", "logo v2");
            fx.git(&["commit", "-qam", "Restyle"]);
            let cache = fx.root.join("open");
            let html = fx.read("site/index.html");
            let key = copy_key(&BlobSource::AtCommit { commit: old.clone() }).unwrap();
            let mut written = export_assets(&fx.backends(), fx.repo, "site/index.html", &html, &BlobSource::AtCommit { commit: old }, &cache, &key).await;
            written.sort();
            assert_eq!(written, ["logo.png", "site/css/base.css", "site/css/style.css", "site/fonts/f.woff2"]);
            let at = |p: &str| std::fs::read_to_string(cache.join(&key).join(p)).unwrap();
            assert!(at("site/css/style.css").contains("../fonts/f.woff2"), "the old stylesheet, not the new one");
            assert_eq!((at("logo.png").as_str(), at("site/fonts/f.woff2").as_str()), ("logo v1", "font v1"));
            assert!(!cache.join(&key).join("site/index.html").exists(), "the page is the core's to write");
        });
    }
}
