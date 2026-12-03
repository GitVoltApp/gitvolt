use super::*;
use crate::openers::tests::args;

fn file(p: &Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, "").unwrap();
}

fn env(root: &Path) -> WinEnv {
    WinEnv {
        path: vec![root.join("bin"), root.join("tools")],
        pathext: runnable_exts(".COM;.EXE;.BAT;.CMD;.VBS;.JS"),
        local_app_data: Some(root.join("local")),
        program_files: vec![root.join("pf"), root.join("pf86")],
        system_root: Some(root.join("win")),
    }
}

fn summary(found: &[Opener]) -> Vec<(&str, &str, PathBuf)> {
    found.iter().map(|o| (o.id.as_str(), o.name.as_str(), o.program().to_path_buf())).collect()
}

#[test]
fn pathext_keeps_the_extensions_a_command_can_start_in_its_order() {
    assert_eq!(
        runnable_exts(".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC"),
        [".com", ".exe", ".bat", ".cmd"]
    );
    assert_eq!(runnable_exts(".CMD;.exe"), [".cmd", ".exe"]);
    assert_eq!(runnable_exts(""), [".com", ".exe", ".bat", ".cmd"], "unset: the default order");
    assert_eq!(runnable_exts(".JS;.VBS"), [".com", ".exe", ".bat", ".cmd"]);
}

#[test]
fn a_command_is_found_with_pathext_folder_by_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let e = env(root);
    // VS Code's `bin` holds `code` (for Git Bash) beside `code.cmd`: only the latter runs.
    file(&root.join("tools/code"));
    assert_eq!(find_program(&e.path, &e.pathext, "code"), None, "an extensionless file never matches");
    file(&root.join("tools/code.cmd"));
    assert_eq!(find_program(&e.path, &e.pathext, "code"), Some(root.join("tools/code.cmd")));
    // An earlier folder wins over a better extension in a later one.
    file(&root.join("bin/code.bat"));
    assert_eq!(find_program(&e.path, &e.pathext, "code"), Some(root.join("bin/code.bat")));
    // Within a folder, PATHEXT's order.
    file(&root.join("bin/code.exe"));
    assert_eq!(find_program(&e.path, &e.pathext, "code"), Some(root.join("bin/code.exe")));
    // A name with its extension is looked up as it is; one PATHEXT can't run, never.
    assert_eq!(find_program(&e.path, &e.pathext, "code.cmd"), Some(root.join("tools/code.cmd")));
    file(&root.join("bin/x.js"));
    assert_eq!(find_program(&e.path, &e.pathext, "x"), None);
}

#[test]
fn nothing_installed_is_only_file_explorer_selecting_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let found = detect(&env(tmp.path()));
    assert_eq!(summary(&found), [("file-manager", "File Explorer", tmp.path().join("win/explorer.exe"))]);
    assert_eq!(found[0].kind, OpenerKind::FileManager);
    let shown = found[0].reveal_command(Path::new(r"C:\r\src\a b.php")).expect("Explorer selects a file");
    assert_eq!(args(&shown), ["/select,", r"C:\r\src\a b.php"]);
    assert_eq!(args(&found[0].command(Path::new(r"C:\r\src"), Some(3))), [r"C:\r\src"], "a folder just opens");
}

#[test]
fn editors_are_found_on_path_then_in_the_user_then_the_machine_install_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    file(&root.join("local/Programs/Microsoft VS Code/bin/code.cmd"));
    file(&root.join("pf/Microsoft VS Code/bin/code.cmd"));
    file(&root.join("pf/cursor/resources/app/bin/cursor.cmd"));
    file(&root.join("tools/codium.cmd"));
    file(&root.join("pf/VSCodium/bin/codium.cmd"));
    file(&root.join("pf86/Notepad++/notepad++.exe"));
    file(&root.join("pf/Sublime Text 3/subl.exe"));
    file(&root.join("bin/zed.exe"));
    let found = detect(&env(root));
    assert_eq!(
        summary(&found),
        [
            ("vscode", "VS Code", root.join("local/Programs/Microsoft VS Code/bin/code.cmd")),
            ("vscodium", "VSCodium", root.join("tools/codium.cmd")),
            ("sublime", "Sublime Text", root.join("pf/Sublime Text 3/subl.exe")),
            ("zed", "Zed", root.join("bin/zed.exe")),
            ("cursor", "Cursor", root.join("pf/cursor/resources/app/bin/cursor.cmd")),
            ("notepad-plus-plus", "Notepad++", root.join("pf86/Notepad++/notepad++.exe")),
            ("file-manager", "File Explorer", root.join("win/explorer.exe")),
        ]
    );
}

#[test]
fn each_editor_keeps_its_file_and_line_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    file(&root.join("bin/code.cmd"));
    file(&root.join("bin/notepad++.exe"));
    file(&root.join("bin/subl.exe"));
    file(&root.join("local/JetBrains/Toolbox/scripts/phpstorm.cmd"));
    let found = detect(&env(root));
    let open =
        |id: &str, line| args(&found.iter().find(|o| o.id == id).unwrap().command(Path::new(r"C:\r\a b.php"), line));
    assert_eq!(open("vscode", Some(12)), ["-g", r"C:\r\a b.php:12"]);
    assert_eq!(open("vscode", None), [r"C:\r\a b.php"]);
    assert_eq!(open("jetbrains-phpstorm", Some(7)), ["--line", "7", r"C:\r\a b.php"]);
    assert_eq!(open("sublime", Some(3)), [r"C:\r\a b.php:3"]);
    assert_eq!(open("notepad-plus-plus", Some(9)), ["-n9", r"C:\r\a b.php"]);
    assert_eq!(open("notepad-plus-plus", None), [r"C:\r\a b.php"]);
}

#[test]
fn jetbrains_ides_come_from_the_toolbox_state_then_its_scripts_then_path() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let apps = root.join("local/Programs");
    file(&apps.join("PhpStorm/bin/phpstorm64.exe"));
    file(&apps.join("IntelliJ IDEA Ultimate/bin/idea64.exe"));
    let state = serde_json::json!({
        "appVersion": "2.5.2.35332",
        "tools": [
            {"toolId": "PhpStorm", "displayName": "PhpStorm", "installLocation": apps.join("PhpStorm"), "launchCommand": "bin\\phpstorm64.exe"},
            {"toolId": "IDEA-U", "displayName": "IntelliJ IDEA Ultimate", "installLocation": apps.join("IntelliJ IDEA Ultimate"), "launchCommand": "bin/idea64.exe"},
            // Not installed any more, a product we don't list, an escape from its folder, fields missing:
            {"toolId": "Goland", "installLocation": apps.join("GoLand"), "launchCommand": "bin\\goland64.exe"},
            {"toolId": "Fleet", "installLocation": apps.join("PhpStorm"), "launchCommand": "bin\\phpstorm64.exe\\..\\fleet.exe"},
            {"toolId": "Rider", "installLocation": apps.join("PhpStorm"), "launchCommand": "..\\PhpStorm\\bin\\phpstorm64.exe"},
            {"toolId": "CLion"},
            "not an object"
        ]
    });
    file(&root.join("local/JetBrains/Toolbox/state.json"));
    std::fs::write(root.join("local/JetBrains/Toolbox/state.json"), state.to_string()).unwrap();
    // A script for an IDE the state already gives is ignored; one only the scripts have is used.
    file(&root.join("local/JetBrains/Toolbox/scripts/phpstorm.cmd"));
    file(&root.join("local/JetBrains/Toolbox/scripts/webstorm.cmd"));
    file(&root.join("tools/pycharm64.exe"));
    file(&root.join("bin/pycharm.bat"));
    let found = detect(&env(root));
    assert_eq!(
        summary(&found),
        [
            ("jetbrains-idea", "IntelliJ IDEA", apps.join("IntelliJ IDEA Ultimate/bin/idea64.exe")),
            ("jetbrains-phpstorm", "PhpStorm", apps.join("PhpStorm/bin/phpstorm64.exe")),
            ("jetbrains-webstorm", "WebStorm", root.join("local/JetBrains/Toolbox/scripts/webstorm.cmd")),
            ("jetbrains-pycharm", "PyCharm", root.join("tools/pycharm64.exe")),
            ("file-manager", "File Explorer", root.join("win/explorer.exe")),
        ]
    );
}

#[test]
fn an_unreadable_toolbox_state_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().join("local");
    assert!(toolbox_state(&local).is_empty(), "no Toolbox");
    file(&local.join("JetBrains/Toolbox/state.json"));
    std::fs::write(local.join("JetBrains/Toolbox/state.json"), "{ not json").unwrap();
    assert!(toolbox_state(&local).is_empty());
    std::fs::write(local.join("JetBrains/Toolbox/state.json"), r#"{"tools": {"oops": 1}}"#).unwrap();
    assert!(toolbox_state(&local).is_empty());
}
