//! "Open in…": the external editors and the file manager found on
//! this machine, and the argv that opens a working-tree file (at a line) in one of them.
//!
//! Security: only programs found here are ever run (the UI names an opener by its `id`, never a
//! program), always as an argv list without a shell, detached from GitVolt. The file is always
//! an absolute path the API has checked with `blob::safe_join`, so it can't be read as an option.
//! Launching goes through an injected `Launcher`: the app spawns (`spawn_detached`), the harness
//! records the call, and tests never start a real application.
//!
//! Detection is per OS behind `detect_system`: on Linux, every XDG desktop entry
//! that is a text editor or IDE (`desktop.rs`), supplemented by JetBrains Toolbox scripts and
//! `PATH`, plus the file manager; "Other…" is the system's Open With chooser (`chooser.rs`), and
//! "Open in default app" the file's own handler (`default_app.rs`, every OS). On
//! Windows, launchers on `PATH` (with `PATHEXT`) and in their install folders, the JetBrains
//! Toolbox, and File Explorer (`win_detect.rs`); the shell's own dialogs and URL handler are in
//! `win32.rs`. On macOS, launchers on `PATH` and inside app bundles, the Toolbox, and Finder
//! (`mac_detect.rs`); links open with `open`. Its Open With chooser and folder picker are
//! `NSOpenPanel`s (`macos.rs`).

use crate::error::GbError;
use serde::Serialize;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use ts_rs::TS;

pub mod chooser;
pub mod default_app;
#[cfg(unix)]
mod desktop;
pub mod folder_picker;
mod launch;
#[cfg(any(target_os = "macos", all(unix, test)))]
mod mac_detect;
#[cfg(any(target_os = "macos", all(unix, test)))]
mod macos;
mod template;
#[cfg(windows)]
mod win32;
#[cfg(any(windows, test))]
mod win_detect;

pub use launch::{
    ACTIVATION_ENV, ChildEnvHook, PRIVATE_ENV, launch_command, launcher, set_activation, spawn_detached,
    spawn_detached_with, system_url_opener,
};
use template::substitute_template_word;
pub use template::template_opener;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum OpenerKind {
    Editor,
    /// Opens the file's folder.
    FileManager,
    /// "Other…": the system's Open With chooser.
    Chooser,
    /// The file's default application ("Open in browser" for an HTML file; `default_app.rs`).
    DefaultApp,
}

/// The id of the "Other…" entry, listed when the API has a `Chooser`.
pub const CHOOSER_ID: &str = "other";

/// The id of "Open in default app", listed when the API has a `DefaultApp`.
pub const DEFAULT_APP_ID: &str = "default-app";

/// The opener id that means "the custom editor command" (the profile's, or the repo's own,
/// `EditorChoice::Custom`), built per open by `template_opener`. Never a detected opener's id.
pub const CUSTOM_ID: &str = "custom";

/// One entry of the "Open in…" menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OpenerPayload {
    pub id: String,
    pub name: String,
    pub kind: OpenerKind,
    /// It opens a folder too (`Opener::opens_folders`): "Open in editor" lists it. Absent when not.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub folders: bool,
}

/// One argument of a desktop entry's `Exec` line: literal, or where the file goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecArg {
    Literal(OsString),
    File,
    /// The file, as a `file://` URI rather than a plain path: Flatpak's `@@u … @@` forwarding
    /// marks the wrapped field code this way. Without it, a sandboxed
    /// app that can't see the host path at all (no `--filesystem=home`) gets a path the document
    /// portal never exported, and can't open it.
    FileUri,
}

/// How a known IDE's CLI takes a line (only these get one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineArgs {
    /// VS Code, VSCodium: `-g <file>:<line>`.
    VsCode,
    /// JetBrains IDEs: `--line <line> <file>`.
    JetBrains,
    /// Sublime Text, Zed: `<file>:<line>`.
    PathColonLine,
    /// Notepad++: `-n<line> <file>`.
    NotepadPlusPlus,
}

/// How an opener takes a file and a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgStyle {
    /// `program -g <file>:<line>` (a VS Code launcher on `PATH`).
    VsCode,
    /// `program --line <line> <file>` (a Toolbox script or a launcher on `PATH`).
    JetBrains,
    /// `program <file>:<line>`.
    PathColonLine,
    /// `program -n<line> <file>` (Notepad++).
    NotepadPlusPlus,
    /// File Explorer: `explorer <folder>`, and `explorer /select, <file>` to show a file
    /// (`Opener::reveal_command`). Explorer reads its own command line, not by the usual rules, so
    /// `launch_command` passes its arguments verbatim (`explorer_args`).
    ExplorerSelect,
    /// Finder, through `open`: `open <folder>`, and `open -R <file>` to show a file
    /// (`Opener::reveal_command`).
    FinderReveal,
    /// A desktop entry's `Exec` arguments, with the file (or folder) at its field code. No line.
    Exec(Vec<ExecArg>),
    /// A known IDE's desktop entry: its `Exec` arguments, the file's place taking the line form.
    ExecWithLine(Vec<ExecArg>, LineArgs),
    /// A user-configured command template (the custom editor setting): each word, already split
    /// like a shell command line, with `{file}`, `{line}` and `{repo}` substituted per open. The
    /// repository is baked in at construction (`template_opener`) rather than threaded through
    /// `command()`, since every other `ArgStyle` opens a file with no repository context at all.
    /// Never runs through a shell.
    Template { words: Vec<String>, repo: PathBuf },
}

/// A detected opener: what the UI sees (`payload`) and what runs (`program`, `style`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opener {
    pub id: String,
    pub name: String,
    pub kind: OpenerKind,
    program: PathBuf,
    style: ArgStyle,
}

/// A program and its arguments; never a shell command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

/// Starts a `LaunchCommand`, handing the app the activation token the UI got for the click, if
/// any (`set_activation`).
pub type Launcher = Arc<dyn Fn(&LaunchCommand, Option<&crate::redact::Secret>) -> Result<(), GbError> + Send + Sync>;

impl Opener {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        kind: OpenerKind,
        program: impl Into<PathBuf>,
        style: ArgStyle,
    ) -> Self {
        Self { id: id.into(), name: name.into(), kind, program: program.into(), style }
    }

    pub fn payload(&self) -> OpenerPayload {
        OpenerPayload { id: self.id.clone(), name: self.name.clone(), kind: self.kind, folders: self.opens_folders() }
    }

    /// Whether it opens a folder: the file manager, the custom command, and the editors that
    /// open one as a project (`FOLDER_EDITORS`). The others (gedit, Notepad++, TextEdit, an
    /// unknown desktop entry) only take files.
    pub fn opens_folders(&self) -> bool {
        match self.kind {
            OpenerKind::FileManager => true,
            OpenerKind::Editor => {
                matches!(self.style, ArgStyle::Template { .. })
                    || FOLDER_EDITORS
                        .iter()
                        .any(|k| if k.ends_with('-') { self.id.starts_with(k) } else { self.id == *k })
            }
            OpenerKind::Chooser | OpenerKind::DefaultApp => false,
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The argv that opens `target` (an absolute path: a file for an editor, its folder for the
    /// file manager), at `line` when the opener supports one.
    pub fn command(&self, target: &Path, line: Option<u32>) -> LaunchCommand {
        let file = target.as_os_str().to_owned();
        if let ArgStyle::Template { words, repo } = &self.style {
            // `{line}` is `1` when none is given, like the working-tree file with no selection:
            // simpler than dropping the whole token, and every template editor accepts line 1.
            let line = line.unwrap_or(1).to_string();
            let file_str = file.to_string_lossy();
            let repo_str = repo.to_string_lossy();
            let args = words
                .iter()
                .map(|w| OsString::from(substitute_template_word(w, &file_str, &line, &repo_str)))
                .collect();
            return LaunchCommand { program: self.program.clone(), args };
        }
        let only_file = [ExecArg::File];
        let (parts, style): (&[ExecArg], Option<LineArgs>) = match &self.style {
            ArgStyle::VsCode => (&only_file, Some(LineArgs::VsCode)),
            ArgStyle::JetBrains => (&only_file, Some(LineArgs::JetBrains)),
            ArgStyle::PathColonLine => (&only_file, Some(LineArgs::PathColonLine)),
            ArgStyle::NotepadPlusPlus => (&only_file, Some(LineArgs::NotepadPlusPlus)),
            ArgStyle::ExplorerSelect | ArgStyle::FinderReveal => (&only_file, None),
            ArgStyle::Exec(parts) => (parts, None),
            ArgStyle::ExecWithLine(parts, l) => (parts, Some(*l)),
            ArgStyle::Template { .. } => unreachable!("handled by the early return above"),
        };
        let mut args = Vec::new();
        for p in parts {
            match p {
                ExecArg::Literal(s) => args.push(s.clone()),
                // The file is always its own argument, never spliced into another string.
                ExecArg::File => match (style, line.filter(|_| self.kind == OpenerKind::Editor)) {
                    (Some(LineArgs::VsCode), Some(n)) => args.extend([os("-g"), at_line(&file, n)]),
                    (Some(LineArgs::JetBrains), Some(n)) => {
                        args.extend([os("--line"), os(&n.to_string()), file.clone()])
                    }
                    (Some(LineArgs::PathColonLine), Some(n)) => args.push(at_line(&file, n)),
                    (Some(LineArgs::NotepadPlusPlus), Some(n)) => args.extend([os(&format!("-n{n}")), file.clone()]),
                    _ => args.push(file.clone()),
                },
                // Flatpak's `@@u … @@` forwarding: no line form, and never a bare path.
                ExecArg::FileUri => args.push(to_file_uri(&file)),
            }
        }
        LaunchCommand { program: self.program.clone(), args }
    }

    /// The argv that shows `file` selected in its folder, for a file manager that can (File
    /// Explorer, Finder); `None` for the others, which open the folder (`command`).
    pub fn reveal_command(&self, file: &Path) -> Option<LaunchCommand> {
        let switch = match self.style {
            ArgStyle::ExplorerSelect => "/select,",
            ArgStyle::FinderReveal => "-R",
            _ => return None,
        };
        Some(LaunchCommand { program: self.program.clone(), args: vec![os(switch), file.as_os_str().to_owned()] })
    }
}

/// Splits a desktop entry's `Exec` value (Desktop Entry Specification, "The Exec key") into the
/// program and its arguments. Field codes: the first `%f`/`%F`/`%u`/`%U` becomes `ExecArg::File`
/// (appended when there's none), the others are dropped, and `%%` is a literal `%`. `None` for
/// an empty or unbalanced line.
pub fn parse_exec(exec: &str) -> Option<(String, Vec<ExecArg>)> {
    // Unquoted whitespace separates; inside double quotes, `\` escapes the next character
    // (the spec allows it before `"`, `` ` ``, `$` and `\`).
    let mut tokens: Vec<String> = Vec::new();
    let mut cur: Option<String> = None;
    let mut in_quotes = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                cur.get_or_insert_with(String::new);
            }
            '\\' if in_quotes => cur.get_or_insert_with(String::new).push(chars.next()?),
            c if c.is_whitespace() && !in_quotes => tokens.extend(cur.take()),
            c => cur.get_or_insert_with(String::new).push(c),
        }
    }
    if in_quotes {
        return None;
    }
    tokens.extend(cur.take());
    let mut it = tokens.into_iter();
    let program = it.next().filter(|p| !p.is_empty() && !p.contains('%'))?;
    let mut args = Vec::new();
    let mut file = false;
    for t in it {
        if matches!(t.as_str(), "%f" | "%F" | "%u" | "%U") {
            if !file {
                args.push(ExecArg::File);
                file = true;
            }
            continue;
        }
        // A file code embedded in a larger argument (`--file=%f`, `sh -c "geany %F"`) isn't a
        // standalone argument, so the Desktop Entry Specification's field-code rule doesn't
        // cover it. Never splice the path into a string — for `sh -c "... %F"` that's a classic
        // injection, running the opened file as a shell command — so treat the whole entry as
        // unsupported (not runnable) instead of just dropping this one argument.
        if has_file_code(&t) {
            return None;
        }
        // Other codes (%i %c %k, the deprecated %d %D %n %N %v %m, unknown ones) are dropped.
        let mut out = String::new();
        let mut cs = t.chars();
        while let Some(c) = cs.next() {
            if c != '%' {
                out.push(c);
            } else if cs.next() == Some('%') {
                out.push('%');
            }
        }
        if !out.is_empty() {
            args.push(ExecArg::Literal(out.into()));
        }
    }
    if !file {
        args.push(ExecArg::File);
    }
    Some((program, args))
}

/// Whether `t` holds a `%f`/`%F`/`%u`/`%U` (not a `%%`-escaped one).
fn has_file_code(t: &str) -> bool {
    let mut cs = t.chars();
    while let Some(c) = cs.next() {
        if c == '%' && matches!(cs.next(), Some('f' | 'F' | 'u' | 'U')) {
            return true;
        }
    }
    false
}

/// The desktop entry id that handles a MIME type (`xdg-mime query default`).
pub type MimeDefault = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Where detection looks. `from_system` reads the real environment; tests build their own.
pub struct DetectEnv {
    /// `$PATH`, in order.
    pub path: Vec<PathBuf>,
    pub home: Option<PathBuf>,
    /// `$XDG_DATA_HOME` then `$XDG_DATA_DIRS` (Flatpak's and Snap's exports are listed there):
    /// each may have an `applications/` directory. Earlier directories take precedence.
    pub data_dirs: Vec<PathBuf>,
    /// The desktop entry id (`org.gnome.Nautilus.desktop`) that handles a MIME type.
    pub mime_default: MimeDefault,
    /// GitVolt's own executable: an entry that runs it is never offered.
    pub self_exe: Option<PathBuf>,
}

impl DetectEnv {
    pub fn from_system() -> Self {
        let path: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).filter(|d| d.is_absolute()).collect())
            .unwrap_or_default();
        let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute());
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        let mut data_dirs: Vec<PathBuf> = std::env::var_os("XDG_DATA_DIRS")
            .map(|d| std::env::split_paths(&d).filter(|p| p.is_absolute()).collect::<Vec<_>>())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| vec![PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")]);
        // Flatpak's and Snap's exports, in case the session didn't add them to XDG_DATA_DIRS.
        let exports = [
            home.as_ref().map(|h| h.join(".local/share/flatpak/exports/share")),
            Some("/var/lib/flatpak/exports/share".into()),
            Some("/var/lib/snapd/desktop".into()),
        ];
        for d in exports.into_iter().flatten() {
            if !data_dirs.contains(&d) {
                data_dirs.push(d);
            }
        }
        let xdg_mime = find_in_path(&path, "xdg-mime");
        Self {
            path,
            home,
            data_dirs: data_home.into_iter().chain(data_dirs).collect(),
            mime_default: Box::new(move |mime| xdg_mime.as_deref().and_then(|x| query_default(x, mime))),
            self_exe: std::env::current_exe().ok(),
        }
    }
}

/// `xdg-mime query default <mime>` (argv only), given two seconds.
fn query_default(xdg_mime: &Path, mime: &str) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new(xdg_mime)
        .args(["query", "default", mime])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let id = out.lines().next()?.trim();
    (id.ends_with(".desktop") && !id.contains('/')).then(|| id.to_string())
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && crate::platform::fs::mode(&m) & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

fn find_in_path(path: &[PathBuf], name: &str) -> Option<PathBuf> {
    path.iter().map(|d| d.join(name)).find(|p| is_executable(p))
}

/// A desktop entry's program: an absolute executable, or a bare name found on `PATH` (Windows:
/// with `PATHEXT`, and `\` separates a path too).
fn resolve_program(env: &DetectEnv, program: &str) -> Option<PathBuf> {
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    if program.contains(separators) {
        let p = PathBuf::from(program);
        return (p.is_absolute() && is_executable(&p)).then_some(p);
    }
    #[cfg(windows)]
    return win_detect::find_program(
        &env.path,
        &win_detect::runnable_exts(&std::env::var("PATHEXT").unwrap_or_default()),
        program,
    );
    #[cfg(not(windows))]
    find_in_path(&env.path, program)
}

/// IntelliJ-platform IDEs, by launcher name (Toolbox script, `<name>` or `<name>.sh` on `PATH`,
/// and the product part of their desktop ids).
const JETBRAINS: &[(&str, &str)] = &[
    ("idea", "IntelliJ IDEA"),
    ("phpstorm", "PhpStorm"),
    ("webstorm", "WebStorm"),
    ("pycharm", "PyCharm"),
    ("goland", "GoLand"),
    ("clion", "CLion"),
    ("rider", "Rider"),
    ("rubymine", "RubyMine"),
    ("rustrover", "RustRover"),
    ("datagrip", "DataGrip"),
    ("dataspell", "DataSpell"),
];

/// The editors that open a folder given as their file argument (`code <dir>`, `idea <dir>`,
/// `subl <dir>`, `zed <dir>`, `open -a BBEdit <dir>`): by id, `jetbrains-` for every IDE of theirs.
const FOLDER_EDITORS: &[&str] =
    &["vscode", "cursor", "vscodium", "jetbrains-", "sublime", "zed", "bbedit", "nova", "textmate", CUSTOM_ID];

/// The editors listed first, in this order; then the rest alphabetically.
const KNOWN_ORDER: &[&str] =
    &["vscode", "vscodium", "jetbrains-", "sublime", "zed", "kate", "gedit", "gnome-text-editor"];

fn rank(o: &Opener) -> (usize, usize, String) {
    let known = KNOWN_ORDER
        .iter()
        .position(|k| if k.ends_with('-') { o.id.starts_with(k) } else { o.id == *k })
        .unwrap_or(KNOWN_ORDER.len());
    let jb = o.id.strip_prefix("jetbrains-").and_then(|p| JETBRAINS.iter().position(|(k, _)| *k == p)).unwrap_or(0);
    (known, jb, o.name.to_lowercase())
}

/// Every opener found: text editors and IDEs (the known ones first), then the file manager.
pub fn detect(env: &DetectEnv) -> Vec<Opener> {
    #[cfg(unix)]
    let mut found = desktop::editors(env);
    #[cfg(not(unix))]
    let mut found: Vec<Opener> = Vec::new();

    // Launchers without a desktop entry (a Toolbox script, a tarball's `bin/` on PATH). The
    // desktop entry wins when both exist.
    let in_path = |names: &[&str]| names.iter().find_map(|n| find_in_path(&env.path, n));
    let mut supplement = |id: &str, name: &str, program: Option<PathBuf>, style: ArgStyle| {
        if let Some(p) = program.filter(|_| !found.iter().any(|o| o.id == id)) {
            found.push(Opener::new(id, name, OpenerKind::Editor, p, style));
        }
    };
    supplement("vscode", "VS Code", in_path(&["code"]), ArgStyle::VsCode);
    supplement("vscodium", "VSCodium", in_path(&["codium"]), ArgStyle::VsCode);
    let toolbox = env.home.as_ref().map(|h| h.join(".local/share/JetBrains/Toolbox/scripts"));
    for (key, name) in JETBRAINS {
        let script = toolbox.as_ref().map(|t| t.join(key)).filter(|p| is_executable(p));
        supplement(
            &format!("jetbrains-{key}"),
            name,
            script.or_else(|| in_path(&[key, &format!("{key}.sh")])),
            ArgStyle::JetBrains,
        );
    }
    let opt_sublime = Some(PathBuf::from("/opt/sublime_text/sublime_text")).filter(|p| is_executable(p));
    supplement("sublime", "Sublime Text", in_path(&["subl", "sublime_text"]).or(opt_sublime), ArgStyle::PathColonLine);
    let local_zed = env.home.as_ref().map(|h| h.join(".local/bin/zed")).filter(|p| is_executable(p));
    supplement("zed", "Zed", in_path(&["zed", "zeditor"]).or(local_zed), ArgStyle::PathColonLine);
    found.sort_by_key(rank);

    // The `inode/directory` default, else `xdg-open` on the folder.
    #[cfg(unix)]
    let manager = (env.mime_default)("inode/directory")
        .and_then(|id| desktop::entry_opener(env, &id, "file-manager", OpenerKind::FileManager));
    #[cfg(not(unix))]
    let manager: Option<Opener> = None;
    let manager = manager.or_else(|| {
        find_in_path(&env.path, "xdg-open").map(|p| {
            Opener::new("file-manager", "File manager", OpenerKind::FileManager, p, ArgStyle::Exec(vec![ExecArg::File]))
        })
    });
    found.extend(manager);
    found
}

/// This OS's openers (the seam other OSes plug into). Linux: XDG desktop entries,
/// Toolbox scripts and `PATH`. Windows: `PATH`, install folders, the Toolbox, File Explorer.
/// macOS: `PATH`, app bundles, the Toolbox, Finder.
pub fn detect_system() -> Vec<Opener> {
    #[cfg(target_os = "linux")]
    return detect(&DetectEnv::from_system());
    #[cfg(windows)]
    return win_detect::detect(&win_detect::WinEnv::from_system());
    #[cfg(target_os = "macos")]
    return mac_detect::detect(&mac_detect::MacEnv::from_system());
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    return Vec::new();
}

fn os(s: &str) -> OsString {
    OsStr::new(s).to_owned()
}

/// `<file>:<line>`, the form VS Code's `-g`, Sublime Text and Zed take.
fn at_line(file: &OsStr, n: u32) -> OsString {
    let mut s = file.to_owned();
    s.push(format!(":{n}"));
    s
}

/// `file://` plus a percent-encoded path: what Flatpak's `@@u … @@` forwarding needs,
/// since the document portal (which exports the file into the sandbox) takes a URI, not a path.
/// On unix this operates on the path's raw bytes, so a non-UTF-8 name's
/// exact bytes reach the URI instead of a lossy `to_string_lossy()` replacement pointing at the
/// wrong path.
#[cfg(unix)]
fn to_file_uri(file: &OsStr) -> OsString {
    use std::os::unix::ffi::OsStrExt;
    percent_encode_file_uri(file.as_bytes())
}

/// Without direct byte access to `OsStr` (non-unix), this falls back to a lossy conversion: a
/// worse but still-functional URI for the rare non-UTF-8 name, on a platform Flatpak (the only
/// caller of `ExecArg::FileUri`) doesn't target anyway.
#[cfg(not(unix))]
fn to_file_uri(file: &OsStr) -> OsString {
    percent_encode_file_uri(file.to_string_lossy().as_bytes())
}

/// `file://` plus `bytes`, percent-encoded exactly: operating on the raw
/// bytes, not a lossy UTF-8 string, so a non-UTF-8 file name's exact bytes reach the URI instead
/// of the U+FFFD replacement character silently pointing at the wrong path.
fn percent_encode_file_uri(bytes: &[u8]) -> OsString {
    let mut out = String::from("file://");
    for &b in bytes {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    OsString::from(out)
}

#[cfg(test)]
pub(super) mod tests;
