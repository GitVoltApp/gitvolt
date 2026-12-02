//! A rule's source as it meets a line: its `\A` and `\G` anchors, back-references to the begin match, and `$1` in scope names.

pub(super) fn has_anchor(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' {
            if bytes[i + 1] == b'A' || bytes[i + 1] == b'G' {
                return true;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    false
}

/// `\A` and `\G` that can't apply here become a character no line has, as `vscode-textmate`.
pub(super) fn with_anchors(source: &str, allow_a: bool, allow_g: bool) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('A') if !allow_a => out.push('\u{FFFF}'),
            Some('G') if !allow_g => out.push('\u{FFFF}'),
            Some(n) => {
                out.push('\\');
                out.push(n);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub(super) fn has_backrefs(source: &str) -> bool {
    let bytes = source.as_bytes();
    (0..bytes.len().saturating_sub(1)).any(|i| bytes[i] == b'\\' && bytes[i + 1].is_ascii_digit())
}

fn escape_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "-\\{}*+?|^$.,[]()#".contains(c) || c.is_whitespace() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `\1` in an end pattern is what the begin pattern's group 1 matched.
pub(super) fn resolve_backrefs(source: &str, line: &str, captures: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(&(_, next)) = chars.peek() else {
            out.push('\\');
            break;
        };
        if next.is_ascii_digit() {
            let mut n = 0usize;
            while let Some(&(_, d)) = chars.peek() {
                let Some(v) = d.to_digit(10) else { break };
                n = n * 10 + v as usize;
                chars.next();
            }
            let text = captures.get(n).filter(|c| c.1 > c.0).map_or("", |c| &line[c.0..c.1]);
            out.push_str(&escape_regex(text));
        } else {
            chars.next();
            out.push('\\');
            out.push(next);
        }
    }
    out
}

/// `$1` and `${1:/downcase}` in a scope name are what the group matched.
pub(super) fn resolve_name(name: &str, line: &str, captures: &[(usize, usize)]) -> String {
    if !name.contains('$') {
        return name.to_string();
    }
    let group = |n: usize| {
        let text = captures.get(n).filter(|c| c.1 > c.0).map_or("", |c| &line[c.0..c.1]);
        text.trim_start_matches('.').to_string()
    };
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let digits = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            out.push_str(&group(rest[1..=digits].parse().unwrap_or(usize::MAX)));
            rest = &rest[1 + digits..];
        } else if let Some(inner) = rest.strip_prefix("${")
            && let Some(end) = inner.find('}')
            && let Some((n, how)) = inner[..end].split_once(":/")
            && let Ok(n) = n.parse::<usize>()
        {
            let text = group(n);
            out.push_str(&match how {
                "downcase" => text.to_lowercase(),
                "upcase" => text.to_uppercase(),
                _ => text,
            });
            rest = &inner[end + 1..];
        } else {
            out.push('$');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}
