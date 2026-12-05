//! GitVolt's own updates (`ui/src/updates/`): the status bar's pill and the dialog, showing the core's `UpdateState`, and Install
//! and restart, which downloads, installs and restarts in one go. Where the releases come from is `release_source`: GitVolt's
//! GitHub releases for a packaged build, which installs as GitVolt (`main.rs`'s `PACKAGED`), and none otherwise (`main.rs`'s
//! `NoReleases`): a build from `target/` and the preview never ask any host, and Help › Check for updates says so. The updater's
//! there for the restart either can do (`Request::RelaunchApp`).

use crate::app::{GitVolt, icon};
use crate::md::view::{Content, MdOptions, MdView};
use crate::theme;
use crate::ui::controls::{self, ButtonKind};
use crate::ui::modal::{self, Modal};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const DIALOG: &str = "update-dialog";

/// Where this build's updates come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Releases {
    /// None: a build from `target/`, or the preview, whose packages aren't GitVolt's.
    None,
    /// GitVolt's releases on GitHub (core's `RELEASES_REPO`).
    GitHub,
    /// A fake GitHub on this machine (`GITVOLT_TEST_FORGE`, the harness's or a test's): its API under `<base>/github`, the
    /// downloads under `<base>/github-releases`, redirecting to `<base>/github-objects`.
    Test(String),
}

/// The release source: a test's fake GitHub when `GITVOLT_TEST_FORGE` names one on this machine; no host at all for any other
/// value (`off`, a scripted run's); else GitHub when packaged, none otherwise.
pub(crate) fn release_source(packaged: bool, test_forge: Option<&str>) -> Releases {
    match test_forge {
        Some(base) if base.starts_with("http://127.0.0.1:") => Releases::Test(base.trim_end_matches('/').to_string()),
        Some(_) => Releases::None,
        None if packaged => Releases::GitHub,
        None => Releases::None,
    }
}

/// Whether a scripted run updates: only from a test's fake GitHub (`scripts/test-macos-upgrade.sh` clicks through the
/// `.dmg` update that way, where no input can be sent to the window), never from GitHub itself.
pub(crate) fn scripted_updates(releases: &Releases) -> bool {
    matches!(releases, Releases::Test(_))
}

/// Where a package puts its files beside the binary (`install-kind`, the notices in `licenses/`): the binary's folder (the Linux
/// packages' `/usr/share/GitVolt`, Windows' install folder), or on macOS the bundle's `Contents/Resources`.
pub(crate) fn resources_dir(exe: &Path, macos: bool) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if macos {
        return Some(dir.parent()?.join("Resources"));
    }
    Some(dir.to_path_buf())
}

/// This build's version as the app shows it (`AppInfo`'s `appVersion`): without a local package build's `+<stamp>.<sha>`.
pub(crate) fn app_version() -> String {
    gitvolt_core::updates::version::Version::parse(crate::APP_VERSION)
        .map_or_else(|| crate::APP_VERSION.to_string(), |v| v.without_build())
}

/// That stamp (`AppInfo`'s `build`), which About shows after the version.
pub(crate) fn app_build() -> Option<String> {
    gitvolt_core::updates::version::Version::parse(crate::APP_VERSION).and_then(|v| v.build().map(str::to_string))
}

static HAS_RELEASES: AtomicBool = AtomicBool::new(false);

/// Set once at startup (`main.rs`): whether Check for updates can ask anyone.
pub(crate) fn set_has_releases(yes: bool) {
    HAS_RELEASES.store(yes, Ordering::Relaxed);
}

pub(crate) fn has_releases() -> bool {
    HAS_RELEASES.load(Ordering::Relaxed)
}

/// `percentOf`.
fn percent_of(s: &Value) -> u32 {
    let (got, total) = (s["received"].as_f64().unwrap_or(0.), s["total"].as_f64().unwrap_or(0.));
    if total > 0. { ((got * 100. / total).floor() as u32).min(100) } else { 0 }
}

/// What GitVolt does with the verified package, per install kind (the core's `install.rs`).
fn installs(kind: &str) -> &'static str {
    match kind {
        "deb" => "installs it with apt (your system asks for your password) and restarts",
        "arch" => "installs it with pacman (your system asks for your password) and restarts",
        "rpm" => "installs it with dnf or zypper (your system asks for your password) and restarts",
        "dmg" => "copies its GitVolt.app over this one and restarts",
        // The installer's last page starts GitVolt (its Start GitVolt box, ticked).
        "nsis" => {
            "opens the installer and closes so it can be replaced; the installer's last page starts the new version"
        }
        // Windows Installer doesn't start it again.
        "msi" => {
            "opens Windows Installer (which may ask for permission) and closes so it can be replaced; start GitVolt again once it's done"
        }
        _ => "",
    }
}

/// What an AUR install updates with (web: `AUR_COMMANDS`), and their Copy buttons' ids.
const AUR_COMMANDS: [&str; 2] = ["yay -S gitvolt-bin", "paru -S gitvolt-bin"];
const AUR_COPY: [&str; 2] = ["update-copy-yay", "update-copy-paru"];

/// The one button's label: on Windows the installer, not GitVolt, finishes the job.
fn install_label(kind: &str) -> &'static str {
    if kind == "msi" { "Install" } else { "Install and restart" }
}

/// An update a download can start from: offered, or offered again after a failure.
fn downloadable(s: &Value) -> bool {
    s["state"] == "available" || (s["state"] == "failed" && s["release"].is_object())
}

/// `Oct 19, 2026` for a release's publish time; empty when it has none. UTC, as the release's day.
fn release_day(iso: Option<&str>) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let Some(date) = iso.and_then(|s| s.get(..10)) else { return String::new() };
    let parts: Vec<&str> = date.split('-').collect();
    match parts[..] {
        [y, m, d] => match (y.parse::<u32>(), m.parse::<usize>(), d.parse::<u32>()) {
            (Ok(y), Ok(m @ 1..=12), Ok(d @ 1..=31)) => format!("{} {d}, {y}", MONTHS[m - 1]),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

impl GitVolt {
    /// `setState`: a state other than ready or installing drops the last install's outcome (a stale manual-install command).
    pub(crate) fn set_update_state(&mut self, s: Value) {
        if !matches!(s["state"].as_str(), Some("ready" | "installing")) {
            self.update_outcome = Value::Null;
        }
        self.update_state = s;
    }

    /// `updateStatus`, once at the start; `updateChanged` keeps it from there.
    pub(crate) fn read_update_state(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        if let Some(v) = crate::hook("GITVOLT_FAKE_UPDATE") {
            // A script's way to the pill and the dialog: nothing's asked of any host. A package install, so the whole flow shows.
            self.install_kind = "deb".into();
            self.update_state = json!({ "state": v.to_string_lossy(), "received": 40, "total": 100, "message": "The package didn't match its checksum", "release": { "version": "9.9.9", "name": "GitVolt 9.9.9", "prerelease": false, "asset": { "name": "gitvolt_9.9.9_amd64.deb", "size": 73400320 }, "notes": [{ "version": "9.9.9", "notes": "A **fictional** release for this check.", "publishedAt": "2026-11-12T10:00:00Z" }, { "version": "9.9.8", "notes": "", "publishedAt": null }] } });
            return;
        }
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(Request::UpdateStatus).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(s)) = read.await {
                this.update(cx, |v, cx| {
                    v.set_update_state(s);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn update_call(&mut self, req: Request, cx: &mut Context<Self>) {
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(req).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |v, cx| match answer {
                Ok(Ok(s)) => {
                    if s["state"].is_string() {
                        v.set_update_state(s);
                    }
                    cx.notify();
                }
                Ok(Err(e)) => v.update_failed(e.message, cx),
                Err(e) => v.update_failed(e.to_string(), cx),
            })
            .ok();
        })
        .detach();
    }

    /// The dialog says it, under what it was doing (the web's `failed`).
    pub(crate) fn update_failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.update_error = Some(message);
        cx.notify();
    }

    /// Help › Check for updates (`checkAndShow`): About shows the answer; an update it finds, or one already known, opens the update
    /// dialog over it, About closing under it.
    pub(crate) fn check_for_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_check_error = None;
        self.open_about(window, cx);
        let api = self.api.clone();
        let read = self.rt.spawn(async move { api.dispatch(Request::UpdateCheck).await });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |v, cx| match answer {
                Ok(Ok(s)) => {
                    if s["state"].is_string() {
                        v.set_update_state(s);
                    }
                    if v.update_state["release"].is_object() {
                        let weak = cx.weak_entity();
                        v.with_window(cx, move |window, cx| {
                            modal::close("about", window, cx);
                            weak.update(cx, |v, cx| v.open_update_dialog(window, cx)).ok();
                        });
                    }
                    cx.notify();
                }
                // About says it, in its update line (`UpdateStatus`).
                Ok(Err(e)) => {
                    v.update_check_error = Some(e.message);
                    cx.notify();
                }
                Err(e) => {
                    v.update_check_error = Some(e.to_string());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Every unsaved piece of work, by what identifies it (`unsavedKeys`): a tab's edited file, a tab's merge. To tell work that
    /// came later from work the user already agreed to discard.
    fn unsaved_keys(&self) -> HashSet<String> {
        let mut keys = HashSet::new();
        for t in &self.tabs {
            if let Some(d) = t.diff.as_ref().filter(|d| d.editing_dirty()) {
                keys.insert(format!("wc:{}:{}", t.id, d.file.path));
            }
            if t.merge_dirty() {
                keys.insert(format!("merge:{}", t.id));
            }
        }
        keys
    }

    /// The dialog's one action (`installAndRestart`): downloads the update (unless it already is), installs it and restarts
    /// GitVolt, each step only on the last one's success. Unsaved edits ask first, before anything starts, and again before the
    /// restart only for edits made since. It runs here, not in the dialog, so closing the dialog doesn't stop it.
    fn install_and_restart(&mut self, cx: &mut Context<Self>) {
        if self.update_running {
            return;
        }
        self.update_error = None;
        self.confirm_discard_unsaved(
            Some("update-install"),
            |v, cx| {
                let agreed = v.unsaved_keys();
                v.update_running = true;
                v.update_outcome = Value::Null;
                cx.notify();
                v.update_steps(agreed, cx);
            },
            cx,
        );
    }

    fn update_steps(&mut self, agreed: HashSet<String>, cx: &mut Context<Self>) {
        let installed = self.update_state["state"] == "installed";
        let (api, rt) = (self.api.clone(), self.rt.clone());
        cx.spawn(async move |this, cx| {
            if !installed {
                let start = this.update(cx, |v, _| downloadable(&v.update_state)).unwrap_or(false);
                if start {
                    let api = api.clone();
                    let answer = rt.spawn(async move { api.dispatch(Request::UpdateDownload).await }).await;
                    let ok = this
                        .update(cx, |v, cx| match answer {
                            // Its events may have moved it on already (a small, fast download).
                            Ok(Ok(s)) => {
                                if downloadable(&v.update_state) && s["state"].is_string() {
                                    v.set_update_state(s);
                                }
                                true
                            }
                            Ok(Err(e)) => {
                                v.update_failed(e.message, cx);
                                false
                            }
                            Err(e) => {
                                v.update_failed(e.to_string(), cx);
                                false
                            }
                        })
                        .unwrap_or(false);
                    if !ok {
                        this.update(cx, |v, cx| v.update_stopped(cx)).ok();
                        return;
                    }
                }
                // Until the download under way has ended: ready, failed, or cancelled (offered again).
                loop {
                    let Ok(state) =
                        this.update(cx, |v, _| v.update_state["state"].as_str().unwrap_or_default().to_string())
                    else {
                        return;
                    };
                    if state != "downloading" {
                        if state != "ready" {
                            this.update(cx, |v, cx| v.update_stopped(cx)).ok();
                            return;
                        }
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(100)).await;
                }
                let api = api.clone();
                let answer = rt.spawn(async move { api.dispatch(Request::UpdateInstall).await }).await;
                let go_on = this
                    .update(cx, |v, cx| match answer {
                        Ok(Ok(outcome)) => {
                            let installed = outcome["outcome"] == "installed";
                            // Windows: the installer took over, and waits for GitVolt's files: what's open is saved, and it quits.
                            // Manual: the dialog shows the command instead.
                            if outcome["outcome"] == "quitting" {
                                v.quit_for_installer(cx);
                            }
                            v.update_outcome = outcome;
                            cx.notify();
                            installed
                        }
                        Ok(Err(e)) => {
                            v.update_failed(e.message, cx);
                            false
                        }
                        Err(e) => {
                            v.update_failed(e.to_string(), cx);
                            false
                        }
                    })
                    .unwrap_or(false);
                if !go_on {
                    this.update(cx, |v, cx| v.update_stopped(cx)).ok();
                    return;
                }
            }
            this.update(cx, |v, cx| {
                // Edits made since the answer ask again; kept, the update waits on Restart GitVolt.
                let later = v.unsaved_keys().difference(&agreed).next().is_some();
                v.update_running = false;
                if later {
                    v.confirm_discard_unsaved(
                        Some("update-install"),
                        |v, cx| v.restart_now(|| Request::UpdateRestart, cx),
                        cx,
                    );
                } else {
                    v.restart_now(|| Request::UpdateRestart, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn update_stopped(&mut self, cx: &mut Context<Self>) {
        self.update_running = false;
        cx.notify();
    }

    /// The update dialog (from the status bar's pill, or a check from Help): the notes of every version since this one, rendered;
    /// the package and its size; and Install and restart, which does what this install takes. A build from source, or a release
    /// without this install's package, only points to the release page.
    fn open_update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let release = self.update_state["release"].clone();
        if !release.is_object() {
            return;
        }
        let notes: Vec<Value> = release["notes"].as_array().cloned().unwrap_or_default();
        let many = notes.len() > 1;
        let sections: Vec<(Option<String>, Option<Entity<MdView>>)> = notes
            .iter()
            .map(|n| {
                let label = many.then(|| {
                    [n["version"].as_str().unwrap_or_default().to_string(), release_day(n["publishedAt"].as_str())]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ")
                });
                let text = n["notes"].as_str().unwrap_or_default().trim().to_string();
                let view = (!text.is_empty()).then(|| {
                    let opts = MdOptions::for_comment(
                        0,
                        Default::default(),
                        crate::md::ast::Flavor::Github,
                        Default::default(),
                    );
                    let (api, rt, retired) = (self.api.clone(), self.rt.clone(), self.retired_images.clone());
                    let text: Arc<str> = text.into();
                    cx.new(|cx| {
                        let mut v = MdView::new(opts, api, rt, retired, cx);
                        v.set_content(Content::Text(text), false, cx);
                        v
                    })
                });
                (label, view)
            })
            .collect();
        let weak = cx.weak_entity();
        let mirror = self.update_mirror.clone();
        // What Tab reaches, in the web's order: the notes, the dialog's buttons, View on GitHub, and Close, which has the
        // keyboard first, so Enter closes the dialog.
        let stops: Rc<[FocusHandle; STOPS]> = Rc::new(std::array::from_fn(|_| cx.focus_handle().tab_stop(true)));
        let focus = stops[CLOSE].clone();
        let notes_scroll = ScrollHandle::new();
        let m = Modal::new(DIALOG, move |_, _| {
            let (state, running, outcome, kind, _, error, arch_method) = mirror.borrow().clone();
            // Arch asks how first: Install and restart then knows what to do at the end. From the mirror: this runs inside
            // the app's render, where reading its entity panics.
            let method = arch_method.filter(|_| kind == "arch");
            let needs_choice = kind == "arch" && method.is_none();
            let release = if state["release"].is_object() { state["release"].clone() } else { release.clone() };
            let ver = release["version"].as_str().unwrap_or_default().to_string();
            let s = state["state"].as_str().unwrap_or_default();
            let message = |t: String| div().text_color(theme::text_normal()).child(t);
            let plan = |t: String| {
                message(if needs_choice {
                    "How did you install GitVolt? GitVolt remembers your answer.".into()
                } else {
                    t
                })
            };
            // A command to run in a terminal, with its Copy.
            let command_row = |id: &'static str, command: String, stop: usize| {
                let (w_copy, w_key, c2) = (weak.clone(), weak.clone(), command.clone());
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme::section_border())
                            .bg(theme::app_bg())
                            .font_family(crate::app::MONO_FONT)
                            .text_size(px(12.))
                            .text_color(theme::text_selected())
                            .child(command.clone()),
                    )
                    .child(controls::tabbable(
                        controls::button(id, "Copy", ButtonKind::Plain, true).on_click(move |_, _, cx| {
                            let c = command.clone();
                            w_copy.update(cx, |v, cx| v.copy_text(c, cx)).ok();
                        }),
                        &stops[stop],
                        move |_, cx| {
                            let c = c2.clone();
                            w_key.update(cx, |v, cx| v.copy_text(c, cx)).ok();
                        },
                    ))
            };
            let arch = (kind == "arch").then(|| {
                let choice = |id: &'static str, label: &'static str, value: &'static str, stop: usize| {
                    let on = method.as_deref() == Some(value);
                    let (weak, w_key) = (weak.clone(), weak.clone());
                    let el = div()
                        .id(id)
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(4.))
                        .border_1()
                        .cursor_pointer()
                        .map(|d| {
                            if on {
                                d.text_color(theme::text_selected())
                                    .border_color(theme::blue())
                                    .bg(theme::selected_row())
                            } else {
                                d.text_color(theme::text_normal())
                                    .border_color(theme::section_border())
                                    .bg(theme::control_bg())
                                    .hover(|d| d.text_color(theme::text_selected()).bg(theme::hover_row()))
                            }
                        })
                        .child(label)
                        .on_click(move |_, _, cx| {
                            weak.update(cx, |v, cx| v.set_settings(|s| s["updateArchMethod"] = value.into(), cx)).ok();
                            cx.refresh_windows();
                        });
                    controls::tabbable(el, &stops[stop], move |_, cx| {
                        w_key.update(cx, |v, cx| v.set_settings(|s| s["updateArchMethod"] = value.into(), cx)).ok();
                        cx.refresh_windows();
                    })
                };
                div()
                    .flex()
                    .gap(px(8.))
                    .child(choice("update-arch-pacman", "Install with pacman", "pacman", ARCH_PACMAN))
                    .child(choice("update-arch-aur", "I use an AUR helper", "aur", ARCH_AUR))
            });
            let go = |label: &'static str, busy: bool| {
                let (weak, w_key) = (weak.clone(), weak.clone());
                modal::actions_row().when(!needs_choice, |d| {
                    d.child(crate::ui::anchor(
                        "update-install",
                        controls::tabbable(
                            controls::button("update-install", label, ButtonKind::Primary, !busy).when(!busy, |d| {
                                d.on_click(move |_, _, cx| {
                                    weak.update(cx, |v, cx| v.install_and_restart(cx)).ok();
                                })
                            }),
                            &stops[INSTALL],
                            move |_, cx| {
                                if !busy {
                                    w_key.update(cx, |v, cx| v.install_and_restart(cx)).ok();
                                }
                            },
                        ),
                    ))
                })
            };
            let mut middle = div().flex().flex_col().gap(px(8.));
            let url = release["url"].as_str().unwrap_or_default().to_string();
            let (w_url, w_url2, url2) = (weak.clone(), weak.clone(), url.clone());
            let actions = modal::actions_row()
                .child(controls::tabbable(
                    div()
                        .id("update-link")
                        .mr_auto()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_color(theme::blue())
                        .cursor_pointer()
                        .hover(|d| d.underline())
                        .on_click(move |_, _, cx| {
                            let url = url.clone();
                            w_url.update(cx, |v, _| v.forge_open_url(url)).ok();
                        })
                        .child(icon("external-link", 12., theme::blue()))
                        .child("View on GitHub"),
                    &stops[LINK],
                    move |_, cx| {
                        let url = url2.clone();
                        w_url2.update(cx, |v, _| v.forge_open_url(url)).ok();
                    },
                ))
                .child(crate::ui::anchor(
                    "update-close",
                    controls::tabbable(
                        controls::button("update-close", "Close", ButtonKind::Plain, true)
                            .on_click(|_, window, cx| modal::close(DIALOG, window, cx)),
                        &stops[CLOSE],
                        |window, cx| modal::close(DIALOG, window, cx),
                    ),
                ));
            if !release["asset"].is_object() || kind == "none" {
                middle = middle.child(message(if kind == "none" {
                    "This GitVolt was built from source: get the new version from its release page.".into()
                } else {
                    "This release has no package for this install: get it from its release page.".into()
                }));
            } else if method.as_deref() == Some("aur") {
                middle = middle
                    .children(arch)
                    .child(message("If you installed GitVolt from the AUR, update it with your helper:".into()))
                    .children(
                        AUR_COMMANDS
                            .iter()
                            .enumerate()
                            .map(|(i, c)| command_row(AUR_COPY[i], c.to_string(), COPY_AUR + i)),
                    );
            } else {
                let whole = format!(
                    "Downloads GitVolt {ver}, checks it against the release's SHA256SUMS, {}.",
                    installs(&kind)
                );
                match s {
                    "available" => {
                        middle = middle.children(arch).child(plan(whole)).child(go(install_label(&kind), running));
                    }
                    "downloading" => {
                        let pct = percent_of(&state);
                        let weak = weak.clone();
                        middle = middle.child(plan(whole)).child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .w(px(180.))
                                        .h(px(6.))
                                        .rounded(px(3.))
                                        .overflow_hidden()
                                        .bg(theme::control_bg())
                                        .child(div().h_full().w(px(180. * pct as f32 / 100.)).bg(theme::blue())),
                                )
                                .child(format!("{pct}%"))
                                .child(crate::ui::anchor(
                                    "update-cancel",
                                    controls::tabbable(
                                        controls::button("update-cancel", "Cancel", ButtonKind::Plain, true).on_click(
                                            {
                                                let weak = weak.clone();
                                                move |_, _, cx| {
                                                    weak.update(cx, |v, cx| v.update_call(Request::UpdateCancel, cx))
                                                        .ok();
                                                }
                                            },
                                        ),
                                        &stops[INSTALL],
                                        move |_, cx| {
                                            weak.update(cx, |v, cx| v.update_call(Request::UpdateCancel, cx)).ok();
                                        },
                                    ),
                                )),
                        );
                    }
                    "ready" | "installing" => {
                        let busy = running || s == "installing";
                        middle = middle.child(plan(format!(
                            "Downloaded and checked against the release's SHA256SUMS: GitVolt {}.",
                            installs(&kind)
                        )));
                        if outcome["outcome"] == "manual" {
                            let command = outcome["command"].as_str().unwrap_or_default().to_string();
                            middle = middle
                                .child(
                                    div()
                                        .text_color(theme::status_deleted())
                                        .child(outcome["reason"].as_str().unwrap_or_default().to_string()),
                                )
                                // The package manager's own words, apart from GitVolt's: what to search for or report.
                                .when_some(outcome["output"].as_str().filter(|o| !o.is_empty()), |d, out| {
                                    d.child(
                                        div()
                                            .id("update-output")
                                            .max_h(px(120.))
                                            .overflow_y_scroll()
                                            .px(px(8.))
                                            .py(px(5.))
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(theme::section_border())
                                            .bg(theme::app_bg())
                                            .font_family(crate::app::MONO_FONT)
                                            .text_size(px(12.))
                                            .text_color(theme::text_secondary())
                                            .child(out.to_string()),
                                    )
                                })
                                .child(message("Run this in a terminal instead:".into()))
                                .child(command_row("update-copy", command, COPY_MANUAL));
                        }
                        middle = middle.child(go(if busy { "Installing…" } else { install_label(&kind) }, busy));
                    }
                    // A restart that didn't happen (it failed, or unsaved edits were kept).
                    "installed" => {
                        middle = middle
                            .child(message(format!("GitVolt {ver} is installed. Restart GitVolt to use it.")))
                            .child(go(if running { "Restarting…" } else { "Restart GitVolt" }, running));
                    }
                    "failed" => {
                        middle = middle.children(arch).child(
                            div()
                                .text_color(theme::status_deleted())
                                .child(state["message"].as_str().unwrap_or_default().to_string()),
                        );
                        middle = middle.child(go("Try again", running));
                    }
                    _ => {}
                }
            }
            // A tab stop, as the web's `tabIndex={0}`: the keys a browser scrolls a focused box with.
            let keys_scroll = notes_scroll.clone();
            let mut notes = div()
                .id("update-notes")
                .flex()
                .flex_col()
                .gap(px(8.))
                .max_h(px(320.))
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&notes_scroll)
                .track_focus(&stops[NOTES])
                .on_key_down(move |e: &KeyDownEvent, _, cx| {
                    if crate::ui::scroll_by_key(&keys_scroll, &e.keystroke) {
                        cx.stop_propagation();
                        cx.refresh_windows();
                    }
                });
            if !sections.iter().any(|(_, v)| v.is_some()) {
                notes = notes.child(div().italic().text_color(theme::text_secondary()).child("No release notes."));
            } else {
                for (label, view) in &sections {
                    notes = notes.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .when_some(label.clone(), |d, l| {
                                d.child(div().text_size(px(12.)).text_color(theme::text_secondary()).child(l))
                            })
                            .map(|d| match view {
                                Some(v) => d.child(v.clone()),
                                None => d.child(
                                    div().italic().text_color(theme::text_secondary()).child("No release notes."),
                                ),
                            }),
                    );
                }
            }
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(modal::title(release["name"].as_str().unwrap_or_default().to_string()).when(
                    release["prerelease"] == true,
                    |d| {
                        d.child(
                            div()
                                .px(px(6.))
                                .rounded(px(3.))
                                .text_size(px(11.))
                                .bg(theme::control_bg())
                                .child("Pre-release"),
                        )
                    },
                ))
                .child(div().text_color(theme::text_secondary()).child(format!("You have GitVolt {}.", app_version())))
                .child(notes)
                .when_some(release["asset"].as_object().cloned(), |d, a| {
                    d.child(div().text_size(px(12.)).text_color(theme::text_secondary()).child(format!(
                        "{} · {}",
                        a["name"].as_str().unwrap_or_default(),
                        crate::format::format_bytes(a["size"].as_u64())
                    )))
                })
                .child(middle)
                .when_some(error, |d, e| d.child(div().text_color(theme::status_deleted()).child(e)))
                .child(actions)
                .into_any_element()
        })
        .width(520.)
        .focus(focus);
        modal::open(m, window, cx);
    }
}

/// The update dialog's tab stops, in the order Tab takes them.
const NOTES: usize = 0;
const ARCH_PACMAN: usize = 1;
const ARCH_AUR: usize = 2;
const COPY_AUR: usize = 3;
const COPY_MANUAL: usize = 5;
/// Install and restart, or the download's Cancel: never both at once.
const INSTALL: usize = 6;
const LINK: usize = 7;
const CLOSE: usize = 8;
const STOPS: usize = 9;

/// The status bar's pill: there only while there's an update, the same width in every state. Every state opens the update
/// dialog: "Update to 0.3.0" (its notes, and Install and restart); while that runs, a small progress bar, then "Installing
/// 0.3.0". "Install 0.3.0" and "Restart to update" are left when it stopped short: an install that couldn't run by itself, a
/// restart that failed.
pub(crate) fn update_pill(this: &GitVolt, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let s = &this.update_state;
    let release = s["release"].as_object()?;
    let v = release.get("version")?.as_str()?.to_string();
    let state = match s["state"].as_str()? {
        // Install and restart goes straight on to the install.
        "ready" if this.update_running => "installing",
        other => other,
    };
    let (glyph, label, tooltip): (Option<&'static str>, String, Option<String>) = match state {
        "available" => {
            (Some("arrow-down-to-line"), format!("Update to {v}"), Some(format!("GitVolt {v} is available")))
        }
        "downloading" => (None, String::new(), Some(format!("Downloading GitVolt {v}: {}%", percent_of(s)))),
        "ready" => (Some("arrow-down-to-line"), format!("Install {v}"), None),
        "installing" => (Some("loader-circle"), format!("Installing {v}"), None),
        "installed" => (Some("rotate-cw"), "Restart to update".to_string(), None),
        "failed" => (Some("triangle-alert"), "Update failed".to_string(), s["message"].as_str().map(str::to_string)),
        _ => return None,
    };
    let failed = state == "failed";
    let pct = percent_of(s);
    let downloading = state == "downloading";
    // The install turns (web: `.sb-spin`), still with reduced motion.
    let turning = state == "installing" && !cx.reduce_motion();
    let pill = crate::ui::anchor(
        "status-update",
        div()
            .id("status-update")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .min_w(px(118.))
            .h(px(16.))
            .mx(px(4.))
            .px(px(10.))
            .rounded(px(8.))
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_on_accent())
            .when(!failed, |d| {
                d.bg(linear_gradient(
                    120.,
                    linear_color_stop(theme::blue(), 0.),
                    linear_color_stop(theme::mix(theme::blue(), 0.65, theme::purple()), 1.),
                ))
            })
            .when(failed, |d| d.bg(theme::mix(theme::orange(), 0.85, theme::panel_bg())))
            .cursor_pointer()
            .on_click(cx.listener(|v, _, window, cx| v.open_update_dialog(window, cx)))
            .when_some(glyph, |d, g| {
                if turning {
                    d.child(crate::ui::spin::spinner(g, 11., theme::text_on_accent()))
                } else {
                    d.child(icon(g, 11., theme::text_on_accent()))
                }
            })
            .when(downloading, |d| {
                d.child(
                    div()
                        .w(px(84.))
                        .h(px(4.))
                        .rounded(px(2.))
                        .overflow_hidden()
                        .bg(Hsla { a: 0.28, ..theme::text_on_accent() })
                        .child(
                            div().h_full().rounded(px(2.)).w(px(84. * pct as f32 / 100.)).bg(theme::text_on_accent()),
                        ),
                )
            })
            .when(!label.is_empty(), |d| d.child(label)),
    );
    Some(match tooltip {
        Some(t) => crate::ui::tooltip::tip(t, pill).into_any_element(),
        None => pill.into_any_element(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_downloads_share_is_whole_and_bounded() {
        assert_eq!(percent_of(&json!({ "received": 1, "total": 3 })), 33);
        assert_eq!(percent_of(&json!({ "received": 2, "total": 3 })), 66, "floored, as the web's");
        assert_eq!(percent_of(&json!({ "received": 9, "total": 3 })), 100);
        assert_eq!(percent_of(&json!({})), 0);
    }

    #[gpui::test]
    fn a_new_state_drops_the_last_installs_outcome_unless_it_is_installing(cx: &mut gpui::TestAppContext) {
        let (window, _cx, _runtime) = crate::app::tests::with_rows(cx, 0);
        window
            .update(cx, |v, _, _| {
                v.update_outcome = json!({ "outcome": "manual", "command": "sudo apt install ./gitvolt.deb" });
                v.set_update_state(json!({ "state": "installing" }));
                assert!(v.update_outcome.is_object());
                v.set_update_state(json!({ "state": "available" }));
                assert!(v.update_outcome.is_null());
            })
            .unwrap();
    }

    /// The dialog is built inside the app's render: it read the app's entity there and panicked ("cannot read GitVolt
    /// while it is already being updated") the moment an offered update's pill opened it, on every install kind.
    #[gpui::test]
    fn the_update_dialog_opens_and_draws_for_each_install_kind(cx: &mut gpui::TestAppContext) {
        let (window, mut vcx, _runtime) = crate::app::tests::with_rows(cx, 0);
        for (kind, method) in [("deb", None), ("arch", None), ("arch", Some("pacman")), ("msi", None)] {
            window
                .update(&mut vcx, |v, window, cx| {
                    v.install_kind = kind.into();
                    if let Some(m) = method {
                        v.settings["updateArchMethod"] = m.into();
                    }
                    v.set_update_state(
                        json!({ "state": "available", "release": { "version": "9.9.9", "notes": "- A fix" } }),
                    );
                    v.open_update_dialog(window, cx);
                })
                .unwrap();
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            window
                .update(&mut vcx, |_, window, cx| {
                    assert!(crate::ui::modal::is_open(DIALOG, cx), "{kind} {method:?}");
                    crate::ui::modal::close(DIALOG, window, cx);
                })
                .unwrap();
            vcx.run_until_parked();
        }
    }

    #[test]
    fn a_download_starts_from_an_offer_or_after_a_failure_with_its_release() {
        assert!(downloadable(&json!({ "state": "available", "release": {} })));
        assert!(downloadable(&json!({ "state": "failed", "release": {} })));
        assert!(!downloadable(&json!({ "state": "failed", "release": null })));
        assert!(!downloadable(&json!({ "state": "ready", "release": {} })));
    }

    #[test]
    fn the_button_and_its_plan_follow_the_install() {
        assert_eq!(install_label("deb"), "Install and restart");
        assert_eq!(install_label("msi"), "Install");
        assert!(installs("deb").contains("apt"));
        assert_eq!(installs("none"), "");
        assert_eq!(release_day(Some("2026-10-19T08:00:00Z")), "Oct 19, 2026");
        assert_eq!(release_day(None), "");
    }

    #[test]
    fn only_a_packaged_build_asks_github_and_a_test_only_this_machine() {
        assert_eq!(release_source(true, None), Releases::GitHub);
        assert_eq!(release_source(false, None), Releases::None);
        assert_eq!(
            release_source(false, Some("http://127.0.0.1:7433/")),
            Releases::Test("http://127.0.0.1:7433".into())
        );
        assert_eq!(release_source(true, Some("http://127.0.0.1:7433")), Releases::Test("http://127.0.0.1:7433".into()));
        assert_eq!(release_source(true, Some("off")), Releases::None);
        assert_eq!(release_source(true, Some("https://github.com")), Releases::None);
    }

    #[test]
    fn a_script_updates_only_from_a_fake_github_on_this_machine() {
        assert!(scripted_updates(&release_source(true, Some("http://127.0.0.1:8765"))));
        assert!(!scripted_updates(&release_source(true, None)), "never GitHub itself");
        assert!(!scripted_updates(&release_source(true, Some("off"))));
    }

    #[test]
    fn the_install_kind_is_read_where_each_package_puts_it() {
        use gitvolt_core::updates::install::{InstallKind, detect_install_kind};
        let tmp = std::env::temp_dir().join(format!("gitvolt-gpui-kind-{}", std::process::id()));
        let linux = tmp.join("usr/share/GitVolt");
        let mac = tmp.join("GitVolt.app/Contents");
        std::fs::create_dir_all(&linux).unwrap();
        std::fs::create_dir_all(mac.join("MacOS")).unwrap();
        std::fs::create_dir_all(mac.join("Resources")).unwrap();
        std::fs::write(linux.join("install-kind"), "rpm\n").unwrap();
        std::fs::write(mac.join("Resources/install-kind"), "dmg\n").unwrap();
        let kind = |exe: &Path, macos: bool| detect_install_kind(resources_dir(exe, macos).as_deref());
        assert_eq!(kind(&linux.join("gitvolt"), false), InstallKind::Rpm);
        assert_eq!(kind(&mac.join("MacOS/GitVolt"), true), InstallKind::Dmg);
        // A build run from target/: no file, so only the release page.
        assert_eq!(kind(&tmp.join("target/release/gitvolt-gpui"), false), InstallKind::Unpackaged);
        std::fs::remove_dir_all(&tmp).ok();
    }
}
