//! Help › About GitVolt (`ui/src/app/About.tsx`, `Licenses.tsx`, `updates/UpdateStatus.tsx`): the version, git's, the update
//! line, and the open source licenses: this build's own notices (`scripts/licenses-gpui.sh`), not the CEF build's.

use crate::app::GitVolt;
use crate::theme;
use crate::ui::controls::{self, ButtonKind};
use crate::ui::modal::{self, Modal};
use crate::ui::scrollbar::OneAxis;
use gpui::prelude::*;
use gpui::*;
use serde_json::Value;
use std::cell::RefCell;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const ABOUT: &str = "about";
const LICENSES: &str = "about-licenses";
/// A notice longer than this many lines is cut there: the files are the build's, but a reader needs no more.
const MAX_LINES: usize = 200_000;
const LINE_H: f32 = 17.;

/// The notices this build can show: GitVolt's own license and the dictionary's, built in as what they cover is, and what
/// `scripts/licenses-gpui.sh` writes, by file name.
const NOTICES: [(&str, &str, &str); 4] = [
    ("LICENSE", "GitVolt", "MIT license"),
    ("THIRD-PARTY-NOTICES-rust.txt", "Rust crates", "the app's code, Zed's GPUI among it"),
    ("THIRD-PARTY-NOTICES-assets.txt", "Bundled assets", "grammars, editor themes, icons, the editor font, emoji"),
    ("DICTIONARY-en-US-LICENSE.txt", "Spell-check dictionary", "English (US), from SCOWL"),
];

/// Where a notice is: the package's doc folder (beside `/usr/lib/<app>/<app>`, else `/usr/share/doc/<app>`), gzipped or
/// not, or `target/licenses-gpui` for a build run from `target/<profile>`.
fn notice_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        if let Some(prefix) = exe_dir.parent().and_then(Path::parent) {
            dirs.push(prefix.join("share/doc").join(crate::APP_DIR));
        }
        if let Some(target) = exe_dir.parent() {
            dirs.push(target.join("licenses-gpui"));
        }
    }
    dirs.push(PathBuf::from("/usr/share/doc").join(crate::APP_DIR));
    dirs
}

/// A notice's text: GitVolt's license and the dictionary's are built in; the others are read where the package put them.
fn read_notice(name: &str, dirs: &[PathBuf]) -> Option<String> {
    if let Some(text) = built_in(name) {
        return Some(text.to_string());
    }
    for dir in dirs {
        if let Ok(text) = std::fs::read_to_string(dir.join(name)) {
            return Some(text);
        }
        if let Ok(file) = std::fs::File::open(dir.join(format!("{name}.gz"))) {
            let mut text = String::new();
            // A bound on what's read: a notice is a few MB at most.
            if flate2::read::GzDecoder::new(file).take(64 << 20).read_to_string(&mut text).is_ok() {
                return Some(text);
            }
        }
    }
    None
}

fn built_in(name: &str) -> Option<&'static str> {
    match name {
        "LICENSE" => Some(include_str!("../../../LICENSE")),
        "DICTIONARY-en-US-LICENSE.txt" => Some(include_str!("../assets/dictionaries/en-US-LICENSE.txt")),
        _ => None,
    }
}

/// What the notices list shows: the ones this build has.
fn available(dirs: &[PathBuf]) -> Vec<&'static (&'static str, &'static str, &'static str)> {
    NOTICES
        .iter()
        .filter(|(name, ..)| {
            built_in(name).is_some()
                || dirs.iter().any(|d| d.join(name).is_file() || d.join(format!("{name}.gz")).is_file())
        })
        .collect()
}

/// `UpdateStatus`'s line, from the core's update state: what a check found. This build has no releases to check (`main.rs`'s
/// `NoReleases`): the preview says why, rather than a button that can only fail.
fn update_line(state: &Value, preview: bool) -> String {
    let version = state["release"]["version"].as_str().unwrap_or_default();
    match state["state"].as_str() {
        Some("checking") => "Checking for updates…".into(),
        Some("upToDate") => "GitVolt is up to date.".into(),
        Some("installed") if !version.is_empty() => format!("GitVolt {version} is installed: restart to use it."),
        Some("available" | "downloading" | "verifying" | "ready" | "failed") if !version.is_empty() => format!("GitVolt {version} is available."),
        _ if preview => "This preview doesn't update itself: GitVolt's updates install GitVolt, not this build. A new preview comes as a package of its own.".into(),
        _ => "Updates aren't available in this build.".into(),
    }
}

struct Shown {
    current: &'static str,
    lines: Rc<Vec<SharedString>>,
}

fn lines_of(name: &'static str, dirs: &[PathBuf]) -> Rc<Vec<SharedString>> {
    let text = read_notice(name, dirs).unwrap_or_else(|| format!("Couldn't load {name}."));
    Rc::new(text.lines().take(MAX_LINES).map(|l| SharedString::from(l.replace('\t', "    "))).collect())
}

impl GitVolt {
    /// About GitVolt: its version, git's, the update line, and the licenses.
    pub(crate) fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let git = self.git_version.clone();
        let update = update_line(&self.update_state, crate::APP_DIR.ends_with("-preview"));
        let weak = cx.weak_entity();
        let m = Modal::new(ABOUT, move |_, _| {
            let (update, weak) = (update.clone(), weak.clone());
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(modal::title("GitVolt"))
                .child(div().child(format!(
                    "Version {}{}",
                    env!("CARGO_PKG_VERSION"),
                    if crate::APP_DIR.ends_with("-preview") { " (GPUI preview)" } else { " (GPUI)" }
                )))
                .child(div().child(format!("git {git}")))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().text_color(theme::text_secondary()).child(update))
                        .child(
                            // No release source here (`NoReleases`): the check can only fail, so it's off, and the line says why.
                            modal::actions_row().child(controls::button(
                                "about-check",
                                "Check for updates",
                                ButtonKind::Plain,
                                false,
                            )),
                        ),
                )
                .child(
                    modal::actions_row()
                        .child(crate::ui::anchor(
                            "about-licenses",
                            controls::button("about-licenses", "Open source licenses", ButtonKind::Plain, true)
                                .on_click(move |_, window, cx| open_licenses(weak.clone(), window, cx)),
                        ))
                        .child(
                            controls::button("about-close", "Close", ButtonKind::Plain, true)
                                .on_click(|_, window, cx| modal::close(ABOUT, window, cx)),
                        ),
                )
                .into_any_element()
        });
        modal::open(m, window, cx);
    }
}

/// About's licenses page, in About's place: the notices beside the one shown.
fn open_licenses(view: WeakEntity<GitVolt>, window: &mut Window, cx: &mut App) {
    modal::close(ABOUT, window, cx);
    let dirs = notice_dirs();
    let list = available(&dirs);
    let first = list.iter().find(|n| n.0 != "LICENSE").or(list.first()).map_or("LICENSE", |n| n.0);
    let shown = Rc::new(RefCell::new(Shown { current: first, lines: lines_of(first, &dirs) }));
    let scroll = UniformListScrollHandle::new();
    let viewport = window.viewport_size();
    let (w, h) = ((viewport.width.as_f32() - 64.).min(1200.), (viewport.height.as_f32() - 64.).min(900.));
    let missing = list.len() < NOTICES.len();
    let m = Modal::new(LICENSES, move |_, _| {
        let view = view.clone();
        let s = shown.borrow();
        let rows = list.iter().map(|(name, label, detail)| {
            let (name, on) = (*name, *name == s.current);
            let (pick, dirs, scroll) = (shown.clone(), dirs.clone(), scroll.clone());
            div()
                .id(ElementId::Name(format!("licenses-{name}").into()))
                .flex()
                .flex_col()
                .gap(px(1.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(4.))
                .border_1()
                .border_color(if on { theme::section_border() } else { transparent_black() })
                .when(on, |d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
                .cursor_pointer()
                .hover(|d| d.bg(theme::hover_row()))
                .on_click(move |_, window, _| {
                    let mut p = pick.borrow_mut();
                    if p.current != name {
                        *p = Shown { current: name, lines: lines_of(name, &dirs) };
                        scroll.scroll_to_item(0, ScrollStrategy::Top);
                    }
                    window.refresh();
                })
                .child(*label)
                .child(div().text_size(px(11.)).text_color(theme::text_secondary()).child(*detail))
        });
        let lines = s.lines.clone();
        let text = uniform_list("licenses-text", lines.len(), move |range, _, _| range.map(|i| div().h(px(LINE_H)).whitespace_nowrap().child(lines[i].clone()).into_any_element()).collect())
            .track_scroll(&scroll)
            .one_axis()
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .size_full();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w(px(w - 40.))
            .h(px(h - 40.))
            .child(modal::title("Open source licenses"))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .flex_1()
                    .min_h_0()
                    .child(
                        div().flex().flex_col().gap(px(10.)).w(px(240.)).flex_none().child(div().flex().flex_col().gap(px(2.)).children(rows)).when(missing, |d| {
                            d.child(div().text_size(px(11.)).text_color(theme::text_secondary()).child("This build doesn't include all its third-party notices: scripts/licenses-gpui.sh makes them, and the package installs them."))
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(10.))
                            .py(px(8.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme::section_border())
                            .bg(theme::app_bg())
                            .font_family(crate::diff::view::FONT)
                            .text_size(px(12.))
                            .text_color(theme::text_normal())
                            .child(text),
                    ),
            )
            .child(
                modal::actions_row()
                    .child(controls::button("licenses-back", "Back", ButtonKind::Plain, true).on_click(move |_, window, cx| {
                        modal::close(LICENSES, window, cx);
                        view.update(cx, |v, cx| v.open_about(window, cx)).ok();
                    }))
                    .child(controls::button("licenses-close", "Close", ButtonKind::Plain, true).on_click(|_, window, cx| modal::close(LICENSES, window, cx))),
            )
            .into_any_element()
    })
    .width(w);
    modal::open(m, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn the_licenses_are_this_builds_own_and_gitvolts_and_the_dictionarys_are_built_in() {
        let dir = std::env::temp_dir().join(format!("gitvolt-about-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dirs = vec![dir.clone()];
        assert_eq!(
            available(&dirs).iter().map(|n| n.0).collect::<Vec<_>>(),
            ["LICENSE", "DICTIONARY-en-US-LICENSE.txt"],
            "none written: GitVolt's and the built-in dictionary's alone"
        );
        assert!(read_notice("LICENSE", &dirs).unwrap().contains("MIT"));
        assert!(read_notice("DICTIONARY-en-US-LICENSE.txt", &dirs).unwrap().contains("SCOWL"));
        std::fs::write(dir.join("THIRD-PARTY-NOTICES-rust.txt"), "gpui 0.2.2").unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, b"tm-grammars").unwrap();
        std::fs::write(dir.join("THIRD-PARTY-NOTICES-assets.txt.gz"), gz.finish().unwrap()).unwrap();
        assert_eq!(available(&dirs).len(), 4);
        assert_eq!(read_notice("THIRD-PARTY-NOTICES-rust.txt", &dirs).as_deref(), Some("gpui 0.2.2"));
        assert_eq!(
            read_notice("THIRD-PARTY-NOTICES-assets.txt", &dirs).as_deref(),
            Some("tm-grammars"),
            "gzipped, as a package has it"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_update_line_says_what_this_build_can_do() {
        assert!(update_line(&Value::Null, true).starts_with("This preview doesn't update itself"));
        assert_eq!(update_line(&Value::Null, false), "Updates aren't available in this build.");
        assert_eq!(
            update_line(&serde_json::json!({ "state": "available", "release": { "version": "9.9.9" } }), true),
            "GitVolt 9.9.9 is available."
        );
        assert_eq!(update_line(&serde_json::json!({ "state": "upToDate" }), true), "GitVolt is up to date.");
    }
}
