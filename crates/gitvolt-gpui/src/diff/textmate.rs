//! A TextMate tokenizer on Oniguruma (`ui/src/diff/highlight`): `vscode-textmate`'s algorithm, which is what Shiki runs, on the
//! same engine and with the same grammars and theme, so a file gets the web UI's colours. Tested
//! against Shiki's own output (`testdata/shiki-golden.json`).

use super::languages::LANGS;
use onig::Regex;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

mod engine;
mod rules;
mod selector;
mod theme;

use engine::{Engine, LineState};
use selector::Matcher;
use theme::{Theme, token_theme};
pub(crate) use theme::{set_token_theme, theme_named};

pub(crate) struct Lang {
    pub(crate) id: &'static str,
    pub(crate) scope: &'static str,
    pub(crate) aliases: &'static [&'static str],
    /// What its `injectionSelector` applies to, when it's loaded.
    pub(crate) inject_to: &'static [&'static str],
    /// The grammars Shiki loads with it, itself included: an injection needs its grammar loaded.
    pub(crate) deps: &'static [&'static str],
    pub(crate) gz: &'static [u8],
}

struct Injection {
    matcher: Matcher,
    rule: RuleId,
    priority: i8,
}

/// What Shiki gives up on: a line this long stays plain, as does what a slow line didn't reach.
/// In UTF-16 units, as Shiki counts.
const MAX_LINE_UNITS: usize = 20_000;
const LINE_BUDGET: Duration = Duration::from_millis(if cfg!(test) { 60_000 } else { 500 });
pub(crate) const FONT_ITALIC: u8 = 1;
pub(crate) const FONT_BOLD: u8 = 2;
pub(crate) const FONT_UNDERLINE: u8 = 4;

/// A run of one style in a line: byte offsets into the line, without its line ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) color: u32,
    pub(crate) font: u8,
}

type RuleId = usize;
type RegexId = usize;
type ScopeId = usize;
/// What a frame searches for, in order.
type Scanner = Arc<Vec<(RegexId, RuleId)>>;
/// A match's groups, as byte ranges; an unmatched group is empty.
type Groups = Arc<Vec<(usize, usize)>>;

struct Capture {
    name: Option<String>,
    content_name: Option<String>,
    retokenize: Option<RuleId>,
}

/// Shared, so the tokenizer holds a rule's list while it compiles more rules.
type Captures = Arc<[Option<Capture>]>;

enum Kind {
    /// Not compiled yet; a rule can reach itself through its includes.
    Pending,
    Match {
        re: RegexId,
        captures: Captures,
    },
    Container {
        patterns: Vec<RuleId>,
    },
    BeginEnd {
        begin: RegexId,
        end: String,
        begin_captures: Captures,
        end_captures: Captures,
        end_last: bool,
        patterns: Vec<RuleId>,
    },
    BeginWhile {
        begin: RegexId,
        until: String,
        begin_captures: Captures,
        while_captures: Captures,
        patterns: Vec<RuleId>,
    },
}

struct Rule {
    name: Option<String>,
    content_name: Option<String>,
    kind: Kind,
    /// Some of its patterns name what isn't there. With none left, nothing includes it.
    missing: bool,
}

/// A pattern with its `\A` and `\G` variants, compiled when first asked for: most never are.
struct Pattern {
    source: String,
    anchored: bool,
    compiled: [Option<Option<Arc<Regex>>>; 4],
    /// The line's last search: from where, and what it found.
    cache: [Option<CacheEntry>; 4],
}

struct CacheEntry {
    stamp: u64,
    from: usize,
    found: Option<Groups>,
}

struct Scope {
    parent: Option<ScopeId>,
    name: Arc<str>,
    style: (u32, u8),
}

/// Compiled engines, one per language, kept for the session: only ever used under the lock.
struct Engines(HashMap<(&'static str, usize), Engine>);

static ENGINES: OnceLock<Mutex<Engines>> = OnceLock::new();

/// Colours a text's lines a few at a time, so a long file shows from its top without waiting for
/// its end, and two files can take turns with one language's engine. In the theme shown when it's made.
pub(crate) struct Tokenizer {
    lang: &'static Lang,
    theme: &'static Theme,
    state: Option<LineState>,
}

impl Tokenizer {
    /// `None`: there's no grammar `id` (`Lang::id`).
    pub(crate) fn new(id: &str) -> Option<Self> {
        Some(Self { lang: LANGS.iter().find(|l| l.id == id)?, theme: token_theme(), state: None })
    }

    /// The next `lines`, in order. `None`: its grammar can't be read. Blocking: call it off the UI
    /// thread.
    pub(crate) fn lines(&mut self, lines: &[&str]) -> Option<Vec<Vec<Span>>> {
        let all = ENGINES.get_or_init(|| Mutex::new(Engines(HashMap::new())));
        // A panic in one tokenizing leaves the lock poisoned: its engines go, not highlighting for the run.
        let mut engines = all.lock().unwrap_or_else(|e| {
            all.clear_poison();
            let mut engines = e.into_inner();
            engines.0.clear();
            engines
        });
        let key = (self.lang.id, self.theme as *const Theme as usize);
        let engine = match engines.0.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(Engine::new(self.lang, self.theme)?),
        };
        let state = self.state.get_or_insert_with(|| engine.start());
        Some(lines.iter().map(|l| engine.tokenize_line(l, state)).collect())
    }
}

/// `text`'s lines coloured as language `id`, all at once.
#[cfg(test)]
fn highlight(id: &str, text: &str) -> Option<Vec<Vec<Span>>> {
    highlight_in("dark-plus", id, text)
}

/// In the editor theme `name`.
#[cfg(test)]
fn highlight_in(name: &str, id: &str, text: &str) -> Option<Vec<Vec<Span>>> {
    let mut t = Tokenizer::new(id)?;
    t.theme = theme_named(name);
    t.lines(&text.split('\n').collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::rules::{resolve_backrefs, resolve_name, with_anchors};
    use super::selector::{parse_selector, selector_tokens};
    use super::theme::parse_color;
    use super::*;
    use serde_json::Value;
    use std::time::Instant;

    #[test]
    fn colours_every_sample_as_shiki_does() {
        let golden: Value = serde_json::from_str(include_str!("testdata/shiki-golden.json")).unwrap();
        let mut wrong = Vec::new();
        for sample in golden.as_array().unwrap() {
            let (lang, code) = (sample["lang"].as_str().unwrap(), sample["code"].as_str().unwrap());
            let lines = highlight_in(sample["theme"].as_str().unwrap(), lang, code)
                .unwrap_or_else(|| panic!("no grammar for {lang}"));
            for (n, want) in sample["lines"].as_array().unwrap().iter().enumerate() {
                let mut at = 0u32;
                for token in want.as_array().unwrap() {
                    let text = token[0].as_str().unwrap();
                    let color = parse_color(token[1].as_str().unwrap()).unwrap();
                    for (i, ch) in text.char_indices() {
                        // Whitespace has no visible colour.
                        if !ch.is_whitespace() {
                            let byte = at + i as u32;
                            let got =
                                lines[n].iter().find(|s| s.start <= byte && byte < s.end).map(|s| (s.color, s.font));
                            if got.map(|g| g.0) != Some(color)
                                || got.map(|g| g.1) != Some(token[2].as_u64().unwrap() as u8)
                            {
                                wrong.push(format!("{lang}:{n} {text:?}: want {color:06X}/{}, got {got:?}", token[2]));
                                break;
                            }
                        }
                    }
                    at += text.len() as u32;
                }
            }
        }
        assert!(wrong.is_empty(), "{} tokens differ from Shiki's:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// By hand: `GITVOLT_GOLDEN=<file>` with the samples' format, for real files.
    #[test]
    #[ignore]
    fn compare_with_a_golden_file() {
        let golden: Value =
            serde_json::from_str(&std::fs::read_to_string(std::env::var("GITVOLT_GOLDEN").unwrap()).unwrap()).unwrap();
        for sample in golden.as_array().unwrap() {
            let (lang, code) = (sample["lang"].as_str().unwrap(), sample["code"].as_str().unwrap());
            let cold = Instant::now();
            let lines = highlight(lang, code).unwrap();
            let cold = cold.elapsed();
            let warm = Instant::now();
            let _ = highlight(lang, code).unwrap();
            let (mut total, mut wrong, mut shown) = (0usize, 0usize, 0);
            for (n, want) in sample["lines"].as_array().unwrap().iter().enumerate() {
                let mut at = 0u32;
                for token in want.as_array().unwrap() {
                    let text = token[0].as_str().unwrap();
                    let color = parse_color(token[1].as_str().unwrap()).unwrap();
                    for (i, ch) in text.char_indices() {
                        if !ch.is_whitespace() {
                            total += 1;
                            let byte = at + i as u32;
                            let got =
                                lines[n].iter().find(|s| s.start <= byte && byte < s.end).map(|s| (s.color, s.font));
                            if got != Some((color, token[2].as_u64().unwrap() as u8)) {
                                wrong += 1;
                                if shown < 4 && i == 0 {
                                    shown += 1;
                                    println!("  {lang}:{} {text:?} want {color:06X} got {got:?}", n + 1);
                                }
                            }
                        }
                    }
                    at += text.len() as u32;
                }
            }
            println!(
                "{} {} lines: {wrong} of {total} characters differ; cold {cold:?}, warm {:?}, Shiki {:.0} ms",
                sample["file"],
                lines.len(),
                warm.elapsed(),
                sample["shikiMs"].as_f64().unwrap_or(0.)
            );
        }
    }

    #[test]
    fn a_selector_parses_as_vscode_textmates() {
        assert_eq!(
            selector_tokens("L:(a.b - c), R:d-e|f"),
            ["L:", "(", "a.b", "-", "c", ")", ",", "R:", "d-e", "|", "f"]
        );
        // What's no token is skipped: `*` splits a name.
        assert_eq!(selector_tokens("meta.tag.*.*.html"), ["meta.tag.", ".", ".html"]);
        let names = |s: &[&str]| s.iter().map(|x| Arc::<str>::from(*x)).collect::<Vec<_>>();
        let one = |s: &str| parse_selector(s).remove(0);
        let (m, p) = one("L:text.html - comment");
        assert_eq!(p, -1);
        assert!(m.matches(&names(&["text.html.basic", "meta.tag"])));
        assert!(!m.matches(&names(&["text.html.basic", "comment.block"])), "excluded");
        assert!(!m.matches(&names(&["text.htmlx"])), "not at a dot");
        let (m, p) = one("R:a b");
        assert_eq!(p, 1);
        assert!(m.matches(&names(&["a", "x", "b"])), "in order, with others between");
        assert!(!m.matches(&names(&["b", "a"])));
        let (m, _) = one("(a | b) c");
        assert!(m.matches(&names(&["b", "c"])));
        assert!(!m.matches(&names(&["c"])));
        let (m, _) = one("a -(b, c)");
        assert!(m.matches(&names(&["a"])));
        assert!(!m.matches(&names(&["a", "c"])));
        let all = parse_selector("L:a, b, R:c");
        assert_eq!(all.iter().map(|x| x.1).collect::<Vec<_>>(), [-1, 0, 1]);
    }

    #[test]
    fn a_grammars_injections_are_sorted_by_priority() {
        // Each of these has its own `injections`, or injects by `injectTo` when it's loaded with it.
        let engine =
            |id: &str| Engine::new(LANGS.iter().find(|l| l.id == id).unwrap(), theme_named("dark-plus")).unwrap();
        for id in ["html", "svelte", "astro", "twig", "angular-html", "ts-tags"] {
            let e = engine(id);
            assert!(!e.injections.is_empty(), "{id}");
            assert!(e.injections.windows(2).all(|w| w[0].priority <= w[1].priority), "{id}");
        }
        assert!(engine("rust").injections.is_empty());
        assert!(engine("markdown").injections.is_empty(), "nothing injects into it unless it's loaded with it");
    }

    #[test]
    fn markdowns_front_matter_is_plain_and_its_code_coloured() {
        let lines = highlight("markdown", "---\ntitle: Notes\ndraft: true\n---\n\n```rust\nfn main() {}\n```").unwrap();
        let colours = |n: usize| lines[n].iter().map(|s| s.color).collect::<std::collections::HashSet<_>>();
        assert_eq!(colours(1).len(), 1, "the front matter is one colour: {:?}", lines[1]);
        assert!(colours(6).len() > 1, "a fence is coloured: {:?}", lines[6]);
    }

    #[test]
    fn colouring_in_pieces_gives_what_colouring_at_once_does() {
        let code = "/* a\nb */ fn x() {\n  let s = \"t\";\n}\n";
        let whole = highlight("rust", code).unwrap();
        let lines: Vec<&str> = code.split('\n').collect();
        let mut t = Tokenizer::new("rust").unwrap();
        let mut pieces = t.lines(&lines[..2]).unwrap();
        // Another file takes a turn with the engine in between.
        highlight("rust", "\"unclosed").unwrap();
        pieces.extend(t.lines(&lines[2..]).unwrap());
        assert_eq!(pieces, whole);
        assert!(Tokenizer::new("no-such-language").is_none());
    }

    #[test]
    fn a_panic_while_colouring_does_not_turn_colouring_off() {
        let before = highlight("rust", "fn x() {}").unwrap();
        let poisoned = std::panic::catch_unwind(|| {
            let _held = ENGINES.get().unwrap().lock().unwrap();
            panic!("mid-tokenizing");
        });
        assert!(poisoned.is_err() && ENGINES.get().unwrap().is_poisoned());
        assert_eq!(highlight("rust", "fn x() {}").unwrap(), before);
        assert!(!ENGINES.get().unwrap().is_poisoned());
    }

    #[test]
    fn every_embedded_grammar_loads_and_tokenizes() {
        for lang in LANGS {
            let lines = highlight(lang.id, "a = 1 # b\n\"c\"\n").unwrap_or_else(|| panic!("{} didn't load", lang.id));
            assert!(lines.len() >= 2, "{}", lang.id);
        }
    }

    /// CoffeeScript's backticks hold JavaScript: a capture of the line's match tokenizes its text again in another
    /// grammar, nested, while the tokenizer still holds the capture list it came from.
    #[test]
    fn a_capture_tokenized_in_an_embedded_grammar_takes_that_grammars_colours() {
        let lang = LANGS.iter().find(|l| l.id == "coffee").unwrap();
        let mut engine = Engine::new(lang, theme_named("dark-plus")).unwrap();
        let mut state = engine.start();
        engine.tokenize_line("x = 1", &mut state);
        let line = "y = `function f() { return 1 }`";
        let cold = engine.tokenize_line(line, &mut state);
        let colour_at = |spans: &[Span], at: usize| {
            spans.iter().find(|s| s.start as usize <= at && at < s.end as usize).map(|s| s.color)
        };
        let (tick, keyword) = (line.find('`').unwrap(), line.find("function").unwrap());
        assert_ne!(colour_at(&cold, keyword), colour_at(&cold, tick), "`function` is JavaScript's, not the string's");
        let mut state = engine.start();
        engine.tokenize_line("x = 1", &mut state);
        assert_eq!(engine.tokenize_line(line, &mut state), cold);
    }

    #[test]
    fn a_backreference_and_a_scope_template_take_the_groups_text() {
        assert_eq!(resolve_backrefs(r"\1\.x", "a+b", &[(0, 3), (0, 3)]), r"a\+b\.x");
        assert_eq!(resolve_name("e.$1.${1:/upcase}", "abc", &[(0, 3), (0, 3)]), "e.abc.ABC");
        assert_eq!(with_anchors(r"\Ga\\G\A", false, true), "\\Ga\\\\G\u{FFFF}");
    }
}
