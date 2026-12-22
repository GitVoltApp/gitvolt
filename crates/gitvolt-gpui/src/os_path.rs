//! Folder paths from the OS (repo, worktree, clone paths), not repository-relative ones (git always gives those with
//! `/`), as the web's `app/osPath.ts`. `std::path` reads a path by this machine's rules, and a remote tab's may be of
//! the other kind (a Windows remote from Linux, and the other way round): use these for any path a tab may hold. A path is Windows-style only with a drive letter or `\\server`; elsewhere `\`
//! is an ordinary character in a name.

/// A Windows path, whichever machine reads it: a remote's isn't always this one's kind.
pub(crate) fn is_win(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || p.starts_with("\\\\")
}

fn is_sep(p: &str) -> impl Fn(char) -> bool {
    let win = is_win(p);
    move |c| c == '/' || (win && c == '\\')
}

/// The containing folder; `""` for a top-level name.
pub(crate) fn dirname(p: &str) -> &str {
    let t = p.trim_end_matches(is_sep(p));
    t.rfind(is_sep(t)).map_or("", |i| &t[..i])
}

/// The last name in it.
pub(crate) fn basename(p: &str) -> &str {
    let t = p.trim_end_matches(is_sep(p));
    match t.rfind(is_sep(t)) {
        Some(i) => &t[i + 1..],
        None if t.is_empty() => p,
        None => t,
    }
}

/// `rel` (written with `/`) under `base`, joined with the separator `base` uses.
pub(crate) fn join_path(base: &str, rel: &str) -> String {
    let b = base.trim_end_matches(is_sep(base));
    if is_win(base) && base.contains('\\') { format!("{b}\\{}", rel.replace('/', "\\")) } else { format!("{b}/{rel}") }
}

/// A placeholder under a made-up home, as the web's (`/home/you/…`), not the user's own (web: `examplePath`).
pub(crate) fn example_path(name: &str) -> String {
    if cfg!(windows) {
        format!("C:\\Users\\you\\{}", name.replace('/', "\\"))
    } else if cfg!(target_os = "macos") {
        format!("/Users/you/{name}")
    } else {
        format!("/home/you/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_with_the_separator_the_base_uses() {
        assert_eq!(join_path("/home/you/repos/", "project"), "/home/you/repos/project");
        assert_eq!(join_path(r"C:\Users\you\repos\", "group/project"), r"C:\Users\you\repos\group\project");
        assert_eq!(join_path("C:/Users/you/repos", "project"), "C:/Users/you/repos/project");
        assert_eq!(join_path(r"/home/you/a\b", "project"), r"/home/you/a\b/project");
    }

    #[test]
    fn the_containing_folder_splits_on_the_paths_own_separators() {
        assert_eq!(dirname("/home/you/repos/project/"), "/home/you/repos");
        assert_eq!(dirname(r"C:\Users\you\repos\project"), r"C:\Users\you\repos");
        assert_eq!(dirname(r"\\server\share\project"), r"\\server\share");
        assert_eq!(dirname(r"/home/you/a\b"), "/home/you");
        assert_eq!(dirname("project"), "");
        assert_eq!(basename(r"C:\Users\you\repos\project"), "project");
        assert_eq!(basename("C:/repos/project/"), "project");
        assert_eq!(basename(r"/home/you/a\b"), r"a\b");
    }
}
