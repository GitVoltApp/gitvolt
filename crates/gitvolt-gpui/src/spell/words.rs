//! Which words of a line are checked. As Chromium splits them: letters, an apostrophe within a word ("doesn't"), and
//! nothing with an underscore (`snake_case`), nor web addresses or @mentions, which it leaves alone too. Less than
//! Chromium checks, as what a commit message or a comment holds that isn't prose: code (a `` `span` `` or a fenced block),
//! anything with a digit (`abc123`, a commit hash), `camelCase`, file names and paths, `#tags`, `:emoji:` codes, e-mail
//! addresses, and words in another script than the dictionary's.

use std::ops::Range;

/// Chromium's (Hunspell's) longest word; a longer one isn't checked.
const MAX_WORD_BYTES: usize = 99;

/// The words to check in `line`, one line without its line break, as byte ranges.
pub(crate) fn words(line: &str) -> Vec<Range<usize>> {
    let skip = skipped(line);
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let at = |i: usize| chars.get(i).map_or(line.len(), |c| c.0);
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !is_word_char(chars[i].1) {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i + 1;
        loop {
            if end < chars.len() && is_word_char(chars[end].1) {
                end += 1;
            } else if end + 1 < chars.len() && is_joiner(chars[end].1) && is_word_char(chars[end + 1].1) {
                end += 2;
            } else {
                break;
            }
        }
        let range = at(start)..at(end);
        let before = start.checked_sub(1).map(|k| chars[k].1);
        let after = chars.get(end).map(|c| c.1);
        if checkable(&line[range.clone()], before, after)
            && !skip.iter().any(|s| s.start < range.end && range.start < s.end)
        {
            out.push(range);
        }
        i = end;
    }
    out
}

/// Whether a line opens or closes a fenced code block (CommonMark's ``` or ~~~, at most three spaces in).
pub(crate) fn is_fence(line: &str) -> bool {
    starts_fence(line.chars())
}

/// `is_fence` on a line's characters, read no further than the fence.
pub(crate) fn starts_fence(mut chars: impl Iterator<Item = char>) -> bool {
    let mut spaces = 0;
    let first = loop {
        match chars.next() {
            Some(' ') if spaces < 3 => spaces += 1,
            Some(c @ ('`' | '~')) => break c,
            _ => return false,
        }
    };
    chars.next() == Some(first) && chars.next() == Some(first)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// What holds a word together between two of its letters: an apostrophe, or a period (a file name, a domain, "e.g").
fn is_joiner(c: char) -> bool {
    matches!(c, '\'' | '’' | '.')
}

/// Letters of the dictionary's script: Latin, with its accented letters.
fn is_latin(c: char) -> bool {
    c.is_ascii_alphabetic()
        || matches!(c, '\'' | '’')
        || (('\u{C0}'..='\u{24F}').contains(&c) && !matches!(c, '×' | '÷'))
}

fn checkable(word: &str, before: Option<char>, after: Option<char>) -> bool {
    let mut lower = false;
    for c in word.chars() {
        if c.is_numeric() || c == '_' || c == '.' || !is_latin(c) {
            return false;
        }
        // An upper-case letter after a lower-case one: an identifier in camelCase.
        if c.is_uppercase() && lower {
            return false;
        }
        lower = c.is_lowercase();
    }
    word.len() <= MAX_WORD_BYTES
        && !matches!(before, Some('@' | '#' | '/' | '\\'))
        && !matches!(after, Some('/' | '\\' | '@'))
        && !(before == Some(':') && after == Some(':'))
}

/// What isn't prose: code spans, web addresses and e-mail addresses.
fn skipped(line: &str) -> Vec<Range<usize>> {
    let mut out = code_spans(line);
    // A web address: a scheme's `://`, or `www.`, up to white space or what closes it.
    let ends = |from: usize| {
        let rest = &line[from..];
        let len =
            rest.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | ')' | ']')).unwrap_or(rest.len());
        from + len
    };
    for (at, _) in line.match_indices("://") {
        let start = line[..at]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
            .map_or(0, |i| i + 1);
        out.push(start..ends(at));
    }
    for (at, _) in line.match_indices("www.") {
        if line[..at].chars().next_back().is_none_or(|c| !is_word_char(c)) {
            out.push(at..ends(at));
        }
    }
    // An e-mail address: word characters on both sides of an `@`.
    let is_addr = |c: char| is_word_char(c) || matches!(c, '.' | '+' | '-');
    for (at, _) in line.match_indices('@') {
        let (head, tail) = (&line[..at], &line[at + 1..]);
        if head.chars().next_back().is_some_and(is_word_char) && tail.chars().next().is_some_and(is_word_char) {
            let start =
                head.rfind(|c: char| !is_addr(c)).map_or(0, |i| i + head[i..].chars().next().map_or(1, char::len_utf8));
            let end = at + 1 + tail.find(|c: char| !is_addr(c)).unwrap_or(tail.len());
            out.push(start..end);
        }
    }
    out
}

/// Markdown's code spans (CommonMark: a run of backticks to the next run of as many), on one line.
fn code_spans(line: &str) -> Vec<Range<usize>> {
    let bytes = line.as_bytes();
    let run = |from: usize| bytes[from..].iter().take_while(|b| **b == b'`').count();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let n = run(i);
        let mut j = i + n;
        let mut close = None;
        while j < bytes.len() {
            if bytes[j] == b'`' {
                let m = run(j);
                if m == n {
                    close = Some(j + m);
                    break;
                }
                j += m;
            } else {
                j += 1;
            }
        }
        match close {
            Some(end) => {
                out.push(i..end);
                i = end;
            }
            None => i += n,
        }
    }
    out
}
