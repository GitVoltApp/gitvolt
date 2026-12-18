use super::*;

#[test]
fn reads_the_kind_from_the_file_beside_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(detect_install_kind(Some(dir.path())), InstallKind::Unpackaged, "no file: a build from source");
    assert_eq!(detect_install_kind(None), InstallKind::Unpackaged);
    // What each package writes: the .deb's and Arch's with a newline, NSIS's with CRLF.
    for (text, kind) in [
        ("deb\n", InstallKind::Deb),
        ("arch\n", InstallKind::Arch),
        ("rpm\n", InstallKind::Rpm),
        ("nsis\r\n", InstallKind::Nsis),
        ("msi\n", InstallKind::Msi),
        ("msi", InstallKind::Msi),
        ("dmg\n", InstallKind::Dmg),
        ("snap", InstallKind::Unpackaged),
        ("", InstallKind::Unpackaged),
    ] {
        std::fs::write(dir.path().join(INSTALL_KIND_FILE), text).unwrap();
        assert_eq!(detect_install_kind(Some(dir.path())), kind, "{text:?}");
    }
    // The files the packaging ships, as they are in the repository.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (file, kind) in [
        ("packaging/windows/install-kind-msi", InstallKind::Msi),
        ("packaging/macos/install-kind-dmg", InstallKind::Dmg),
    ] {
        let text = std::fs::read_to_string(repo.join(file)).unwrap();
        assert_eq!(InstallKind::parse(&text), Some(kind), "{file}");
    }
    assert_eq!(serde_json::to_value(InstallKind::Unpackaged).unwrap(), "none");
}

/// The Linux and macOS packages' commands; their paths are Unix ones (`/home/u/...` isn't absolute
/// on Windows).
#[cfg(unix)]
#[test]
fn builds_each_kinds_install_command() {
    let deb = Path::new("/home/u/.cache/gitvolt/updates/GitVolt_0.3.0_amd64.deb");
    let c = install_command(InstallKind::Deb, deb, None).unwrap();
    assert_eq!(
        c.display(),
        "pkexec apt install -y /home/u/.cache/gitvolt/updates/GitVolt_0.3.0_amd64.deb",
        "absolute: pkexec doesn't keep the working directory"
    );
    assert_eq!(c.cwd, None);
    assert!(
        install_command(InstallKind::Deb, Path::new("GitVolt_0.3.0_amd64.deb"), None).is_none(),
        "apt would read a bare name as a package name"
    );
    assert_eq!(
        manual_command(InstallKind::Deb, deb).unwrap(),
        "sudo apt install /home/u/.cache/gitvolt/updates/GitVolt_0.3.0_amd64.deb"
    );

    let pkg = Path::new("/home/u/.cache/gitvolt/updates/GitVolt-0.3.0-1-x86_64.pkg.tar.zst");
    let c = install_command(InstallKind::Arch, pkg, None).unwrap();
    assert_eq!(
        (c.program.as_str(), c.args.clone()),
        ("pkexec", vec!["pacman".to_string(), "-U".into(), "--noconfirm".into(), pkg.display().to_string()])
    );
    assert_eq!(
        manual_command(InstallKind::Arch, pkg).unwrap(),
        "sudo pacman -U /home/u/.cache/gitvolt/updates/GitVolt-0.3.0-1-x86_64.pkg.tar.zst"
    );

    assert_eq!(install_command(InstallKind::Unpackaged, deb, None), None);

    let dmg = Path::new("/Users/u/Library/Caches/GitVolt/updates/GitVolt_0.3.0_aarch64.dmg");
    let app = Path::new("/Applications/GitVolt.app");
    let c = install_command(InstallKind::Dmg, dmg, Some(app)).unwrap();
    let staged = format!("/Applications/.GitVolt.app.new.{}", std::process::id());
    assert_eq!(dmg_staging(app).unwrap(), Path::new(&staged));
    assert_eq!((c.program.as_str(), c.args[1].as_str()), ("/bin/sh", DMG_STAGE));
    assert_eq!(
        c.args[2..],
        ["gitvolt-update".to_string(), dmg.display().to_string(), staged.clone()],
        "the paths are arguments, never part of the script"
    );
    let c = dmg_swap_command(app).unwrap();
    assert_eq!((c.program.as_str(), c.args[1].as_str()), ("/bin/sh", DMG_SWAP));
    assert_eq!(c.args[2..], ["gitvolt-update".to_string(), "/Applications/GitVolt.app".into(), staged]);
    assert_eq!(install_command(InstallKind::Dmg, dmg, None), None, "not running from a bundle");
    assert_eq!(
        manual_command(InstallKind::Dmg, dmg).unwrap(),
        "open /Users/u/Library/Caches/GitVolt/updates/GitVolt_0.3.0_aarch64.dmg"
    );
}

#[test]
fn builds_the_windows_installers_commands() {
    let exe = Path::new(r"C:\Users\u\AppData\Local\gitvolt\updates\GitVolt_0.3.0_x64-setup.exe");
    let c = install_command(InstallKind::Nsis, exe, None).unwrap();
    assert_eq!((c.program.as_str(), c.args.len()), (exe.to_str().unwrap(), 0));
    let msi = Path::new(r"C:\Users\u\AppData\Local\gitvolt\updates\GitVolt_0.3.0_x64.msi");
    let c = install_command(InstallKind::Msi, msi, None).unwrap();
    assert_eq!((c.program.as_str(), c.args.clone()), ("msiexec", vec!["/i".to_string(), msi.to_str().unwrap().into()]));
    assert_eq!(manual_command(InstallKind::Msi, msi), None);
    assert_eq!(install_command(InstallKind::Unpackaged, msi, None), None);
}

#[cfg(unix)]
#[test]
fn an_rpm_installs_with_dnf_else_zypper_else_rpm() {
    let rpm = Path::new("/home/u/.cache/gitvolt/updates/GitVolt-0.3.0-1.x86_64.rpm");
    let f = rpm.display().to_string();
    assert_eq!(RpmTool::pick(|t| t == "dnf" || t == "zypper"), RpmTool::Dnf);
    assert_eq!(RpmTool::pick(|t| t == "zypper"), RpmTool::Zypper);
    assert_eq!(RpmTool::pick(|_| false), RpmTool::Rpm);
    for (tool, args, manual) in [
        (RpmTool::Dnf, vec!["dnf", "install", "-y", &f], format!("sudo dnf install {f}")),
        (
            RpmTool::Zypper,
            vec!["zypper", "--non-interactive", "install", "--allow-unsigned-rpm", &f],
            format!("sudo zypper install --allow-unsigned-rpm {f}"),
        ),
        (RpmTool::Rpm, vec!["rpm", "-U", &f], format!("sudo rpm -U {f}")),
    ] {
        let c = rpm_install_command(rpm, tool).unwrap();
        assert_eq!(
            (c.program.as_str(), c.args.clone()),
            ("pkexec", args.iter().map(|a| a.to_string()).collect()),
            "{tool:?}: an argument list, the path one argument"
        );
        assert_eq!(c.cwd, None);
        assert_eq!(tool.manual(&quote(&f)), manual);
    }
    assert!(
        rpm_install_command(Path::new("GitVolt-0.3.0-1.x86_64.rpm"), RpmTool::Dnf).is_none(),
        "pkexec doesn't keep the working directory"
    );
    // install_command and manual_command take this system's tool.
    let tool = RpmTool::detect();
    assert_eq!(install_command(InstallKind::Rpm, rpm, None), rpm_install_command(rpm, tool));
    assert_eq!(manual_command(InstallKind::Rpm, rpm), Some(tool.manual(&f)));
    let spaced = Path::new("/home/o'neil/my cache/GitVolt-0.3.0-1.x86_64.rpm");
    assert_eq!(
        RpmTool::Dnf.manual(&quote(&spaced.display().to_string())),
        r"sudo dnf install '/home/o'\''neil/my cache/GitVolt-0.3.0-1.x86_64.rpm'"
    );
    assert_eq!(
        rpm_install_command(spaced, RpmTool::Dnf).unwrap().args[3],
        spaced.display().to_string(),
        "unquoted: no shell"
    );
}

#[test]
fn finds_the_bundle_the_binary_runs_from() {
    assert_eq!(
        app_bundle(Path::new("/Applications/GitVolt.app/Contents/MacOS/GitVolt")),
        Some(PathBuf::from("/Applications/GitVolt.app"))
    );
    assert_eq!(
        app_bundle(Path::new("/Users/u/Apps/My GitVolt.app/Contents/MacOS/GitVolt")),
        Some(PathBuf::from("/Users/u/Apps/My GitVolt.app"))
    );
    for not in [
        "/usr/share/GitVolt/gitvolt",
        "/x/target/debug/GitVolt",
        "/x/GitVolt/Contents/MacOS/GitVolt",
        "/x/GitVolt.app/Contents/Frameworks/GitVolt",
    ] {
        assert_eq!(app_bundle(Path::new(not)), None, "{not}");
    }
}

#[cfg(unix)]
#[test]
fn a_bundle_is_replaceable_only_where_this_user_can_write() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("GitVolt.app");
    assert!(!bundle_replaceable(&app), "no bundle");
    std::fs::create_dir(&app).unwrap();
    assert!(bundle_replaceable(&app));
    crate::platform::fs::set_mode(dir.path(), 0o555).unwrap();
    let root = nix::unistd::geteuid().is_root();
    assert_eq!(bundle_replaceable(&app), root, "a read-only folder (root writes anyway)");
    crate::platform::fs::set_mode(dir.path(), 0o755).unwrap();
}

/// The real install on a real disk image: the old bundle is replaced by the image's, nothing is
/// left beside it or mounted, and the copy carries no quarantine flag.
#[cfg(target_os = "macos")]
#[test]
fn a_dmg_update_replaces_the_bundle_and_detaches() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(src.join("GitVolt.app/Contents/MacOS")).unwrap();
    std::fs::write(src.join("GitVolt.app/Contents/MacOS/GitVolt"), "new").unwrap();
    let dmg = dir.path().join("GitVolt_0.3.0_aarch64.dmg");
    let made = Command::new("hdiutil")
        .args(["create", "-quiet", "-fs", "HFS+", "-format", "UDZO", "-volname", "GitVolt", "-srcfolder"])
        .arg(&src)
        .arg(&dmg)
        .status()
        .unwrap();
    assert!(made.success());
    let apps = dir.path().join("Applications");
    let app = apps.join("GitVolt.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(app.join("Contents/MacOS/GitVolt"), "old").unwrap();
    std::fs::write(app.join("Contents/stale"), "only in the old one").unwrap();
    assert!(bundle_replaceable(&app));

    let stage = install_command(InstallKind::Dmg, &dmg, Some(&app)).unwrap();
    let swap = dmg_swap_command(&app).unwrap();
    let run = |c: &InstallCommand| Command::new(&c.program).args(&c.args).env("TMPDIR", dir.path()).output().unwrap();
    let out = run(&stage);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(app.join("Contents/MacOS/GitVolt")).unwrap(), "old", "staged, not swapped yet");
    let out = run(&swap);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(app.join("Contents/MacOS/GitVolt")).unwrap(), "new");
    assert!(!app.join("Contents/stale").exists(), "replaced, not merged");
    let left: Vec<_> = std::fs::read_dir(&apps).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["GitVolt.app"], "no staging copy left beside it");
    let mounts = String::from_utf8_lossy(&Command::new("hdiutil").arg("info").output().unwrap().stdout).into_owned();
    assert!(!mounts.contains("gitvolt-update."), "detached: {mounts}");
    assert!(
        !std::fs::read_dir(dir.path()).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("gitvolt-update.")),
        "its mount point removed"
    );
    let xattrs = Command::new("xattr").arg("-r").arg(&app).output().unwrap();
    let xattrs = String::from_utf8_lossy(&xattrs.stdout);
    println!("xattr -r of the installed bundle: {xattrs:?}");
    assert!(!xattrs.contains("com.apple.quarantine"), "{xattrs}");

    // A broken image leaves the installed bundle as it was, and stages nothing.
    std::fs::write(&dmg, "not a disk image").unwrap();
    let out = run(&stage);
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(app.join("Contents/MacOS/GitVolt")).unwrap(), "new");
    let left: Vec<_> = std::fs::read_dir(&apps).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["GitVolt.app"]);
}

/// The scripts' own steps, `hdiutil` and `ditto` stood in for (the image is a folder, so it
/// runs on any unix): a GitVolt image's `GitVolt.app` replaces the bundle; an image under the
/// old name leaves it as it was; and a swap that fails puts the bundle back.
#[cfg(unix)]
#[test]
fn a_dmg_update_takes_the_images_gitvolt_app_only() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let failing = dir.path().join("failing-mv");
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&failing).unwrap();
    // `attach ... -mountpoint <mnt> <image>`: the image folder's contents copied into <mnt>.
    let hdiutil = "#!/bin/sh\n[ \"$1\" = attach ] || exit 0\nfor a; do last=$a; done\nwhile [ \"$1\" != -mountpoint ]; do shift; done\ncp -R \"$last\"/. \"$2\"\n";
    // A `mv` that can't move the new copy into place.
    let mv = "#!/bin/sh\ncase \"$1\" in *.new.*) echo \"mv: refused\" >&2; exit 1;; esac\nexec /bin/mv \"$@\"\n";
    for (at, body) in [
        (bin.join("hdiutil"), hdiutil),
        (bin.join("ditto"), "#!/bin/sh\ncp -R \"$1\" \"$2\"\n"),
        (failing.join("mv"), mv),
    ] {
        std::fs::write(&at, body).unwrap();
        crate::platform::fs::set_mode(&at, 0o755).unwrap();
    }
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let path_failing = format!("{}:{path}", failing.display());
    let apps = dir.path().join("Applications");
    let app = apps.join("GitVolt.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(app.join("Contents/MacOS/GitVolt"), "old").unwrap();
    // Staged, then (if that went) swapped, as the updater runs them.
    let run = |image: &Path, path: &str| {
        let exec = |c: InstallCommand| {
            std::process::Command::new(&c.program)
                .args(&c.args)
                .env("PATH", path)
                .env("TMPDIR", dir.path())
                .output()
                .unwrap()
        };
        let staged = exec(install_command(InstallKind::Dmg, image, Some(&app)).unwrap());
        if !staged.status.success() {
            return staged;
        }
        exec(dmg_swap_command(&app).unwrap())
    };
    let installed = || std::fs::read_to_string(app.join("Contents/MacOS/GitVolt")).unwrap();
    let left = || -> Vec<_> { std::fs::read_dir(&apps).unwrap().map(|e| e.unwrap().file_name()).collect() };
    for (image, inside) in [("old-name", "GitBolt.app"), ("new", "GitVolt.app")] {
        let img = dir.path().join(image);
        std::fs::create_dir_all(img.join(inside).join("Contents/MacOS")).unwrap();
        std::fs::write(img.join(inside).join("Contents/MacOS/GitVolt"), image).unwrap();
    }
    let out = run(&dir.path().join("old-name"), &path);
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("The disk image has no GitVolt.app.")
    );
    assert_eq!(installed(), "old", "an image under the old name leaves the bundle as it was");
    // The swap fails: the bundle is put back, and nothing is left beside it.
    let out = run(&dir.path().join("new"), &path_failing);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("mv: refused"));
    assert_eq!(installed(), "old", "restored");
    assert_eq!(left(), ["GitVolt.app"], "no staging copy left beside it");
    let out = run(&dir.path().join("new"), &path);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(installed(), "new");
    assert_eq!(left(), ["GitVolt.app"], "no staging copy left beside it");
}

#[test]
fn a_path_with_spaces_or_quotes_is_quoted_for_the_shell() {
    let f = Path::new("/home/o'neil/my cache/GitVolt_0.3.0_amd64.deb");
    assert_eq!(
        manual_command(InstallKind::Deb, f).unwrap(),
        r"sudo apt install '/home/o'\''neil/my cache/GitVolt_0.3.0_amd64.deb'"
    );
}

#[cfg(not(windows))]
#[test]
fn relaunch_waits_for_this_process_then_starts_the_installed_binary() {
    let c = relaunch_command(Path::new("/usr/share/GitVolt/gitvolt"), 4242);
    assert_eq!(c.program, "/bin/sh");
    assert_eq!(c.args[2..], ["gitvolt-relaunch".to_string(), "4242".into(), "/usr/share/GitVolt/gitvolt".into()]);
    // The script waits for the pid, then execs the binary; neither is spliced into it.
    assert!(c.args[1].contains(r#"kill -0 "$1""#) && c.args[1].ends_with(r#"exec "$2""#));
    #[cfg(unix)]
    let out =
        std::process::Command::new(&c.program).args(&c.args[..2]).args(["x", "999999999", "true"]).output().unwrap();
    #[cfg(unix)]
    assert!(out.status.success());
}

#[test]
fn on_windows_powershell_waits_for_this_process_and_the_path_stays_a_literal() {
    let c = windows_relaunch_command(Path::new(r"C:\Users\o'neil\AppData\Local\GitVolt\gitvolt.exe"), 4242);
    assert_eq!(c.program, "powershell.exe");
    assert_eq!(c.args[..3], ["-NoProfile".to_string(), "-NonInteractive".into(), "-Command".into()]);
    assert_eq!(
        c.args[3],
        r"Wait-Process -Id 4242 -ErrorAction SilentlyContinue; Start-Process -FilePath 'C:\Users\o''neil\AppData\Local\GitVolt\gitvolt.exe'"
    );
    let curly = windows_relaunch_command(Path::new("C:\\it\u{2019}s\\gitvolt.exe"), 1);
    assert!(curly.args[3].ends_with("'C:\\it\u{2019}\u{2019}s\\gitvolt.exe'"), "{}", curly.args[3]);
    #[cfg(windows)]
    {
        let exe = Path::new(r"C:\GitVolt\gitvolt.exe");
        assert_eq!(relaunch_command(exe, 1), windows_relaunch_command(exe, 1), "relaunch_command, on Windows");
    }
}
