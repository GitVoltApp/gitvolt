//! Threads as drawn: notes, reactions and their picker, discussion cards, the reply box, the description and the activity list.

use super::{
    Entry, GITHUB_REACTIONS, GITLAB_COMMON, MR_BODY_MAX_BYTES, PickerAt, STATE_SEARCH, changeable_thread,
    deletable_note, entries_of, known_glyph, note_permalink, note_where, smiley_key,
};
use crate::app::{GitVolt, icon};
use crate::forge::card::forge_avatar;
use crate::forge::mrview::header::mr_button;
use crate::forge::mrview::system_note::{NotePart, SystemKind, commit_ref, note_runs, parse_system_note};
use crate::forge::mrview::{ActivityTab, FieldKey};
use crate::forge::mrview::{flavor_of, link_env};
use crate::md::ast::{Flavor, RefNode, Run};
use crate::md::attachments::signed_attachments;
use crate::md::field::MarkdownField;
use crate::md::links::{LinkEnv, LinkTarget, MdContext, browser_url_for, link_tooltip, target_of_reference};
use crate::theme;
use crate::ui::arm::Origin;
use crate::ui::menu::{self, MenuRow};
use crate::ui::tooltip::tip;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{ForgeDiscussion, ForgeMr, ForgeMrDetail, ForgeNote, ReviewState};
use gpui::prelude::*;
use gpui::*;

type FoldFn = Box<dyn Fn(&mut GitVolt, bool, &mut Context<GitVolt>)>;

/// A relative date, its precise one on hover.
pub(crate) fn rel_time(at: i64, text: String, color: Hsla, size: f32, this: &GitVolt) -> AnyElement {
    let full = crate::format::date_with_zone(at, this.settings["dateFormat"].as_str().unwrap_or("ymd12h"));
    tip(full, div().flex_none().text_size(px(size)).text_color(color).child(text)).into_any_element()
}

fn when(this: &GitVolt, at: i64) -> AnyElement {
    rel_time(at, crate::format::relative_time(at, crate::format::now()), theme::text_disabled(), 12., this)
}

fn node_icon(kind: SystemKind) -> (&'static str, Hsla) {
    match kind {
        SystemKind::Commits => ("git-commit-horizontal", theme::blue()),
        SystemKind::Edit => ("pencil", theme::text_secondary()),
        SystemKind::Title => ("type", theme::orange()),
        SystemKind::Mention => ("at-sign", theme::purple()),
        SystemKind::Approved => ("check", theme::green()),
        SystemKind::Unapproved => ("circle-alert", theme::orange()),
        SystemKind::Merged => ("git-merge", theme::purple()),
        SystemKind::Closed => ("circle-x", theme::red()),
        SystemKind::Reopened => ("circle-dot", theme::green()),
        SystemKind::Draft => ("git-pull-request-draft", theme::text_secondary()),
        SystemKind::Label => ("tag", theme::text_secondary()),
        SystemKind::Other => ("circle-dot", theme::text_secondary()),
        SystemKind::Review => ("message-square", theme::text_secondary()),
    }
}

fn node(kind: SystemKind) -> Div {
    let (glyph, color) = node_icon(kind);
    div()
        .flex()
        .flex_none()
        .size(px(22.))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::panel_bg())
        .border_2()
        .border_color(theme::panel_bg1())
        .child(icon(glyph, 12., color))
}

/// What a system note's references resolve against: the tab's project and the commits it has loaded.
struct NoteLinks {
    env: LinkEnv,
    ctx: MdContext,
    flavor: Flavor,
}

impl NoteLinks {
    /// `note_runs`, without what can't be one of the repository's commits.
    fn runs(&self, text: &str) -> Vec<Run> {
        let mut out: Vec<Run> = Vec::new();
        for r in note_runs(text, self.flavor) {
            match (out.last_mut(), r) {
                (Some(Run::Text(t)), Run::Ref(n)) if self.env.no_id(&n) => t.push_str(&n.value),
                (_, Run::Ref(n)) if self.env.no_id(&n) => out.push(Run::Text(n.value)),
                (Some(Run::Text(t)), Run::Text(more)) => t.push_str(&more),
                (_, r) => out.push(r),
            }
        }
        out
    }
}

fn note_links(this: &GitVolt, tab: u32, kind: ForgeKind) -> NoteLinks {
    NoteLinks {
        env: this.tabs.iter().find(|t| t.id == tab).map(link_env).unwrap_or_default(),
        ctx: MdContext::Forge { repo: crate::app::core_repo(tab) },
        flavor: flavor_of(kind),
    }
}

/// A reference in a system note, a link as a comment's are (`MdReference`): a click goes where it points, Ctrl+click to
/// the browser, a right-click opens the link menu, the tooltip says where. One that resolves nowhere is text.
fn ref_link(key: String, node: &RefNode, links: &NoteLinks, cx: &mut Context<GitVolt>) -> AnyElement {
    let target = target_of_reference(&links.env, node);
    let text = node.value.clone();
    if target == LinkTarget::Inert {
        return div().font_weight(FontWeight::MEDIUM).child(text).into_any_element();
    }
    let browser = browser_url_for(&links.env, &links.ctx, &target);
    let tooltip = link_tooltip(&links.env, &links.ctx, &target).unwrap_or_default();
    let w = cx.weak_entity();
    let (t1, b1, text1, tip1) = (target.clone(), browser.clone(), text.clone(), tooltip.clone());
    // `linkMenu.ts`.
    let rows = move || {
        let mut open = Vec::new();
        if matches!(t1, LinkTarget::Mr { .. } | LinkTarget::Commit { web_url: None, .. }) {
            let icon =
                if matches!(t1, LinkTarget::Commit { .. }) { "git-commit-horizontal" } else { "git-pull-request" };
            let (w, t) = (w.clone(), t1.clone());
            open.push(MenuRow::action("link.openInApp", "Open in GitVolt", icon, tip1.clone(), move |_, cx| {
                w.update(cx, |v, cx| v.mr_open_ref(t.clone(), cx)).ok();
            }));
        }
        let mut copy = Vec::new();
        if let Some(u) = b1.clone() {
            let (w, u2) = (w.clone(), u.clone());
            open.push(MenuRow::action("link.openInBrowser", "Open in browser", "globe", u.clone(), move |_, cx| {
                let u = u2.clone();
                w.update(cx, |v, _| v.forge_open_url(u)).ok();
            }));
            copy.push(MenuRow::action("link.copyLink", "Copy link", "link-2", format!("Copy {u}"), move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(u.clone()));
                crate::ui::toast::show("Copied", cx);
            }));
        }
        let shown = text1.clone();
        copy.push(MenuRow::action(
            "link.copyText",
            "Copy text",
            "copy",
            format!("Copy “{shown}”"),
            move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(shown.clone()));
                crate::ui::toast::show("Copied", cx);
            },
        ));
        menu::grouped(vec![open, copy])
    };
    crate::ui::anchor(
        key.clone(),
        div()
            .id(ElementId::Name(key.into()))
            .cursor_pointer()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::link())
            .hover(|d| d.underline())
            .child(text)
            .on_click(cx.listener(move |v, e: &ClickEvent, _, cx| {
                cx.stop_propagation();
                let m = e.modifiers();
                if m.control || m.platform {
                    if let Some(u) = browser.clone() {
                        v.forge_open_url(u);
                    }
                    return;
                }
                v.mr_open_ref(target.clone(), cx);
            }))
            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                menu::open_context(rows(), e.position, window, cx);
            }),
    )
    .tip(tooltip)
    .into_any_element()
}

/// A note's text, its references links (`NoteText`).
fn note_text(t: &str, key: &str, links: &NoteLinks, cx: &mut Context<GitVolt>) -> AnyElement {
    let runs = links.runs(t);
    if !runs.iter().any(|r| matches!(r, Run::Ref(_))) {
        return div().child(crate::md::emoji::emojify(t)).into_any_element();
    }
    // No gap: the text's own spaces sit between a reference and its words.
    let mut row = div().flex().flex_wrap().items_baseline();
    for (j, r) in runs.iter().enumerate() {
        row = row.child(match r {
            Run::Text(s) => div().child(crate::md::emoji::emojify(s)).into_any_element(),
            Run::Ref(n) => ref_link(format!("{key}:{j}"), n, links, cx),
        });
    }
    row.into_any_element()
}

/// A system note's parts as text and elements: nothing is ever parsed as HTML.
fn note_parts(parts: &[NotePart], key: &str, links: &NoteLinks, cx: &mut Context<GitVolt>) -> Vec<AnyElement> {
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        out.push(match p {
            NotePart::Text(t) => note_text(t, &format!("{key}:ref:{i}"), links, cx),
            NotePart::Code(t) => div()
                .px(px(5.))
                .rounded(px(3.))
                .bg(theme::control_bg())
                .font_family(crate::app::MONO_FONT)
                .text_size(px(11.))
                .text_color(theme::text_normal())
                .child(crate::md::emoji::emojify(t))
                .into_any_element(),
            NotePart::Del(t) => {
                div().text_color(theme::red()).opacity(0.85).line_through().child(t.clone()).into_any_element()
            }
            NotePart::Ins(t) => div().text_color(theme::green()).child(t.clone()).into_any_element(),
            NotePart::Link { text, url } => match links.runs(text).as_slice() {
                // `[!1204](…)`: where the reference goes.
                [Run::Ref(n)] => ref_link(format!("{key}:link:{i}"), n, links, cx),
                _ => {
                    let url = url.clone();
                    let id = format!("{key}:link:{i}");
                    crate::ui::anchor(
                        id.clone(),
                        div()
                            .id(ElementId::Name(id.into()))
                            .cursor_pointer()
                            .text_color(theme::link())
                            .hover(|d| d.underline())
                            .child(text.clone())
                            .on_click(cx.listener(move |v, _, _, _| v.forge_open_url(url.clone()))),
                    )
                    .into_any_element()
                }
            },
            NotePart::Commits { items, more } => {
                let mut list = div().flex().flex_col().gap(px(3.)).mt(px(5.)).w_full();
                for (j, c) in items.iter().enumerate() {
                    list = list.child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .text_color(theme::text_normal())
                            .when(!c.sha.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .px(px(5.))
                                        .rounded(px(3.))
                                        .bg(theme::mix(theme::link(), 0.08, transparent_black()))
                                        .font_family(crate::app::MONO_FONT)
                                        .text_size(px(11.))
                                        .text_color(theme::link())
                                        .child(match commit_ref(&c.sha) {
                                            Some(r) => ref_link(format!("{key}:sha:{i}:{j}"), &r, links, cx),
                                            None => c.sha.clone().into_any_element(),
                                        }),
                                )
                            })
                            .child(div().min_w_0().child(c.subject.clone())),
                    );
                }
                if *more > 0 {
                    list = list.child(
                        div()
                            .text_color(theme::text_disabled())
                            .child(format!("and {more} more commit{}", if *more == 1 { "" } else { "s" })),
                    );
                }
                list.into_any_element()
            }
        });
    }
    out
}

fn event_line(this: &GitVolt, name: &str, parts: Vec<AnyElement>, at: i64) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x(px(3.))
        .pt(px(3.))
        .line_height(px(16.))
        .text_size(px(12.))
        .text_color(theme::text_secondary())
        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_normal()).child(name.to_string()))
        .children(parts)
        .child(div().ml(px(6.)).child(when(this, at)))
}

/// `Comment`, `Reply`, `Reply and resolve`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reply_box(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    number: u64,
    discussion: Option<&ForgeDiscussion>,
    field: Entity<MarkdownField>,
    on_cancel: Option<String>,
    cx: &mut Context<GitVolt>,
) -> Div {
    let id = discussion.map(|d| d.id.clone());
    let text_empty = field.read(cx).text(cx).trim().is_empty();
    // This box's own send: another thread's reply going doesn't hold this one (web: `ReplyBox`'s `busy`).
    let busy: Option<bool> = this
        .tabs
        .iter()
        .find(|t| t.id == tab)
        .and_then(|t| t.mr_views.get(&number))
        .and_then(|u| u.reply_busy.get(id.as_deref().unwrap_or("")).copied());
    let ready = !text_empty && busy.is_none();
    let action = if id.is_some() { "Reply" } else { "Comment" };
    let key = id.clone().unwrap_or_else(|| "new".to_string());
    let toggle = discussion.filter(|d| d.resolvable).map(|d| if d.resolved { "unresolve" } else { "resolve" });
    let mut row = div().flex().justify_end().gap(px(6.));
    if let Some(cancel) = on_cancel {
        let d = cancel.clone();
        row = row.child(crate::ui::anchor(
            format!("mr-reply-cancel:{key}"),
            mr_button(ElementId::Name(format!("mr-reply-cancel:{key}").into()), true).child("Cancel").on_click(
                cx.listener(move |v, _, _, cx| {
                    if let Some(ui) = v.mr_ui(tab, number) {
                        ui.reply_open.remove(&d);
                        if let Some(f) = ui.replies.remove(&d) {
                            f.update(cx, |f, cx| f.set_text("", cx));
                        }
                    }
                    cx.notify();
                }),
            ),
        ));
    }
    if let Some(flip) = toggle {
        let id2 = id.clone();
        row = row.child(crate::ui::anchor(
            format!("mr-reply-toggle:{key}"),
            mr_button(ElementId::Name(format!("mr-reply-toggle:{key}").into()), ready)
                .child(if busy == Some(true) { "Sending…".to_string() } else { format!("Reply and {flip}") })
                .when(ready, |d| {
                    d.on_click(cx.listener(move |v, _, _, cx| v.mr_send_reply(tab, number, id2.clone(), true, cx)))
                }),
        ));
    }
    let id3 = id.clone();
    row = row.child(crate::ui::anchor(
        format!("mr-reply-send:{key}"),
        crate::forge::mrview::header::mr_primary(ElementId::Name(format!("mr-reply-send:{key}").into()), ready)
            .child(if busy == Some(false) { "Sending…" } else { action })
            .when(ready, |d| {
                d.on_click(cx.listener(move |v, _, _, cx| v.mr_send_reply(tab, number, id3.clone(), false, cx)))
            }),
    ));
    let _ = kind;
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(crate::ui::anchor(format!("mr-field:{key}"), div().child(field)))
        .child(row)
}

/// A suggestion's Apply, at the end of its block's header (web: `ApplySuggestionButton`, `.md-suggestion-apply`). Greyed,
/// with why, where it wouldn't land; a line that's moved since says so on the click.
#[allow(clippy::too_many_arguments)]
fn apply_heads(
    this: &GitVolt,
    tab: u32,
    kind: ForgeKind,
    number: u64,
    text: &str,
    base: Option<&crate::md::SuggestionBase>,
    position: Option<&gitvolt_core::forge::types::DiffPosition>,
    id: &str,
    cx: &mut Context<GitVolt>,
) -> Option<crate::md::view::HeadFn> {
    let (Some(base), Some(pos), Some(t)) = (base, position, this.tabs.iter().find(|t| t.id == tab)) else {
        return None;
    };
    let mr = t.forge.known_mr(number).cloned()?;
    let head = t.forge.details.get(&number).and_then(|d| d.mr.head_sha.clone()).or(mr.head_sha.clone());
    let gate = crate::forge::review::apply::apply_gate(t, kind, &mr, head.as_deref(), &pos.path, Some(pos));
    let tip_text: SharedString =
        gate.as_ref().err().cloned().unwrap_or_else(|| format!("Apply it to {} in the working copy", pos.path)).into();
    let on = gate.is_ok();
    // Each suggestion's: where it starts, what it replaces and what it puts in.
    let found: Vec<_> = crate::forge::review::apply::suggestions_of(text)
        .into_iter()
        .map(|(lang, suggested)| Some((base.start(&lang), base.replaced(&lang)?, suggested)))
        .collect();
    let (w, id, path, position) = (cx.weak_entity(), id.to_string(), pos.path.clone(), pos.clone());
    Some(std::rc::Rc::new(move |i: usize, _: &mut Window, _: &mut App| {
        let (from, replaced, suggested) = found.get(i)?.clone()?;
        let key = format!("mr-apply:{id}:{i}");
        let (w, m, path, position) = (w.clone(), mr.clone(), path.clone(), position.clone());
        let btn = div()
            .id(ElementId::Name(key.clone().into()))
            .px(px(8.))
            .rounded(px(4.))
            .border_1()
            .border_color(theme::section_border())
            .bg(theme::control_bg())
            .text_size(px(11.))
            .line_height(px(16.))
            .whitespace_nowrap()
            .text_color(if on { theme::text_normal() } else { theme::text_disabled() })
            .when(on, |d| {
                d.cursor_pointer().hover(|d| d.bg(theme::control_hover_bg())).on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    w.update(cx, |v, cx| {
                        v.mr_apply_suggestion(
                            tab,
                            kind,
                            m.clone(),
                            path.clone(),
                            from,
                            replaced.clone(),
                            suggested.clone(),
                            Some(position.clone()),
                            cx,
                        )
                    })
                    .ok();
                })
            })
            .child("Apply");
        Some(tip(tip_text.clone(), crate::ui::anchor(key, btn)).into_any_element())
    }))
}

#[allow(clippy::too_many_arguments)]
fn note_view(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    mr: &ForgeMr,
    d: &ForgeDiscussion,
    n: &ForgeNote,
    first: bool,
    avatar: bool,
    in_card: bool,
    lead: Option<AnyElement>,
    where_: Option<AnyElement>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let number = mr.number;
    let key = format!("mr-note:{}", n.id);
    let me = this.tabs.iter().find(|t| t.id == tab).and_then(|t| t.forge.me.clone());
    let mine = me.as_deref() == Some(n.author.username.as_str());
    let reactable = changeable_thread(kind, d);
    let link = note_permalink(kind, &mr.web_url, n);
    let editing = this
        .tabs
        .iter()
        .find(|t| t.id == tab)
        .and_then(|t| t.mr_views.get(&number))
        .is_some_and(|u| u.note_edit.contains_key(&n.id));
    let picker_here = this
        .tabs
        .iter()
        .find(|t| t.id == tab)
        .and_then(|t| t.mr_views.get(&number))
        .and_then(|u| u.reaction_picker.as_ref())
        .is_some_and(|p| p.note == n.id);
    let group: SharedString = key.clone().into();
    let when_el = {
        let full =
            crate::format::date_with_zone(n.created_at, this.settings["dateFormat"].as_str().unwrap_or("ymd12h"));
        let text = crate::format::relative_time(n.created_at, crate::format::now());
        let label = div().flex_none().text_size(px(12.)).text_color(theme::text_disabled());
        match link.clone() {
            Some(url) => {
                let mkey = format!("{key}:when");
                let w = cx.weak_entity();
                let rows = move || {
                    let (w2, u3, u4) = (w.clone(), url.clone(), url.clone());
                    vec![
                        MenuRow::action("note.copyLink", "Copy link", "link", format!("Copy {u3}"), move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(u3.clone()));
                            crate::ui::toast::show("Copied the link", cx);
                        }),
                        MenuRow::action(
                            "note.openInBrowser",
                            "Open in browser",
                            "external-link",
                            u4.clone(),
                            move |_, cx| {
                                let u = u4.clone();
                                w2.update(cx, |v, _| v.forge_open_url(u)).ok();
                            },
                        ),
                    ]
                };
                let (menu_key, rows2) = (mkey.clone(), rows.clone());
                tip(
                    full,
                    crate::ui::anchor(
                        mkey.clone(),
                        label
                            .id(ElementId::Name(mkey.into()))
                            .cursor_pointer()
                            .hover(|d| d.underline())
                            .child(text)
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                menu::open_below(menu_key.clone(), rows(), Default::default(), window, cx);
                            })
                            // The same menu at the pointer (web: `linkMenu`).
                            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                menu::open_context(rows2(), e.position, window, cx);
                            }),
                    ),
                )
                .into_any_element()
            }
            None => tip(full, label.child(text)).into_any_element(),
        }
    };
    // The header's actions: shown on hover, and while their picker or menu is open.
    let more_key = format!("{key}:more");
    let (w, d2, n2, link2, more2) = (cx.weak_entity(), d.clone(), n.clone(), link.clone(), more_key.clone());
    let menu_open = menu::is_target(&more_key, cx);
    let actions = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .when(!picker_here && !menu_open, |d| d.invisible().group_hover(group.clone(), |d| d.visible()))
        .when(reactable, |e| {
            let (ping_d, ping_n) = (d.id.clone(), n.id.clone());
            e.child(tip(
                "Add reaction",
                crate::ui::anchor(
                    format!("{key}:react"),
                    div()
                        .id(ElementId::Name(format!("{key}:react").into()))
                        .flex()
                        .size(px(22.))
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::hover_row()))
                        .child(icon("smile-plus", 14., theme::text_secondary()))
                        .on_click(cx.listener(move |v, _, window, cx| {
                            let at = PickerAt { discussion: ping_d.clone(), note: ping_n.clone() };
                            v.mr_toggle_reaction_picker(tab, number, kind, at, window, cx)
                        })),
                ),
            ))
        })
        .child(crate::ui::anchor(
            more_key.clone(),
            div()
                .id(ElementId::Name(more_key.clone().into()))
                .flex()
                .size(px(22.))
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::hover_row()))
                .child(icon("ellipsis-vertical", 14., theme::text_secondary()))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    let mut rows = Vec::new();
                    if mine && reactable {
                        let (w2, id, body) = (w.clone(), n2.id.clone(), n2.body.clone());
                        rows.push(MenuRow::action(
                            "note.edit",
                            "Edit",
                            "pencil",
                            "Edit your comment",
                            move |window, cx| {
                                let (id, body) = (id.clone(), body.clone());
                                w2.update(cx, |v, cx| {
                                    // Already editing: the typed text stays.
                                    let fresh = v.mr_ui(tab, number).is_some_and(|u| !u.note_edit.contains_key(&id));
                                    if let Some(f) = v.mr_field(tab, number, FieldKey::NoteEdit(id), cx) {
                                        f.update(cx, |f, cx| {
                                            if fresh {
                                                f.set_text(&body, cx);
                                            }
                                            f.focus(window, cx);
                                        });
                                    }
                                })
                                .ok();
                            },
                        ));
                    }
                    if mine && reactable && deletable_note(kind, &d2) {
                        let (w2, did, id) = (w.clone(), d2.id.clone(), n2.id.clone());
                        rows.push(MenuRow::action(
                            "note.delete",
                            "Delete",
                            "trash-2",
                            "Delete your comment, for everyone",
                            move |window, cx| {
                                let (did, id, origin) = (did.clone(), id.clone(), Origin::current(cx));
                                w2.update(cx, |v, cx| v.mr_delete_note(tab, number, did, id, origin, window, cx)).ok();
                            },
                        ));
                    }
                    if let Some(url) = link2.clone() {
                        rows.push(MenuRow::action(
                            "note.copyLink",
                            "Copy link",
                            "link",
                            format!("Copy {url}"),
                            move |_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                                crate::ui::toast::show("Copied the link", cx);
                            },
                        ));
                    }
                    let (w2, d3, body) = (w.clone(), d2.clone(), n2.body.clone());
                    rows.push(MenuRow::action(
                        "note.quote",
                        "Quote reply",
                        "quote",
                        "Quote this comment in a reply",
                        move |window, cx| {
                            let (d3, body) = (d3.clone(), body.clone());
                            w2.update(cx, |v, cx| v.mr_quote(tab, kind, number, &d3, &body, window, cx)).ok();
                        },
                    ));
                    menu::open_below(more2.clone(), rows, Default::default(), window, cx);
                }),
        ));
    let resolve = (first && d.resolvable).then(|| {
        let text = if d.resolved {
            format!(
                "Unresolve thread{}",
                d.resolved_by.as_ref().map_or(String::new(), |b| format!(" · resolved by {b}"))
            )
        } else {
            "Resolve thread".to_string()
        };
        let (did, resolved) = (d.id.clone(), d.resolved);
        tip(
            text,
            crate::ui::anchor(
                format!("mr-resolve:{}", d.id),
                div()
                    .id(ElementId::Name(format!("mr-resolve:{}", d.id).into()))
                    .flex()
                    .size(px(22.))
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::hover_row()))
                    .when(resolved, |d| d.bg(theme::mix(theme::green(), 0.16, transparent_black())))
                    .child(icon("circle-check", 15., if resolved { theme::green() } else { theme::text_secondary() }))
                    .on_click(
                        cx.listener(move |v, _, _, cx| v.mr_resolve(tab, number, did.clone(), !resolved, None, cx)),
                    ),
            ),
        )
    });
    let head = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_h(px(22.))
        .text_size(px(12.))
        .children(lead)
        .when(!first || avatar, |e| e.child(forge_avatar(&n.author, 18.)))
        .child(div().font_weight(FontWeight::BOLD).text_color(theme::text_selected()).child(n.author.name.clone()))
        .child(when_el)
        .child(div().flex_1())
        .child(actions)
        .children(resolve);
    let body: AnyElement = if editing {
        let field = this
            .tabs
            .iter()
            .find(|t| t.id == tab)
            .and_then(|t| t.mr_views.get(&number))
            .and_then(|u| u.note_edit.get(&n.id).cloned());
        match field {
            Some(f) => {
                let ready = !f.read(cx).text(cx).trim().is_empty() && f.read(cx).text(cx) != n.body;
                let busy = this
                    .tabs
                    .iter()
                    .find(|t| t.id == tab)
                    .and_then(|t| t.mr_views.get(&number))
                    .is_some_and(|u| u.note_busy.as_ref() == Some(&n.id));
                let (id1, id2, did) = (n.id.clone(), n.id.clone(), d.id.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(f)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(6.))
                            .child(crate::ui::anchor(
                                format!("{key}:cancel"),
                                mr_button(ElementId::Name(format!("{key}:cancel").into()), true)
                                    .child("Cancel")
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Some(ui) = v.mr_ui(tab, number) {
                                            ui.note_edit.remove(&id1);
                                        }
                                        cx.notify();
                                    })),
                            ))
                            .child(crate::ui::anchor(
                                format!("{key}:save"),
                                crate::forge::mrview::header::mr_primary(
                                    ElementId::Name(format!("{key}:save").into()),
                                    ready && !busy,
                                )
                                .child(if busy { "Saving…" } else { "Save" })
                                .when(ready && !busy, |e| {
                                    e.on_click(cx.listener(move |v, _, _, cx| {
                                        v.mr_save_note(tab, number, did.clone(), id2.clone(), cx)
                                    }))
                                }),
                            )),
                    )
                    .into_any_element()
            }
            None => div().into_any_element(),
        }
    } else {
        let text = signed_attachments(&n.body, n.body_html.as_deref());
        if text.len() > MR_BODY_MAX_BYTES {
            div().whitespace_normal().text_size(px(12.)).child(text).into_any_element()
        } else {
            let position = d.notes.iter().find_map(|x| x.position.clone());
            let base =
                crate::forge::review::apply::snippet_base(crate::forge::mrview::flavor_of(kind), position.as_ref());
            let heads = apply_heads(this, tab, kind, number, &text, base.as_ref(), position.as_ref(), &n.id, cx);
            match this.mr_body_on(tab, number, &n.id, &text, base, cx) {
                Some(view) => {
                    view.update(cx, |v, _| v.set_heads(heads));
                    div().flex().flex_col().child(view).into_any_element()
                }
                None => div().into_any_element(),
            }
        }
    };
    let pills = reaction_pills(tab, kind, number, d, n, cx);
    let picker = picker_here.then(|| reaction_picker(tab, kind, number, d, n, cx));
    div()
        .group(group)
        .relative()
        .flex()
        .flex_col()
        .min_w_0()
        .when(!(avatar || in_card), |e| e.px(px(12.)))
        .py(px(if first { 8. } else { 6. }))
        .when(!first, |e| e.border_t_1().border_color(theme::section_border()))
        .child(head)
        .children(where_)
        .child(div().mt(px(2.)).min_w_0().text_size(px(12.)).child(body))
        .children(pills)
        .children(picker)
        .into_any_element()
}

/// A reaction's glyph in the emoji font, as a browser's `❤️` goes by its variation selector: GPUI's fallback takes the first font
/// that has the character, a plain one here.
fn emoji_text(glyph: impl Into<SharedString>, cx: &App) -> Div {
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let installed =
        *INSTALLED.get_or_init(|| cx.text_system().all_font_names().iter().any(|f| f == "Noto Color Emoji"));
    div().when(installed, |d| d.font_family("Noto Color Emoji")).child(glyph.into())
}

fn reaction_pills(
    tab: u32,
    kind: ForgeKind,
    number: u64,
    d: &ForgeDiscussion,
    n: &ForgeNote,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    if n.reactions.is_empty() {
        return None;
    }
    let mut row = div().flex().flex_wrap().gap(px(4.)).mt(px(6.));
    for r in &n.reactions {
        let glyph = known_glyph(kind, &r.name)
            .map_or_else(|| crate::md::emoji::emojify(&format!(":{}:", r.name)), str::to_string);
        let (did, nid, name) = (d.id.clone(), n.id.clone(), r.name.clone());
        let pill = div()
            .id(ElementId::Name(format!("mr-pill:{}:{}", n.id, r.name).into()))
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(22.))
            .px(px(8.))
            .rounded(px(11.))
            .border_1()
            .border_color(if r.mine {
                theme::mix(theme::blue(), 0.6, transparent_black())
            } else {
                theme::section_border()
            })
            .bg(if r.mine { theme::mix(theme::blue(), 0.14, transparent_black()) } else { theme::panel_bg() })
            .text_size(px(12.))
            .text_color(theme::text_normal())
            .cursor_pointer()
            .hover(|d| d.border_color(theme::text_disabled()))
            .child(emoji_text(glyph, cx))
            .child(r.count.to_string())
            .on_click(cx.listener(move |v, _, _, cx| {
                v.mr_toggle_reaction(tab, number, did.clone(), nid.clone(), name.clone(), cx)
            }));
        let anchored = crate::ui::anchor(format!("mr-pill:{}:{}", n.id, r.name), pill);
        row = row.child(if r.users.is_empty() {
            anchored.into_any_element()
        } else {
            tip(format!("{} reacted with :{}:", r.users.join(", "), r.name), anchored).into_any_element()
        });
    }
    Some(row.into_any_element())
}

fn reaction_picker(
    tab: u32,
    kind: ForgeKind,
    number: u64,
    d: &ForgeDiscussion,
    n: &ForgeNote,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let set: &[(&str, &str)] = if kind == ForgeKind::GitLab { &GITLAB_COMMON } else { &GITHUB_REACTIONS };
    let smiley = smiley_key(&n.id);
    let mut grid = div().flex().flex_wrap().gap(px(2.)).w(px(8. * 28. + 7. * 2.));
    for (name, glyph) in set {
        let mine = n.reactions.iter().any(|r| r.name == *name && r.mine);
        let (did, nid, nm) = (d.id.clone(), n.id.clone(), name.to_string());
        grid = grid.child(crate::ui::anchor(
            format!("mr-pick:{name}"),
            div()
                .id(ElementId::Name(format!("mr-pick:{name}").into()))
                .flex()
                .size(px(28.))
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .text_size(px(16.))
                .cursor_pointer()
                .when(mine, |d| d.bg(theme::mix(theme::blue(), 0.18, transparent_black())))
                .hover(|d| d.bg(theme::control_bg()))
                .child(glyph.to_string())
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(ui) = v.mr_ui(tab, number) {
                        ui.reaction_picker = None;
                    }
                    v.mr_toggle_reaction(tab, number, did.clone(), nid.clone(), nm.clone(), cx);
                })),
        ));
    }
    let search = (kind == ForgeKind::GitLab).then(|| reaction_search(tab, kind, number, d, n, cx));
    let (query, hits) = search.as_ref().map_or((String::new(), Vec::new()), |(_, q, h)| (q.clone(), h.clone()));
    let search = search.map(|(el, ..)| el);
    let mut found = div().flex().flex_wrap().gap(px(2.)).w(px(8. * 28. + 7. * 2.));
    for (name, glyph) in hits.iter().take(24) {
        let mine = n.reactions.iter().any(|r| r.name == *name && r.mine);
        let (did, nid, nm) = (d.id.clone(), n.id.clone(), name.clone());
        found = found.child(crate::ui::anchor(
            format!("mr-pick:{name}"),
            div()
                .id(ElementId::Name(format!("mr-pick:{name}").into()))
                .flex()
                .size(px(28.))
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .when(mine, |e| e.bg(theme::selected_row()))
                .hover(|e| e.bg(theme::control_hover_bg()))
                .child(glyph.clone())
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(ui) = v.mr_ui(tab, number) {
                        ui.reaction_picker = None;
                    }
                    STATE_SEARCH.with_borrow_mut(|s| *s = None);
                    v.mr_toggle_reaction(tab, number, did.clone(), nid.clone(), nm.clone(), cx);
                })),
        ));
    }
    let searching = !query.is_empty();
    let no_hits = (searching && hits.is_empty()).then(|| {
        div()
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .child(format!("No emoji named \u{201c}{query}\u{201d}"))
    });
    deferred(
        div()
            .id("mr-reaction-picker")
            .occlude()
            .absolute()
            .right(px(12.))
            .top(px(32.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::section_border())
            .bg(theme::panel_bg())
            .shadow(crate::ui::shadow(theme::shadow_popup(), 4., 16.))
            .on_mouse_down_out(cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                // A press on the smiley that opened it is the smiley's: its click toggles it closed.
                if crate::ui::Ui::get(cx).anchor(&smiley).is_some_and(|b| b.contains(&e.position)) {
                    return;
                }
                if let Some(ui) = v.mr_ui(tab, number) {
                    ui.reaction_picker = None;
                }
                cx.notify();
            }))
            .children(search)
            .when(searching, |e| e.child(found))
            .when(!searching, |e| e.child(grid))
            .children(no_hits),
    )
    .with_priority(2)
    .into_any_element()
}

/// The open picker's search field, made the first time.
pub(super) fn picker_search(cx: &mut Context<GitVolt>) -> Entity<crate::ui::input::TextInput> {
    let existing = STATE_SEARCH.with_borrow(|s| s.clone());
    existing.unwrap_or_else(|| {
        let input = cx.new(|cx| crate::ui::input::TextInput::new(cx).placeholder("Search emoji").spell_check(true));
        cx.subscribe(&input, move |_, _, e: &crate::ui::input::InputEvent, cx| {
            if matches!(e, crate::ui::input::InputEvent::Changed) {
                cx.notify();
            }
        })
        .detach();
        STATE_SEARCH.with_borrow_mut(|s| *s = Some(input.clone()));
        input
    })
}

/// GitLab takes any emoji: a search of every name. The query and its hits come with the field that makes them.
fn reaction_search(
    tab: u32,
    _kind: ForgeKind,
    number: u64,
    _d: &ForgeDiscussion,
    _n: &ForgeNote,
    cx: &mut Context<GitVolt>,
) -> (AnyElement, String, Vec<(String, String)>) {
    let input = picker_search(cx);
    let _ = (tab, number);
    let q = input.read(cx).text().trim().trim_matches(':').to_lowercase();
    let hits = if q.is_empty() {
        Vec::new()
    } else {
        crate::md::complete::rank_emoji(&q, 24).into_iter().map(|h| (h.name, h.emoji)).collect()
    };
    let el = div()
        .px(px(8.))
        .py(px(4.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::wip_input_border())
        .bg(theme::wip_input_bg())
        .text_size(px(12.))
        .child(input)
        .into_any_element();
    (el, q, hits)
}

pub(crate) fn description(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    mr: &ForgeMr,
    detail: Option<&ForgeMrDetail>,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let _ = kind;
    let body: AnyElement = match detail {
        None => div().text_size(px(11.)).text_color(theme::text_secondary()).child("Loading…").into_any_element(),
        Some(d) if d.description.trim().is_empty() => {
            div().text_size(px(11.)).text_color(theme::text_secondary()).child("No description").into_any_element()
        }
        Some(d) => {
            let text = signed_attachments(&d.description, d.body_html.as_deref());
            if text.len() > MR_BODY_MAX_BYTES {
                div().text_size(px(12.)).child(text).into_any_element()
            } else {
                this.mr_body(tab, mr.number, "description", &text, cx)
                    .map_or(div().into_any_element(), |v| v.into_any_element())
            }
        }
    };
    let merge_above = matches!(
        mr.state,
        gitvolt_core::forge::types::MrState::Open
            | gitvolt_core::forge::types::MrState::Draft
            | gitvolt_core::forge::types::MrState::Merging
    );
    div()
        .id("mr-description")
        .flex()
        .flex_col()
        .gap(px(4.))
        .flex_none()
        .min_w_0()
        .text_size(px(12.))
        .when(!merge_above, |d| d.pt(px(8.)).border_t_1().border_color(theme::section_border()))
        .child(body)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn discussion_card(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    mr: &ForgeMr,
    d: &ForgeDiscussion,
    roll_resolved: bool,
    show_where: bool,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    let number = mr.number;
    let notes: Vec<&ForgeNote> = d.notes.iter().filter(|n| !n.system).collect();
    let first = *notes.first()?;
    let replies: Vec<&ForgeNote> = notes[1..].to_vec();
    let chosen = this
        .tabs
        .iter()
        .find(|t| t.id == tab)
        .and_then(|t| t.mr_views.get(&number))
        .and_then(|u| u.folds.get(&d.id).copied());
    let rolls = roll_resolved && d.resolved;
    let rolled = rolls && !chosen.unwrap_or(false);
    let open = replies.is_empty() || if rolls { !rolled } else { chosen.unwrap_or(!d.resolved) };
    let pos = d.notes.iter().find_map(|n| n.position.as_ref());
    // In a card at its line in the diff, the card is its frame.
    let card = || {
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_1()
            .when(show_where, |d| {
                d.rounded(px(8.)).border_1().border_color(theme::section_border()).bg(theme::panel_bg1())
            })
            .text_color(theme::text_normal())
    };
    let side_pad = if show_where { 12. } else { 0. };
    let did = d.id.clone();
    let set_fold = move |v: &mut GitVolt, on: bool, cx: &mut Context<GitVolt>| {
        if let Some(ui) = v.mr_ui(tab, number) {
            ui.folds.insert(did.clone(), on);
        }
        cx.notify();
    };
    let fold_a = set_fold.clone();
    let roll_btn = |unroll: bool, fold: FoldFn, cx: &mut Context<GitVolt>| {
        let id = format!("mr-roll:{}:{unroll}", d.id);
        crate::ui::anchor(
            format!("mr-roll:{}", d.id),
            div()
                .id(ElementId::Name(id.into()))
                .flex()
                .flex_none()
                .size(px(22.))
                .items_center()
                .justify_center()
                .ml(px(if unroll { -4. } else { 0. }))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::hover_row()))
                .child(icon(if unroll { "chevron-right" } else { "chevron-down" }, 14., theme::text_secondary()))
                .on_click(cx.listener(move |v, _, _, cx| {
                    cx.stop_propagation();
                    fold(v, unroll, cx);
                })),
        )
        .into_any_element()
    };
    if rolled {
        let lead = roll_btn(true, Box::new(fold_a.clone()), cx);
        let (m2, p2) = (mr.clone(), pos.cloned());
        let fold_b = fold_a.clone();
        let line = div()
            .flex()
            .flex_wrap()
            .flex_1()
            .min_w_0()
            .items_baseline()
            .gap_x(px(3.))
            .text_color(theme::text_secondary())
            .child(
                div().font_weight(FontWeight::BOLD).text_color(theme::text_selected()).child(first.author.name.clone()),
            )
            .child("started a thread")
            .when_some(pos.filter(|_| show_where), |e, p| {
                let text = note_where(p);
                e.child("on").child(
                    div()
                        .id(ElementId::Name(format!("mr-where:{}", d.id).into()))
                        .font_family(crate::app::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(theme::link())
                        .cursor_pointer()
                        .hover(|d| d.underline())
                        .child(text)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(p) = &p2 {
                                v.mr_open_note_file(tab, kind, &m2, p, cx);
                            }
                        })),
                )
            })
            .child(div().ml(px(6.)).child(when(this, first.created_at)));
        let resolved_at = d.resolved_at.map(|at| {
            rel_time(at, crate::format::relative_time(at, crate::format::now()), theme::text_secondary(), 11., this)
        });
        let resolved = div()
            .flex()
            .flex_wrap()
            .gap_x(px(3.))
            .pl(px(24.))
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .child("Resolved")
            .when_some(resolved_at, |e, w| e.child(w))
            .when_some(d.resolved_by.clone(), |e, b| {
                e.child("by").child(div().text_color(theme::text_normal()).child(b))
            });
        let mut c = card().child(
            div()
                .id(ElementId::Name(format!("mr-rolled:{}", d.id).into()))
                .flex()
                .flex_col()
                .px(px(12.))
                .py(px(8.))
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, _, cx| fold_b(v, true, cx)))
                .child(
                    div().flex().items_center().gap(px(6.)).min_h(px(22.)).text_size(px(12.)).child(lead).child(line),
                )
                .child(resolved),
        );
        if !replies.is_empty() {
            c = c.child(replies_row(this, &replies, false, Box::new(fold_a.clone()), &d.id, side_pad, cx));
        }
        return Some(c.into_any_element());
    }
    let lead = rolls.then(|| roll_btn(false, Box::new(fold_a.clone()), cx));
    let where_ = pos.filter(|_| show_where).map(|p| {
        let (m2, p2) = (mr.clone(), p.clone());
        let over = crate::forge::review::apply::suggests_over(crate::forge::mrview::flavor_of(kind), &first.body, p);
        div()
            .flex()
            .flex_col()
            .pt(px(2.))
            .child(
                div()
                    .id(ElementId::Name(format!("mr-where:{}", d.id).into()))
                    .font_family(crate::app::MONO_FONT)
                    .text_size(px(11.))
                    .text_color(theme::link())
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .child(note_where(p))
                    .on_click(cx.listener(move |v, _, _, cx| v.mr_open_note_file(tab, kind, &m2, &p2, cx))),
            )
            .when_some(p.snippet.clone().filter(|_| !over), |e, s| {
                e.child(
                    div()
                        .mt(px(6.))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(4.))
                        .bg(theme::app_bg())
                        .font_family(crate::app::MONO_FONT)
                        .text_size(px(11.))
                        .line_height(px(16.5))
                        .text_color(theme::text_secondary())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .children(
                            s.lines()
                                .map(|l| div().child(if l.is_empty() { " ".to_string() } else { l.to_string() }))
                                .collect::<Vec<_>>(),
                        ),
                )
            })
            .into_any_element()
    });
    let mut c =
        card().child(note_view(this, tab, kind, mr, d, first, true, !show_where, !show_where, lead, where_, cx));
    if !replies.is_empty() {
        c = c.child(replies_row(this, &replies, open, Box::new(fold_a.clone()), &d.id, side_pad, cx));
    }
    if open {
        let links = note_links(this, tab, kind);
        for n in d.notes.iter().filter(|n| n.id != first.id) {
            if n.system {
                let p = parse_system_note(&n.body, &mr.web_url);
                let parts = note_parts(&p.parts, &format!("mr-sys:{}", n.id), &links, cx);
                c = c.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .px(px(side_pad))
                        .py(px(4.))
                        .border_t_1()
                        .border_color(theme::section_border())
                        .text_size(px(12.))
                        .text_color(theme::text_secondary())
                        .min_w_0()
                        .child(node(p.kind))
                        .child(event_line(this, &n.author.name, parts, n.created_at).flex_1().min_w_0()),
                );
            } else {
                c = c.child(note_view(this, tab, kind, mr, d, n, false, false, !show_where, None, None, cx));
            }
        }
        // A discussion's own reply (GitLab: any; GitHub, Forgejo: review threads). It opens by itself when a draft waits in it.
        if kind == ForgeKind::GitLab || d.id.starts_with("thread-") {
            let has_draft =
                this.tabs.iter().find(|t| t.id == tab).and_then(|t| t.mr_views.get(&number)).is_some_and(|u| {
                    u.reply_open.contains(&d.id)
                        || u.replies.get(&d.id).is_some_and(|f| !f.read(cx).text(cx).is_empty())
                });
            let foot = div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.))
                .px(px(side_pad))
                .py(px(8.))
                .border_t_1()
                .border_color(theme::section_border());
            if has_draft {
                if let Some(field) = this.mr_field(tab, number, FieldKey::Reply(d.id.clone()), cx) {
                    c = c.child(foot.child(div().w_full().child(reply_box(
                        this,
                        tab,
                        kind,
                        number,
                        Some(d),
                        field,
                        Some(d.id.clone()),
                        cx,
                    ))));
                }
            } else {
                let did = d.id.clone();
                c = c.child(
                    foot.child(crate::ui::anchor(
                        format!("mr-reply-open:{}", d.id),
                        mr_button(ElementId::Name(format!("mr-reply-open:{}", d.id).into()), true)
                            .child(icon("corner-down-left", 12., theme::text_normal()))
                            .child("Reply")
                            .on_click(cx.listener(move |v, _, window, cx| {
                                if let Some(ui) = v.mr_ui(tab, number) {
                                    ui.reply_open.insert(did.clone());
                                }
                                if let Some(f) = v.mr_field(tab, number, FieldKey::Reply(did.clone()), cx) {
                                    f.update(cx, |f, cx| f.focus(window, cx));
                                }
                                cx.notify();
                            })),
                    )),
                );
            }
        }
    }
    Some(c.into_any_element())
}

#[allow(clippy::too_many_arguments)]
fn replies_row(
    this: &GitVolt,
    replies: &[&ForgeNote],
    open: bool,
    fold: FoldFn,
    id: &str,
    side_pad: f32,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let n = replies.len();
    let mut people: Vec<&gitvolt_core::forge::types::ForgeUser> = Vec::new();
    for r in replies {
        if !people.iter().any(|p| p.username == r.author.username) && people.len() < 3 {
            people.push(&r.author);
        }
    }
    let last = replies[n - 1];
    let toggle = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .py(px(2.))
        .text_color(theme::text_normal())
        .child(icon(if open { "chevron-down" } else { "chevron-right" }, 14., theme::text_normal()))
        .when(open, |d| d.child("Collapse replies"))
        .when(!open, |d| {
            d.child(
                div().flex().children(
                    people
                        .iter()
                        .enumerate()
                        .map(|(i, u)| div().when(i > 0, |d| d.ml(px(-6.))).child(forge_avatar(u, 18.))),
                ),
            )
            .child(format!("{n} {}", if n == 1 { "reply" } else { "replies" }))
        });
    div()
        .id(ElementId::Name(format!("mr-replies:{id}").into()))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(side_pad))
        .py(px(4.))
        .border_t_1()
        .border_color(theme::section_border())
        .text_size(px(12.))
        .text_color(theme::text_secondary())
        .cursor_pointer()
        .on_click(cx.listener(move |v, _, _, cx| fold(v, !open, cx)))
        .child(toggle)
        .when(!open, |d| {
            d.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(format!("Last reply by {}", last.author.name))
                    .child(when(this, last.created_at)),
            )
        })
        .into_any_element()
}

pub(crate) fn activity(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    mr: &ForgeMr,
    detail: Option<&ForgeMrDetail>,
    _window: &mut Window,
    cx: &mut Context<GitVolt>,
) -> AnyElement {
    let number = mr.number;
    let t = this.tabs.iter().find(|t| t.id == tab);
    let discussions = t.and_then(|t| t.forge.discussions.get(&number).cloned());
    let shown_tab = t.and_then(|t| t.mr_views.get(&number)).map_or(ActivityTab::Activity, |u| u.tab);
    let reviews =
        if kind == ForgeKind::GitLab { Vec::new() } else { detail.map_or(Vec::new(), |d| d.mr.review.reviews.clone()) };
    let entries = entries_of(discussions.as_deref().unwrap_or_default(), &reviews);
    let threads: Vec<&Entry> = entries.iter().filter(|e| matches!(e, Entry::Thread(_))).collect();
    let diffs: Vec<&Entry> = threads
        .iter()
        .filter(|e| matches!(e, Entry::Thread(d) if d.notes.iter().any(|n| n.position.is_some())))
        .copied()
        .collect();
    let counts = (threads.len(), diffs.len());
    let shown: Vec<Entry> = match shown_tab {
        ActivityTab::Activity => entries.clone(),
        ActivityTab::Comments => threads.iter().map(|e| (*e).clone()).collect(),
        ActivityTab::Diff => diffs.iter().map(|e| (*e).clone()).collect(),
    };
    let mut tabs = div().flex().gap(px(2.)).border_b_1().border_color(theme::section_border());
    for (id, label, count, name) in [
        (ActivityTab::Activity, "Activity", None, "activity"),
        (ActivityTab::Comments, "Comments", Some(counts.0), "comments"),
        (ActivityTab::Diff, "Diff notes", Some(counts.1), "diff"),
    ] {
        let on = shown_tab == id;
        tabs = tabs.child(crate::ui::anchor(
            format!("mr-tab:{name}"),
            div()
                .id(ElementId::Name(format!("mr-tab:{name}").into()))
                .flex()
                .items_center()
                .px(px(10.))
                .py(px(6.))
                .border_b_2()
                .border_color(if on { theme::blue() } else { transparent_black() })
                .text_size(px(12.))
                .text_color(if on { theme::text_selected() } else { theme::text_secondary() })
                .cursor_pointer()
                .hover(|d| d.text_color(theme::text_normal()))
                .child(label)
                .when_some(count, |d, c| {
                    d.child(
                        div()
                            .ml(px(4.))
                            .px(px(6.))
                            .rounded(px(8.))
                            .bg(theme::control_bg())
                            .text_size(px(11.))
                            .child(c.to_string()),
                    )
                })
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(ui) = v.mr_ui(tab, number) {
                        ui.tab = id;
                    }
                    cx.notify();
                })),
        ));
    }
    let mut timeline = div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(10.))
        .pl(px(26.))
        .child(div().absolute().left(px(10.)).top(px(6.)).bottom(px(6.)).w(px(2.)).bg(theme::section_border()));
    if discussions.is_none() {
        timeline = timeline.child(div().flex().justify_center().py(px(12.)).child(crate::commit_box::spinner(
            "mr-threads-spin",
            14.,
            theme::text_secondary(),
        )));
    } else if shown.is_empty() {
        timeline = timeline.child(
            div().text_size(px(11.)).text_color(theme::text_secondary()).child(if shown_tab == ActivityTab::Diff {
                "No diff notes"
            } else {
                "No comments yet"
            }),
        );
    }
    let links = note_links(this, tab, kind);
    for e in &shown {
        let ev = div().relative().min_w_0().text_size(px(12.)).text_color(theme::text_secondary());
        match e {
            Entry::System(n) => {
                let p = parse_system_note(&n.body, &mr.web_url);
                let parts = note_parts(&p.parts, &format!("mr-sys:{}", n.id), &links, cx);
                timeline = timeline.child(
                    ev.child(div().absolute().left(px(-26.)).top_0().child(node(p.kind))).child(event_line(
                        this,
                        &n.author.name,
                        parts,
                        n.created_at,
                    )),
                );
            }
            Entry::Review(r, at) => {
                let (k, text) = match r.state {
                    ReviewState::Approved => (SystemKind::Approved, "approved these changes"),
                    ReviewState::ChangesRequested => (SystemKind::Unapproved, "requested changes"),
                    _ => (SystemKind::Review, "reviewed"),
                };
                timeline =
                    timeline.child(ev.child(div().absolute().left(px(-26.)).top_0().child(node(k))).child(event_line(
                        this,
                        &r.user.name,
                        vec![div().child(text).into_any_element()],
                        *at,
                    )));
            }
            Entry::Thread(d) => {
                let Some(first) = d.notes.iter().find(|n| !n.system) else { continue };
                let author = first.author.clone();
                let Some(card) = discussion_card(this, tab, kind, mr, d, true, true, cx) else { continue };
                timeline = timeline.child(
                    ev.flex()
                        .child(
                            div().absolute().left(px(-26.)).top(px(9.)).child(
                                div()
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(theme::panel_bg())
                                    .child(forge_avatar(&author, 22.)),
                            ),
                        )
                        .child(card),
                );
            }
        }
    }
    div()
        .id("mr-activity")
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(10.))
        .min_w_0()
        .child(tabs)
        .child(timeline)
        .into_any_element()
}

/// A thread drawn at its line in the diff (`showWhere` off).
pub(crate) fn thread_in_diff(
    this: &mut GitVolt,
    tab: u32,
    kind: ForgeKind,
    mr: &ForgeMr,
    d: &ForgeDiscussion,
    cx: &mut Context<GitVolt>,
) -> Option<AnyElement> {
    discussion_card(this, tab, kind, mr, d, false, false, cx)
}
