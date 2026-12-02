//! Scope selectors (`source.js meta.tag - string`), parsed and matched as `vscode-textmate` does, for injections.

use super::theme::scope_matches;
use std::sync::Arc;

/// A scope selector's matcher (`vscode-textmate`'s `matcher.ts`).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Matcher {
    Names(Vec<String>),
    Not(Option<Box<Matcher>>),
    And(Vec<Matcher>),
    Or(Vec<Matcher>),
}

/// Its tokens: `[LR]:`, a name, or one of `,|-()`; what's none of those is skipped.
pub(super) fn selector_tokens(input: &str) -> Vec<String> {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == ':';
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if (c == 'L' || c == 'R') && chars.get(i + 1) == Some(&':') {
            out.push(format!("{c}:"));
            i += 2;
        } else if is_word(c) {
            let start = i;
            while i < chars.len() && (is_word(chars[i]) || chars[i] == '-') {
                i += 1;
            }
            out.push(chars[start..i].iter().collect());
        } else {
            if ",|-()".contains(c) {
                out.push(c.to_string());
            }
            i += 1;
        }
    }
    out
}

fn is_identifier(token: Option<&String>) -> bool {
    token.is_some_and(|t| t.chars().any(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == ':'))
}

struct SelectorParser {
    tokens: Vec<String>,
    at: usize,
}

impl SelectorParser {
    fn token(&self) -> Option<&String> {
        self.tokens.get(self.at)
    }

    fn operand(&mut self) -> Option<Matcher> {
        if self.token().is_some_and(|t| t == "-") {
            self.at += 1;
            return Some(Matcher::Not(self.operand().map(Box::new)));
        }
        if self.token().is_some_and(|t| t == "(") {
            self.at += 1;
            let inner = self.inner();
            if self.token().is_some_and(|t| t == ")") {
                self.at += 1;
            }
            return Some(inner);
        }
        if is_identifier(self.token()) {
            let mut names = Vec::new();
            while is_identifier(self.token()) {
                names.push(self.tokens[self.at].clone());
                self.at += 1;
            }
            return Some(Matcher::Names(names));
        }
        None
    }

    fn conjunction(&mut self) -> Matcher {
        let mut list = Vec::new();
        while let Some(m) = self.operand() {
            list.push(m);
        }
        Matcher::And(list)
    }

    fn inner(&mut self) -> Matcher {
        let mut list = Vec::new();
        loop {
            list.push(self.conjunction());
            if self.token().is_some_and(|t| t == "|" || t == ",") {
                while self.token().is_some_and(|t| t == "|" || t == ",") {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
        Matcher::Or(list)
    }
}

/// A selector's alternatives, each with its priority: `L:` -1, `R:` 1, else 0.
pub(super) fn parse_selector(selector: &str) -> Vec<(Matcher, i8)> {
    let mut p = SelectorParser { tokens: selector_tokens(selector), at: 0 };
    let mut out = Vec::new();
    while p.token().is_some() {
        let mut priority = 0;
        if let Some(t) = p.token().filter(|t| t.len() == 2 && t.ends_with(':')) {
            priority = match t.as_str() {
                "R:" => 1,
                "L:" => -1,
                _ => 0,
            };
            p.at += 1;
        }
        out.push((p.conjunction(), priority));
        if p.token().is_none_or(|t| t != ",") {
            break;
        }
        p.at += 1;
    }
    out
}

impl Matcher {
    /// `scopes`: outermost first.
    pub(super) fn matches(&self, scopes: &[Arc<str>]) -> bool {
        match self {
            Matcher::Names(names) => {
                if scopes.len() < names.len() {
                    return false;
                }
                let mut last = 0;
                names.iter().all(|n| match scopes[last..].iter().position(|s| scope_matches(s, n)) {
                    Some(i) => {
                        last += i + 1;
                        true
                    }
                    None => false,
                })
            }
            Matcher::Not(inner) => inner.as_ref().is_some_and(|m| !m.matches(scopes)),
            Matcher::And(list) => list.iter().all(|m| m.matches(scopes)),
            Matcher::Or(list) => list.iter().any(|m| m.matches(scopes)),
        }
    }
}
