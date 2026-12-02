//! The Accounts page: account rows, the add form, and the buttons and fields they're made of.

use super::{
    AccountView, CLASSIC_HELP, FILE_WARNING, FINE_GRAINED_REFUSED, KINDS, Tone, by_host, host_default, shown_version,
    status_chip, status_text, token_help,
};
use crate::app::{GitVolt, icon};
use crate::forge::text::{bare_host, forge_name, mark_icon};
use crate::theme;
use crate::ui;
use crate::ui::input::TextInput;
use crate::ui::tooltip::tip;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::TokenStorage;
use gpui::prelude::*;
use gpui::*;

/// `.accounts-box button`.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    Plain,
    Primary,
    Ghost,
    Danger,
}

fn account_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    look: Look,
    enabled: bool,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(30.))
        .px(px(12.))
        .rounded(px(5.))
        .border_1()
        .whitespace_nowrap()
        .child(label.into());
    let base = match look {
        Look::Plain => {
            base.border_color(theme::section_border()).bg(theme::panel_bg()).text_color(theme::text_selected())
        }
        Look::Primary => base.border_color(theme::blue()).bg(theme::blue()).text_color(theme::text_on_accent()),
        Look::Ghost => base.border_color(transparent_black()).text_color(theme::text_secondary()),
        Look::Danger => base.border_color(transparent_black()).text_color(theme::red()),
    };
    if enabled {
        base.cursor_pointer()
            .when(look != Look::Primary, |d| d.hover(|d| d.bg(theme::control_hover_bg())))
            .when(look == Look::Primary, |d| d.hover(|d| d.bg(theme::control_hover_bg())))
    } else {
        base.opacity(0.45)
    }
}

fn chip(text: String, color: Option<Hsla>) -> Div {
    let line = color.unwrap_or(theme::section_border());
    let fg = color.unwrap_or(theme::text_secondary());
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(19.))
        .px(px(7.))
        .rounded(px(10.))
        .border_1()
        .border_color(line)
        .text_size(px(11.))
        .text_color(fg)
        .child(text)
}

fn field_label(text: &'static str) -> Div {
    div().w(px(90.)).flex_none().flex().justify_end().text_color(theme::text_secondary()).child(text)
}

fn field_row(label: &'static str, control: impl IntoElement) -> Div {
    div().flex().items_center().gap(px(12.)).child(field_label(label)).child(div().flex_1().min_w_0().child(control))
}

fn help_row(child: impl IntoElement) -> Div {
    div().flex().mt(px(6.)).child(div().w(px(102.)).flex_none()).child(div().flex_1().min_w_0().child(child))
}

fn field_box(id: &'static str, input: Entity<TextInput>, disabled: bool, window: &Window, cx: &App) -> Stateful<Div> {
    let focused = !disabled && input.read(cx).is_focused(window);
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(32.))
        .px(px(10.))
        .rounded(px(5.))
        .border_1()
        .border_color(if focused { theme::blue() } else { theme::section_border() })
        .bg(theme::app_bg())
        .text_color(theme::text_selected())
        .when(focused, |d| {
            d.shadow(vec![BoxShadow {
                color: theme::blue(),
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(1.),
                inset: false,
            }])
        })
        .child(input)
}

fn seg_button(
    id: impl Into<ElementId>,
    label: &'static str,
    on: bool,
    first: bool,
    run: impl Fn(&mut GitVolt, &mut Context<GitVolt>) + 'static,
    stop: FocusHandle,
    cx: &mut Context<GitVolt>,
) -> Stateful<Div> {
    let weak = cx.weak_entity();
    let on_key = weak.clone();
    let run = std::rc::Rc::new(run);
    let run2 = run.clone();
    let el = div()
        .id(id)
        .flex()
        .items_center()
        .h(px(28.))
        .px(px(14.))
        .when(!first, |d| d.border_l_1().border_color(theme::section_border()))
        .text_color(if on { theme::text_selected() } else { theme::text_secondary() })
        .when(on, |d| d.bg(theme::panel_bg1()))
        .cursor_pointer()
        .hover(|d| d.bg(theme::control_hover_bg()))
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            run(this, cx);
            cx.notify();
        }));
    keyboard_stop(el, &stop, move |_, cx| {
        let r = run2.clone();
        on_key
            .update(cx, |v, cx| {
                r(v, cx);
                cx.notify();
            })
            .ok();
    })
}

/// `tabbable`, its outline only when the keyboard brought it there (`:focus-visible`).
fn keyboard_stop(
    el: Stateful<Div>,
    focus: &FocusHandle,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    el.track_focus(focus).focus_visible(|s| s.border_color(theme::blue())).on_key_down(
        move |e: &KeyDownEvent, window, cx| {
            let m = &e.keystroke.modifiers;
            if matches!(e.keystroke.key.as_str(), "enter" | "space") && !m.control && !m.alt && !m.shift && !m.platform
            {
                cx.stop_propagation();
                run(window, cx);
            }
        },
    )
}

/// A button that Tab reaches; Enter and Space run it.
fn stop_button(
    key: impl Into<SharedString>,
    el: Stateful<Div>,
    stop: FocusHandle,
    enabled: bool,
    run: impl Fn(&mut GitVolt, &mut Window, &mut Context<GitVolt>) + 'static,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let weak = cx.weak_entity();
    let run = std::rc::Rc::new(run);
    let run2 = run.clone();
    let el = el.when(enabled, |d| {
        d.on_click(cx.listener(move |this, _, window, cx| {
            run(this, window, cx);
            cx.notify();
        }))
    });
    let el = keyboard_stop(el, &stop, move |window, cx| {
        if !enabled {
            return;
        }
        let r = run2.clone();
        weak.update(cx, |v, cx| {
            r(v, window, cx);
            cx.notify();
        })
        .ok();
    });
    ui::anchor(key, el).into_any_element()
}

fn account_row(v: &AccountView, is_default: bool, this: &mut GitVolt, cx: &mut Context<GitVolt>) -> Stateful<Div> {
    let a = &v.account;
    let note = status_text(&v.status);
    let (tone, label) = status_chip(&v.status);
    let file = a.storage == TokenStorage::File;
    let version = a.version.as_deref().map_or(String::new(), |x| format!(" {}", shown_version(x)));
    let colour = match tone {
        Tone::Ok => theme::green(),
        Tone::Warn => theme::orange(),
        Tone::Err => theme::red(),
    };
    let mark = match a.kind {
        ForgeKind::GitLab => theme::forge_gitlab(),
        ForgeKind::GitHub => theme::forge_github(),
        ForgeKind::Forgejo => theme::forge_forgejo(),
    };
    let id = a.id.clone();
    let replace_stop = this.accounts_stop(&format!("replace:{id}"), cx);
    let remove_stop = this.accounts_stop(&format!("remove:{id}"), cx);
    let replace = {
        let account = a.clone();
        stop_button(
            format!("account-replace:{id}"),
            account_button(
                ElementId::Name(format!("account-replace:{id}").into()),
                "Replace token",
                if tone == Tone::Err { Look::Plain } else { Look::Ghost },
                true,
            ),
            replace_stop,
            true,
            move |v, _, cx| v.accounts_open_form(Some(account.clone()), cx),
            cx,
        )
    };
    let remove_key = format!("account-remove:{id}");
    let remove = {
        let account = a.clone();
        stop_button(
            remove_key.clone(),
            account_button(ElementId::Name(remove_key.clone().into()), "Remove", Look::Danger, true),
            remove_stop,
            true,
            move |v, window, cx| v.accounts_remove(account.clone(), window, cx),
            cx,
        )
    };
    let default_for = format!("Default for {}", a.host);
    div()
        .id(ElementId::Name(format!("account:{id}").into()))
        .flex()
        .items_start()
        .gap(px(12.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::section_border())
        .bg(theme::panel_bg())
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded(px(7.))
                .bg(mark)
                .child(icon(mark_icon(a.kind), 18., theme::text_on_accent())),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_selected())
                                .child(a.user.name.clone()),
                        )
                        .child(div().text_color(theme::text_secondary()).child(format!("@{}", a.user.username))),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(px(10.))
                        .gap_y(px(4.))
                        .text_size(px(12.))
                        .text_color(theme::text_secondary())
                        .child(format!("{} · {}{version}", a.host, forge_name(a.kind)))
                        .child(chip(format!("● {label}"), Some(colour)))
                        .child(chip(
                            if file { "File — not secure".to_string() } else { "System keyring".to_string() },
                            file.then(theme::orange),
                        ))
                        // Only where there's a choice: the host has another account.
                        .when(is_default, |d| {
                            d.child(tip(
                                "Automatic uses it, in Settings › Repository › Forge account",
                                ui::anchor(format!("account-default:{id}"), chip(default_for, None)),
                            ))
                        }),
                )
                .when(file, |d| {
                    d.child(div().mt(px(4.)).text_size(px(12.)).text_color(theme::orange()).child(FILE_WARNING))
                })
                .when_some(note.filter(|_| tone == Tone::Err), |d, n| {
                    d.child(div().mt(px(4.)).text_size(px(12.)).text_color(theme::red()).child(n))
                }),
        )
        .child(div().flex().flex_none().gap(px(4.)).child(replace).child(remove))
}

fn add_form(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let host = this.accounts_host();
    let bare = bare_host(&host);
    let existing = this.accounts_existing(&bare);
    let kind = this.accounts_kind();
    let shown = this.accounts_shown_suggestions(cx);
    let asking_now = this.accounts_needs_ask()
        && this.settings_ui.accounts.form.as_ref().is_some_and(|f| f.asking.as_deref() == Some(bare.as_str()));
    let Some(form) = this.settings_ui.accounts.form.as_mut() else { return div().into_any_element() };
    let (host_input, token_input) = (form.host.clone(), form.token.clone());
    if form.typed.is_none() && host_input.read(cx).text() != host {
        let h = host.clone();
        host_input.update(cx, |i, cx| i.set_text(&h, cx));
    }
    if !std::mem::replace(&mut form.focused_once, true) {
        let first = if form.replacing.is_some() || !host.is_empty() { &token_input } else { &host_input };
        this.focus_next_frame = Some(first.read(cx).focus.clone());
        cx.notify();
    }
    let Some(form) = this.settings_ui.accounts.form.as_ref() else { return div().into_any_element() };
    let replacing = form.replacing.clone();
    let (picked, classic, busy, error, cursor) =
        (form.picked, form.classic, form.busy, form.error.clone(), form.cursor);
    let list_open = form.list_open && !shown.is_empty();
    host_input.update(cx, |i, _| i.set_popup_keys(false));
    let token_empty = token_input.read(cx).text().trim().is_empty();
    let title = match &replacing {
        Some(a) => format!("Replace the token for @{} on {}", a.user.username, a.host),
        None => "Add a forge account".to_string(),
    };
    // The host box, its list floating so opening it shifts nothing.
    let mut host_box = div().relative().child(crate::ui::anchor(
        "account-host",
        field_box("account-host", host_input, replacing.is_some(), window, cx),
    ));
    if list_open {
        let mut list = div()
            .id("host-combo-list")
            .occlude()
            .absolute()
            .left_0()
            .right_0()
            .top(px(36.))
            .p(px(4.))
            .bg(theme::panel_bg1())
            .border_1()
            .border_color(theme::section_border())
            .rounded(px(6.))
            .shadow(vec![BoxShadow {
                color: theme::shadow_modal(),
                offset: point(px(0.), px(6.)),
                blur_radius: px(18.),
                spread_radius: px(0.),
                inset: false,
            }]);
        for (i, s) in shown.iter().enumerate() {
            let h = s.host.clone();
            list = list.child(
                div()
                    .id(ElementId::Name(format!("host-opt:{}", s.host).into()))
                    .flex()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(i == cursor, |d| d.bg(theme::panel_bg()))
                    .child(s.host.clone())
                    .child(div().text_size(px(11.)).text_color(theme::text_secondary()).child(s.source.clone()))
                    .on_mouse_down(MouseButton::Left, {
                        let h = h.clone();
                        cx.listener(move |v, _, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            if let Some(f) = v.settings_ui.accounts.form.as_mut() {
                                f.typed = Some(h.clone());
                                f.picked = None;
                                f.list_open = false;
                                let input = f.host.clone();
                                let h = h.clone();
                                input.update(cx, |i, cx| i.set_text(&h, cx));
                            }
                            cx.notify();
                        })
                    }),
            );
        }
        host_box = host_box.child(deferred(list).with_priority(1));
    }
    let mut host_field = div().flex().flex_col().child(field_row("Host", host_box));
    // Its line is kept while empty: the form doesn't move as a host is typed.
    if replacing.is_none() {
        let replace_one = (existing.len() == 1).then(|| existing[0].clone());
        let line = (!existing.is_empty()).then(|| {
            format!(
                "Has {}; another user's token adds an account.",
                existing.iter().map(|t| format!("@{}", t.user.username)).collect::<Vec<_>>().join(", ")
            )
        });
        host_field = host_field.child(help_row(
            div()
                .flex()
                .gap(px(4.))
                .h(px(17.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .children(line)
                .when_some(replace_one, |d, a| {
                    d.child(ui::anchor(
                        "account-taken-replace",
                        div()
                            .id("account-taken-replace")
                            .cursor_pointer()
                            .text_color(theme::link())
                            .underline()
                            .child(format!("Replace @{}'s token", a.user.username))
                            .on_click(cx.listener(move |v, _, _, cx| v.accounts_open_form(Some(a.clone()), cx))),
                    ))
                }),
        ));
    }
    // Forge.
    let mut seg =
        div().flex().flex_none().border_1().border_color(theme::section_border()).rounded(px(6.)).overflow_hidden();
    for (i, (k, name)) in KINDS.iter().copied().enumerate() {
        let stop = this.accounts_stop(&format!("kind:{name}"), cx);
        seg = seg.child(crate::ui::anchor(
            format!("account-kind:{name}"),
            seg_button(
                ElementId::Name(format!("account-kind:{name}").into()),
                name,
                kind == k,
                i == 0,
                move |v, _| {
                    if let Some(f) = v.settings_ui.accounts.form.as_mut() {
                        f.picked = Some(k);
                        if f.typed.is_some() && f.replacing.is_none() {
                            // The host stays what was typed.
                        }
                    }
                },
                stop,
                cx,
            ),
        ));
    }
    let note = if picked.is_none() && !host.is_empty() {
        if asking_now { format!("Asking {bare} which forge it runs…") } else { "Detected from the host".to_string() }
    } else {
        String::new()
    };
    let forge_field = field_row(
        "Forge",
        div().flex().items_center().gap(px(8.)).child(seg).child(div().text_color(theme::text_secondary()).child(note)),
    );
    // Token type: GitHub's.
    let token_type = (kind == ForgeKind::GitHub).then(|| {
        let mut seg =
            div().flex().flex_none().border_1().border_color(theme::section_border()).rounded(px(6.)).overflow_hidden();
        for (i, (c, name)) in [(false, "Fine-grained"), (true, "Classic")].into_iter().enumerate() {
            let stop = this.accounts_stop(&format!("token-type:{name}"), cx);
            seg = seg.child(seg_button(
                ElementId::Name(format!("account-token-type:{name}").into()),
                name,
                classic == c,
                i == 0,
                move |v, _| {
                    if let Some(f) = v.settings_ui.accounts.form.as_mut() {
                        f.classic = c;
                    }
                },
                stop,
                cx,
            ));
        }
        field_row("Token type", seg)
    });
    // The token.
    let token_stop = this.accounts_stop("create-token", cx);
    let create_enabled = !host.is_empty();
    let create_label = format!("Create token on {} ↗", if host.is_empty() { "the host" } else { &host });
    let create = stop_button(
        "account-create-token",
        account_button("account-create-token", create_label, Look::Plain, create_enabled),
        token_stop,
        create_enabled,
        |v, _, cx| v.accounts_open_page(cx),
        cx,
    );
    let create = if host.is_empty() { tip("Enter the host first", create).into_any_element() } else { create };
    let token_field = div()
        .flex()
        .flex_col()
        .child(field_row(
            "Token",
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(crate::ui::anchor(
                    "account-token",
                    field_box("account-token", token_input, false, window, cx),
                )))
                .child(create),
        ))
        .child(help_row(div().text_size(px(12.)).text_color(theme::text_secondary()).child(format!(
            // The token page opens in the browser, as whoever is signed in there.
            "{} {}",
            match &replacing {
                Some(a) => format!("Sign in as @{} in your browser first.", a.user.username),
                None => "Sign in as the account's user in your browser first.".to_string(),
            },
            if kind == ForgeKind::GitHub && classic { CLASSIC_HELP } else { token_help(kind) }
        ))));
    // The foot.
    let refused =
        error.as_deref().is_some_and(|e| kind == ForgeKind::GitHub && !classic && e.contains(FINE_GRAINED_REFUSED));
    let error_line = div()
        .flex()
        .flex_1()
        .min_w_0()
        .flex_wrap()
        .gap(px(4.))
        .min_h(px(18.))
        .text_color(theme::status_deleted())
        .when_some(error, |d, e| d.child(e))
        .when(refused, |d| {
            d.child(
                div()
                    .id("account-use-classic")
                    .cursor_pointer()
                    .text_color(theme::link())
                    .underline()
                    .child("Use a classic token instead")
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(f) = v.settings_ui.accounts.form.as_mut() {
                            f.classic = true;
                            f.error = None;
                        }
                        cx.notify();
                    })),
            )
        });
    let submit_enabled = !host.is_empty() && !token_empty && !busy;
    let submit_label = if busy {
        if asking_now { "Asking…" } else { "Checking…" }
    } else if replacing.is_some() {
        "Replace token"
    } else {
        "Add account"
    };
    let cancel_stop = this.accounts_stop("cancel", cx);
    let submit_stop = this.accounts_stop("submit", cx);
    let foot = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .pt(px(12.))
        .border_t_1()
        .border_color(theme::section_border())
        .child(error_line)
        .child(stop_button(
            "account-cancel",
            account_button("account-cancel", "Cancel", Look::Ghost, true),
            cancel_stop,
            true,
            |v, _, cx| v.accounts_close_form(cx),
            cx,
        ))
        .child(stop_button(
            "account-submit",
            account_button("account-submit", submit_label, Look::Primary, submit_enabled).min_w(px(112.)),
            submit_stop,
            submit_enabled,
            |v, _, cx| v.accounts_submit(cx),
            cx,
        ));
    div()
        .id("account-add")
        .flex()
        .flex_col()
        .gap(px(12.))
        .px(px(16.))
        .py(px(14.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::blue())
        .child(div().font_weight(FontWeight::BOLD).text_color(theme::text_selected()).child(title))
        .child(host_field)
        .child(forge_field)
        .when_some(token_type, |d, t| d.child(t))
        .child(token_field)
        .child(foot)
        .into_any_element()
}

pub(crate) fn body(this: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    this.accounts_page_shown(cx);
    let list_empty = this.settings_ui.accounts.list.as_ref().is_some_and(Vec::is_empty);
    let has_list = this.settings_ui.accounts.list.as_ref().is_some_and(|l| !l.is_empty());
    let open = this.settings_ui.accounts.form.is_some();
    let add_stop = this.accounts_stop("add", cx);
    if std::mem::take(&mut this.settings_ui.accounts.refocus_add) {
        this.focus_next_frame = Some(add_stop.clone());
    }
    let mut col = div().id("accounts-box").flex().flex_col().gap(px(10.)).min_w_0();
    col = col.child(div().text_color(theme::text_secondary()).child(format!("Connect GitLab, GitHub or Forgejo to see merge requests, pull requests and forks. A host can have several accounts: repositories use its default unless Settings › Repository picks another.{}", if list_empty { " Tokens are kept in the system keyring." } else { "" })));
    if let Some(e) = this.settings_ui.accounts.error.clone() {
        col = col.child(div().text_color(theme::status_deleted()).child(e));
    }
    if let Some(n) = this.settings_ui.accounts.notice.clone() {
        col = col.child(div().text_color(theme::green()).child(n));
    }
    if list_empty && !open {
        let add = stop_button(
            "account-add-first",
            account_button("account-add-first", "+ Add account", Look::Primary, true),
            add_stop.clone(),
            true,
            |v, _, cx| v.accounts_open_form(None, cx),
            cx,
        );
        col = col.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.))
                .p(px(22.))
                .rounded(px(8.))
                .border_1()
                .border_dashed()
                .border_color(theme::section_border())
                .text_color(theme::text_secondary())
                .child("No accounts yet.")
                .child(add),
        );
    }
    if has_list {
        let list = this.settings_ui.accounts.list.clone().unwrap_or_default();
        let mut rows = div().flex().flex_col().gap(px(8.));
        for v in by_host(&list) {
            let several = list.iter().any(|o| o.account.host == v.account.host && o.account.id != v.account.id);
            let is_default =
                several && host_default(&list, &v.account.host).is_some_and(|d| d.account.id == v.account.id);
            rows = rows.child(account_row(v, is_default, this, cx));
        }
        col = col.child(rows);
    }
    if open {
        col = col.child(add_form(this, window, cx));
    }
    if has_list && !open {
        col = col.child(div().flex().child(stop_button(
            "account-add-more",
            account_button("account-add-more", "+ Add account", Look::Plain, true),
            add_stop,
            true,
            |v, _, cx| v.accounts_open_form(None, cx),
            cx,
        )));
    }
    vec![col.mt(px(0.)).into_any_element()]
}
