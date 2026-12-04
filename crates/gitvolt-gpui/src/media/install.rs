//! How to get libmpv, said where a video can't play for want of it (as `lfs.rs`'s install link for git-lfs): on Linux by
//! the distribution's family (`/etc/os-release`), on macOS by Homebrew, on Windows from mpv's own libmpv download, as
//! neither Scoop's nor winget's mpv has `libmpv-2.dll`. Installed, it's found by Check again, or as the window comes to
//! the front while the advice is on screen (`mpv::recheck`); with no video on screen nothing looks for it.

use crate::theme;
use gpui::prelude::*;
use gpui::*;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// The advice's width at most: its sentence wraps past it.
pub(crate) const MAX_W: f32 = 420.;

/// mpv's releases, where `libmpv-<version>-x86_64-w64-mingw32-lgpl.zip` (and aarch64's) has `libmpv-2.dll`.
const WINDOWS_DOWNLOAD: &str = "https://github.com/mpv-player/mpv/releases/latest";

/// The window's frames, and the last one the advice was drawn in.
static FRAME: AtomicU64 = AtomicU64::new(1);
static SHOWN: AtomicU64 = AtomicU64::new(0);

/// At the start of each of the window's renders.
pub(crate) fn frame_start() {
    FRAME.fetch_add(1, Ordering::Relaxed);
}

/// The advice was drawn in the last frame (or this one, being drawn): a video's waiting for libmpv on screen.
pub(crate) fn advice_on_screen() -> bool {
    SHOWN.load(Ordering::Relaxed) + 1 >= FRAME.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Advice {
    /// What to do, before the command or the link.
    pub(crate) text: &'static str,
    /// A command that installs it, to copy.
    pub(crate) command: Option<&'static str>,
    /// Where to get it: the link's label and address.
    pub(crate) link: Option<(&'static str, &'static str)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Family {
    Debian,
    Fedora,
    Arch,
}

/// `os-release`'s `ID`, then each of `ID_LIKE`'s, the first a family is known by. A RHEL-like's own repositories have
/// no mpv, so it isn't taken for Fedora.
fn family(os_release: &str) -> Option<Family> {
    let value = |key: &str| {
        os_release
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .map(|v| v.trim().trim_matches(['"', '\'']))
    };
    let ids = value("ID").into_iter().chain(value("ID_LIKE").into_iter().flat_map(str::split_whitespace));
    for id in ids {
        match id {
            "debian" | "ubuntu" => return Some(Family::Debian),
            "fedora" => return Some(Family::Fedora),
            "arch" => return Some(Family::Arch),
            "rhel" => return None,
            _ => {}
        }
    }
    None
}

fn advice_for(os: &str, os_release: Option<&str>) -> Advice {
    let install = |command| Advice { text: "To play videos here, install libmpv:", command: Some(command), link: None };
    match os {
        "macos" => install("brew install mpv"),
        "windows" => Advice {
            text: "To play videos here, put libmpv-2.dll from mpv's libmpv download in a folder on your PATH",
            command: None,
            link: Some(("Get libmpv", WINDOWS_DOWNLOAD)),
        },
        _ => match os_release.and_then(family) {
            Some(Family::Debian) => install("sudo apt install libmpv2"),
            Some(Family::Fedora) => install("sudo dnf install mpv-libs"),
            Some(Family::Arch) => install("sudo pacman -S mpv"),
            None => Advice {
                text: "To play videos here, install libmpv from your distribution's packages",
                command: None,
                link: None,
            },
        },
    }
}

/// This system's, read once.
pub(crate) fn advice() -> &'static Advice {
    static ADVICE: OnceLock<Advice> = OnceLock::new();
    ADVICE.get_or_init(|| {
        let os_release =
            ["/etc/os-release", "/usr/lib/os-release"].into_iter().find_map(|p| std::fs::read_to_string(p).ok());
        advice_for(std::env::consts::OS, os_release.as_deref())
    })
}

/// Check again: libmpv's looked for now, off the UI thread; found, the window's drawn again and the videos waiting for
/// it start, else a toast says so.
fn check_again(cx: &mut App) {
    let job = cx.background_executor().spawn(async { crate::media::mpv::recheck_now() });
    cx.spawn(async move |cx| {
        let found = job.await;
        cx.update(|cx| {
            if found {
                cx.refresh_windows();
            } else {
                crate::ui::toast::show("libmpv still isn't found", cx);
            }
        })
    })
    .detach();
}

/// The advice's actions, in their order: Copy (its command) or its link, then Check again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum AdviceAction {
    Copy,
    Link,
    Check,
}

/// What this system's advice offers.
pub(crate) fn advice_actions() -> Vec<AdviceAction> {
    let a = advice();
    let mut out = Vec::new();
    if a.command.is_some() {
        out.push(AdviceAction::Copy);
    }
    if a.link.is_some() {
        out.push(AdviceAction::Link);
    }
    out.push(AdviceAction::Check);
    out
}

/// One of them, as its click does.
pub(crate) fn run_advice(action: AdviceAction, cx: &mut App) {
    let a = advice();
    match action {
        AdviceAction::Copy => {
            if let Some(command) = a.command {
                cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
                crate::ui::toast::show("Copied", cx);
            }
        }
        AdviceAction::Link => {
            if let Some((_, url)) = a.link {
                cx.open_url(url);
            }
        }
        AdviceAction::Check => check_again(cx),
    }
}

/// The advice as a line under a video's note: its text, the command with Copy or the link, and Check again. `id` keeps
/// two apart; `ring`: the action the keyboard's on, in a view that keeps its own (a Markdown body's).
pub(crate) fn advice_line(id: SharedString, ring: Option<AdviceAction>) -> AnyElement {
    SHOWN.store(FRAME.load(Ordering::Relaxed), Ordering::Relaxed);
    let a = advice();
    let link = |key: &str, label: &'static str, action: AdviceAction| {
        div()
            .id(SharedString::from(format!("{id}-{key}")))
            .relative()
            .flex_none()
            .text_color(theme::blue())
            .cursor_pointer()
            .hover(|d| d.underline())
            .on_click(move |_, _, cx| run_advice(action, cx))
            .child(label)
            .when(ring == Some(action), |d| d.child(crate::ui::controls::key_ring(2.)))
    };
    // Its sentence wraps in a column of its own, its command or link and Check again under it.
    let actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .when_some(a.command, |d, command| {
            d.child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .rounded(px(4.))
                    .bg(theme::toolbar_bg())
                    .border_1()
                    .border_color(theme::section_border())
                    .font_family("JetBrains Mono")
                    .text_color(theme::text_secondary())
                    .child(command),
            )
            .child(link("copy", "Copy", AdviceAction::Copy))
        })
        .when_some(a.link, |d, (label, _)| d.child(link("link", label, AdviceAction::Link)))
        // Anchored, so a script can press it (`clickon <id>-check`).
        .child(crate::ui::anchor(format!("{id}-check"), link("check", "Check again", AdviceAction::Check)));
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.))
        .max_w(px(MAX_W))
        .text_center()
        .text_color(theme::text_disabled())
        .child(div().w_full().child(a.text))
        .child(actions)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn linux(name: &str) -> Advice {
        let text = std::fs::read_to_string(format!("{}/src/testdata/os-release/{name}", env!("CARGO_MANIFEST_DIR")))
            .expect("fixture");
        advice_for("linux", Some(&text))
    }

    #[test]
    fn each_system_is_told_how_its_people_get_libmpv() {
        for (name, command) in [
            ("ubuntu", Some("sudo apt install libmpv2")),
            ("debian", Some("sudo apt install libmpv2")),
            ("mint", Some("sudo apt install libmpv2")),
            ("fedora", Some("sudo dnf install mpv-libs")),
            ("arch", Some("sudo pacman -S mpv")),
            ("manjaro", Some("sudo pacman -S mpv")),
            ("rocky", None),
            ("opensuse", None),
        ] {
            assert_eq!(linux(name).command, command, "{name}");
        }
        assert_eq!(linux("rocky").text, "To play videos here, install libmpv from your distribution's packages");
        assert_eq!(advice_for("linux", None).command, None, "no os-release");
        assert_eq!(advice_for("macos", None).command, Some("brew install mpv"));
        let win = advice_for("windows", None);
        assert!(win.text.contains("libmpv-2.dll") && win.command.is_none());
        assert_eq!(win.link, Some(("Get libmpv", WINDOWS_DOWNLOAD)));
    }

    #[test]
    fn os_release_is_read_by_its_keys_not_their_prefixes() {
        assert_eq!(family("VERSION_ID=\"12\"\nID=\"debian\"\n"), Some(Family::Debian));
        assert_eq!(family("ID_LIKE=arch\nID=custom\n"), Some(Family::Arch), "ID isn't ID_LIKE");
        assert_eq!(family("ID='fedora'"), Some(Family::Fedora));
        assert_eq!(family("NAME=Gentoo\nID=gentoo\n"), None);
    }
}
