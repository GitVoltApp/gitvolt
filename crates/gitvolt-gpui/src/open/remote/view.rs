//! The remote form as the Open screen's middle column shows it, under Clone: SSH, Docker or Podman, the machine, the
//! path with its folder browser, the agent's options, the start's steps and failures, and the connections the profile
//! remembers.

use super::super::view::{
    actions_row, dim, error_text, field, heading, hint, icon_btn, open_btn, section_box, stop_of,
};
use super::{FolderPick, Listing, MAX_SUGGESTIONS, RemoteForm, connections_shown};
use crate::app::{GitVolt, icon};
use crate::details::{segment, segmented};
use crate::theme;
use crate::ui::tooltip::tip;
use gitvolt_core::settings::RemoteTransport;
use gpui::prelude::*;
use gpui::*;

/// After the folder's note, once Windows machines can be remotes: neither choice names a folder there.
const WINDOWS_FOLDER: &str = ". On Windows it's %LOCALAPPDATA%\\Temp\\gitvolt-agent, kept across restarts";
pub(crate) const TMP_TIP: &str = "Kept across logouts, until the remote restarts";
pub(crate) const RUNTIME_TIP: &str = "In memory, cleared when you log out: a kept agent is sent again after that";

fn small(text: impl Into<SharedString>) -> Div {
    div().text_size(px(11.)).text_color(dim()).child(text.into())
}

/// A suggestion under a field: a click (or Enter) fills the field.
fn chip(id: SharedString, text: String, focus: &FocusHandle, form: u32, cx: &mut Context<GitVolt>) -> AnyElement {
    let (weak, value) = (cx.weak_entity(), text.clone());
    let v2 = text.clone();
    stop_of(
        div()
            .id(id)
            .flex_none()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(3.))
            .bg(theme::control_bg())
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .cursor_pointer()
            .hover(|d| d.bg(theme::hover_row()).text_color(theme::text_selected()))
            .on_click(cx.listener(move |this, _, _, cx| this.take_remote_suggestion(form, v2.clone(), cx)))
            .child(text),
        focus,
        move |_, cx| {
            let v = value.clone();
            weak.update(cx, |this, cx| this.take_remote_suggestion(form, v, cx)).ok();
        },
    )
    .into_any_element()
}

/// The suggestions for what's typed: those that contain it, not the one already there.
fn suggested(all: &[String], typed: &str) -> Vec<String> {
    let q = typed.trim().to_lowercase();
    all.iter().filter(|h| h.to_lowercase().contains(&q) && **h != typed.trim()).take(MAX_SUGGESTIONS).cloned().collect()
}

/// The Remote section of Open tab `id`: its form, or while remote repositories are off, what they are and the button
/// that turns them on.
pub(crate) fn remote_section(this: &mut GitVolt, id: u32, window: &Window, cx: &mut Context<GitVolt>) -> AnyElement {
    if !this.remote_enabled() {
        return super::optin::explanation(this, id, window, cx);
    }
    let profile = this.profile.clone();
    let weak = cx.weak_entity();
    let help = super::optin::help(this, id, window, cx);
    let windows = this.api.windows_remotes();
    let Some(f) = this.remote_form_mut(id) else { return div().into_any_element() };
    let fields = f.fields(windows, cx);
    let ssh = fields.transport == RemoteTransport::Ssh;
    let busy = f.busy.clone();
    let idle = busy.is_none();

    // SSH | Docker | Podman.
    let mut kinds = Vec::new();
    for (i, (t, name)) in
        [(RemoteTransport::Ssh, "SSH"), (RemoteTransport::Docker, "Docker"), (RemoteTransport::Podman, "Podman")]
            .into_iter()
            .enumerate()
    {
        let focus = f.stop(&format!("kind:{name}"), cx);
        let w = weak.clone();
        kinds.push(
            stop_of(
                segment(("remote-kind", i), name, fields.transport == t, true)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_remote_transport(id, t, cx))),
                &focus,
                move |_, cx| {
                    w.update(cx, |this, cx| this.set_remote_transport(id, t, cx)).ok();
                },
            )
            .into_any_element(),
        );
    }

    // The machine, and what's suggested for it.
    let Some(f) = this.remote_form_mut(id) else { return div().into_any_element() };
    let (all, typed, note): (Vec<String>, String, Option<String>) = match fields.transport {
        RemoteTransport::Ssh => (f.hosts.clone(), fields.host.clone(), None),
        t => match f.containers.get(&t) {
            Some(Ok(list)) => (list.clone(), fields.container.clone(), None),
            Some(Err(e)) => (Vec::new(), String::new(), Some(format!("Couldn't list the running containers: {e}"))),
            None => (Vec::new(), String::new(), None),
        },
    };
    let shown = suggested(&all, &typed);
    let mut chips = Vec::new();
    for (i, s) in shown.iter().enumerate() {
        let focus = f.stop(&format!("suggest:{s}"), cx);
        chips.push(chip(format!("remote-suggest-{i}").into(), s.clone(), &focus, id, cx));
    }
    let Some(f) = this.remote_form_mut(id) else { return div().into_any_element() };
    let from = if fields.transport == RemoteTransport::Ssh { "In ~/.ssh/config:" } else { "Running:" };
    let suggestions = (!chips.is_empty()).then(|| {
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .mt(px(-6.))
            .mb(px(10.))
            .child(small(from))
            .children(chips)
    });
    let target = match fields.transport {
        RemoteTransport::Ssh => div()
            .flex()
            .flex_col()
            .flex_none()
            .child(crate::ui::anchor(
                "remote-host",
                field(if windows { "SSH host" } else { "SSH host (Linux)" }, &f.host, window, cx),
            ))
            .children(suggestions),
        _ => div()
            .flex()
            .flex_col()
            .flex_none()
            .child(crate::ui::anchor("remote-container", field("Container", &f.container, window, cx)))
            .children(suggestions)
            .children(note.map(|n| hint(n).mb(px(10.))))
            .child(crate::ui::anchor("remote-user", field("User (optional)", &f.user, window, cx))),
    };

    // The path, and Browse….
    let browse_focus = f.stop("browse", cx);
    let can_browse = idle && fields.has_target() && fields.problem().is_none();
    let w = weak.clone();
    let browse = crate::ui::anchor(
        "remote-browse",
        tip(
            "List the remote's folders (connects first)",
            stop_of(
                open_btn("remote-browse", false, can_browse)
                    .mb(px(10.))
                    .child(icon("folder-open", 14., theme::text_selected()))
                    .child("Browse…")
                    .when(can_browse, |d| d.on_click(cx.listener(move |this, _, _, cx| this.browse_remote(id, cx)))),
                &browse_focus,
                move |_, cx| {
                    w.update(cx, |this, cx| this.browse_remote(id, cx)).ok();
                },
            ),
        ),
    );
    let path_row = div()
        .flex()
        .flex_none()
        .items_end()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(crate::ui::anchor("remote-path", field("Repository path", &f.path, window, cx))),
        )
        .child(browse);
    let browser = browser_panel(this, id, cx);

    // The agent's folder and whether it stays.
    let Some(f) = this.remote_form_mut(id) else { return div().into_any_element() };
    let mut folders = Vec::new();
    for (i, (pick, name, why)) in
        [(FolderPick::Tmp, "/tmp/gitvolt-<uid>", TMP_TIP), (FolderPick::Runtime, "$XDG_RUNTIME_DIR", RUNTIME_TIP)]
            .into_iter()
            .enumerate()
    {
        let focus = f.stop(&format!("folder:{i}"), cx);
        let set = move |this: &mut GitVolt, cx: &mut Context<GitVolt>| {
            if let Some(f) = this.remote_form_mut(id) {
                f.folder = pick;
                f.fallback = None;
                cx.notify();
            }
        };
        let w = weak.clone();
        folders.push(
            tip(
                why,
                stop_of(
                    segment(("remote-folder", i), name, fields.folder == pick && fields.fallback.is_none(), true)
                        .on_click(cx.listener(move |this, _, _, cx| set(this, cx))),
                    &focus,
                    move |_, cx| {
                        w.update(cx, |this, cx| set(this, cx)).ok();
                    },
                ),
            )
            .into_any_element(),
        );
    }
    let Some(f) = this.remote_form_mut(id) else { return div().into_any_element() };
    let folder_note = match f.fallback.as_deref() {
        Some("cache") => "In ~/.cache/gitvolt-agent: the temp folder there doesn't allow running programs".to_string(),
        Some(p) => format!("In {p}: the temp folder there doesn't allow running programs"),
        None => {
            let note = if fields.folder == FolderPick::Runtime { RUNTIME_TIP } else { TMP_TIP };
            let there = if windows && ssh { WINDOWS_FOLDER } else { "" };
            format!("{note}{there}")
        }
    };
    let keep_focus = f.stop("keep", cx);
    let keep = f.keep;
    let agent_open = f.agent_open;
    let agent_focus = f.stop("agent-options", cx);
    let shown_folder = match f.fallback.as_deref() {
        Some("cache") => "~/.cache/gitvolt-agent",
        Some(p) => p,
        None if fields.folder == FolderPick::Runtime => "$XDG_RUNTIME_DIR",
        None => "/tmp/gitvolt-<uid>",
    };
    let summary =
        format!("{shown_folder}, {}", if keep { "kept after disconnecting" } else { "removed after disconnecting" });
    let toggle = move |this: &mut GitVolt, cx: &mut Context<GitVolt>| {
        if let Some(f) = this.remote_form_mut(id) {
            f.keep = !f.keep;
            cx.notify();
        }
    };
    let w = weak.clone();
    let keep_row = stop_of(
        // `check_row`'s parts, its words in a box of their own so they wrap in a narrow column.
        div()
            .id("remote-keep")
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .cursor_pointer()
            .rounded(px(3.))
            .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)))
            .child(crate::ui::controls::check_box(keep, 13.).flex_none().mt_0())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child("Keep the agent there after disconnecting (the next connection starts faster)"),
            ),
        &keep_focus,
        move |_, cx| {
            w.update(cx, |this, cx| toggle(this, cx)).ok();
        },
    );
    let flip = move |this: &mut GitVolt, cx: &mut Context<GitVolt>| {
        if let Some(f) = this.remote_form_mut(id) {
            f.agent_open = !f.agent_open;
            cx.notify();
        }
    };
    let w = weak.clone();
    // Folded, it says what it's set to; unfolded, the box grows by the options and nothing above them moves.
    let disclosure = crate::ui::anchor(
        "remote-agent-options",
        stop_of(
            div()
                .id("remote-agent-options")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .px(px(4.))
                .py(px(3.))
                .ml(px(-4.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::hover_row()))
                .on_click(cx.listener(move |this, _, _, cx| flip(this, cx)))
                .child(icon(if agent_open { "chevron-down" } else { "chevron-right" }, 12., theme::text_secondary()))
                .child(div().flex_none().text_color(theme::text_secondary()).child("Agent options"))
                .when(!agent_open, |d| {
                    d.child(div().min_w_0().truncate().text_size(px(12.)).text_color(dim()).child(summary))
                }),
            &agent_focus,
            move |_, cx| {
                w.update(cx, |this, cx| flip(this, cx)).ok();
            },
        ),
    );
    let options = agent_open.then(|| {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.))
            .pl(px(18.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .text_color(theme::text_secondary())
                    .child("Agent folder")
                    .child(crate::ui::anchor("remote-folders", segmented(folders))),
            )
            .child(hint(folder_note))
            .child(crate::ui::anchor("remote-keep", keep_row))
    });
    let agent = div().flex().flex_col().flex_none().gap(px(6.)).mb(px(10.)).child(disclosure).children(options);

    // The start's steps, its failure, the `noexec` question.
    let progress = busy.map(|step| {
        let focus = f.stop("cancel", cx);
        let w = weak.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .my(px(6.))
            .child(crate::commit_box::spinner("remote-spin", 14., theme::text_secondary()))
            .child(div().flex_1().min_w_0().child(step))
            .child(crate::ui::anchor(
                "remote-cancel",
                stop_of(
                    open_btn("remote-cancel", false, true)
                        .child("Cancel")
                        .on_click(cx.listener(move |this, _, _, cx| this.cancel_remote(id, cx))),
                    &focus,
                    move |_, cx| {
                        w.update(cx, |this, cx| this.cancel_remote(id, cx)).ok();
                    },
                ),
            ))
    });
    let Some(f) = this.remote_form_mut(id) else { return div().into_any_element() };
    let ask = f.no_exec.clone().map(|folder| no_exec_ask(f, folder, id, window, cx));
    let Some(f) = this.remote_form_mut(id) else { return div().into_any_element() };
    let problem = fields.problem().filter(|_| idle && f.no_exec.is_none());
    let error = f.error.clone();
    let connect_focus = f.stop("connect", cx);
    let can_connect = idle && fields.ready() && f.no_exec.is_none();
    let w = weak.clone();
    let connect = crate::ui::anchor(
        "remote-connect",
        stop_of(
            open_btn("remote-connect", true, can_connect)
                .child("Connect")
                .when(can_connect, |d| d.on_click(cx.listener(move |this, _, _, cx| this.connect_remote(id, cx)))),
            &connect_focus,
            move |_, cx| {
                w.update(cx, |this, cx| this.connect_remote(id, cx)).ok();
            },
        ),
    );

    // The connections the profile remembers.
    let saved = connections_shown(&profile);
    let mut rows = Vec::new();
    for (i, (text, entry)) in saved.into_iter().enumerate() {
        let Some(f) = this.remote_form_mut(id) else { break };
        let focus = f.stop(&format!("saved:{text}"), cx);
        let glyph = if entry["transport"] == "ssh" { "server" } else { "boxes" };
        let (open_entry, key_entry, drop_entry) = (entry.clone(), entry.clone(), entry);
        let w = weak.clone();
        let row = stop_of(
            div()
                .id(("remote-saved", i))
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::hover_row()))
                .when(idle, |d| {
                    d.on_click(
                        cx.listener(move |this, _, _, cx| this.open_saved_connection(id, open_entry.clone(), cx)),
                    )
                })
                .child(icon(glyph, 13., theme::text_secondary()))
                .child(div().min_w_0().truncate().text_color(theme::text_selected()).child(text.clone())),
            &focus,
            move |_, cx| {
                let e = key_entry.clone();
                w.update(cx, |this, cx| this.open_saved_connection(id, e, cx)).ok();
            },
        );
        rows.push(
            crate::ui::anchor(
                format!("remote-saved:{i}"),
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .child(tip(format!("Connect to {text}"), row).into_any_element())
                    .child(tip(
                        "Forget this connection (its settings here; nothing on the remote changes)",
                        icon_btn(("remote-forget", i), "x", 13.).on_click(
                            cx.listener(move |this, _, _, cx| this.forget_remote_connection(drop_entry.clone(), cx)),
                        ),
                    )),
            )
            .into_any_element(),
        );
    }
    // Under the form, past a rule: the box's second part.
    let recent = (!rows.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .mt(px(12.))
            .mx(px(-12.))
            .px(px(12.))
            .pt(px(8.))
            .border_t_1()
            .border_color(theme::section_border())
            .child(div().mb(px(2.)).text_color(theme::text_secondary()).child("Recent connections"))
            .children(rows)
    });

    section_box("open-box-remote")
        .flex_none()
        .child(heading(super::optin::CAPTION).child(help))
        .child(div().flex().flex_none().mb(px(10.)).child(segmented(kinds)))
        .child(target)
        .child(path_row)
        .children(browser)
        .child(agent)
        .children(progress)
        .children(ask)
        .children(problem.map(error_text))
        .children(error.map(error_text))
        .child(actions_row(connect))
        .children(recent)
        .into_any_element()
}

/// The folder browser: the folder, its parent, its subfolders (a repository's marked), and "Use this folder".
fn browser_panel(this: &mut GitVolt, id: u32, cx: &mut Context<GitVolt>) -> Option<AnyElement> {
    let weak = cx.weak_entity();
    let f = this.remote_form_mut(id)?;
    let b = f.browser.clone()?;
    let listing = b.listing.clone();
    let mut rows = Vec::new();
    for (i, folder) in listing.iter().flat_map(|l| l.folders.iter()).enumerate() {
        let focus = f.stop(&format!("listed:{}", folder.path), cx);
        let (p1, p2) = (folder.path.clone(), folder.path.clone());
        let w = weak.clone();
        let glyph = if folder.repo { "folder-git-2" } else { "folder" };
        rows.push(
            stop_of(
                div()
                    .id(("remote-listed", i))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .on_click(cx.listener(move |this, _, _, cx| this.remote_list(id, p1.clone(), cx)))
                    .child(icon(glyph, 13., if folder.repo { theme::blue() } else { theme::text_secondary() }))
                    .child(div().min_w_0().truncate().text_color(theme::text_selected()).child(folder.name.clone())),
                &focus,
                move |_, cx| {
                    let p = p2.clone();
                    w.update(cx, |this, cx| this.remote_list(id, p, cx)).ok();
                },
            )
            .into_any_element(),
        );
    }
    let up = listing.as_ref().and_then(|l| l.parent.clone()).map(|parent| {
        let focus = f.stop("up", cx);
        let (p1, w) = (parent.clone(), weak.clone());
        tip(
            "Up to the parent folder",
            stop_of(
                icon_btn("remote-up", "folder-up", 14.)
                    .on_click(cx.listener(move |this, _, _, cx| this.remote_list(id, p1.clone(), cx))),
                &focus,
                move |_, cx| {
                    let p = parent.clone();
                    w.update(cx, |this, cx| this.remote_list(id, p, cx)).ok();
                },
            ),
        )
    });
    let use_focus = f.stop("use-folder", cx);
    let w = weak.clone();
    let empty = listing.as_ref().is_some_and(|l| l.folders.is_empty()).then(|| small("No folders here.").px(px(6.)));
    let more = listing
        .as_ref()
        .is_some_and(|l| l.more)
        .then(|| small(format!("Only the first {} folders are listed.", gitvolt_core::scan::MAX_LISTED)).px(px(6.)));
    let drives = listing.as_ref().is_some_and(Listing::drives);
    let usable = listing.is_some() && !drives;
    let shown_path = match &listing {
        None => "…".to_string(),
        Some(_) if drives => "drives".to_string(),
        Some(l) => l.path.clone(),
    };
    Some(
        div()
            .id("remote-browser")
            .flex()
            .flex_col()
            .flex_none()
            .mb(px(10.))
            .p(px(6.))
            .rounded(px(4.))
            .border_1()
            .border_color(theme::section_border())
            .bg(theme::app_bg())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .mb(px(4.))
                    .children(up)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text_selected())
                            .child(format!("{}:{shown_path}", b.label)),
                    )
                    .child(tip(
                        "Close the folder list",
                        icon_btn("remote-browser-close", "x", 13.)
                            .on_click(cx.listener(move |this, _, _, cx| this.close_remote_browser(id, cx))),
                    )),
            )
            .child(
                div()
                    .id("remote-browser-list")
                    .flex()
                    .flex_col()
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .children(rows)
                    .children(empty)
                    .children(more),
            )
            .children(b.error.map(error_text))
            .child(
                div().flex().flex_none().justify_end().mt(px(4.)).child(crate::ui::anchor(
                    "remote-use-folder",
                    stop_of(
                        open_btn("remote-use-folder", false, usable)
                            .child("Use this folder")
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_remote_folder(id, cx))),
                        &use_focus,
                        move |_, cx| {
                            w.update(cx, |this, cx| this.pick_remote_folder(id, cx)).ok();
                        },
                    ),
                )),
            )
            .into_any_element(),
    )
}

/// The temp folder doesn't run programs: `~/.cache/gitvolt-agent/`, or a folder the user names, then the start again.
pub(super) fn no_exec_ask(
    f: &mut RemoteForm,
    folder: String,
    id: u32,
    window: &Window,
    cx: &mut Context<GitVolt>,
) -> Div {
    let weak = cx.weak_entity();
    let (cache_focus, named_focus) = (f.stop("use-cache", cx), f.stop("use-named", cx));
    let w = weak.clone();
    let cache = crate::ui::anchor(
        "remote-use-cache",
        stop_of(
            open_btn("remote-use-cache", true, true)
                .child("Use ~/.cache/gitvolt-agent")
                .on_click(cx.listener(move |this, _, _, cx| this.use_cache_folder(id, cx))),
            &cache_focus,
            move |_, cx| {
                w.update(cx, |this, cx| this.use_cache_folder(id, cx)).ok();
            },
        ),
    );
    let w = weak.clone();
    let named = crate::ui::anchor(
        "remote-use-named",
        stop_of(
            open_btn("remote-use-named", false, true)
                .mb(px(10.))
                .child("Use this folder")
                .on_click(cx.listener(move |this, _, _, cx| this.use_named_folder(id, cx))),
            &named_focus,
            move |_, cx| {
                w.update(cx, |this, cx| this.use_named_folder(id, cx)).ok();
            },
        ),
    );
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(6.))
        .my(px(6.))
        .child(error_text(format!("The remote's {folder} doesn't allow running programs.")).my_0())
        .child(hint(
            "GitVolt can keep its agent in ~/.cache/gitvolt-agent instead (in your home folder there, until you remove it), \
             or in a folder you name:",
        ))
        .child(div().flex().flex_none().child(cache))
        .child(
            div()
                .flex()
                .flex_none()
                .items_end()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(crate::ui::anchor("remote-named", field("Folder on the remote", &f.named, window, cx))))
                .child(named),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn the_suggestions_are_those_matching_what_is_typed() {
        let all = ["devbox", "build-01", "build-02"].map(String::from).to_vec();
        assert_eq!(suggested(&all, ""), all);
        assert_eq!(suggested(&all, "BUILD"), ["build-01", "build-02"]);
        assert!(suggested(&all, "devbox").is_empty(), "the one already there isn't suggested");
    }
}
