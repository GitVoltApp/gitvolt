//! How this GitVolt was installed, and the commands that install an update over it.
//!
//! Each package says how it was installed in a one-word file beside the binary, `install-kind`,
//! read at run time: one build goes into every package of a platform, so the binary can't know.
//! - Linux: the `.deb` ships `deb` (scripts/package-deb.sh), and
//!   `scripts/package-arch.sh` and `scripts/package-rpm.sh` rewrite it to `arch` in the Arch
//!   package and `rpm` in the RPM.
//! - Windows: the NSIS installer writes `nsis` beside `GitVolt.exe` (packaging/windows/gitvolt.nsi),
//!   and the MSI installs a file saying `msi` (gitvolt.wxs).
//! - macOS: `GitVolt.app` carries `dmg` in `Contents/Resources` (scripts/package-macos.sh), the
//!   bundle's place for its files; the app looks there instead of beside the binary.
//!
//! No file: a build from source, which only links to the release page.
//!
//! The commands are built here and run by an `UpdateRunner` (the app's runs them; tests and the
//! harness only record them).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use ts_rs::TS;

/// The file beside the binary that names the install kind.
pub const INSTALL_KIND_FILE: &str = "install-kind";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum InstallKind {
    Deb,
    Arch,
    /// The RPM (Fedora, RHEL, openSUSE): dnf, else zypper, else plain rpm installs the update.
    Rpm,
    Nsis,
    Msi,
    /// GitVolt.app from the `.dmg`: an update replaces the bundle in place.
    Dmg,
    /// A build from source: no package to update, only the release page.
    #[serde(rename = "none")]
    Unpackaged,
}

impl InstallKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "deb" => Some(Self::Deb),
            "arch" => Some(Self::Arch),
            "rpm" => Some(Self::Rpm),
            "nsis" => Some(Self::Nsis),
            "msi" => Some(Self::Msi),
            "dmg" => Some(Self::Dmg),
            "none" => Some(Self::Unpackaged),
            _ => None,
        }
    }

    /// Windows installers replace the running app's files, so GitVolt quits once one starts.
    pub fn quits_to_install(self) -> bool {
        matches!(self, Self::Nsis | Self::Msi)
    }
}

/// The install kind: `install-kind` in `dir` (the running binary's folder, or a macOS bundle's
/// `Contents/Resources`), else a build from source. An unknown word counts as none.
pub fn detect_install_kind(dir: Option<&Path>) -> InstallKind {
    let file = dir.and_then(|d| std::fs::read_to_string(d.join(INSTALL_KIND_FILE)).ok());
    file.as_deref().and_then(InstallKind::parse).unwrap_or(InstallKind::Unpackaged)
}

/// How an Arch install updates (the dialog asks once, and remembers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum ArchMethod {
    /// `pkexec pacman -U` on the downloaded package.
    Pacman,
    /// The user's AUR helper: GitVolt only shows its command.
    Aur,
}

/// What installs an RPM here: the first of dnf (Fedora, RHEL) and zypper (openSUSE) that is
/// installed, else rpm itself, which can't fetch missing dependencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpmTool {
    Dnf,
    Zypper,
    Rpm,
}

impl RpmTool {
    /// The tool on this system, looked up on PATH and in the system's bin folders (pkexec runs
    /// it with its own PATH).
    pub fn detect() -> Self {
        let mut dirs: Vec<PathBuf> =
            std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        dirs.extend(["/usr/bin", "/usr/sbin", "/bin", "/sbin"].map(PathBuf::from));
        Self::pick(|name| dirs.iter().any(|d| d.join(name).is_file()))
    }

    fn pick(installed: impl Fn(&str) -> bool) -> Self {
        if installed("dnf") {
            Self::Dnf
        } else if installed("zypper") {
            Self::Zypper
        } else {
            Self::Rpm
        }
    }

    /// The install as root: `dnf install -y <file>`; `zypper --non-interactive install
    /// --allow-unsigned-rpm <file>` (zypper refuses an unsigned package unless told, and GitVolt
    /// has already checked it against `SHA256SUMS`); `rpm -U <file>`.
    fn install_args(self, file: &str) -> Vec<&str> {
        match self {
            Self::Dnf => vec!["dnf", "install", "-y", file],
            Self::Zypper => vec!["zypper", "--non-interactive", "install", "--allow-unsigned-rpm", file],
            Self::Rpm => vec!["rpm", "-U", file],
        }
    }

    /// The same for the user to run with sudo (it asks before it installs); `file` is quoted.
    fn manual(self, file: &str) -> String {
        match self {
            Self::Dnf => format!("sudo dnf install {file}"),
            Self::Zypper => format!("sudo zypper install --allow-unsigned-rpm {file}"),
            Self::Rpm => format!("sudo rpm -U {file}"),
        }
    }
}

/// A program and its arguments, never a shell line; `cwd` when it needs one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
}

impl InstallCommand {
    fn new(program: &str, args: &[&str]) -> Self {
        Self { program: program.into(), args: args.iter().map(|a| a.to_string()).collect(), cwd: None }
    }

    /// The command as a shell line, for the log and to copy.
    pub fn display(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// `s` quoted for a POSIX shell when it needs it.
pub fn quote(s: &str) -> String {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./=+:@%,".contains(&b)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// What installs `file` (a verified download) for `kind`:
/// - deb: `pkexec apt install -y <absolute file>` (polkit asks for the password). Absolute: pkexec
///   doesn't keep the working directory, and apt only takes a path that starts with `/` or `./`
///   as a file to install;
/// - arch: `pkexec pacman -U --noconfirm <file>`;
/// - rpm: [`rpm_install_command`] with this system's [`RpmTool`];
/// - nsis: the installer itself, with its normal UI; msi: `msiexec /i <file>` (UAC asks);
/// - dmg: [`DMG_STAGE`], the image's bundle copied beside `bundle`, the running app's `.app` (none
///   outside one), which [`dmg_swap_command`] then swaps in;
/// - none for a build from source.
pub fn install_command(kind: InstallKind, file: &Path, bundle: Option<&Path>) -> Option<InstallCommand> {
    file.file_name()?;
    match kind {
        InstallKind::Deb if file.is_absolute() => {
            Some(InstallCommand::new("pkexec", &["apt", "install", "-y", &text(file)]))
        }
        InstallKind::Deb => None,
        InstallKind::Arch => Some(InstallCommand::new("pkexec", &["pacman", "-U", "--noconfirm", &text(file)])),
        InstallKind::Rpm => rpm_install_command(file, RpmTool::detect()),
        InstallKind::Nsis => Some(InstallCommand::new(&text(file), &[])),
        InstallKind::Msi => Some(InstallCommand::new("msiexec", &["/i", &text(file)])),
        InstallKind::Dmg => {
            let staged = dmg_staging(bundle?)?;
            Some(InstallCommand::new("/bin/sh", &["-c", DMG_STAGE, "gitvolt-update", &text(file), &text(&staged)]))
        }
        InstallKind::Unpackaged => None,
    }
}

/// `pkexec <tool's install> <absolute file>`: absolute, since pkexec doesn't keep the working
/// directory, and dnf and zypper take only a path (not a bare name) as a file to install.
pub fn rpm_install_command(file: &Path, tool: RpmTool) -> Option<InstallCommand> {
    if !file.is_absolute() || file.file_name().is_none() {
        return None;
    }
    let file = text(file);
    Some(InstallCommand::new("pkexec", &tool.install_args(&file)))
}

/// A `.dmg` update's first step, as a script of its two arguments (never spliced into them): the
/// verified image and where its bundle goes ([`dmg_staging`]). It mounts the image read-only,
/// unbrowsed (no Finder window, no volume on the desktop), copies its `GitVolt.app` there with
/// `ditto` (signature and attributes kept), and detaches; a failure leaves no copy. Between this
/// and the swap ([`DMG_SWAP`]) the app hands the new build its forge tokens on macOS (core's
/// `UpdateConfig::before_swap`): the running build's bundle is still the one it runs from, which the
/// new build checks it by. GitVolt's own downloads carry no quarantine flag (it isn't sandboxed and
/// doesn't ask for `LSFileQuarantineEnabled`), so the copy doesn't either.
pub const DMG_STAGE: &str = r#"set -eu
dmg=$1 new=${2%/}
mnt=$(mktemp -d "${TMPDIR:-/tmp}/gitvolt-update.XXXXXX")
ok=
finish() { [ -n "$ok" ] || rm -rf "$new"; hdiutil detach -quiet "$mnt" 2>/dev/null || hdiutil detach -quiet -force "$mnt" 2>/dev/null || true; rmdir "$mnt" 2>/dev/null || true; }
trap finish EXIT
rm -rf "$new"
hdiutil attach -nobrowse -readonly -noautoopen -mountpoint "$mnt" "$dmg" >/dev/null
[ -d "$mnt/GitVolt.app" ] || { echo "The disk image has no GitVolt.app." >&2; exit 1; }
ditto "$mnt/GitVolt.app" "$new"
ok=1"#;

/// The second step: the staged copy and the running app's bundle swapped with renames in the same
/// folder (a failed one puts the bundle back and removes the copy). The running process keeps its
/// open files; the new bundle takes effect on Restart.
pub const DMG_SWAP: &str = r#"set -eu
app=${1%/} new=${2%/}
dir=${app%/*} name=${app##*/}
old="$dir/.$name.old.$$"
mv "$app" "$old"
mv "$new" "$app" || { mv "$old" "$app"; rm -rf "$new"; exit 1; }
rm -rf "$old""#;

/// Where a `.dmg` update stages the new bundle: beside `bundle`, hidden, this process's own.
pub fn dmg_staging(bundle: &Path) -> Option<PathBuf> {
    let name = bundle.file_name()?.to_string_lossy();
    Some(bundle.parent()?.join(format!(".{name}.new.{}", std::process::id())))
}

/// [`DMG_SWAP`] of `bundle` and its staged copy.
pub fn dmg_swap_command(bundle: &Path) -> Option<InstallCommand> {
    let staged = dmg_staging(bundle)?;
    Some(InstallCommand::new("/bin/sh", &["-c", DMG_SWAP, "gitvolt-update", &text(bundle), &text(&staged)]))
}

/// The `.app` bundle `exe` runs from (`<bundle>/Contents/MacOS/<exe>`), if it is in one.
pub fn app_bundle(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent().filter(|d| d.file_name().is_some_and(|n| n == "MacOS"))?.parent()?;
    let bundle = contents.parent().filter(|_| contents.file_name().is_some_and(|n| n == "Contents"))?;
    bundle.extension().is_some_and(|e| e == "app").then(|| bundle.to_path_buf())
}

/// GitVolt's bundle; the `.dmg` holds it at its top level.
pub const BUNDLE_NAME: &str = "GitVolt.app";

/// Whether the update can replace `bundle`: the bundle and its folder are writable by this user.
/// No (`/Applications` without admin rights, a translocated or mounted copy): the manual steps.
#[cfg(unix)]
pub fn bundle_replaceable(bundle: &Path) -> bool {
    use nix::unistd::{AccessFlags, access};
    let writable = |p: &Path| access(p, AccessFlags::W_OK).is_ok();
    bundle.is_dir() && writable(bundle) && bundle.parent().is_some_and(writable)
}

#[cfg(not(unix))]
pub fn bundle_replaceable(_bundle: &Path) -> bool {
    false
}

/// The command to run by hand when the privileged one couldn't (no `pkexec`, the password
/// prompt was cancelled): `sudo apt install <file>`, `sudo pacman -U <file>`, the RPM's with this
/// system's [`RpmTool`] (`sudo dnf install <file>`); for a `.dmg`,
/// `open <file>`, which shows the image's GitVolt and an Applications link to drag it to.
/// Absolute paths, so it works from any folder.
pub fn manual_command(kind: InstallKind, file: &Path) -> Option<String> {
    let f = quote(&text(file));
    match kind {
        InstallKind::Deb => Some(format!("sudo apt install {f}")),
        InstallKind::Arch => Some(format!("sudo pacman -U {f}")),
        InstallKind::Rpm => Some(RpmTool::detect().manual(&f)),
        InstallKind::Dmg => Some(format!("open {f}")),
        _ => None,
    }
}

/// Starts `exe` again once process `pid` (this one) has exited: the single-instance guard is
/// free by then, so the new version starts on its own instead of handing over to the old one.
/// `exe` and `pid` are arguments to the script, never part of it. Windows has no `/bin/sh`:
/// [`windows_relaunch_command`].
pub fn relaunch_command(exe: &Path, pid: u32) -> InstallCommand {
    if cfg!(windows) {
        return windows_relaunch_command(exe, pid);
    }
    InstallCommand::new(
        "/bin/sh",
        &[
            "-c",
            r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec "$2""#,
            "gitvolt-relaunch",
            &pid.to_string(),
            &text(exe),
        ],
    )
}

/// [`relaunch_command`] on Windows (Restart GitVolt after a Title bar change; an update's
/// installer restarts it on its own): PowerShell waits for `pid`, then starts `exe`, which goes
/// in as a single-quoted literal (each of PowerShell's single quote characters doubled), so
/// nothing in the path is ever run. No console shows: `SystemRunner::spawn` starts it through
/// `openers::launch_command`, with `CREATE_NO_WINDOW`.
fn windows_relaunch_command(exe: &Path, pid: u32) -> InstallCommand {
    let mut literal = String::new();
    for c in text(exe).chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            literal.push(c);
        }
        literal.push(c);
    }
    let script = format!("Wait-Process -Id {pid} -ErrorAction SilentlyContinue; Start-Process -FilePath '{literal}'");
    InstallCommand::new("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", &script])
}

#[cfg(test)]
mod tests;
