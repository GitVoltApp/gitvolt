use super::launch::{explorer_args, url_opener_using};
use super::template::tokenize_template;
use super::*;
use crate::error::GbErrorKind;

fn lit(s: &str) -> ExecArg {
    ExecArg::Literal(s.into())
}

pub(super) fn args(c: &LaunchCommand) -> Vec<String> {
    c.args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
}

#[test]
fn exec_lines_split_into_program_and_arguments() {
    assert_eq!(
        parse_exec(r#""/home/u/.local/share/JetBrains/Toolbox/apps/phpstorm/bin/phpstorm" %u"#),
        Some(("/home/u/.local/share/JetBrains/Toolbox/apps/phpstorm/bin/phpstorm".into(), vec![ExecArg::File]))
    );
    assert_eq!(
        parse_exec("nautilus --new-window %U"),
        Some(("nautilus".into(), vec![lit("--new-window"), ExecArg::File]))
    );
    // No field code: the file goes last.
    assert_eq!(parse_exec("gedit"), Some(("gedit".into(), vec![ExecArg::File])));
    // Only the first file code counts; icon/name/location codes are dropped; %% is a literal %.
    assert_eq!(parse_exec("ed %i %c %k %f %F 100%%"), Some(("ed".into(), vec![ExecArg::File, lit("100%")])));
    // Quoting: spaces and escaped characters stay inside one argument.
    assert_eq!(
        parse_exec(r#""/opt/My Editor/bin/ed" "--title=a \"b\" \\ \$c" %f"#),
        Some(("/opt/My Editor/bin/ed".into(), vec![lit(r#"--title=a "b" \ $c"#), ExecArg::File]))
    );
    assert_eq!(parse_exec(""), None);
    assert_eq!(parse_exec("\"unbalanced %f"), None);
}

#[test]
fn each_style_opens_the_file_at_the_line() {
    let f = Path::new("/repo/src/a b.php");
    let code = Opener::new("vscode", "VS Code", OpenerKind::Editor, "/usr/bin/code", ArgStyle::VsCode);
    assert_eq!(args(&code.command(f, Some(12))), ["-g", "/repo/src/a b.php:12"]);
    assert_eq!(args(&code.command(f, None)), ["/repo/src/a b.php"]);
    assert_eq!(code.command(f, None).program, Path::new("/usr/bin/code"));
    let jb = Opener::new("jetbrains-phpstorm", "PhpStorm", OpenerKind::Editor, "/t/phpstorm", ArgStyle::JetBrains);
    assert_eq!(args(&jb.command(f, Some(7))), ["--line", "7", "/repo/src/a b.php"]);
    assert_eq!(args(&jb.command(f, None)), ["/repo/src/a b.php"]);
    let zed = Opener::new("zed", "Zed", OpenerKind::Editor, "/usr/bin/zed", ArgStyle::PathColonLine);
    assert_eq!(args(&zed.command(f, Some(3))), ["/repo/src/a b.php:3"]);
    let text = Opener::new(
        "text-editor",
        "Text Editor",
        OpenerKind::Editor,
        "/usr/bin/gnome-text-editor",
        ArgStyle::Exec(vec![lit("--standalone"), ExecArg::File, lit("-x")]),
    );
    assert_eq!(
        args(&text.command(f, Some(3))),
        ["--standalone", "/repo/src/a b.php", "-x"],
        "an Exec opener takes no line"
    );
    let files = Opener::new(
        "file-manager",
        "Files",
        OpenerKind::FileManager,
        "/usr/bin/nautilus",
        ArgStyle::Exec(vec![lit("--new-window"), ExecArg::File]),
    );
    assert_eq!(args(&files.command(Path::new("/repo/src"), Some(3))), ["--new-window", "/repo/src"]);
}

/// A `FileUri` field code becomes a percent-encoded `file://` URI, not a path.
#[test]
fn file_uri_args_are_percent_encoded_uris() {
    let flatpak = Opener::new(
        "jetbrains-idea",
        "IntelliJ IDEA",
        OpenerKind::Editor,
        "/usr/bin/flatpak",
        ArgStyle::Exec(vec![lit("run"), lit("--command=idea"), lit("@@u"), ExecArg::FileUri, lit("@@")]),
    );
    assert_eq!(
        args(&flatpak.command(Path::new("/repo/src/a b.php"), Some(5))),
        ["run", "--command=idea", "@@u", "file:///repo/src/a%20b.php", "@@"],
        "no line form for a URI code either"
    );
}

/// A non-UTF-8 file name's exact bytes must reach the URI, not the
/// U+FFFD replacement `to_string_lossy()` would substitute (which would point at the wrong
/// path entirely).
#[cfg(unix)] // non-UTF-8 file names exist only on Unix
#[test]
fn file_uri_preserves_non_utf8_bytes_exactly() {
    use std::os::unix::ffi::OsStringExt;
    let raw = std::ffi::OsString::from_vec(vec![b'/', b'a', 0xFF, b'.', b't', b'x', b't']);
    let opener = Opener::new("x", "X", OpenerKind::Editor, "/usr/bin/x", ArgStyle::Exec(vec![ExecArg::FileUri]));
    let c = opener.command(Path::new(&raw), None);
    assert_eq!(args(&c), ["file:///a%FF.txt"]);
}

#[test]
fn a_custom_template_substitutes_file_line_and_repo() {
    let tmp = tempfile::tempdir().unwrap();
    let zz = executable(&tmp.path().join("bin/zz"));
    let env = DetectEnv {
        path: vec![tmp.path().join("bin")],
        home: None,
        data_dirs: vec![],
        mime_default: Box::new(|_| None),
        self_exe: None,
    };
    let o = template_opener(
        "custom",
        "Custom",
        r#"zz --repo="{repo}" "{file}:{line}""#,
        tmp.path().join("work/repo"),
        &env,
    )
    .unwrap();
    assert_eq!(o.program(), zz);
    let c = o.command(Path::new("/w/a b.php"), Some(9));
    assert_eq!(c.program, zz);
    assert_eq!(args(&c), [format!("--repo={}", tmp.path().join("work/repo").display()), "/w/a b.php:9".into()]);
    // No line: the template's `{line}` becomes `1`, like opening at the top of the file.
    assert_eq!(args(&o.command(Path::new("/w/a b.php"), None)).last().unwrap(), "/w/a b.php:1");
}

/// Chained `.replace()` calls re-scan already-substituted
/// text, so a file whose name literally contains `{repo}` would get double-substituted. One
/// left-to-right pass must never look at text it just inserted.
#[test]
fn template_substitution_never_rescans_inserted_text() {
    let tmp = tempfile::tempdir().unwrap();
    executable(&tmp.path().join("zz"));
    let env = DetectEnv {
        path: vec![tmp.path().to_path_buf()],
        home: None,
        data_dirs: vec![],
        mime_default: Box::new(|_| None),
        self_exe: None,
    };
    let o = template_opener("custom", "Custom", "zz {file} {repo}", "/r{file}", &env).unwrap();
    let c = o.command(Path::new("/w/x{repo}.txt"), Some(3));
    assert_eq!(args(&c), ["/w/x{repo}.txt", "/r{file}"], "neither substitution re-triggers on the other's output");
}

#[test]
fn a_custom_template_with_no_such_program_is_not_found() {
    let env =
        DetectEnv { path: vec![], home: None, data_dirs: vec![], mime_default: Box::new(|_| None), self_exe: None };
    let err = template_opener("custom", "Custom", "nope {file}", "/repo", &env).unwrap_err();
    assert_eq!(err.kind, GbErrorKind::NotFound);
    let err = template_opener("custom", "Custom", "  ", "/repo", &env).unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
    let err = template_opener("custom", "Custom", r#"ed "unterminated {file}"#, "/repo", &env).unwrap_err();
    assert_eq!(err.kind, GbErrorKind::InvalidInput);
}

/// The shell-program rule, applied to the custom template: a placeholder can never sit inside a shell's
/// `-c` script, whole-word or embedded, since that argument is parsed as shell code.
#[test]
fn a_shell_c_script_holding_a_placeholder_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["sh", "bash"] {
        executable(&tmp.path().join(name));
    }
    let env = DetectEnv {
        path: vec![tmp.path().to_path_buf()],
        home: None,
        data_dirs: vec![],
        mime_default: Box::new(|_| None),
        self_exe: None,
    };
    let embedded = template_opener("custom", "Custom", r#"sh -c "geany {file}""#, "/repo", &env).unwrap_err();
    assert_eq!(embedded.kind, GbErrorKind::InvalidInput);
    let whole_word = template_opener("custom", "Custom", r#"sh -c "{file}""#, "/repo", &env).unwrap_err();
    assert_eq!(whole_word.kind, GbErrorKind::InvalidInput);
    let other_shell = template_opener("custom", "Custom", r#"bash -c "echo {line}""#, "/repo", &env).unwrap_err();
    assert_eq!(other_shell.kind, GbErrorKind::InvalidInput);
    // A placeholder outside the -c script (its own argument, becoming a positional parameter)
    // is still safe and accepted, exactly like the desktop-entry precedent.
    template_opener("custom", "Custom", r#"sh -c 'ed "$1"' sh {file}"#, "/repo", &env).unwrap();
    // A non-shell program is never checked at all.
    executable(&tmp.path().join("zz"));
    template_opener("custom", "Custom", "zz -c {file}", "/repo", &env).unwrap();
}

/// The code flag isn't always a bare `-c`: option clusters, long forms, attached values and
/// other interpreters (python, perl, node…), reached directly or through `env`, are refused too.
#[test]
fn every_code_flag_form_holding_a_placeholder_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["sh", "bash", "fish", "env", "python3", "perl", "node", "php"] {
        executable(&tmp.path().join(name));
    }
    let env = DetectEnv {
        path: vec![tmp.path().to_path_buf()],
        home: None,
        data_dirs: vec![],
        mime_default: Box::new(|_| None),
        self_exe: None,
    };
    for template in [
        r#"bash -lc "vim {file}""#,
        r#"bash -ec {file}"#,
        r#"fish --command "vim {file}""#,
        r#"sh -c{file}"#,
        r#"env FOO=1 bash -lc "vim {file}""#,
        r#"python3 -c "import os; os.system('vim {file}')""#,
        r#"perl -e "system('vim', '{file}')""#,
        r#"node --eval={file}"#,
        r#"php -r "{file}""#,
    ] {
        let err = template_opener("custom", "Custom", template, "/repo", &env).expect_err(template);
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{template}");
    }
    // Positional arguments after the code stay allowed.
    template_opener("custom", "Custom", r#"bash -lc 'vim "$1"' bash {file}"#, "/repo", &env).unwrap();
    template_opener("custom", "Custom", r#"python3 -c 'import sys; print(sys.argv[1])' {file}"#, "/repo", &env)
        .unwrap();
}

/// Windows: a bare name is found with `PATHEXT` (`code` is `code.cmd`), never as an
/// extensionless file, which Windows can't start; a path names its file exactly.
#[cfg(windows)]
#[test]
fn a_custom_template_finds_its_program_with_pathext() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("code"), "").unwrap();
    let env = DetectEnv {
        path: vec![bin.clone()],
        home: None,
        data_dirs: vec![],
        mime_default: Box::new(|_| None),
        self_exe: None,
    };
    assert_eq!(
        template_opener("custom", "Custom", "code -g {file}:{line}", "/repo", &env).unwrap_err().kind,
        GbErrorKind::NotFound
    );
    std::fs::write(bin.join("code.cmd"), "").unwrap();
    assert_eq!(
        template_opener("custom", "Custom", "code -g {file}:{line}", "/repo", &env).unwrap().program(),
        bin.join("code.cmd")
    );
    let full = format!(r#""{}" {{file}}"#, bin.join("code.cmd").display());
    assert_eq!(template_opener("custom", "Custom", &full, "/repo", &env).unwrap().program(), bin.join("code.cmd"));
}

/// Windows: `cmd` and Windows PowerShell read their remaining arguments as one command line,
/// so a placeholder anywhere is code there; other shells are recognized with their extension
/// (`bash.exe`) and PowerShell's flags in any case (`-Command`).
#[cfg(windows)]
#[test]
fn windows_command_interpreters_never_take_a_placeholder() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["cmd", "powershell", "pwsh", "bash"] {
        executable(&tmp.path().join(name));
    }
    let env = DetectEnv {
        path: vec![tmp.path().to_path_buf()],
        home: None,
        data_dirs: vec![],
        mime_default: Box::new(|_| None),
        self_exe: None,
    };
    for template in [
        r#"cmd /c start "" {file}"#,
        "CMD.EXE /k notepad {file}",
        "powershell {file}",
        "powershell.exe -File x.ps1 {file}",
        "pwsh -Command {file}",
        r#"bash.exe -c "vim {file}""#,
    ] {
        let err = template_opener("custom", "Custom", template, "/repo", &env).expect_err(template);
        assert_eq!(err.kind, GbErrorKind::InvalidInput, "{template}");
    }
    template_opener("custom", "Custom", "pwsh -File x.ps1 {file}", "/repo", &env).unwrap();
    template_opener("custom", "Custom", "cmd /c notepad.exe", "/repo", &env).unwrap();
}

#[test]
fn tokenize_template_handles_quotes_and_escapes() {
    assert_eq!(tokenize_template(r#"code --goto "{file}:{line}""#).unwrap(), vec!["code", "--goto", "{file}:{line}"]);
    #[cfg(unix)]
    assert_eq!(tokenize_template(r"ed \{literal\}").unwrap(), vec!["ed", "{literal}"]);
    #[cfg(windows)]
    assert_eq!(
        tokenize_template(r#""C:\Program Files\Ed\ed.exe" C:\x\{file}"#).unwrap(),
        vec![r"C:\Program Files\Ed\ed.exe", r"C:\x\{file}"]
    );
    assert_eq!(tokenize_template("'single word' plain").unwrap(), vec!["single word", "plain"]);
    assert_eq!(tokenize_template("").unwrap(), Vec::<String>::new());
}

/// A fake program at `path` (Windows: `path.exe`, so `PATHEXT` finds it); returns its path.
pub(super) fn executable(path: &Path) -> PathBuf {
    let path = if cfg!(windows) { path.with_extension("exe") } else { path.to_path_buf() };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "#!/bin/sh\n").unwrap();
    crate::platform::fs::set_mode(&path, 0o755).unwrap();
    path
}

/// Writes `dir/applications/<id>` (`id` may hold a subdirectory).
#[cfg(unix)] // helper of Unix-only tests
pub(super) fn desktop(dir: &Path, id: &str, body: &str) {
    let path = dir.join("applications").join(id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

#[test]
fn exec_field_codes_are_expanded_dropped_or_refused_as_the_spec_says() {
    // Deprecated (%d %D %n %N %v %m) and unknown (%z) codes are dropped.
    assert_eq!(parse_exec("ed %d %D %n %N %v %m %z -x %F"), Some(("ed".into(), vec![lit("-x"), ExecArg::File])));
    // A file code inside a larger argument is never spliced into that argument: the whole
    // entry is refused (not runnable), not silently repaired by dropping the argument.
    assert_eq!(parse_exec("ed --file=%f --y"), None, "an embedded field code makes the entry unsupported");
    assert_eq!(
        parse_exec("ed 100%%f"),
        Some(("ed".into(), vec![lit("100%f"), ExecArg::File])),
        "an escaped %% is not a code"
    );
    // Flatpak's file forwarding keeps its markers around the file.
    assert_eq!(
        parse_exec("/usr/bin/flatpak run --command=code com.visualstudio.code @@ %F @@"),
        Some((
            "/usr/bin/flatpak".into(),
            vec![lit("run"), lit("--command=code"), lit("com.visualstudio.code"), lit("@@"), ExecArg::File, lit("@@")]
        ))
    );
    // A program can't be a field code.
    assert_eq!(parse_exec("%f"), None);
}

/// An `Exec` line that wraps the opened file in a shell (a common way to set
/// environment variables for an editor) must never be offered, since the field code isn't
/// its own argument and splicing it in would let the opened file run as a shell command.
#[test]
fn a_field_code_wrapped_in_a_shell_argument_is_rejected() {
    assert_eq!(
        parse_exec(r#"sh -c "GTK_THEME=Adwaita:dark geany %F""#),
        None,
        "sh -c \"... %F\" must be refused, not turned into `sh -c <path>`"
    );
    assert_eq!(parse_exec(r#"sh -c "geany %F""#), None);
    // A normal, standalone field code still works.
    assert_eq!(parse_exec("code %F"), Some(("code".into(), vec![ExecArg::File])));
    // A shell wrapper is still accepted when the file is its own token (`%f`), not spliced
    // into another argument.
    let (program, args) =
        parse_exec(r#"sh -c 'ed "$1"' sh %f"#).expect("the file is its own argument, so this is runnable");
    assert_eq!(program, "sh");
    assert_eq!(
        args.iter().filter(|a| **a == ExecArg::File).count(),
        1,
        "the file appears exactly once, as its own argument: {args:?}"
    );
    // %% still escapes to a literal % rather than being seen as an embedded field code.
    assert_eq!(parse_exec("ed --level=100%%"), Some(("ed".into(), vec![lit("--level=100%"), ExecArg::File])));
}

#[cfg(unix)] // xdg-open, touch and sh scripts as the launched programs
#[test]
fn toolbox_scripts_and_path_supplement_the_desktop_entries_and_the_file_manager_comes_last() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (bin, home, data, sys) =
        (root.join("bin"), root.join("home"), root.join("home/.local/share"), root.join("usr/share"));
    executable(&bin.join("code"));
    executable(&bin.join("nautilus"));
    executable(&bin.join("webstorm.sh"));
    // Not executable: ignored.
    std::fs::write(bin.join("subl"), "").unwrap();
    executable(&data.join("JetBrains/Toolbox/scripts/phpstorm"));
    desktop(
        &sys,
        "org.gnome.Nautilus.desktop",
        "[Desktop Entry]\nType=Application\nName=Files\nExec=nautilus --new-window %U\nCategories=GNOME;Utility;Core;FileManager;\n",
    );
    let env = DetectEnv {
        path: vec![bin.clone()],
        home: Some(home),
        data_dirs: vec![data, sys],
        mime_default: Box::new(|mime| (mime == "inode/directory").then(|| "org.gnome.Nautilus.desktop".into())),
        self_exe: None,
    };
    let found = detect(&env);
    let summary: Vec<(&str, &str, OpenerKind)> =
        found.iter().map(|o| (o.id.as_str(), o.name.as_str(), o.kind)).collect();
    assert_eq!(
        summary,
        [
            ("vscode", "VS Code", OpenerKind::Editor),
            ("jetbrains-phpstorm", "PhpStorm", OpenerKind::Editor),
            ("jetbrains-webstorm", "WebStorm", OpenerKind::Editor),
            ("file-manager", "Files", OpenerKind::FileManager),
        ]
    );
    assert_eq!(found[0].program(), bin.join("code"));
    assert_eq!(found[1].program(), root.join("home/.local/share/JetBrains/Toolbox/scripts/phpstorm"));
    assert_eq!(found[2].program(), bin.join("webstorm.sh"));
    assert_eq!(args(&found[3].command(Path::new("/r/src"), Some(3))), ["--new-window", "/r/src"]);
}

#[cfg(unix)] // xdg-open, Unix's fallback (Windows detects with `win_detect`)
#[test]
fn xdg_open_is_the_fallback_file_manager() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    executable(&bin.join("xdg-open"));
    let env = DetectEnv {
        path: vec![bin.clone()],
        home: None,
        data_dirs: vec![],
        mime_default: Box::new(|_| None),
        self_exe: None,
    };
    let found = detect(&env);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].id.as_str(), found[0].name.as_str()), ("file-manager", "File manager"));
    assert_eq!(found[0].program(), bin.join("xdg-open"));
    assert_eq!(args(&found[0].command(Path::new("/r"), None)), ["/r"]);
}

/// No `xdg-open` on `PATH` means no URL opener, same as the file-manager fallback.
#[test]
fn no_url_opener_without_xdg_open() {
    assert!(url_opener_using(&[], Arc::new(|_| {})).is_none());
}

/// Opening a URL must go through the same argv-only, detached launch and
/// `ChildEnvHook` as an opener or the chooser's `xdg-open` fallback — not bypass it the way
/// `tauri_plugin_opener::open_url` used to, leaking `GDK_BACKEND=x11`,
/// `IBUS_ENABLE_SYNC_MODE` and `CHROME_DEVEL_SANDBOX` into the browser.
#[cfg(unix)] // xdg-open, touch and sh scripts as the launched programs
#[test]
fn system_url_opener_launches_xdg_open_with_the_url_and_the_hooks_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    let out = bin.join("out");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("xdg-open"),
        format!("#!/bin/sh\nprintf '%s|%s' \"$1\" \"${{GDK_BACKEND-unset}}\" > '{}'\n", out.display()),
    )
    .unwrap();
    crate::platform::fs::set_mode(bin.join("xdg-open"), 0o755).unwrap();
    let hook: ChildEnvHook = Arc::new(|c: &mut std::process::Command| {
        c.env("GDK_BACKEND", "wayland");
    });
    let opener = url_opener_using(std::slice::from_ref(&bin), hook).expect("xdg-open is on PATH");
    opener("https://example.com/x").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut got = String::new();
    while std::time::Instant::now() < deadline {
        got = std::fs::read_to_string(&out).unwrap_or_default();
        if got.contains('|') {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(got, "https://example.com/x|wayland");
}

/// `cargo test -p gitvolt-core this_machines_openers -- --ignored --nocapture` lists what the
/// app would offer here (it only reads the disk and asks `xdg-mime`; nothing is launched).
#[test]
#[ignore = "reads this machine's editors"]
fn this_machines_openers() {
    for o in detect_system() {
        eprintln!("{:<32} {:<24} {:?} {}", o.id, o.name, o.kind, o.program().display());
    }
}

/// A launched app's environment goes through the app's hook (which restores
/// what the CEF runtime changed, e.g. `GDK_BACKEND`), after GitVolt's own are removed.
#[test]
fn the_launch_command_is_argv_only_and_its_environment_goes_through_the_hook() {
    let cmd = LaunchCommand { program: "/usr/bin/gnome-text-editor".into(), args: vec!["/w/a b.txt".into()] };
    let hook = |c: &mut std::process::Command| {
        c.env("GDK_BACKEND", "wayland");
        c.env_remove("IBUS_ENABLE_SYNC_MODE");
    };
    let c = launch_command(&cmd, &hook);
    assert_eq!(c.get_program(), "/usr/bin/gnome-text-editor");
    assert_eq!(c.get_args().collect::<Vec<_>>(), ["/w/a b.txt"]);
    let envs: Vec<(String, Option<String>)> = c
        .get_envs()
        .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned())))
        .collect();
    for private in ["CHROME_DEVEL_SANDBOX", "GITVOLT_OPEN"] {
        assert!(envs.contains(&(private.into(), None)), "{private} removed: {envs:?}");
    }
    assert!(envs.contains(&("GDK_BACKEND".into(), Some("wayland".into()))), "the hook's change: {envs:?}");
    assert!(envs.contains(&("IBUS_ENABLE_SYNC_MODE".into(), None)));
    // No hook (the harness, tests): nothing but GitVolt's own and the activation token is touched.
    let plain = launch_command(&cmd, &|_: &mut std::process::Command| {});
    assert_eq!(plain.get_envs().count(), PRIVATE_ENV.len() + ACTIVATION_ENV.len());
    for var in ACTIVATION_ENV {
        assert!(plain.get_envs().any(|(k, v)| k == *var && v.is_none()), "{var} removed");
    }
}

/// The launcher hands the app the click's activation token as both `XDG_ACTIVATION_TOKEN` and
/// `DESKTOP_STARTUP_ID`, after the app's hook (whose captured environment may hold a spent one);
/// without a token, it passes neither on.
#[cfg(unix)] // an sh script as the launched program
#[test]
fn the_launcher_hands_the_app_the_activation_token_or_none() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("editor");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '%s|%s' \"${XDG_ACTIVATION_TOKEN-unset}\" \"${DESKTOP_STARTUP_ID-unset}\" > \"$1\"\n",
    )
    .unwrap();
    crate::platform::fs::set_mode(&script, 0o755).unwrap();
    // A login shell's capture would carry what GitVolt was started with.
    let hook: ChildEnvHook = Arc::new(|c: &mut std::process::Command| {
        c.env("XDG_ACTIVATION_TOKEN", "spent").env("DESKTOP_STARTUP_ID", "spent");
    });
    let launch = launcher(hook, None);
    let run = |name: &str, token: Option<&crate::redact::Secret>| {
        let out = tmp.path().join(name);
        launch(&LaunchCommand { program: script.clone(), args: vec![out.clone().into()] }, token).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut got = String::new();
        while std::time::Instant::now() < deadline {
            got = std::fs::read_to_string(&out).unwrap_or_default();
            if got.contains('|') {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        got
    };
    let token = crate::redact::Secret::new("gitvolt-click-1");
    assert_eq!(run("given", Some(&token)), "gitvolt-click-1|gitvolt-click-1");
    assert_eq!(run("none", None), "unset|unset");
}

/// Windows: every launch first lets the app it starts take the foreground (the call happens
/// before the spawn, so a program that isn't there still shows it, and nothing runs).
#[cfg(windows)]
#[test]
fn a_launch_lets_the_app_take_the_foreground() {
    let tmp = tempfile::tempdir().unwrap();
    let before = super::win32::FOREGROUND_ALLOWED.with(|n| n.get());
    let missing = LaunchCommand { program: tmp.path().join("missing.exe"), args: vec![] };
    assert!(spawn_detached(&missing).is_err());
    assert_eq!(super::win32::FOREGROUND_ALLOWED.with(|n| n.get()), before + 1);
}

/// Windows: a `.cmd` launcher (`code.cmd`, a Toolbox script) runs through cmd.exe, and std
/// escapes each argument for it, so a path full of cmd syntax reaches the script as one
/// argument, and passing it on with `%*` (as `code.cmd` does) runs nothing.
#[cfg(windows)]
#[test]
fn a_cmd_launcher_gets_each_argument_whole_and_runs_nothing_in_it() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("fake editor.cmd");
    let out = tmp.path().join("out.txt");
    std::fs::write(&script, "@echo off\r\n>\"%~dp0out.txt\" echo(%*\r\n").unwrap();
    let hostile = tmp.path().join("a&type nul>pwned.txt&b %PATH% ^(x) !y!.php");
    spawn_detached(&LaunchCommand { program: script, args: vec!["-g".into(), at_line(hostile.as_os_str(), 3)] })
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut got = String::new();
    while std::time::Instant::now() < deadline {
        got = std::fs::read_to_string(&out).unwrap_or_default();
        if got.ends_with('\n') {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(got.trim_end(), format!("-g \"{}:3\"", hostile.display()));
    assert!(!tmp.path().join("pwned.txt").exists(), "nothing in the argument ran");
}

/// Explorer splits a bare argument at its commas, so a path is always quoted, a switch never.
#[test]
fn explorer_gets_its_paths_quoted_and_its_switch_bare() {
    let quoted = |a: &[&str]| {
        explorer_args(&a.iter().map(OsString::from).collect::<Vec<_>>())
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(quoted(&["/select,", r"C:\r\a,b\c.txt"]), ["/select,", r#""C:\r\a,b\c.txt""#]);
    assert_eq!(quoted(&[r"C:\r\my src"]), [r#""C:\r\my src""#]);
}

#[test]
fn nothing_found_is_an_empty_list() {
    let env =
        DetectEnv { path: vec![], home: None, data_dirs: vec![], mime_default: Box::new(|_| None), self_exe: None };
    assert!(detect(&env).is_empty());
}

/// Runs `touch` (not an application) to prove the argv reaches the program unchanged: a
/// file name full of shell syntax is created literally, since no shell is involved.
#[cfg(unix)] // xdg-open, touch and sh scripts as the launched programs
#[test]
fn spawn_detached_passes_argv_without_a_shell() {
    let tmp = tempfile::tempdir().unwrap();
    let name = tmp.path().join("a; touch pwned $(id) `x` & b");
    let touch = ["/usr/bin/touch", "/bin/touch"].into_iter().map(PathBuf::from).find(|p| p.exists()).expect("touch");
    spawn_detached(&LaunchCommand { program: touch, args: vec![name.clone().into()] }).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !name.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(name.exists());
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1, "nothing else was created");
    let err = spawn_detached(&LaunchCommand { program: tmp.path().join("missing"), args: vec![] }).unwrap_err();
    assert_eq!(err.kind, GbErrorKind::Io);
}
