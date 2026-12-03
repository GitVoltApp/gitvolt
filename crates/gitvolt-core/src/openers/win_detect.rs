//! "Open in…" on Windows: the editors and IDEs found on `PATH` (with `PATHEXT`) and in their
//! per-user and per-machine install folders, JetBrains IDEs through the Toolbox (its
//! `state.json`, else its shell scripts), and File Explorer.
//!
//! Plain file checks only, so the tests run anywhere (on fake folders); `WinEnv::from_system`
//! reads the real environment on Windows.
//!
//! A launcher may be a `.cmd` shim (`code.cmd`, a Toolbox script): it runs as an argv like any
//! other, and std's `Command` runs a batch file through `cmd.exe` with each argument escaped
//! for it (Rust's documented batch-file escaping, the CVE-2024-24576 fix; an argument it can't
//! escape safely fails the spawn). That holds whatever the shim does inside, unlike calling
//! `Code.exe` with its `cli.js` directly, which depends on each editor's install layout.

use super::{ArgStyle, JETBRAINS, Opener, OpenerKind};
use std::path::{Path, PathBuf};

/// The extensions a `Command` can start directly, in `PATHEXT`'s default order. `PATHEXT` may
/// list more (`.js`, `.vbs`, …), which only the shell knows how to run.
const RUNNABLE: &[&str] = &[".com", ".exe", ".bat", ".cmd"];

/// Where detection looks. `from_system` reads the real environment; tests build their own.
pub struct WinEnv {
    /// `%PATH%`, in order.
    pub path: Vec<PathBuf>,
    /// `%PATHEXT%`'s runnable extensions (`runnable_exts`), lowercase with the dot.
    pub pathext: Vec<String>,
    /// `%LOCALAPPDATA%`: per-user installs (`Programs\…`) and the JetBrains Toolbox.
    pub local_app_data: Option<PathBuf>,
    /// `%ProgramW6432%`, `%ProgramFiles%`, `%ProgramFiles(x86)%`: per-machine installs.
    pub program_files: Vec<PathBuf>,
    /// `%SystemRoot%`, where `explorer.exe` is.
    pub system_root: Option<PathBuf>,
}

impl WinEnv {
    #[cfg(windows)]
    pub fn from_system() -> Self {
        let var = |k: &str| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
        let path = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).filter(|d| d.is_absolute()).collect())
            .unwrap_or_default();
        let mut program_files: Vec<PathBuf> = Vec::new();
        for p in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"].into_iter().filter_map(var) {
            if !program_files.contains(&p) {
                program_files.push(p);
            }
        }
        Self {
            path,
            pathext: runnable_exts(&std::env::var("PATHEXT").unwrap_or_default()),
            local_app_data: var("LOCALAPPDATA"),
            program_files,
            system_root: var("SystemRoot").or_else(|| var("windir")),
        }
    }
}

/// `PATHEXT`'s extensions that a `Command` can start (`RUNNABLE`), in its order; the default
/// order when it lists none.
pub fn runnable_exts(pathext: &str) -> Vec<String> {
    let exts: Vec<String> =
        pathext.split(';').map(|e| e.trim().to_ascii_lowercase()).filter(|e| RUNNABLE.contains(&e.as_str())).collect();
    if exts.is_empty() { RUNNABLE.iter().map(|e| e.to_string()).collect() } else { exts }
}

/// `name` on `path`, as Windows finds a command: in each folder in turn, `name` plus each of
/// `exts`, or `name` itself when it already ends in one of them. An extensionless file (VS Code's
/// `bin\code`, a script for Git Bash) is never a match: Windows can't start it.
pub fn find_program(path: &[PathBuf], exts: &[String], name: &str) -> Option<PathBuf> {
    let lower = name.to_ascii_lowercase();
    let names: Vec<String> = if exts.iter().any(|e| lower.ends_with(e.as_str())) {
        vec![name.to_string()]
    } else {
        exts.iter().map(|e| format!("{name}{e}")).collect()
    };
    path.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file())
}

/// `base` joined with `parts`, one component each.
fn under(base: &Path, parts: &[&str]) -> PathBuf {
    parts.iter().fold(base.to_path_buf(), |p, part| p.join(part))
}

/// The JetBrains IDEs the Toolbox installed, from its `state.json`: each tool's install folder
/// joined with its launch command (`bin\idea64.exe`), keyed by our launcher name (`idea`). Read
/// leniently: a missing or unreadable file, or an entry without these fields, is skipped.
pub fn toolbox_state(local_app_data: &Path) -> Vec<(String, PathBuf)> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Tool {
        install_location: Option<PathBuf>,
        launch_command: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct State {
        #[serde(default)]
        tools: Vec<serde_json::Value>,
    }
    let file = under(local_app_data, &["JetBrains", "Toolbox", "state.json"]);
    let Some(state) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<State>(&b).ok()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for tool in state.tools.into_iter().filter_map(|t| serde_json::from_value::<Tool>(t).ok()) {
        let (Some(dir), Some(cmd)) = (tool.install_location, tool.launch_command) else { continue };
        // `bin/idea64.exe` or `bin\idea64.exe`: one component each, so it stays under `dir`.
        let parts: Vec<&str> = cmd.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
        if !dir.is_absolute() || parts.iter().any(|p| *p == ".." || p.contains(':')) {
            continue;
        }
        let exe = under(&dir, &parts);
        let stem = exe.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let key = stem.strip_suffix("64").unwrap_or(&stem).to_string();
        if JETBRAINS.iter().any(|(k, _)| *k == key) && exe.is_file() && !out.iter().any(|(k, _)| *k == key) {
            out.push((key, exe));
        }
    }
    out
}

/// Every opener found: editors and IDEs (the known ones first, as on Linux), then File Explorer.
pub fn detect(env: &WinEnv) -> Vec<Opener> {
    let mut found: Vec<Opener> = Vec::new();
    let in_path = |names: &[&str]| names.iter().find_map(|n| find_program(&env.path, &env.pathext, n));
    // Per-user installs (`%LOCALAPPDATA%\Programs\…`) before per-machine ones.
    let installed = |user: &[&str], machine: &[&str]| {
        let user = env.local_app_data.iter().map(|l| under(&l.join("Programs"), user));
        let machine = env.program_files.iter().map(|p| under(p, machine));
        user.chain(machine).find(|p| p.is_file())
    };
    let mut add = |id: &str, name: &str, program: Option<PathBuf>, style: ArgStyle| {
        if let Some(p) = program.filter(|_| !found.iter().any(|o| o.id == id)) {
            found.push(Opener::new(id, name, OpenerKind::Editor, p, style));
        }
    };
    let code = ["Microsoft VS Code", "bin", "code.cmd"];
    add("vscode", "VS Code", in_path(&["code"]).or_else(|| installed(&code, &code)), ArgStyle::VsCode);
    let cursor = ["cursor", "resources", "app", "bin", "cursor.cmd"];
    add("cursor", "Cursor", in_path(&["cursor"]).or_else(|| installed(&cursor, &cursor)), ArgStyle::VsCode);
    let codium = ["VSCodium", "bin", "codium.cmd"];
    add("vscodium", "VSCodium", in_path(&["codium"]).or_else(|| installed(&codium, &codium)), ArgStyle::VsCode);

    // JetBrains: the Toolbox's own record of each IDE's executable, else its shell script, else
    // a launcher on PATH (a standalone install's `bin`).
    let state = env.local_app_data.as_deref().map(toolbox_state).unwrap_or_default();
    let scripts = env.local_app_data.as_ref().map(|l| under(l, &["JetBrains", "Toolbox", "scripts"]));
    for (key, name) in JETBRAINS {
        let from_state = state.iter().find(|(k, _)| k == key).map(|(_, exe)| exe.clone());
        let script = || scripts.as_ref().and_then(|s| find_program(std::slice::from_ref(s), &env.pathext, key));
        let program = from_state.or_else(script).or_else(|| in_path(&[&format!("{key}64"), key]));
        add(&format!("jetbrains-{key}"), name, program, ArgStyle::JetBrains);
    }

    let sublime = ["Sublime Text", "subl.exe"];
    let sublime3 = ["Sublime Text 3", "subl.exe"];
    add(
        "sublime",
        "Sublime Text",
        in_path(&["subl"]).or_else(|| installed(&sublime, &sublime)).or_else(|| installed(&sublime3, &sublime3)),
        ArgStyle::PathColonLine,
    );
    let npp = ["Notepad++", "notepad++.exe"];
    add(
        "notepad-plus-plus",
        "Notepad++",
        in_path(&["notepad++"]).or_else(|| installed(&npp, &npp)),
        ArgStyle::NotepadPlusPlus,
    );
    add("zed", "Zed", in_path(&["zed"]), ArgStyle::PathColonLine);
    found.sort_by_key(super::rank);

    let explorer = env.system_root.as_ref().map_or_else(|| PathBuf::from("explorer.exe"), |r| r.join("explorer.exe"));
    found.push(Opener::new(
        "file-manager",
        "File Explorer",
        OpenerKind::FileManager,
        explorer,
        ArgStyle::ExplorerSelect,
    ));
    found
}

#[cfg(test)]
mod tests;
