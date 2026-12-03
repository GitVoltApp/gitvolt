//! Orbital's text corpus, in this format:
//!
//! ```text
//! A corpus file holds one or more repository files:
//!
//!   #file <path in the Orbital repository>
//!
//! then that file's blocks. A block starts with a directive line and runs to the next directive or
//! #file line (trailing blank lines dropped):
//!
//!   #header v<N> @<feature> ["<message>"]                       a Rust file's module doc and `use`s
//!   #const <NAME> v<N> @<feature> ["<message>"] [!removed]      one `pub const NAME: T = <number>;`
//!   #item <name> v<N> @<feature> "<message>" [!removed]         a fn, struct, enum, impl or trait
//!   #test <name> v<N> @<feature> "<message>" [!removed]         a #[test] fn (rendered inside mod tests)
//!   #whole v<N> @<feature> "<message>" [!removed]               a whole non-Rust file (one per file)
//!
//! - Directive lines start with exactly `#file `, `#header `, `#const `, `#item `, `#test ` or
//!   `#whole `; `#[test]`, `#![…]`, Markdown `# Heading` and YAML comments never match. A line
//!   starting with `#;` is a corpus comment.
//! - Versions of a block are numbered from 1 with no gaps and written together, in order.
//! - `@feature` is a slug from features.txt: the branch that brings this version in.
//! - Messages are commit subjects in the house style (sentence case, no trailing period, at most 72
//!   characters, no `feat:` prefixes); `\n` makes a line break (`\n\n` before a body), `\"` a quote.
//!   `#header` and `#const` may omit theirs: they ride in the next messaged step of the same
//!   feature in the same file (or the previous one).
//! - A Rust file renders as: the header; its constants, one after another; each item, separated by
//!   a blank line; then `#[cfg(test)] mod tests { use super::*; … }` holding the tests, indented by
//!   the renderer. Write items unindented, exactly as rustfmt (edition 2024, default settings) would.
//! - A `#const` block is optional doc comment lines plus one `pub const NAME: T = <literal>;` line
//!   whose literal is a plain number (`42`, `12.5`, `1_500`; no exponent, no suffix): tuning commits
//!   change it.
//! - `!removed` takes the block out of the file at that version.
//! - Only made-up names; no URLs except https://gitlab.example.com/… and https://orbital.example.com/…;
//!   emails only @example.com.
//! ```
//!
//! [`parse`] holds corpus files to that strictly (every error names the corpus file and line), and
//! the guards in this module's tests check the whole corpus for the house style, made-up hosts and
//! emails, the roadmap's order, versions that change nothing, and rustfmt.

use crate::media::rng::Rng;
use std::collections::BTreeMap;

pub const FEATURES: &str = include_str!("corpus/features.txt");
pub const MESSAGES: &str = include_str!("corpus/messages.txt");
/// Every corpus file, in the order a feature's steps are taken: core, render, game, shaders,
/// docs, data, and the special branches' own files.
pub const SOURCES: &[(&str, &str)] = &[
    ("core/lib.txt", include_str!("corpus/core/lib.txt")),
    ("core/math.txt", include_str!("corpus/core/math.txt")),
    ("core/body.txt", include_str!("corpus/core/body.txt")),
    ("core/physics.txt", include_str!("corpus/core/physics.txt")),
    ("core/orbit.txt", include_str!("corpus/core/orbit.txt")),
    ("core/time.txt", include_str!("corpus/core/time.txt")),
    ("core/rng.txt", include_str!("corpus/core/rng.txt")),
    ("core/world.txt", include_str!("corpus/core/world.txt")),
    ("core/systems.txt", include_str!("corpus/core/systems.txt")),
    ("core/error.txt", include_str!("corpus/core/error.txt")),
    ("core/cargo.txt", include_str!("corpus/core/cargo.txt")),
    ("core/ship.txt", include_str!("corpus/core/ship.txt")),
    ("core/economy.txt", include_str!("corpus/core/economy.txt")),
    ("core/station.txt", include_str!("corpus/core/station.txt")),
    ("core/contracts.txt", include_str!("corpus/core/contracts.txt")),
    ("core/level.txt", include_str!("corpus/core/level.txt")),
    ("core/save.txt", include_str!("corpus/core/save.txt")),
    ("render/lib.txt", include_str!("corpus/render/lib.txt")),
    ("render/renderer.txt", include_str!("corpus/render/renderer.txt")),
    ("render/painter.txt", include_str!("corpus/render/painter.txt")),
    ("render/camera.txt", include_str!("corpus/render/camera.txt")),
    ("render/atlas.txt", include_str!("corpus/render/atlas.txt")),
    ("render/sprite_batch.txt", include_str!("corpus/render/sprite_batch.txt")),
    ("render/text.txt", include_str!("corpus/render/text.txt")),
    ("render/starfield.txt", include_str!("corpus/render/starfield.txt")),
    ("render/trails.txt", include_str!("corpus/render/trails.txt")),
    ("render/bloom.txt", include_str!("corpus/render/bloom.txt")),
    ("render/debug_draw.txt", include_str!("corpus/render/debug_draw.txt")),
    ("render/panels.txt", include_str!("corpus/render/panels.txt")),
    ("render/shaders.txt", include_str!("corpus/render/shaders.txt")),
    ("game/main.txt", include_str!("corpus/game/main.txt")),
    ("game/app.txt", include_str!("corpus/game/app.txt")),
    ("game/input.txt", include_str!("corpus/game/input.txt")),
    ("game/flight.txt", include_str!("corpus/game/flight.txt")),
    ("game/menu.txt", include_str!("corpus/game/menu.txt")),
    ("game/docked.txt", include_str!("corpus/game/docked.txt")),
    ("game/map_view.txt", include_str!("corpus/game/map_view.txt")),
    ("game/settings.txt", include_str!("corpus/game/settings.txt")),
    ("game/save_slots.txt", include_str!("corpus/game/save_slots.txt")),
    ("game/hud.txt", include_str!("corpus/game/hud.txt")),
    ("game/audio.txt", include_str!("corpus/game/audio.txt")),
    ("game/contracts_ui.txt", include_str!("corpus/game/contracts_ui.txt")),
    ("game/trade_screen.txt", include_str!("corpus/game/trade_screen.txt")),
    ("game/mods.txt", include_str!("corpus/game/mods.txt")),
    ("game/strings.txt", include_str!("corpus/game/strings.txt")),
    ("game/net.txt", include_str!("corpus/game/net.txt")),
    ("game/lobby.txt", include_str!("corpus/game/lobby.txt")),
    ("game/autopilot.txt", include_str!("corpus/game/autopilot.txt")),
    ("game/station_ui.txt", include_str!("corpus/game/station_ui.txt")),
    ("game/trade_routes.txt", include_str!("corpus/game/trade_routes.txt")),
    ("game/wormhole.txt", include_str!("corpus/game/wormhole.txt")),
    ("docs.txt", include_str!("corpus/docs.txt")),
    ("devlog.txt", include_str!("corpus/devlog.txt")),
    ("press.txt", include_str!("corpus/press.txt")),
    ("tooling.txt", include_str!("corpus/tooling.txt")),
    ("data.txt", include_str!("corpus/data.txt")),
    ("game/specials.txt", include_str!("corpus/game/specials.txt")),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Header,
    Const,
    Item,
    Test,
    Whole,
}

impl Kind {
    fn directive(self) -> &'static str {
        match self {
            Kind::Header => "#header",
            Kind::Const => "#const",
            Kind::Item => "#item",
            Kind::Test => "#test",
            Kind::Whole => "#whole",
        }
    }

    fn usage(self) -> &'static str {
        match self {
            Kind::Header => "#header v<N> @<feature> [\"<message>\"]",
            Kind::Const => "#const <NAME> v<N> @<feature> [\"<message>\"] [!removed]",
            Kind::Item => "#item <name> v<N> @<feature> \"<message>\" [!removed]",
            Kind::Test => "#test <name> v<N> @<feature> \"<message>\" [!removed]",
            Kind::Whole => "#whole v<N> @<feature> \"<message>\" [!removed]",
        }
    }

    fn named(self) -> bool {
        matches!(self, Kind::Const | Kind::Item | Kind::Test)
    }

    /// Items, tests and whole files are steps of their own; headers and constants ride along.
    fn messaged(self) -> bool {
        matches!(self, Kind::Item | Kind::Test | Kind::Whole)
    }
}

const KINDS: [Kind; 5] = [Kind::Header, Kind::Const, Kind::Item, Kind::Test, Kind::Whole];

#[derive(Clone, Debug)]
pub struct Version {
    pub n: u16,
    pub feature: String,
    pub message: Option<String>,
    pub removed: bool,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub kind: Kind,
    pub name: String,
    pub versions: Vec<Version>,
}

impl Block {
    pub fn key(&self, path: &str) -> String {
        match self.kind {
            Kind::Whole => path.to_string(),
            Kind::Header => format!("{path}#header"),
            Kind::Const => format!("{path}#const:{}", self.name),
            Kind::Item => format!("{path}#item:{}", self.name),
            Kind::Test => format!("{path}#test:{}", self.name),
        }
    }

    /// `#item greet`, `#header`: how errors name the block.
    fn label(&self) -> String {
        label(self.kind, &self.name)
    }
}

fn label(kind: Kind, name: &str) -> String {
    if name.is_empty() { kind.directive().to_string() } else { format!("{} {name}", kind.directive()) }
}

#[derive(Clone, Debug)]
pub struct File {
    pub path: String,
    pub source: &'static str,
    pub blocks: Vec<Block>,
}

impl File {
    pub fn is_whole(&self) -> bool {
        self.blocks.first().is_some_and(|b| b.kind == Kind::Whole)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tagged {
    pub file: usize,
    pub block: usize,
    pub version: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Corpus {
    pub files: Vec<File>,
}

struct Directive {
    name: String,
    version: u16,
    feature: String,
    message: Option<String>,
    removed: bool,
}

/// Splits a directive's arguments into words and `"quoted"` messages (the flag says which).
fn tokens(rest: &str) -> Result<Vec<(String, bool)>, String> {
    let mut tokens = Vec::new();
    let mut chars = rest.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == ' ' {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut s = String::new();
            loop {
                match chars.next() {
                    Some('\\') => match chars.next() {
                        Some('n') => s.push('\n'),
                        Some('"') => s.push('"'),
                        Some('\\') => s.push('\\'),
                        other => {
                            let other = other.map(String::from).unwrap_or_default();
                            return Err(format!("bad escape \\{other} in the message (use \\n, \\\" or \\\\)"));
                        }
                    },
                    Some('"') => break,
                    Some(ch) => s.push(ch),
                    None => return Err("the message has no closing quote".into()),
                }
            }
            tokens.push((s, true));
        } else {
            let mut s = String::new();
            while let Some(&ch) = chars.peek().filter(|&&ch| ch != ' ') {
                s.push(ch);
                chars.next();
            }
            tokens.push((s, false));
        }
    }
    Ok(tokens)
}

fn is_ident(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_slug(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn parse_directive(kind: Kind, rest: &str) -> Result<Directive, String> {
    let mut it = tokens(rest)?.into_iter();
    let mut word = |what: &str| match it.next() {
        Some((t, false)) => Ok(t),
        Some((t, true)) => Err(format!("expected {what}, found the message {t:?}")),
        None => Err(format!("missing {what}")),
    };
    let name = if kind.named() { word("the block's name")? } else { String::new() };
    if kind == Kind::Const
        && !(name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
    {
        return Err(format!("`{name}` isn't an UPPER_CASE constant name"));
    }
    if matches!(kind, Kind::Item | Kind::Test) && !is_ident(&name) {
        return Err(format!("`{name}` isn't a Rust identifier"));
    }
    let v = word("v<N>")?;
    let version: u16 =
        v.strip_prefix('v').and_then(|n| n.parse().ok()).ok_or_else(|| format!("expected v<N>, found `{v}`"))?;
    if version == 0 {
        return Err("versions are numbered from v1".into());
    }
    let f = word("@<feature>")?;
    let feature = f.strip_prefix('@').ok_or_else(|| format!("expected @<feature>, found `{f}`"))?;
    if !is_slug(feature) {
        return Err(format!("`@{feature}` isn't a feature slug (lowercase letters, digits and dashes)"));
    }
    let (mut message, mut removed) = (None, false);
    for (t, quoted) in it {
        match (quoted, t.as_str()) {
            (true, _) if message.is_none() => message = Some(t),
            (false, "!removed") if !removed => removed = true,
            _ => return Err(format!("unexpected {t:?}")),
        }
    }
    if message.is_none() && kind.messaged() {
        return Err("items, tests and whole files need a message".into());
    }
    if let Some(m) = &message {
        if m.trim().is_empty() {
            return Err("an empty message".into());
        }
        if m.split_once('\n').is_some_and(|(_, body)| !body.starts_with('\n')) {
            return Err("a message's body follows a blank line: write \\n\\n after the subject".into());
        }
    }
    if removed && kind == Kind::Header {
        return Err("a #header can't be !removed: a Rust file renders from its header".into());
    }
    Ok(Directive { name, version, feature: feature.to_string(), message, removed })
}

/// The directive a line starts, if any: `#item` alone counts (and fails with its usage).
fn directive(line: &str) -> Option<(Kind, &str)> {
    KINDS.into_iter().find_map(|kind| {
        let rest = line.strip_prefix(kind.directive())?;
        (rest.is_empty() || rest.starts_with(' ')).then_some((kind, rest))
    })
}

/// A misspelt directive (`#iten a v1 @x`) would otherwise become text of the block above it.
fn unknown_directive(line: &str) -> Option<&str> {
    let words: Vec<&str> = line.split(' ').collect();
    let kw = words[0].strip_prefix('#')?;
    let looks = !kw.is_empty() && kw.bytes().all(|b| b.is_ascii_lowercase());
    let versioned = words.windows(2).any(|w| {
        w[0].strip_prefix('v').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            && w[1].starts_with('@')
    });
    (looks && versioned).then_some(words[0])
}

/// A plain Rust number: `42`, `-0.25`, `1_500`, `12.5`; no exponent, no suffix.
fn plain_number(lit: &str) -> bool {
    let s = lit.strip_prefix('-').unwrap_or(lit);
    let digits_ok = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_digit())
            && part.ends_with(|c: char| c.is_ascii_digit())
            && part.bytes().all(|b| b.is_ascii_digit() || b == b'_')
            && !part.contains("__")
    };
    match s.split_once('.') {
        Some((int, frac)) => digits_ok(int) && digits_ok(frac),
        None => digits_ok(s),
    }
}

/// What a finished version's text must be, by kind. Errors point at its directive.
fn check_text(block: &Block, v: &Version) -> Result<(), String> {
    let what = format!("{} v{}", block.label(), v.n);
    if v.removed {
        return Ok(());
    }
    if v.text.is_empty() && block.kind != Kind::Whole {
        return Err(format!("{what} has no text (only a !removed version or a #whole file is empty)"));
    }
    match block.kind {
        Kind::Const => {
            let name = &block.name;
            let shape = || {
                format!(
                    "a #const {name} block is `///` doc comment lines and then one `pub const {name}: T = <number>;` line \
                     (arrays, expressions and typed constants like `Color` go in an #item)"
                )
            };
            let lines: Vec<&str> = v.text.lines().collect();
            let (last, docs) = lines.split_last().expect("not empty");
            if !docs.iter().all(|l| l.starts_with("///"))
                || !last.starts_with(&format!("pub const {name}: "))
                || !last.ends_with(';')
            {
                return Err(shape());
            }
            let lit = literal_of(last).ok_or_else(shape)?;
            if !plain_number(lit) {
                return Err(format!(
                    "{name}'s `{lit}` isn't a plain number (like 42, 12.5 or 1_500; no exponent, no suffix): \
                     arrays, expressions and typed constants like `Color` go in an #item"
                ));
            }
        }
        Kind::Test => {
            let name = &block.name;
            if !v.text.lines().any(|l| l == "#[test]") || !v.text.contains(&format!("fn {name}(")) {
                return Err(format!(
                    "a #test {name} block is a `#[test]` fn: it needs a `#[test]` line and `fn {name}(`"
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Where the parser is: the open version (file, block, its directive's line) and each file's
/// `#file` line.
struct Parser {
    name: &'static str,
    files: Vec<File>,
    file_lines: Vec<usize>,
    open: Option<(usize, usize, usize)>,
}

type Located = (usize, String);

impl Parser {
    /// Finishes the open version: drops trailing blank lines and checks the text.
    fn close_version(&mut self) -> Result<(), Located> {
        let Some((f, b, line)) = self.open.take() else {
            return Ok(());
        };
        let block = &mut self.files[f].blocks[b];
        let v = block.versions.last_mut().expect("an open version");
        if !v.removed && v.text.starts_with('\n') && !v.text.trim().is_empty() {
            return Err((line, format!("{} v{}'s text starts with a blank line", label(block.kind, &block.name), v.n)));
        }
        let t = v.text.trim_end();
        v.text = if t.is_empty() { String::new() } else { format!("{t}\n") };
        let block = &self.files[f].blocks[b];
        check_text(block, block.versions.last().expect("an open version")).map_err(|e| (line, e))
    }

    fn close_file(&mut self) -> Result<(), Located> {
        self.close_version()?;
        let (Some(f), Some(&line)) = (self.files.last(), self.file_lines.last()) else {
            return Ok(());
        };
        if f.blocks.is_empty() {
            return Err((line, format!("#file {} has no blocks", f.path)));
        }
        if !f.is_whole() && !f.blocks.iter().any(|b| b.kind == Kind::Header) {
            return Err((line, format!("{} has no #header (a Rust file renders from its header)", f.path)));
        }
        Ok(())
    }

    fn line(&mut self, n: usize, line: &str) -> Result<(), Located> {
        let at = |e: String| (n, e);
        if line.starts_with("#;") {
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("#file").filter(|r| r.is_empty() || r.starts_with(' ')) {
            self.close_file()?;
            let path = rest.trim();
            if path.is_empty()
                || path.starts_with('/')
                || path.contains(char::is_whitespace)
                || path.contains('\\')
                || path.split('/').any(|p| p.is_empty() || p == "." || p == "..")
            {
                return Err(at(format!("#file needs a relative path inside the repository, found {path:?}")));
            }
            if self.files.iter().any(|f| f.path == path) {
                return Err(at(format!("#file {path} twice in {}", self.name)));
            }
            self.files.push(File { path: path.to_string(), source: self.name, blocks: Vec::new() });
            self.file_lines.push(n);
            return Ok(());
        }
        if let Some((kind, rest)) = directive(line) {
            self.close_version()?;
            let d = parse_directive(kind, rest).map_err(|e| {
                let kw = kind.directive();
                at(format!(
                    "{kw}: {e} (usage: {}). A content line can't start with `{kw} ` either: \
                     for a CSS `{kw} {{` selector, use a class or `{}{kw}`",
                    kind.usage(),
                    &kw[1..]
                ))
            })?;
            let fi = self.files.len().checked_sub(1).ok_or_else(|| at("a block before any #file".into()))?;
            let file = &mut self.files[fi];
            if !file.blocks.is_empty() && (kind == Kind::Whole) != file.is_whole() {
                return Err(at("a whole file has one #whole block and nothing else".into()));
            }
            if kind != Kind::Whole && !file.path.ends_with(".rs") {
                return Err(at(format!(
                    "#header, #const, #item and #test blocks go only in a .rs file; {} takes one #whole block",
                    file.path
                )));
            }
            let what = label(kind, &d.name);
            let bi = match file.blocks.iter().position(|b| b.kind == kind && b.name == d.name) {
                Some(b) if b + 1 != file.blocks.len() => {
                    let had = file.blocks[b].versions.len();
                    return Err(at(format!(
                        "{what} v{}: versions of a block are written together, right after its v{had}",
                        d.version
                    )));
                }
                Some(b) => b,
                None => {
                    file.blocks.push(Block { kind, name: d.name.clone(), versions: Vec::new() });
                    file.blocks.len() - 1
                }
            };
            let block = &mut file.blocks[bi];
            let had = block.versions.len();
            if d.version as usize != had + 1 {
                return Err(at(format!(
                    "{what} v{} follows v{had}: versions are numbered from 1 with no gaps",
                    d.version
                )));
            }
            if d.removed && d.version == 1 {
                return Err(at(format!("{what} v1 can't be !removed: a block starts with its text")));
            }
            block.versions.push(Version {
                n: d.version,
                feature: d.feature,
                message: d.message,
                removed: d.removed,
                text: String::new(),
            });
            self.open = Some((fi, bi, n));
            return Ok(());
        }
        if let Some(kw) = unknown_directive(line) {
            return Err(at(format!(
                "unknown directive {kw} (directives are #file, #header, #const, #item, #test and #whole)"
            )));
        }
        match self.open {
            Some((f, b, _)) => {
                let v = self.files[f].blocks[b].versions.last_mut().expect("an open version");
                if v.removed && !line.trim().is_empty() {
                    return Err(at("a !removed version has no text".into()));
                }
                v.text.push_str(line);
                v.text.push('\n');
            }
            None if line.trim().is_empty() => {}
            None => {
                return Err(at("text outside a block (a block starts with a directive line)".into()));
            }
        }
        Ok(())
    }
}

/// One corpus file's repository files. Errors read `<name>:<line>: <what's wrong>`.
pub fn parse(name: &'static str, text: &str) -> Result<Vec<File>, String> {
    let mut p = Parser { name, files: Vec::new(), file_lines: Vec::new(), open: None };
    let located = |(line, e): Located| format!("{name}:{line}: {e}");
    for (i, line) in text.lines().enumerate() {
        p.line(i + 1, line).map_err(located)?;
    }
    p.close_file().map_err(located)?;
    Ok(p.files)
}

impl Corpus {
    pub fn load() -> Corpus {
        Corpus::from_sources(SOURCES).unwrap_or_else(|e| panic!("{e}"))
    }

    pub fn from_sources(sources: &[(&'static str, &str)]) -> Result<Corpus, String> {
        let mut files: Vec<File> = Vec::new();
        for (name, text) in sources {
            for f in parse(name, text)? {
                if let Some(other) = files.iter().find(|g| g.path == f.path) {
                    let line = text
                        .lines()
                        .position(|l| l.strip_prefix("#file ").map(str::trim) == Some(f.path.as_str()))
                        .map_or(0, |i| i + 1);
                    return Err(format!("{name}:{line}: {} is already in {}", f.path, other.source));
                }
                files.push(f);
            }
        }
        Ok(Corpus { files })
    }

    pub fn file(&self, path: &str) -> Option<&File> {
        self.files.iter().find(|f| f.path == path)
    }

    /// Every version tagged `@feature`, in corpus order (file, block, version).
    pub fn tagged(&self, feature: &str) -> Vec<Tagged> {
        let mut out = Vec::new();
        for (fi, f) in self.files.iter().enumerate() {
            for (bi, b) in f.blocks.iter().enumerate() {
                for (vi, v) in b.versions.iter().enumerate() {
                    if v.feature == feature {
                        out.push(Tagged { file: fi, block: bi, version: vi });
                    }
                }
            }
        }
        out
    }

    /// The file at `path` given each block key's (version, retuned literal or partial header), or
    /// None while it has no header / is removed.
    pub fn render(&self, path: &str, lookup: impl Fn(&str) -> Option<(u16, Option<String>)>) -> Option<String> {
        let file = self.file(path)?;
        let version = |b: &Block| -> Option<String> {
            let key = b.key(path);
            let (n, tuned) = lookup(&key)?;
            let v = b.versions.get((n as usize).wrapping_sub(1)).unwrap_or_else(|| panic!("{key} has no v{n}"));
            if v.removed {
                return None;
            }
            Some(match tuned {
                // On a header, the text is that version cut down to the lines its file uses so far.
                Some(text) if b.kind == Kind::Header => text,
                Some(lit) => retune(&v.text, &lit).unwrap_or_else(|| panic!("{key} v{n}: no constant to tune")),
                None => v.text.clone(),
            })
        };
        if file.is_whole() {
            return version(&file.blocks[0]);
        }
        let (mut header, mut consts, mut items, mut tests) = (None, Vec::new(), Vec::new(), Vec::new());
        for b in &file.blocks {
            let Some(text) = version(b) else { continue };
            match b.kind {
                Kind::Header => header = Some(text),
                Kind::Const => consts.push(text),
                Kind::Item => items.push(text),
                Kind::Test => tests.push(text),
                Kind::Whole => unreachable!("a Rust file has no #whole block"),
            }
        }
        let mut out = header?.trim_end().to_string();
        out.push('\n');
        if !consts.is_empty() {
            out.push('\n');
            for c in &consts {
                out.push_str(c.trim_end());
                out.push('\n');
            }
        }
        for i in &items {
            out.push('\n');
            out.push_str(i.trim_end());
            out.push('\n');
        }
        if !tests.is_empty() {
            out.push_str("\n#[cfg(test)]\nmod tests {\n    use super::*;\n");
            for t in &tests {
                out.push('\n');
                for line in t.trim_end().lines() {
                    if !line.is_empty() {
                        out.push_str("    ");
                        out.push_str(line);
                    }
                    out.push('\n');
                }
            }
            out.push_str("}\n");
        }
        Some(out)
    }
}

fn const_line(text: &str) -> Option<&str> {
    text.lines().find(|l| {
        !l.trim_start().starts_with("//") && l.contains("const ") && l.contains(" = ") && l.trim_end().ends_with(';')
    })
}

/// A `#const` block's literal: `40` in `pub const MAX: u32 = 40;`.
pub fn literal_of(text: &str) -> Option<&str> {
    let (_, rhs) = const_line(text)?.rsplit_once(" = ")?;
    Some(rhs.trim_end().trim_end_matches(';'))
}

/// The `#const` block's text with its literal replaced.
pub fn retune(text: &str, literal: &str) -> Option<String> {
    let line = const_line(text)?;
    let cut = line.rfind(" = ")? + 3;
    let tuned = format!("{}{literal};", &line[..cut]);
    Some(text.lines().map(|l| if l == line { tuned.as_str() } else { l }).map(|l| format!("{l}\n")).collect())
}

/// `12000` → `12_000`, keeping a sign.
fn grouped(int: &str) -> String {
    let (sign, digits) = int.strip_prefix('-').map_or(("", int), |d| ("-", d));
    let mut out = String::from(sign);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('_');
        }
        out.push(ch);
    }
    out
}

/// The literal scaled by `factor`, in the same shape (decimals, underscores). A change too small
/// to show moves it one step instead (away from zero for a factor above 1, towards it below), so
/// a tuning commit always changes something, and never past zero.
pub fn tune(literal: &str, factor: f64) -> String {
    assert!(factor.is_finite() && factor > 0.0, "tune({literal}, {factor})");
    let plain = literal.replace('_', "");
    let towards_up = |v: f64| v == 0.0 || (factor >= 1.0) == (v > 0.0);
    let out = if let Some((_, frac)) = plain.split_once('.') {
        let decimals = frac.len().max(1);
        let v: f64 = plain.parse().unwrap_or_else(|_| panic!("`{literal}` isn't a number"));
        let show = |x: f64| {
            let s = format!("{x:.decimals$}");
            if s.bytes().all(|b| matches!(b, b'-' | b'0' | b'.')) { s.trim_start_matches('-').to_string() } else { s }
        };
        let n = show(v * factor);
        if n != show(v) {
            n
        } else {
            let step = 10f64.powi(-(decimals as i32));
            show(if towards_up(v) { v + step } else { v - step })
        }
    } else {
        let v: i64 = plain.parse().unwrap_or_else(|_| panic!("`{literal}` isn't a number"));
        let n = (v as f64 * factor).round() as i64;
        let n = if n != v {
            n
        } else if towards_up(v as f64) {
            v + 1
        } else {
            v - 1
        };
        n.to_string()
    };
    if !literal.contains('_') {
        return out;
    }
    match out.split_once('.') {
        Some((int, frac)) => format!("{}.{frac}", grouped(int)),
        None => grouped(&out),
    }
}

/// The first column of each feature line (not comments, not indented detail lines).
pub fn feature_slugs(features: &str) -> Vec<String> {
    features
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(['#', ' ', '\t']))
        .filter_map(|l| l.split('|').next().map(|s| s.trim().to_string()))
        .collect()
}

/// The placeholders a message template may use.
const PLACEHOLDERS: [&str; 7] = ["what", "old", "new", "row", "column", "dep", "version"];

/// The filler message pools of messages.txt: `[pool]`, then one template per line.
#[derive(Clone, Debug, Default)]
pub struct Messages {
    pools: BTreeMap<String, Vec<String>>,
}

impl Messages {
    pub fn parse(text: &str) -> Result<Messages, String> {
        let mut pools: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut current: Option<String> = None;
        for (i, line) in text.lines().enumerate() {
            let at = |e: String| format!("messages.txt:{}: {e}", i + 1);
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                if !is_slug(name) {
                    return Err(at(format!("[{name}] isn't a pool name (lowercase letters, digits and dashes)")));
                }
                if pools.insert(name.to_string(), Vec::new()).is_some() {
                    return Err(at(format!("the pool [{name}] twice")));
                }
                current = Some(name.to_string());
                continue;
            }
            let pool = current.as_ref().ok_or_else(|| at("a line before any [pool]".into()))?;
            for (start, _) in line.match_indices('{') {
                let name = line[start + 1..].split('}').next().unwrap_or("");
                if !PLACEHOLDERS.contains(&name) {
                    return Err(at(format!(
                        "unknown placeholder {{{name}}} (use {})",
                        PLACEHOLDERS.map(|p| format!("{{{p}}}")).join(" ")
                    )));
                }
            }
            pools.get_mut(pool).expect("the open pool").push(line.to_string());
        }
        Ok(Messages { pools })
    }

    pub fn load() -> Messages {
        Messages::parse(MESSAGES).unwrap_or_else(|e| panic!("{e}"))
    }

    pub fn pool(&self, name: &str) -> &[String] {
        let pool = self.pools.get(name).unwrap_or_else(|| panic!("no [{name}] pool in messages.txt"));
        assert!(!pool.is_empty(), "the [{name}] pool is empty");
        pool
    }

    pub fn pick(&self, name: &str, rng: &mut Rng) -> String {
        rng.pick(self.pool(name)).clone()
    }
}

/// The template with each `{name}` replaced by its value.
pub fn fill(template: &str, vars: &[(&str, &str)]) -> String {
    vars.iter().fold(template.to_string(), |s, (k, v)| s.replace(&format!("{{{k}}}"), v))
}

const CONVENTIONAL: [&str; 10] = ["feat", "fix", "chore", "docs", "refactor", "test", "style", "perf", "build", "ci"];

/// The house style for a commit subject: a capital first letter (after any `fixup! ` or
/// `squash! `), at most 72 characters, no trailing period, no `feat:`-style prefix.
pub fn subject_ok(subject: &str) -> Result<(), String> {
    let rest = subject.strip_prefix("fixup! ").or_else(|| subject.strip_prefix("squash! ")).unwrap_or(subject);
    if subject.trim() != subject {
        return Err(format!("{subject:?}: has leading or trailing spaces"));
    }
    if !rest.starts_with(|c: char| c.is_ascii_uppercase()) {
        return Err(format!("{subject:?}: must start with a capital letter"));
    }
    let len = subject.chars().count();
    if len > 72 {
        return Err(format!("{subject:?}: is {len} characters; the limit is 72"));
    }
    if subject.ends_with('.') {
        return Err(format!("{subject:?}: ends with a period"));
    }
    let first = rest.split([':', '(', ' ']).next().unwrap_or("").to_ascii_lowercase();
    if CONVENTIONAL.contains(&first.as_str()) && rest[first.len()..].starts_with([':', '(']) {
        return Err(format!("{subject:?}: has a conventional-commit prefix; write a plain sentence"));
    }
    Ok(())
}

const DENIED: [&str; 12] = [
    "github.com",
    "gitlab.com",
    "crates.io",
    "docs.rs",
    "rust-lang.org",
    "glpat-",
    "ghp_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "AKIA",
    "PRIVATE KEY",
];

/// XML namespaces are names, not links.
const NAMESPACES: [&str; 2] = ["http://www.w3.org/2000/svg", "http://www.w3.org/1999/xlink"];

/// Top-level domains a bare host name in prose (`itch.io`, `orbital.dev`) ends in. Ones that are
/// also file extensions (`.sh`, `.rs`, `.app`) are left out.
const TLDS: [&str; 17] =
    ["com", "org", "net", "io", "dev", "gg", "edu", "gov", "co", "uk", "de", "fr", "eu", "us", "tv", "me", "xyz"];

fn made_up_host(host: &str) -> bool {
    host == "example.com"
        || host.ends_with(".example.com")
        || host == "cdn.example.net"
        || host == "localhost"
        || host == "127.0.0.1"
}

fn host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '.' || c == '-'
}

/// Nothing real: no links to real hosts, emails only @example.com, no tokens. Checks any text;
/// [`check_fictional_file`] also looks for bare host names in a file's prose.
pub fn check_fictional(text: &str) -> Result<(), String> {
    let text = NAMESPACES.iter().fold(text.to_string(), |t, ns| t.replace(ns, ""));
    if let Some(d) = DENIED.iter().find(|d| text.contains(*d)) {
        return Err(format!("mentions {d}"));
    }
    for (at, _) in text.match_indices("://") {
        let host: String = text[at + 3..].chars().take_while(|&c| host_char(c)).collect();
        let host = host.trim_end_matches('.');
        if !made_up_host(host) {
            return Err(format!("a link to {host} (links go to gitlab.example.com or orbital.example.com)"));
        }
    }
    let bytes = text.as_bytes();
    for (at, _) in text.match_indices('@') {
        let before = at.checked_sub(1).map(|i| bytes[i]);
        let after: String = text[at + 1..].chars().take_while(|&c| host_char(c)).collect();
        let after = after.trim_end_matches('.');
        let is_email = before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
            && after.contains('.');
        if is_email && after != "example.com" && !after.ends_with(".example.com") {
            return Err(format!("an email at {after} (emails are @example.com)"));
        }
    }
    Ok(())
}

/// [`check_fictional`], plus no bare real host names (`itch.io`) in the file's prose: all of a
/// Markdown or text file (or one without an extension, like `LICENSE` or `COMMIT_EDITMSG`), and
/// the comment lines of code. Code itself is left alone: `body.com`, `[profile.dev]`.
pub fn check_fictional_file(path: &str, text: &str) -> Result<(), String> {
    check_fictional(text)?;
    let name = path.rsplit('/').next().unwrap_or(path);
    let comment = match name.rsplit_once('.').map_or("", |(_, ext)| ext) {
        "" | "md" | "txt" => None,
        "rs" | "wgsl" | "js" | "ts" => Some("//"),
        "toml" | "yml" | "yaml" | "sh" | "gitignore" => Some("#"),
        _ => return Ok(()),
    };
    for line in text.lines() {
        if comment.is_none_or(|c| line.trim_start().starts_with(c)) {
            bare_hosts(line)?;
        }
    }
    Ok(())
}

/// Bare host names: runs of word characters and dots, ending in a top-level domain.
fn bare_hosts(text: &str) -> Result<(), String> {
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.';
    let mut i = 0;
    while i < bytes.len() {
        if !word(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && word(bytes[i]) {
            i += 1;
        }
        let run = text[start..i].trim_end_matches('.');
        let after_link = start > 0 && matches!(bytes[start - 1], b'/' | b'@');
        let method = bytes.get(start + run.len()) == Some(&b'(');
        let labels: Vec<&str> = run.split('.').collect();
        let named = labels.len() >= 2
            && labels.iter().all(|l| !l.is_empty())
            && TLDS.contains(labels.last().expect("two labels"));
        if named && !after_link && !method && !made_up_host(run) {
            return Err(format!("names the host {run} (made-up hosts end in example.com)"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
