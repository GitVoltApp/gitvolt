//! The tokenizer itself: one grammar's compiled rules and the state machine that walks a line through them.

use super::rules::{has_anchor, has_backrefs, resolve_backrefs, resolve_name, with_anchors};
use super::selector::parse_selector;
use super::theme::Theme;
use super::{
    CacheEntry, Capture, Captures, Groups, Injection, Kind, LINE_BUDGET, Lang, MAX_LINE_UNITS, Pattern, RegexId, Rule,
    RuleId, Scanner, Scope, ScopeId, Span,
};
use crate::diff::languages::LANGS;
use onig::{Regex, RegexOptions, Region, SearchOptions, Syntax};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

#[derive(Clone)]
struct Frame {
    rule: RuleId,
    enter_pos: i64,
    anchor_pos: i64,
    captured_eol: bool,
    end: Option<RegexId>,
    name_scopes: ScopeId,
    content_scopes: ScopeId,
}

#[derive(Default)]
struct Producer {
    last_end: usize,
    tokens: Vec<(usize, ScopeId)>,
}

impl Producer {
    fn produce(&mut self, scopes: ScopeId, end: usize) {
        if self.last_end >= end {
            return;
        }
        self.tokens.push((end, scopes));
        self.last_end = end;
    }
}

const END_RULE: usize = usize::MAX;

/// One grammar and those it includes, compiled for its root.
pub(super) struct Engine {
    theme: &'static Theme,
    rules: Vec<Rule>,
    patterns: Vec<Pattern>,
    pattern_ids: HashMap<String, RegexId>,
    /// A rule's description → its id, by address (grammars are never freed).
    compiled: HashMap<usize, RuleId>,
    grammars: HashMap<&'static str, &'static Value>,
    base: &'static Value,
    roots: HashMap<usize, RuleId>,
    scanners: HashMap<(RuleId, Option<RegexId>), Scanner>,
    /// What's injected into this grammar, sorted by priority; and which apply under a scope stack.
    pub(super) injections: Vec<Injection>,
    active_injections: HashMap<ScopeId, Arc<Vec<usize>>>,
    scopes: Vec<Scope>,
    scope_ids: HashMap<(Option<ScopeId>, Arc<str>), ScopeId>,
    root_scope: ScopeId,
    stamp: u64,
    deadline: Instant,
}

/// The repositories a rule's `#name` includes look through, innermost first.
#[derive(Clone)]
struct RepoChain(Arc<Vec<&'static Value>>);

impl RepoChain {
    fn with(&self, repo: &'static Value) -> Self {
        let mut v = (*self.0).clone();
        v.insert(0, repo);
        Self(Arc::new(v))
    }

    fn find(&self, name: &str) -> Option<&'static Value> {
        self.0.iter().find_map(|r| r.get(name))
    }
}

fn load_grammar(scope: &str) -> Option<&'static Value> {
    static LOADED: OnceLock<Mutex<HashMap<&'static str, &'static Value>>> = OnceLock::new();
    let lang = LANGS.iter().find(|l| l.scope == scope)?;
    let all = LOADED.get_or_init(Default::default);
    // Each grammar's put in whole, so one a panic left behind is sound.
    let mut loaded = all.lock().unwrap_or_else(|e| {
        all.clear_poison();
        e.into_inner()
    });
    if let Some(g) = loaded.get(lang.scope) {
        return Some(g);
    }
    let mut json = String::new();
    flate2::read::GzDecoder::new(lang.gz).read_to_string(&mut json).ok()?;
    let value: &'static Value = Box::leak(Box::new(serde_json::from_str(&json).ok()?));
    loaded.insert(lang.scope, value);
    Some(value)
}

impl Engine {
    pub(super) fn new(lang: &'static Lang, theme: &'static Theme) -> Option<Self> {
        let base = load_grammar(lang.scope)?;
        let mut engine = Self {
            theme,
            rules: Vec::new(),
            patterns: Vec::new(),
            pattern_ids: HashMap::new(),
            compiled: HashMap::new(),
            grammars: HashMap::from([(lang.scope, base)]),
            base,
            roots: HashMap::new(),
            scanners: HashMap::new(),
            injections: Vec::new(),
            active_injections: HashMap::new(),
            scopes: Vec::new(),
            scope_ids: HashMap::new(),
            root_scope: 0,
            stamp: 0,
            deadline: Instant::now(),
        };
        let root = engine.root_of(base);
        engine.root_scope = root;
        engine.collect_injections(lang);
        engine.rules.shrink_to_fit();
        Some(engine)
    }

    /// The root grammar's own `injections`, then the loaded grammars that inject into its scope.
    fn collect_injections(&mut self, lang: &'static Lang) {
        let base = self.base;
        let chain = RepoChain(Arc::new(vec![&base["repository"]]));
        for selector in
            base["injectionOrder"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str)
        {
            let rule = self.compile_rule(&base["injections"][selector], base, &chain, false);
            self.add_injection(selector, rule);
        }
        // Shiki's `getInjections`: its scope's prefixes, shortest first, each by what's loaded in order.
        let parts: Vec<&str> = lang.scope.split('.').collect();
        for i in 1..=parts.len() {
            let target = parts[..i].join(".");
            for dep in lang.deps {
                let Some(other) =
                    LANGS.iter().find(|l| l.scope == *dep).filter(|l| l.inject_to.contains(&target.as_str()))
                else {
                    continue;
                };
                let Some(grammar) = load_grammar(other.scope) else { continue };
                let Some(selector) = grammar["injectionSelector"].as_str() else { continue };
                let rule = self.root_of(grammar);
                self.add_injection(selector, rule);
            }
        }
        self.injections.sort_by_key(|i| i.priority);
    }

    fn add_injection(&mut self, selector: &str, rule: RuleId) {
        for (matcher, priority) in parse_selector(selector) {
            self.injections.push(Injection { matcher, rule, priority });
        }
    }

    /// The scope stack's names, outermost first.
    fn scope_names(&self, mut at: ScopeId) -> Vec<Arc<str>> {
        let mut out = vec![self.scopes[at].name.clone()];
        while let Some(p) = self.scopes[at].parent {
            out.push(self.scopes[p].name.clone());
            at = p;
        }
        out.reverse();
        out
    }

    /// The earliest match of what applies here, a sooner injection on a tie.
    /// Whether it's a left one (`L:`), which wins a tie with the grammar's own match (web: `matchInjections`).
    fn match_injections(
        &mut self,
        scopes: ScopeId,
        line: &str,
        from: usize,
        first_line: bool,
        at_anchor: bool,
    ) -> Option<(RuleId, Groups, bool)> {
        let active = match self.active_injections.get(&scopes) {
            Some(a) => a.clone(),
            None => {
                let names = self.scope_names(scopes);
                let list: Arc<Vec<usize>> = Arc::new(
                    self.injections
                        .iter()
                        .enumerate()
                        .filter(|(_, i)| i.matcher.matches(&names))
                        .map(|(n, _)| n)
                        .collect(),
                );
                self.active_injections.insert(scopes, list.clone());
                list
            }
        };
        let mut best: Option<(RuleId, Groups, i8)> = None;
        for n in active.iter() {
            let (rule, priority) = (self.injections[*n].rule, self.injections[*n].priority);
            let scanner = self.scanner(rule, None);
            let Some((matched, found)) = self.scan(&scanner, line, from, first_line, at_anchor) else { continue };
            let start = found[0].0;
            if best.as_ref().is_some_and(|b| start >= b.1[0].0) {
                continue;
            }
            best = Some((matched, found, priority));
            if start == from {
                break;
            }
        }
        best.map(|(rule, found, priority)| (rule, found, priority == -1))
    }

    /// The grammar's next match, unless an injection's is sooner, or as soon
    /// and a left one (web: `matchRuleOrInjections`).
    fn next_match(
        &mut self,
        top: &Frame,
        line: &str,
        pos: usize,
        first_line: bool,
        at_anchor: bool,
    ) -> Option<(RuleId, Groups)> {
        let scanner =
            self.scanner(top.rule, top.end.filter(|_| matches!(self.rules[top.rule].kind, Kind::BeginEnd { .. })));
        let own = self.scan(&scanner, line, pos, first_line, at_anchor);
        if self.injections.is_empty() {
            return own;
        }
        let Some((rule, found, left)) = self.match_injections(top.content_scopes, line, pos, first_line, at_anchor)
        else {
            return own;
        };
        match own {
            None => Some((rule, found)),
            Some((_, ref o)) if found[0].0 < o[0].0 || (left && found[0].0 == o[0].0) => Some((rule, found)),
            own => own,
        }
    }

    fn pattern(&mut self, source: &str) -> RegexId {
        if let Some(id) = self.pattern_ids.get(source) {
            return *id;
        }
        let id = self.patterns.len();
        self.patterns.push(Pattern {
            source: source.to_string(),
            anchored: has_anchor(source),
            compiled: Default::default(),
            cache: Default::default(),
        });
        self.pattern_ids.insert(source.to_string(), id);
        id
    }

    fn root_of(&mut self, grammar: &'static Value) -> RuleId {
        let key = std::ptr::from_ref(grammar) as usize;
        if let Some(id) = self.roots.get(&key) {
            return *id;
        }
        let id = self.rules.len();
        self.rules.push(Rule {
            name: grammar["scopeName"].as_str().map(str::to_string),
            content_name: None,
            kind: Kind::Pending,
            missing: false,
        });
        self.roots.insert(key, id);
        let chain = RepoChain(Arc::new(vec![&grammar["repository"]]));
        let (patterns, missing) = self.compile_patterns(&grammar["patterns"], grammar, &chain);
        self.rules[id].kind = Kind::Container { patterns };
        self.rules[id].missing = missing;
        id
    }

    fn captures(&mut self, desc: &'static Value, grammar: &'static Value, chain: &RepoChain) -> Captures {
        let Some(map) = desc.as_object() else { return Captures::default() };
        let len = map.keys().filter_map(|k| k.parse::<usize>().ok()).max().map_or(0, |m| m + 1);
        let mut out: Vec<Option<Capture>> = (0..len).map(|_| None).collect();
        for (k, v) in map {
            let Ok(i) = k.parse::<usize>() else { continue };
            let retokenize = v.get("patterns").is_some().then(|| self.compile_rule(v, grammar, chain, true));
            out[i] = Some(Capture {
                name: v["name"].as_str().map(str::to_string),
                content_name: v["contentName"].as_str().map(str::to_string),
                retokenize,
            });
        }
        out.into()
    }

    /// The patterns' rules, and whether some aren't there: `_compilePatterns`, which also leaves out
    /// a rule that had patterns and has none left.
    fn compile_patterns(
        &mut self,
        list: &'static Value,
        grammar: &'static Value,
        chain: &RepoChain,
    ) -> (Vec<RuleId>, bool) {
        self.compile_list(list.as_array().map_or(&[][..], Vec::as_slice), grammar, chain)
    }

    fn compile_list(
        &mut self,
        list: &'static [Value],
        grammar: &'static Value,
        chain: &RepoChain,
    ) -> (Vec<RuleId>, bool) {
        let mut out = Vec::new();
        for p in list {
            let id = match p["include"].as_str() {
                Some(include) => self.resolve_include(include, grammar, chain),
                None => Some(self.compile_rule(p, grammar, chain, false)),
            };
            let Some(id) = id else { continue };
            let empty = match &self.rules[id].kind {
                Kind::Container { patterns } | Kind::BeginEnd { patterns, .. } | Kind::BeginWhile { patterns, .. } => {
                    patterns.is_empty()
                }
                Kind::Match { .. } | Kind::Pending => false,
            };
            if !(empty && self.rules[id].missing) {
                out.push(id);
            }
        }
        let missing = out.len() != list.len();
        (out, missing)
    }

    fn resolve_include(&mut self, include: &str, grammar: &'static Value, chain: &RepoChain) -> Option<RuleId> {
        if include == "$base" {
            return Some(self.root_of(self.base));
        }
        if include == "$self" {
            return Some(self.root_of(grammar));
        }
        if let Some(name) = include.strip_prefix('#') {
            let desc = chain.find(name)?;
            return Some(self.compile_rule(desc, grammar, chain, false));
        }
        let (scope, name) = match include.split_once('#') {
            Some((s, n)) => (s, Some(n)),
            None => (include, None),
        };
        // Markdown's front matter includes `source.yaml`, one of the languages Shiki loads lazily: the web's front matter
        // is plain until a YAML file has been shown, so it's plain here.
        if scope == "source.yaml" && self.base["scopeName"] == "text.html.markdown" {
            return None;
        }
        let other = load_grammar(scope)?;
        self.grammars.insert(other["scopeName"].as_str().unwrap_or(""), other);
        match name {
            None => Some(self.root_of(other)),
            Some(n) => {
                let desc = other["repository"].get(n)?;
                let chain = RepoChain(Arc::new(vec![&other["repository"]]));
                Some(self.compile_rule(desc, other, &chain, false))
            }
        }
    }

    /// `as_container`: a capture's `patterns`: its other keys belong to the capture.
    fn compile_rule(
        &mut self,
        desc: &'static Value,
        grammar: &'static Value,
        chain: &RepoChain,
        as_container: bool,
    ) -> RuleId {
        let key = std::ptr::from_ref(desc) as usize * 2 + usize::from(as_container);
        if let Some(id) = self.compiled.get(&key) {
            return *id;
        }
        let id = self.rules.len();
        let text = |k: &str| desc[k].as_str().map(str::to_string);
        let (name, content_name) = if as_container { (None, None) } else { (text("name"), text("contentName")) };
        self.rules.push(Rule { name, content_name, kind: Kind::Pending, missing: false });
        self.compiled.insert(key, id);
        let chain = match desc.get("repository") {
            Some(repo) => chain.with(repo),
            None => chain.clone(),
        };
        let mut missing = false;
        let kind = if as_container {
            let (patterns, gone) = self.compile_patterns(&desc["patterns"], grammar, &chain);
            missing = gone;
            Kind::Container { patterns }
        } else if let Some(m) = desc["match"].as_str() {
            Kind::Match { re: self.pattern(m), captures: self.captures(&desc["captures"], grammar, &chain) }
        } else if let Some(begin) = desc["begin"].as_str() {
            let begin_id = self.pattern(begin);
            let shared = self.captures(&desc["captures"], grammar, &chain);
            let begin_captures = if desc.get("beginCaptures").is_some() {
                self.captures(&desc["beginCaptures"], grammar, &chain)
            } else {
                self.captures(&desc["captures"], grammar, &chain)
            };
            let (patterns, gone) = self.compile_patterns(&desc["patterns"], grammar, &chain);
            missing = gone;
            if let Some(until) = desc["while"].as_str() {
                let while_captures = if desc.get("whileCaptures").is_some() {
                    self.captures(&desc["whileCaptures"], grammar, &chain)
                } else {
                    shared
                };
                Kind::BeginWhile { begin: begin_id, until: until.to_string(), begin_captures, while_captures, patterns }
            } else {
                let end_captures = if desc.get("endCaptures").is_some() {
                    self.captures(&desc["endCaptures"], grammar, &chain)
                } else {
                    shared
                };
                Kind::BeginEnd {
                    begin: begin_id,
                    end: desc["end"].as_str().unwrap_or("\u{FFFF}").to_string(),
                    begin_captures,
                    end_captures,
                    end_last: desc["applyEndPatternLast"].as_bool() == Some(true)
                        || desc["applyEndPatternLast"].as_i64() == Some(1),
                    patterns,
                }
            }
        } else if desc["include"].is_string() && desc.get("patterns").is_none() {
            let (patterns, gone) = self.compile_list(std::slice::from_ref(desc), grammar, &chain);
            missing = gone;
            Kind::Container { patterns }
        } else {
            let (patterns, gone) = self.compile_patterns(&desc["patterns"], grammar, &chain);
            missing = gone;
            Kind::Container { patterns }
        };
        self.rules[id].kind = kind;
        self.rules[id].missing = missing;
        id
    }

    fn collect(&self, rule: RuleId, out: &mut Vec<(RegexId, RuleId)>, seen: &mut Vec<RuleId>) {
        match &self.rules[rule].kind {
            Kind::Match { re, .. } => out.push((*re, rule)),
            Kind::BeginEnd { begin, .. } | Kind::BeginWhile { begin, .. } => out.push((*begin, rule)),
            Kind::Container { patterns } => {
                if seen.contains(&rule) {
                    return;
                }
                seen.push(rule);
                for p in patterns {
                    self.collect(*p, out, seen);
                }
            }
            Kind::Pending => {}
        }
    }

    /// What a frame searches for: its rule's patterns, with the end pattern first (or last).
    fn scanner(&mut self, rule: RuleId, end: Option<RegexId>) -> Scanner {
        if let Some(s) = self.scanners.get(&(rule, end)) {
            return s.clone();
        }
        let mut list = Vec::new();
        let mut seen = vec![rule];
        let (patterns, end_last) = match &self.rules[rule].kind {
            Kind::BeginEnd { patterns, end_last, .. } => (patterns.clone(), *end_last),
            Kind::BeginWhile { patterns, .. } | Kind::Container { patterns } => (patterns.clone(), false),
            Kind::Match { .. } | Kind::Pending => (Vec::new(), false),
        };
        for p in patterns {
            self.collect(p, &mut list, &mut seen);
        }
        if let Some(e) = end {
            if end_last {
                list.push((e, END_RULE));
            } else {
                list.insert(0, (e, END_RULE));
            }
        }
        let list = Arc::new(list);
        self.scanners.insert((rule, end), list.clone());
        list
    }

    fn regex(&mut self, id: RegexId, variant: usize) -> Option<Arc<Regex>> {
        let p = &mut self.patterns[id];
        if p.compiled[variant].is_none() {
            let source =
                if p.anchored { with_anchors(&p.source, variant & 2 != 0, variant & 1 != 0) } else { p.source.clone() };
            p.compiled[variant] = Some(
                Regex::with_options(&source, RegexOptions::REGEX_OPTION_CAPTURE_GROUP, Syntax::default())
                    .ok()
                    .map(Arc::new),
            );
        }
        p.compiled[variant].clone().flatten()
    }

    fn search(&mut self, id: RegexId, line: &str, from: usize, first_line: bool, at_anchor: bool) -> Option<Groups> {
        let anchored = self.patterns[id].anchored;
        let variant = if anchored { usize::from(first_line) * 2 + usize::from(at_anchor) } else { 0 };
        if let Some(c) = &self.patterns[id].cache[variant]
            && c.stamp == self.stamp
            && c.from <= from
            && !anchored
        {
            match &c.found {
                None => return None,
                Some(f) if f[0].0 >= from => return Some(f.clone()),
                Some(_) => {}
            }
        }
        let regex = self.regex(id, variant)?;
        let mut region = Region::new();
        let found = regex
            .search_with_options(line, from, line.len(), SearchOptions::SEARCH_OPTION_NONE, Some(&mut region))
            .map(|_| {
                Arc::new(
                    (0..region.len())
                        .map(|i| region.pos(i).unwrap_or((usize::MAX, usize::MAX)))
                        .map(|(s, e)| if s == usize::MAX { (0, 0) } else { (s, e) })
                        .collect::<Vec<_>>(),
                )
            });
        self.patterns[id].cache[variant] = Some(CacheEntry { stamp: self.stamp, from, found: found.clone() });
        found
    }

    fn scan(
        &mut self,
        list: &[(RegexId, RuleId)],
        line: &str,
        from: usize,
        first_line: bool,
        at_anchor: bool,
    ) -> Option<(RuleId, Groups)> {
        let mut best: Option<(RuleId, Groups)> = None;
        for (re, rule) in list {
            let Some(found) = self.search(*re, line, from, first_line, at_anchor) else { continue };
            let start = found[0].0;
            if best.as_ref().is_none_or(|(_, b)| start < b[0].0) {
                let at_start = start == from;
                best = Some((*rule, found));
                if at_start {
                    break;
                }
            }
        }
        best
    }

    fn push_scope(&mut self, parent: ScopeId, names: Option<&str>) -> ScopeId {
        let Some(names) = names else { return parent };
        let mut at = parent;
        for name in names.split_ascii_whitespace() {
            at = self.push_one(Some(at), name);
        }
        at
    }

    fn push_one(&mut self, parent: Option<ScopeId>, name: &str) -> ScopeId {
        let key: Arc<str> = name.into();
        if let Some(id) = self.scope_ids.get(&(parent, key.clone())) {
            return *id;
        }
        let id = self.scopes.len();
        let inherited = parent.map_or(self.theme.default, |p| self.scopes[p].style);
        self.scopes.push(Scope { parent, name: key.clone(), style: (0, 0) });
        let style = self.theme.style_of(&self.scopes, id, inherited);
        self.scopes[id].style = style;
        self.scope_ids.insert((parent, key), id);
        id
    }

    fn rule_name(&self, rule: RuleId, line: &str, captures: &[(usize, usize)]) -> Option<String> {
        self.rules[rule].name.as_deref().map(|n| resolve_name(n, line, captures))
    }

    fn handle_captures(
        &mut self,
        list: &[Option<Capture>],
        stack: &[Frame],
        line: &str,
        first_line: bool,
        indices: &[(usize, usize)],
        out: &mut Producer,
    ) {
        if list.is_empty() {
            return;
        }
        let Some(top) = stack.last().cloned() else { return };
        let max_end = indices[0].1;
        let mut local: Vec<(ScopeId, usize)> = Vec::new();
        for (i, capture) in list.iter().enumerate().take(indices.len()) {
            let Some(capture) = capture else { continue };
            let (start, end) = indices[i];
            if end <= start {
                continue;
            }
            if start > max_end {
                break;
            }
            while let Some(&(scopes, last_end)) = local.last() {
                if last_end > start {
                    break;
                }
                out.produce(scopes, last_end);
                local.pop();
            }
            match local.last() {
                Some(&(scopes, _)) => out.produce(scopes, start),
                None => out.produce(top.content_scopes, start),
            }
            if let Some(retokenize) = capture.retokenize {
                let name = capture.name.as_deref().map(|n| resolve_name(n, line, indices));
                let content = capture.content_name.as_deref().map(|n| resolve_name(n, line, indices));
                let name_scopes = self.push_scope(top.content_scopes, name.as_deref());
                let content_scopes = self.push_scope(name_scopes, content.as_deref());
                let mut inner = stack.to_vec();
                inner.push(Frame {
                    rule: retokenize,
                    enter_pos: start as i64,
                    anchor_pos: -1,
                    captured_eol: false,
                    end: None,
                    name_scopes,
                    content_scopes,
                });
                self.stamp += 1;
                self.tokenize_from(&line[..end], first_line && start == 0, start, &mut inner, out, false);
                self.stamp += 1;
                continue;
            }
            if let Some(name) = capture.name.as_deref() {
                let base = local.last().map_or(top.content_scopes, |l| l.0);
                let resolved = resolve_name(name, line, indices);
                let scopes = self.push_scope(base, Some(&resolved));
                local.push((scopes, end));
            }
        }
        while let Some((scopes, last_end)) = local.pop() {
            out.produce(scopes, last_end);
        }
    }

    /// The `while` patterns of the frames on the stack, outermost first: the first that doesn't
    /// match ends its rule here.
    fn check_while(
        &mut self,
        line: &str,
        first_line: &mut bool,
        pos: &mut usize,
        anchor: &mut i64,
        stack: &mut Vec<Frame>,
        out: &mut Producer,
    ) {
        for i in 0..stack.len() {
            let frame = stack[i].clone();
            let Kind::BeginWhile { .. } = self.rules[frame.rule].kind else { continue };
            let Some(until) = frame.end else { continue };
            match self.search(until, line, *pos, *first_line, *pos as i64 == *anchor) {
                Some(found) => {
                    let (start, end) = found[0];
                    out.produce(frame.content_scopes, start);
                    let captures = match &self.rules[frame.rule].kind {
                        Kind::BeginWhile { while_captures, .. } => while_captures.clone(),
                        _ => Captures::default(),
                    };
                    self.handle_captures(&captures, &stack[..=i], line, *first_line, &found, out);
                    out.produce(frame.content_scopes, end);
                    *anchor = end as i64;
                    if end > *pos {
                        *pos = end;
                        *first_line = false;
                    }
                }
                None => {
                    stack.truncate(i);
                    return;
                }
            }
        }
    }

    fn tokenize_from(
        &mut self,
        line: &str,
        mut first_line: bool,
        mut pos: usize,
        stack: &mut Vec<Frame>,
        out: &mut Producer,
        check_while: bool,
    ) {
        let len = line.len();
        let mut anchor = stack.last().map_or(-1, |f| if f.captured_eol { 0 } else { -1 });
        if check_while {
            self.check_while(line, &mut first_line, &mut pos, &mut anchor, stack, out);
        } else {
            anchor = stack.last().map_or(-1, |f| f.anchor_pos);
        }
        loop {
            if Instant::now() > self.deadline {
                return;
            }
            let Some(top) = stack.last().cloned() else { return };
            let Some((matched, found)) = self.next_match(&top, line, pos, first_line, pos as i64 == anchor) else {
                out.produce(top.content_scopes, len);
                return;
            };
            let (start, end) = found[0];
            let advanced = end > pos;
            if matched == END_RULE {
                out.produce(top.content_scopes, start);
                let captures = match &self.rules[top.rule].kind {
                    Kind::BeginEnd { end_captures, .. } => end_captures.clone(),
                    _ => Captures::default(),
                };
                if let Some(f) = stack.last_mut() {
                    f.content_scopes = f.name_scopes;
                }
                self.handle_captures(&captures, stack, line, first_line, &found, out);
                out.produce(top.name_scopes, end);
                stack.pop();
                anchor = top.anchor_pos;
                if !advanced && top.enter_pos == pos as i64 {
                    // Pushed and popped without moving: the grammar would loop.
                    stack.push(top.clone());
                    out.produce(top.content_scopes, len);
                    return;
                }
            } else {
                out.produce(top.content_scopes, start);
                let before = stack.len();
                let name = self.rule_name(matched, line, &found);
                let name_scopes = self.push_scope(top.content_scopes, name.as_deref());
                stack.push(Frame {
                    rule: matched,
                    enter_pos: pos as i64,
                    anchor_pos: anchor,
                    captured_eol: end == len,
                    end: None,
                    name_scopes,
                    content_scopes: name_scopes,
                });
                match &self.rules[matched].kind {
                    Kind::BeginEnd { end: end_source, begin_captures, .. } => {
                        let captures = begin_captures.clone();
                        let end_source = end_source.clone();
                        self.handle_captures(&captures, stack, line, first_line, &found, out);
                        out.produce(name_scopes, end);
                        anchor = end as i64;
                        let content =
                            self.rules[matched].content_name.as_deref().map(|n| resolve_name(n, line, &found));
                        let content_scopes = self.push_scope(name_scopes, content.as_deref());
                        let end_id = if has_backrefs(&end_source) {
                            self.pattern(&resolve_backrefs(&end_source, line, &found))
                        } else {
                            self.pattern(&end_source)
                        };
                        if let Some(f) = stack.last_mut() {
                            f.content_scopes = content_scopes;
                            f.end = Some(end_id);
                        }
                        if !advanced && same_rule_entered_here(&stack[..before], stack.last()) {
                            stack.pop();
                            out.produce(top.content_scopes, len);
                            return;
                        }
                    }
                    Kind::BeginWhile { until, begin_captures, .. } => {
                        let captures = begin_captures.clone();
                        let until = until.clone();
                        self.handle_captures(&captures, stack, line, first_line, &found, out);
                        out.produce(name_scopes, end);
                        anchor = end as i64;
                        let content =
                            self.rules[matched].content_name.as_deref().map(|n| resolve_name(n, line, &found));
                        let content_scopes = self.push_scope(name_scopes, content.as_deref());
                        let while_id = if has_backrefs(&until) {
                            self.pattern(&resolve_backrefs(&until, line, &found))
                        } else {
                            self.pattern(&until)
                        };
                        if let Some(f) = stack.last_mut() {
                            f.content_scopes = content_scopes;
                            f.end = Some(while_id);
                        }
                        if !advanced && same_rule_entered_here(&stack[..before], stack.last()) {
                            stack.pop();
                            out.produce(top.content_scopes, len);
                            return;
                        }
                    }
                    Kind::Match { captures, .. } => {
                        let captures = captures.clone();
                        self.handle_captures(&captures, stack, line, first_line, &found, out);
                        out.produce(name_scopes, end);
                        stack.pop();
                        if !advanced {
                            if stack.len() > 1 {
                                stack.pop();
                            }
                            let at = stack.last().map_or(top.content_scopes, |f| f.content_scopes);
                            out.produce(at, len);
                            return;
                        }
                    }
                    Kind::Container { .. } | Kind::Pending => {
                        stack.pop();
                    }
                }
            }
            if end > pos {
                pos = end;
                first_line = false;
            }
        }
    }

    pub(super) fn start(&mut self) -> LineState {
        let root_rule = self.root_scope;
        let name = self.rules[root_rule].name.clone();
        let root_scopes = self.push_one(None, name.as_deref().unwrap_or("source"));
        LineState {
            stack: vec![Frame {
                rule: root_rule,
                enter_pos: -1,
                anchor_pos: -1,
                captured_eol: false,
                end: None,
                name_scopes: root_scopes,
                content_scopes: root_scopes,
            }],
            first_line: true,
            root_rule,
            root_scopes,
        }
    }

    pub(super) fn tokenize_line(&mut self, raw: &str, state: &mut LineState) -> Vec<Span> {
        let default = self.theme.default;
        let content = raw.strip_suffix('\r').unwrap_or(raw);
        if crate::format::longer_than_utf16(content, MAX_LINE_UNITS) {
            state.first_line = false;
            return vec![Span { start: 0, end: content.len() as u32, color: default.0, font: default.1 }];
        }
        self.deadline = Instant::now() + LINE_BUDGET;
        self.stamp += 1;
        let line = format!("{content}\n");
        for f in &mut state.stack {
            f.enter_pos = -1;
            f.anchor_pos = -1;
        }
        let mut producer = Producer::default();
        self.tokenize_from(&line, state.first_line, 0, &mut state.stack, &mut producer, true);
        state.first_line = false;
        if state.stack.is_empty() {
            state.stack.push(Frame {
                rule: state.root_rule,
                enter_pos: -1,
                anchor_pos: -1,
                captured_eol: false,
                end: None,
                name_scopes: state.root_scopes,
                content_scopes: state.root_scopes,
            });
        }
        let mut spans: Vec<Span> = Vec::new();
        let mut start = 0;
        for (end, scopes) in &producer.tokens {
            let end = (*end).min(content.len());
            if end <= start {
                continue;
            }
            let (color, font) = self.scopes[*scopes].style;
            match spans.last_mut() {
                Some(l) if l.color == color && l.font == font => l.end = end as u32,
                _ => spans.push(Span { start: start as u32, end: end as u32, color, font }),
            }
            start = end;
        }
        if start < content.len() {
            // A line the budget cut short.
            spans.push(Span { start: start as u32, end: content.len() as u32, color: default.0, font: default.1 });
        }
        spans
    }
}

/// Where a tokenizer is between lines. Its ids belong to its language's engine.
pub(super) struct LineState {
    stack: Vec<Frame>,
    first_line: bool,
    root_rule: RuleId,
    root_scopes: ScopeId,
}

fn same_rule_entered_here(below: &[Frame], pushed: Option<&Frame>) -> bool {
    let Some(pushed) = pushed else { return false };
    below.iter().rev().take_while(|f| f.enter_pos == pushed.enter_pos).any(|f| f.rule == pushed.rule)
}
