//! The Keyboard Shortcuts panel (`ui/src/shortcuts/`): every chord in the command table and every key the views handle
//! themselves, by section, with a filter box. The web UI has no rebinding, so neither has this.

use crate::app::{GitVolt, icon};
use crate::commands;
use crate::theme;
use crate::ui::controls::{self, keycaps};
use crate::ui::input::TextInput;
use crate::ui::modal::{self, Modal};
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;

/// A key a view handles itself, by the CEF list's id: what it's bound to here (the list has its label and context).
struct H {
    id: &'static str,
    keys: &'static [&'static str],
}

/// The hints: `registerKeyHints` across the web UI, for keys that aren't app actions.
const HINTS: &[H] = &[
    H { id: "key.commit", keys: &["Mod+Enter"] },
    H { id: "key.msgNext", keys: &["Enter"] },
    H { id: "key.gitmoji", keys: &[":"] },
    H { id: "key.msgBlur", keys: &["Esc"] },
    H { id: "key.textSizeIn", keys: &["Mod+="] },
    H { id: "key.textSizeOut", keys: &["Mod+-"] },
    H { id: "key.textSizeReset", keys: &["Mod+0"] },
    H { id: "key.pdfZoom", keys: &["Mod+=", "Mod+-", "Mod+0"] },
    H { id: "key.mdPreview", keys: &["Mod+Shift+P"] },
    H { id: "lightbox.zoom", keys: &["+", "-"] },
    H { id: "lightbox.fit", keys: &["0"] },
    H { id: "lightbox.actual", keys: &["1"] },
    H { id: "lightbox.pan", keys: &["Left", "Right", "Up", "Down"] },
    H { id: "lightbox.close", keys: &["Esc"] },
    H { id: "lightbox.open", keys: &["Enter"] },
    H { id: "key.reviewCardLeave", keys: &["Esc"] },
    H { id: "key.reviewIconExpand", keys: &["Enter", "Space"] },
    H { id: "key.reviewIconLeave", keys: &["Esc"] },
    H { id: "key.reviewAdd", keys: &["Mod+Enter"] },
    H { id: "key.reviewCancel", keys: &["Esc"] },
    H { id: "key.reviewDraftSave", keys: &["Mod+Enter"] },
    H { id: "key.reviewDraftCancel", keys: &["Esc"] },
    H { id: "key.renderedReviewCardLeave", keys: &["Esc"] },
    H { id: "key.fc.move", keys: &["Alt+↑", "Alt+↓"] },
    H { id: "key.fc.paste", keys: &["Mod+V"] },
    H { id: "key.mrCreate", keys: &["Mod+Enter"] },
    H { id: "key.mrReview", keys: &["Mod+Enter"] },
    H { id: "key.mrNoteSave", keys: &["Mod+Enter"] },
    H { id: "key.mrNoteCancel", keys: &["Esc"] },
    H { id: "key.mrReply", keys: &["Mod+Enter"] },
    H { id: "key.mrReplyResolve", keys: &["Mod+Shift+Enter"] },
    H { id: "key.stackCreate", keys: &["Mod+Enter"] },
    H { id: "key.reveal.open", keys: &["Enter"] },
    H { id: "key.reveal.move", keys: &["Up", "Down"] },
    H { id: "key.reveal.close", keys: &["Esc"] },
    H { id: "key.fh.close", keys: &["Esc"] },
    H { id: "key.rb.action", keys: &["P", "R", "S", "F", "D", "E"] },
    H { id: "key.rb.move", keys: &["Mod+Up", "Mod+Down"] },
    H { id: "key.rb.msg", keys: &["Enter"] },
    H { id: "key.rb.save", keys: &["Mod+Enter"] },
    H { id: "key.rb.cancel", keys: &["Esc"] },
    H { id: "key.ghost.open", keys: &["Enter"] },
    H { id: "key.ghost.close", keys: &["Esc"] },
    H { id: "key.altclick.branch", keys: &["Alt+Click"] },
    H { id: "key.columns.move", keys: &["Alt+↑", "Alt+↓"] },
    H { id: "key.bp.move", keys: &["Alt+↑", "Alt+↓"] },
    H { id: "key.bp.paste", keys: &["Mod+V"] },
    H { id: "key.esc.file", keys: &["Esc"] },
    H { id: "graph.move", keys: &["Up", "Down"] },
    H { id: "graph.page", keys: &["PageUp", "PageDown"] },
    H { id: "graph.ends", keys: &["Home", "End"] },
    H { id: "graph.range", keys: &["Shift+Up", "Shift+Down"] },
    H { id: "graph.open", keys: &["Right", "Enter"] },
    H { id: "graph.menu", keys: &["Shift+F10", "Menu"] },
    H { id: "graph.draft", keys: &["Esc", "Enter"] },
    H { id: "files.move", keys: &["Up", "Down"] },
    H { id: "files.page", keys: &["PageUp", "PageDown"] },
    H { id: "files.ends", keys: &["Home", "End"] },
    H { id: "files.expand", keys: &["Right"] },
    H { id: "files.collapse", keys: &["Left"] },
    H { id: "files.toggle", keys: &["Enter", "Space"] },
    H { id: "files.menu", keys: &["Shift+F10", "Menu"] },
    H { id: "files.filter", keys: &["Esc"] },
    H { id: "files.filterLeave", keys: &["Esc"] },
    H { id: "files.create", keys: &["Enter", "Esc"] },
    H { id: "stage.undo", keys: &["Mod+Z"] },
    H { id: "stage.redo", keys: &["Mod+Shift+Z"] },
    H { id: "sb.move", keys: &["Up", "Down"] },
    H { id: "sb.ends", keys: &["Home", "End"] },
    H { id: "sb.open", keys: &["Enter", "Space"] },
    H { id: "sb.expand", keys: &["Right", "Left"] },
    H { id: "sb.hide", keys: &["H"] },
    H { id: "sb.pick", keys: &["Mod+Click", "Mod+Space"] },
    H { id: "sb.range", keys: &["Shift+Click", "Shift+Up", "Shift+Down"] },
    H { id: "sb.delete", keys: &["Delete", "Backspace"] },
    H { id: "sb.unpick", keys: &["Esc"] },
    H { id: "sb.filter", keys: &["Esc", "Down"] },
    H { id: "sb.resize", keys: &["Enter"] },
    H { id: "groups.move", keys: &["Up", "Down"] },
    H { id: "groups.ends", keys: &["Home", "End"] },
    H { id: "groups.open", keys: &["Enter", "Space"] },
    H { id: "groups.expand", keys: &["Right"] },
    H { id: "groups.collapse", keys: &["Left"] },
    H { id: "groups.menu", keys: &["Shift+F10", "Menu"] },
    H { id: "find.next", keys: &["Enter", "Down"] },
    H { id: "find.prev", keys: &["Shift+Enter", "Up"] },
    H { id: "find.close", keys: &["Esc"] },
    H { id: "pal.move", keys: &["Up", "Down"] },
    H { id: "pal.run", keys: &["Enter"] },
    H { id: "pal.close", keys: &["Esc"] },
    H { id: "merge.step", keys: &["F7", "Shift+F7"] },
    H { id: "merge.save", keys: &["Mod+S"] },
    H { id: "merge.toggle", keys: &["Space"] },
    H { id: "tabs.rename", keys: &["Enter", "Esc"] },
    H { id: "tabs.activate", keys: &["Enter", "Space"] },
    H { id: "tabs.groupToggle", keys: &["Enter", "Space"] },
    H { id: "tabs.groupMenu", keys: &["Shift+F10", "Menu"] },
    H { id: "tabs.groupList", keys: &["Down", "Up", "Enter", "Esc"] },
    H { id: "dlg.close", keys: &["Esc"] },
    H { id: "menu.move", keys: &["Up", "Down", "Left", "Right", "Home", "End", "Enter"] },
    H { id: "img.swipe", keys: &["Left", "Right"] },
    H { id: "diff.save", keys: &["Mod+S"] },
    H { id: "themeFloat.move", keys: &["Alt+Left", "Alt+Right", "Alt+Up", "Alt+Down"] },
    H { id: "themeFloat.done", keys: &["Esc"] },
    H { id: "key.zoomIn", keys: &["Mod+="] },
    H { id: "key.zoomOut", keys: &["Mod+-"] },
    H { id: "key.zoomReset", keys: &["Mod+0"] },
];

#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: String,
    label: String,
    keys: Vec<String>,
    /// `keys` as they're written (`Mod+F`): the filter finds a row by either, the web's by these.
    chords: Vec<String>,
    context: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Section {
    title: String,
    rows: Vec<Row>,
}

/// The CEF panel's list, as `ui/src/shortcuts/dump.test.ts` exports it (`ui/src/shortcuts/all.json`): every section and
/// row in its order, keys by their Linux names (Ctrl is the primary modifier). The panel lists exactly that; the command
/// table and `HINTS` are what's bound here, and a test holds the two together.
const LIST: &str = include_str!("../assets/shortcuts.json");

/// What this build binds to `id`: the command table's chords, else the hint's keys, as they're written (`Mod+…`).
fn bound(id: &str) -> Vec<String> {
    bound_in(&commands::table(), id)
}

fn bound_in(table: &[commands::Command], id: &str) -> Vec<String> {
    if let Some(c) = table.iter().find(|c| c.id == id) {
        return c.shortcuts.clone();
    }
    HINTS.iter().find(|h| h.id == id).map_or(Vec::new(), |h| h.keys.iter().map(|k| k.to_string()).collect())
}

/// A key of the list that nothing binds, as it's written: its Ctrl is the primary modifier.
fn list_chord(key: &str) -> String {
    match key.strip_prefix("Ctrl+") {
        Some(rest) => format!("Mod+{rest}"),
        None => key.to_string(),
    }
}

/// Every shortcut, usable now or not: the panel is the reference (web: `shortcutSections`).
fn sections() -> Vec<Section> {
    let all: Vec<serde_json::Value> = serde_json::from_str(LIST).unwrap_or_default();
    all.iter()
        .map(|s| Section {
            title: s["section"].as_str().unwrap_or_default().to_string(),
            rows: s["rows"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(|r| {
                    let id = r["id"].as_str().unwrap_or_default().to_string();
                    let ours = bound(&id);
                    // What's bound, as off macOS it's the list's keys: macOS has a few of its own (⌘[, ⌃1).
                    let chords: Vec<String> = if ours.is_empty() {
                        r["keys"]
                            .as_array()
                            .map_or(&[][..], Vec::as_slice)
                            .iter()
                            .filter_map(|k| k.as_str())
                            .map(list_chord)
                            .collect()
                    } else {
                        ours
                    };
                    Row {
                        label: r["label"].as_str().unwrap_or_default().to_string(),
                        keys: chords.iter().map(|k| commands::display_chord(k)).collect(),
                        chords,
                        context: r["context"].as_str().unwrap_or_default().to_string(),
                        id,
                    }
                })
                .collect(),
        })
        .collect()
}

/// Rows whose section, label, context or keys (as shown, or as written) contain every word (web: `filterSections`).
fn filter(all: &[Section], q: &str) -> Vec<Section> {
    let q = q.to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return all.to_vec();
    }
    all.iter()
        .filter_map(|s| {
            let rows: Vec<Row> = s
                .rows
                .iter()
                .filter(|r| {
                    let hay =
                        format!("{} {} {} {} {}", s.title, r.label, r.context, r.keys.join(" "), r.chords.join(" "))
                            .to_lowercase();
                    words.iter().all(|w| hay.contains(w))
                })
                .cloned()
                .collect();
            (!rows.is_empty()).then(|| Section { title: s.title.clone(), rows })
        })
        .collect()
}

/// The filter over the list. `scroll`: the list scrolls on its own, with Chromium's lane beside it (the panel's `.sc-body`);
/// `None` in Settings, whose page scrolls it.
fn list_view(input: &Entity<TextInput>, scroll: Option<&ScrollHandle>, window: &Window, cx: &App) -> AnyElement {
    let q = input.read(cx).text().to_string();
    let shown = filter(&sections(), &q);
    let mut body = div().id("sc-body").flex_1().min_w_0().min_h_0().overflow_y_scroll().restrict_scroll_to_axis();
    if let Some(h) = scroll {
        body = body.track_scroll(h);
    }
    if shown.is_empty() {
        body =
            body.child(div().px(px(4.)).py(px(16.)).text_color(theme::text_secondary()).child("No shortcuts match."));
    }
    for s in shown {
        body = body.child(
            div()
                .mt(px(14.))
                .mb(px(4.))
                .font_features(crate::glyphs::spacing(0.04))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_secondary())
                .child(s.title.to_uppercase()),
        );
        for r in s.rows {
            let mut keys = div().flex().flex_none().items_center().gap(px(6.));
            for (i, k) in r.keys.iter().enumerate() {
                if i > 0 {
                    keys = keys.child(div().text_size(px(11.)).text_color(theme::text_secondary()).child("or"));
                }
                keys = keys.child(keycaps(k));
            }
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(4.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(theme::section_border())
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap(px(4.))
                            .child(r.label)
                            .when(!r.context.is_empty(), |d| {
                                d.child(div().text_size(px(11.)).text_color(theme::text_secondary()).child(r.context))
                            }),
                    )
                    .child(keys),
            );
        }
    }
    let i2 = input.clone();
    let body = match scroll {
        Some(h) => div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(body)
            // Its lane's room from the first frame: the bar comes a frame after the list's laid out, and the rows
            // mustn't move over for it (nor back when a filter leaves too few to scroll).
            .child(crate::ui::scrollbar::vertical("sc-bar", h))
            .when(!crate::ui::scrollbar::shows(h, Axis::Vertical), |d| {
                d.child(div().flex_none().w(px(crate::ui::scrollbar::LANE)))
            })
            .into_any_element(),
        None => body.into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .flex_1()
        .min_h_0()
        .child(
            div().flex().w(px(220.)).child(
                controls::clearable(
                    "sc-filter",
                    input,
                    move |_, cx| i2.update(cx, |i, cx| i.set_text("", cx)),
                    window,
                    cx,
                )
                .h(px(29.)),
            ),
        )
        .child(body)
        .into_any_element()
}

impl GitVolt {
    /// Ctrl+/: the panel, or closes it.
    pub(crate) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        const ID: &str = "shortcuts";
        if modal::is_open(ID, cx) {
            return modal::close(ID, window, cx);
        }
        let placeholder: SharedString = format!("Filter shortcuts ({})", commands::display_chord("Mod+F")).into();
        // Esc closes the panel, text or not: the dialog's (`useModalKeys`).
        let input = cx.new(|cx| TextInput::new(cx).placeholder(placeholder).spell_check(true));
        let focus = input.read(cx).focus.clone();
        let (filter, filter_focus) = (input.clone(), focus.clone());
        let sub = cx.subscribe(&input, |_, _, _: &crate::ui::input::InputEvent, cx| cx.notify());
        let view = input.clone();
        let scroll = ScrollHandle::new();
        let mut m = Modal::new(ID, move |window, cx| {
            // `height: 80vh`, as the window is now.
            let height = window.viewport_size().height.as_f32() * 0.8;
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .h(px(height - 34.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        // `.modal h2`'s 12 px under it, as this panel's measures (`tabs.css`).
                        .child(
                            modal::heading()
                                .mb(px(12.))
                                .flex_1()
                                .child(icon("keyboard", 16., theme::text_selected()))
                                .child("Keyboard Shortcuts")
                                .child(keycaps(&commands::display_chord("Mod+/"))),
                        )
                        .child(tip(
                            "Close shortcuts",
                            div()
                                .id("sc-close")
                                .flex()
                                .size(px(22.))
                                .items_center()
                                .justify_center()
                                .rounded(px(3.))
                                .cursor_pointer()
                                .hover(|d| d.bg(theme::hover_row()))
                                .on_click(|_, window, cx| modal::close(ID, window, cx))
                                .child(icon("x", 14., theme::text_secondary())),
                        )),
                )
                .child(list_view(&view, Some(&scroll), window, cx))
                .into_any_element()
        })
        .width(640.)
        .toggle(commands::resolve_chord("Mod+/"))
        .chord(commands::resolve_chord("Mod+F"), move |window, cx| {
            window.focus(&filter_focus, cx);
            filter.update(cx, |i, cx| i.select_all_text(cx));
        })
        .focus(focus);
        m.keep.push(sub);
        modal::open(m, window, cx);
    }
}

/// Settings › Keyboard's body: the same list, scrolling with the page.
pub(crate) fn settings_body(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let input = this
        .settings_ui
        .keyboard_filter
        .get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new(cx).placeholder("Filter shortcuts").spell_check(true));
            cx.subscribe(&input, |_, _, _: &crate::ui::input::InputEvent, cx| cx.notify()).detach();
            input
        })
        .clone();
    let list = list_view(&input, None, window, cx);
    vec![div().mt(px(16.)).flex().flex_col().child(list).into_any_element()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// The CEF rows this build has no binding for yet, and why.
    const NOT_BOUND: &[(&str, &str)] = &[];

    #[test]
    fn the_panel_is_the_cef_panels_list_in_its_order() {
        let all: Vec<serde_json::Value> = serde_json::from_str(LIST).unwrap();
        let ours = sections();
        assert_eq!(
            ours.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
            all.iter().map(|s| s["section"].as_str().unwrap()).collect::<Vec<_>>()
        );
        for (s, cef) in ours.iter().zip(&all) {
            let labels: Vec<&str> =
                cef["rows"].as_array().unwrap().iter().map(|r| r["label"].as_str().unwrap()).collect();
            assert_eq!(s.rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), labels, "{}", s.title);
        }
        let rebase = ours.iter().find(|s| s.title == "Rebase editor").expect("the rebase editor's section");
        assert!(rebase.rows.iter().any(|r| r.keys.iter().any(|k| k.len() == 1)), "its letters: {:?}", rebase.rows);
    }

    /// Every row of the CEF list is bound here with the same keys (the command table's chords, or a hint's keys, by its
    /// id), but for `NOT_BOUND`. The list is Linux's, and so are the keys it's held against: a Mac's own are
    /// `commands.rs`'s to test.
    #[test]
    fn every_cef_row_is_bound_here_with_its_keys() {
        let all: Vec<serde_json::Value> = serde_json::from_str(LIST).unwrap();
        let linux = commands::table_on_linux();
        let mut wrong = Vec::new();
        for r in all.iter().flat_map(|s| s["rows"].as_array().unwrap()) {
            let id = r["id"].as_str().unwrap();
            if NOT_BOUND.iter().any(|(n, _)| *n == id) {
                continue;
            }
            let ours: Vec<String> = bound_in(&linux, id).iter().map(|k| commands::resolve_on_linux(k)).collect();
            let cef: Vec<String> =
                r["keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_string()).collect();
            if ours != cef {
                wrong.push(format!("{id}: CEF {cef:?}, here {ours:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        for (id, _) in NOT_BOUND {
            assert!(
                commands::table().iter().find(|c| c.id == *id).is_none_or(|c| c.run.is_none()),
                "{id} is bound now: take it off NOT_BOUND"
            );
        }
    }

    #[test]
    fn a_filter_keeps_rows_with_every_word() {
        let all = sections();
        let only = filter(&all, "rebase move");
        assert!(only.iter().all(|s| {
            s.rows.iter().all(|r| {
                format!("{} {} {}", s.title, r.label, r.context).to_lowercase().contains("move")
                    || r.keys.join(" ").to_lowercase().contains("move")
            })
        }));
        assert_eq!(filter(&all, "zzz nothing"), []);
        assert_eq!(filter(&all, "").len(), all.len());
    }

    #[test]
    fn a_filter_finds_a_row_by_its_keys_as_written_and_as_shown() {
        let all = sections();
        let ids = |q: &str| filter(&all, q).into_iter().flat_map(|s| s.rows).map(|r| r.id).collect::<Vec<_>>();
        assert!(ids("mod+/").contains(&"help.shortcuts".to_string()), "as the web's");
        let shown = commands::display_chord("Mod+/").to_lowercase();
        assert!(ids(&shown).contains(&"help.shortcuts".to_string()), "as it reads here");
    }
}
