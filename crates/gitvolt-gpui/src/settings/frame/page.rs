//! A Settings page: its rows and their descriptions, groups and cards, search results, and the page list.

use super::inputs::{number_control, select_control, switch_control};
use super::{bound, clip, description_lines, marked, modified, plain_action, restore_default, scope_label};
use crate::app::{GitVolt, icon};
use crate::settings::pages::{self, Ctl, Def, Page, Scope};
use crate::theme;
use crate::ui::tooltip::tip;
use gpui::prelude::*;
use gpui::*;
use serde_json::json;
use std::ops::Range;

/// `Description`: a setting's description, one line, or several, each a paragraph, where a run of `• ` lines is a bullet list. Search's marks are over
/// the whole text, so each part shows its share.
fn description(text: &str, ranges: &[Range<usize>]) -> AnyElement {
    let base = crate::ui::hanging(div().mt(px(2.)).text_size(px(12.)).text_color(theme::text_secondary()));
    if !text.contains('\n') {
        return base.child(marked(text, ranges)).into_any_element();
    }
    // The CSS's `> * + *` margin loses to `.setting-desc p, ul`'s 0: no gap between them.
    let mut parts = div().flex().flex_col();
    let mut items: Option<Div> = None;
    for (bullet, line, start) in description_lines(text) {
        let shown = marked(line, &clip(ranges, start, line.len()));
        if bullet {
            // `ul`'s 16 px, its disc where Chromium's `::marker` goes at this size.
            let li = div()
                .relative()
                .child(
                    div().absolute().left(px(-15.)).top(px(6.)).size(px(4.)).rounded_full().bg(theme::text_secondary()),
                )
                .child(shown);
            items = Some(items.take().unwrap_or_else(|| div().flex().flex_col().pl(px(16.))).child(li));
        } else {
            if let Some(list) = items.take() {
                parts = parts.child(list);
            }
            parts = parts.child(div().child(shown));
        }
    }
    if let Some(list) = items.take() {
        parts = parts.child(list);
    }
    base.child(parts).into_any_element()
}

/// A setting's row.
fn setting_row(
    this: &mut GitVolt,
    def: &'static Def,
    first: bool,
    words: &[String],
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let is_modified = modified(this, def);
    let flash = this.settings_ui.flash.as_deref() == Some(def.id);
    let reveal = this.settings_ui.reveal.as_deref() == Some(def.id);
    let control: AnyElement = match &def.control {
        Ctl::Switch => {
            let on = bound(this, &def.binding) == json!(true);
            switch_control(this, on, def, cx)
        }
        Ctl::Select(options) => {
            let list = options(this);
            select_control(this, def, list, window, cx)
        }
        Ctl::Number(spec) => number_control(this, def, *spec, window, cx),
        Ctl::Custom(f) => f(this, def, window, cx),
        Ctl::OpenPage => {
            let run = move |this: &mut GitVolt, _: &mut Window, cx: &mut Context<GitVolt>| {
                this.settings_ui.page = def.page.to_string();
                cx.notify();
            };
            plain_action(this, format!("open-{}", def.id), "Open page", true, run, window, cx).into_any_element()
        }
    };
    let font_row = def.id.ends_with("FontFamily");
    let (label, desc) = (
        crate::settings::search::highlights(def.label, words),
        crate::settings::search::highlights(&def.description, words),
    );
    // A Tab stop while it's shown (`visibility: hidden` takes it out); restoring puts the keyboard on the control.
    let reset_focus = this.settings_stop(&format!("reset-{}", def.id), cx);
    let keyed = reset_focus.is_focused(window) && window.last_input_was_keyboard();
    let weak = cx.weak_entity();
    let restore = tip(
        "Restore the default",
        crate::ui::anchor(
            format!("setting-reset:{}", def.id),
            crate::ui::controls::tabbable_bare(
                div()
                    .id(ElementId::Name(format!("reset-{}", def.id).into()))
                    .role(Role::Button)
                    .aria_label("Restore the default")
                    .flex()
                    .flex_none()
                    .size(px(18.))
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .when(!is_modified, |d| d.invisible())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .when(keyed, |d| d.bg(theme::hover_row()))
                    .on_click(cx.listener(move |this, _, window, cx| restore_default(this, def, window, cx)))
                    .child(icon(
                        "rotate-ccw",
                        12.,
                        if keyed { theme::text_selected() } else { theme::text_secondary() },
                    )),
                &reset_focus,
                move |window, cx| {
                    weak.update(cx, |this, cx| restore_default(this, def, window, cx)).ok();
                },
            ),
        ),
    );
    let text = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .min_h(px(22.))
                .child(div().text_color(theme::text_selected()).child(marked(def.label, &label)))
                .child(restore),
        )
        .when(!def.description.is_empty(), |d| d.child(description(&def.description, &desc)));
    // A font's row: its preview under the text, the control centred beside the text only (`.setting-row:has(.font-preview-box)`).
    let (text, preview, control) = if font_row {
        let (t, p, c) = crate::settings::fonts::font_row_parts(this, def, text, control, window, cx);
        (t, Some(p), c)
    } else {
        (text, None, control)
    };
    let top = div().flex().items_center().gap(px(16.)).child(text).child(
        div()
            .flex()
            .flex_none()
            .w(px(if font_row { 320. } else { 380. }))
            .min_h(px(28.))
            .items_center()
            .justify_end()
            .flex_wrap()
            .gap(px(8.))
            .child(control),
    );
    crate::ui::anchor(
        format!("setting-row:{}", def.id),
        div()
            .id(ElementId::Name(format!("setting-{}", def.id).into()))
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .py(px(10.))
            .when(!first, |d| d.border_t_1().border_color(theme::section_border()))
            .when(flash, |d| d.bg(theme::selected_row()))
            // Where it's drawn is known once it's laid out: then it's brought to the middle, after this frame.
            .when(reveal, |d| {
                let (weak, id) = (cx.weak_entity(), def.id);
                d.relative().child(
                    canvas(
                        move |row, window, cx| {
                            let handle = window.window_handle();
                            cx.defer(move |cx| {
                                handle
                                    .update(cx, |_, window, cx| {
                                        weak.update(cx, |v, cx| v.reveal_setting(id, row, window, cx)).ok();
                                    })
                                    .ok();
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            })
            .child(top)
            .children(preview.map(|p| {
                div().flex().gap(px(16.)).child(div().flex_1().min_w_0().child(p)).child(div().flex_none().w(px(320.)))
            })),
    )
    .into_any_element()
}

pub(crate) fn group_title(title: &str, hint: Option<&str>) -> Div {
    div()
        .mb(px(6.))
        .font_features(crate::glyphs::spacing(0.06))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_secondary())
        .child(title.to_uppercase())
        .when_some(hint, |d, h| {
            d.child(div().font_weight(FontWeight::NORMAL).child(format!(" · {h}"))).flex().flex_row()
        })
}

fn card() -> Div {
    div().flex().flex_col().bg(theme::panel_bg()).border_1().border_color(theme::section_border()).rounded(px(6.))
}

/// A page's settings as rows, in titled groups, in registration order; `skip` leaves groups out (web: `PageGroups`).
fn page_groups(
    this: &mut GitVolt,
    page_id: &str,
    skip: &[&str],
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> Vec<AnyElement> {
    let mut groups: Vec<(&'static str, Vec<&'static Def>)> = Vec::new();
    if page_id == "repository" {
        this.repo_accounts_wanted(cx);
    }
    for d in
        pages::defs().iter().filter(|d| d.page == page_id && !skip.contains(&d.group) && pages::on_its_page(this, d))
    {
        match groups.iter_mut().find(|g| g.0 == d.group) {
            Some(g) => g.1.push(d),
            None => groups.push((d.group, vec![d])),
        }
    }
    groups
        .into_iter()
        .map(|(group, defs)| {
            let rows: Vec<AnyElement> =
                defs.iter().enumerate().map(|(i, d)| setting_row(this, d, i == 0, &[], window, cx)).collect();
            div().mt(px(20.)).child(group_title(group, None)).child(card().children(rows)).into_any_element()
        })
        .collect()
}

/// Some of a page's settings as a card of rows, for a page with a body of its own (web: `SettingRow`s in a `.settings-card`).
pub(crate) fn rows_card(
    this: &mut GitVolt,
    ids: &[&str],
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let defs: Vec<&'static Def> = ids
        .iter()
        .filter_map(|id| pages::defs().iter().find(|d| d.id == *id))
        .filter(|d| pages::on_its_page(this, d))
        .collect();
    let rows: Vec<AnyElement> =
        defs.iter().enumerate().map(|(i, d)| setting_row(this, d, i == 0, &[], window, cx)).collect();
    card().children(rows).into_any_element()
}

pub(super) fn page_view(
    this: &mut GitVolt,
    page: &'static Page,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> Vec<AnyElement> {
    let summary = (page.summary)(this);
    let mut out = vec![page_head(page.label, Some(summary))];
    match page.body {
        Some(body) => out.extend(body(this, window, cx)),
        None => out.extend(page_groups(this, page.id, &[], window, cx)),
    }
    out
}

fn page_head(title: impl Into<SharedString>, summary: Option<String>) -> AnyElement {
    div()
        .mr(px(32.))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_selected())
                .child(title.into()),
        )
        .when_some(summary, |d, s| d.child(div().mt(px(4.)).text_color(theme::text_secondary()).child(s)))
        .into_any_element()
}

pub(super) fn results_view(
    this: &mut GitVolt,
    query: &str,
    listed: &[&'static Page],
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> Vec<AnyElement> {
    let words = crate::settings::search::words(query);
    let q = query.trim();
    let mut groups: Vec<(&'static Page, &'static str, Vec<&'static Def>)> = Vec::new();
    let mut n = 0;
    for page in listed {
        for d in pages::defs().iter().filter(|d| {
            d.page == page.id && crate::settings::search::matches(&words, d.label, &d.description, d.keywords)
        }) {
            n += 1;
            match groups.last_mut() {
                Some(g) if g.0.id == page.id && g.1 == d.group => g.2.push(d),
                _ => groups.push((page, d.group, vec![d])),
            }
        }
    }
    let title = match n {
        0 => format!("No settings match \"{q}\""),
        1 => format!("1 setting matches \"{q}\""),
        n => format!("{n} settings match \"{q}\""),
    };
    let mut out = vec![page_head(title, (n > 0).then(|| "Change them here, or open their page.".to_string()))];
    for (page, group, defs) in groups {
        let first = defs[0].id;
        let crumb = div()
            .flex()
            .items_baseline()
            .justify_between()
            .gap(px(12.))
            .mb(px(6.))
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .child(
                div()
                    .flex()
                    .child(format!("{} › ", scope_label(page.scope, this)))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_normal()).child(page.label))
                    .child(format!(" › {group}")),
            )
            .child({
                let focus = this.settings_stop(&format!("crumb-{first}"), cx);
                let weak = cx.weak_entity();
                let link = div()
                    .id(ElementId::Name(format!("crumb-{first}").into()))
                    .role(Role::Button)
                    .text_color(theme::link())
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .on_click(cx.listener(move |this, _, window, cx| this.show_settings(Some(first), window, cx)))
                    .child("Open page");
                let link = crate::ui::controls::tabbable_bare(link, &focus, move |window, cx| {
                    weak.update(cx, |this, cx| this.show_settings(Some(first), window, cx)).ok();
                });
                super::focus_ring(link, &focus, 2., window)
            });
        let rows: Vec<AnyElement> =
            defs.iter().enumerate().map(|(i, d)| setting_row(this, d, i == 0, &words, window, cx)).collect();
        out.push(div().mt(px(20.)).child(crumb).child(card().children(rows)).into_any_element());
    }
    out
}

pub(super) fn nav(
    this: &GitVolt,
    listed: &[&'static Page],
    current: &str,
    counts: Option<&[(&'static str, usize)]>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let mut list = div()
        .id("settings-nav")
        .flex()
        .flex_col()
        .gap(px(10.))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .restrict_scroll_to_axis();
    let mut index = 0;
    for scope in [Scope::App, Scope::Profile, Scope::Repo] {
        let pages: Vec<&&'static Page> = listed.iter().filter(|p| p.scope == scope).collect();
        if pages.is_empty() {
            continue;
        }
        let mut group = div().flex().flex_col().gap(px(1.)).child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_secondary())
                .when(scope == Scope::Profile, |d| {
                    d.child(div().flex_none().size(px(7.)).rounded_full().bg(crate::profiles::profile_color(this)))
                })
                .child(div().truncate().child(scope_label(scope, this))),
        );
        for p in pages {
            let count = counts.map(|c| c.iter().find(|x| x.0 == p.id).map_or(0, |x| x.1));
            let is_current = p.id == current;
            let cursor = this.settings_ui.nav_cursor == Some(index);
            let id = p.id;
            index += 1;
            group = group.child(crate::ui::anchor(
                format!("settings-nav:{id}"),
                div()
                    .id(ElementId::Name(format!("settings-nav-{id}").into()))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .h(px(28.125))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(count == Some(0), |d| d.opacity(0.45))
                    .when(is_current, |d| d.bg(theme::selected_row()).text_color(theme::text_selected()))
                    .when(!is_current, |d| d.text_color(theme::text_normal()).hover(|d| d.bg(theme::hover_row())))
                    .when(cursor, |d| d.border_2().border_color(theme::focus_outline()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings_set_page(id, cx);
                    }))
                    .child(icon(p.icon, 14., theme::sidebar_icon()))
                    .child(div().flex_1().min_w_0().truncate().child(p.label))
                    .when_some(count.filter(|c| *c > 0), |d, c| {
                        d.child(
                            div().flex_none().text_size(px(11.)).text_color(theme::count_blue()).child(c.to_string()),
                        )
                    }),
            ));
        }
        list = list.child(group);
    }
    list.into_any_element()
}
