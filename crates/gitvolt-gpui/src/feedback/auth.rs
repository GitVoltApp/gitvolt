//! The credential prompt (`ui/src/auth`): its dialog, one at a time, the answer and the SSH key's choice.

use crate::app::{GitVolt, icon};
use crate::theme;
use crate::ui::controls::{self, ButtonKind};
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::modal::{self, Modal};
use crate::write::call;
use gpui::prelude::*;
use gpui::*;
use serde_json::json;
use std::rc::Rc;

const AUTH_ID: &str = "auth-prompt";

impl GitVolt {
    /// A credential prompt came or went: its dialog follows, one at a time.
    pub(crate) fn sync_auth_modal(&mut self, cx: &mut Context<Self>) {
        let first = self.ops.prompts.first().cloned();
        let shown = self.auth_shown;
        if shown == first.as_ref().map(|p| p.prompt) {
            return;
        }
        self.auth_shown = first.as_ref().map(|p| p.prompt);
        // A remote agent's prompt says which machine asks: what it says is that machine's word.
        let host = first.as_ref().and_then(|p| self.api.prompt_host(p.prompt));
        let this = cx.weak_entity();
        self.with_window(cx, move |window, cx| {
            modal::close(AUTH_ID, window, cx);
            if let Some(p) = first {
                open_auth(p, host, this, window, cx);
            }
        });
    }
}

/// The credential prompt: one at a time; the credential helper decides whether anything is remembered. `host`: the
/// remote machine whose agent asks, said above its words.
fn open_auth(
    p: crate::ops::AuthPrompt,
    host: Option<String>,
    this: WeakEntity<GitVolt>,
    window: &mut Window,
    cx: &mut App,
) {
    let input = cx.new(|cx| TextInput::new(cx).secret(p.secret).claim_escape());
    let id = p.prompt;
    type Answer = Rc<dyn Fn(Option<String>, &mut App)>;
    let answer: Answer = {
        let this = this.clone();
        Rc::new(move |value, cx| {
            this.update(cx, |v, cx| v.answer_auth(id, value, cx)).ok();
        })
    };
    let submit = {
        let (input, answer) = (input.clone(), answer.clone());
        Rc::new(move |cx: &mut App| {
            let value = input.read(cx).text().to_string();
            answer(Some(value), cx);
        })
    };
    let sub = cx.subscribe(&input, {
        let (submit, answer) = (submit.clone(), answer.clone());
        move |_, e: &InputEvent, cx| match e {
            InputEvent::Submit { .. } => submit(cx),
            InputEvent::Escape => answer(None, cx),
            _ => {}
        }
    });
    let focus = input.read(cx).focus.clone();
    let text = p.text.trim().to_string();
    let ssh = p.ssh.clone();
    let on_close = answer.clone();
    let on_submit = submit.clone();
    let mut m = Modal::new(AUTH_ID, move |_, cx| {
        let _ = &cx;
        let (cancel, ok) = (answer.clone(), submit.clone());
        let use_ssh = this.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("key-round", 16., theme::text_selected()))
                    .child(modal::title("Authentication required")),
            )
            .when_some(host.clone(), |d, host| {
                d.child(
                    div()
                        .id("auth-host")
                        .mt(px(6.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_normal())
                        .child(asks(&host)),
                )
            })
            .child(div().mt(px(6.)).text_color(theme::text_secondary()).child(text.clone()))
            .when_some(ssh.clone(), |d, offer| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(6.))
                        .px(px(10.))
                        .py(px(8.))
                        .bg(theme::app_bg())
                        .border_1()
                        .border_color(theme::section_border())
                        .rounded(px(6.))
                        .child(
                            div()
                                .text_color(theme::text_secondary())
                                .child("This remote uses HTTPS, so git needs a username and password."),
                        )
                        .child(
                            controls::button(
                                "auth-ssh",
                                format!("Use SSH for {} instead", offer.remote),
                                ButtonKind::Plain,
                                true,
                            )
                            .on_click(move |_, _, cx| {
                                use_ssh.update(cx, |v, cx| v.choose_ssh(id, cx)).ok();
                            }),
                        )
                        .child(
                            div()
                                .font_family(crate::diff::view::FONT)
                                .text_size(px(11.))
                                .text_color(theme::text_secondary())
                                .child(offer.url),
                        ),
                )
            })
            .child(
                div()
                    .h(px(30.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .bg(theme::app_bg())
                    .border_1()
                    .border_color(theme::blue())
                    .rounded(px(4.))
                    .text_color(theme::text_selected())
                    .child(input.clone()),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::text_secondary())
                    .child("Remembering credentials is up to your git credential helper."),
            )
            .child(
                modal::actions_row()
                    .child(
                        controls::button("auth-cancel", "Cancel", ButtonKind::Plain, true)
                            .on_click(move |_, _, cx| cancel(None, cx)),
                    )
                    .child(
                        controls::button("auth-submit", "Submit", ButtonKind::Primary, true)
                            .on_click(move |_, _, cx| ok(cx)),
                    ),
            )
            .into_any_element()
    })
    .focus(focus)
    .submit(Rc::new(move |_, cx| on_submit(cx)))
    .on_close(move |_, cx| {
        // Esc or a press on the backdrop, while it's still waiting: the prompt's answered with nothing.
        on_close(None, cx);
    });
    m.keep.push(sub);
    modal::open(m, window, cx);
}

/// The line above a remote agent's prompt: which machine asks.
pub(crate) fn asks(host: &str) -> String {
    format!("{host} asks:")
}

impl GitVolt {
    fn answer_auth(&mut self, prompt: u64, answer: Option<String>, cx: &mut Context<Self>) {
        // The core's `authResolved` closes it; a token never appears anywhere else.
        if !self.ops.prompts.iter().any(|p| p.prompt == prompt) {
            return;
        }
        self.ops.prompts.retain(|p| p.prompt != prompt);
        self.sync_auth_modal(cx);
        let body = call("authAnswer", json!({ "prompt": prompt, "answer": answer }));
        if cfg!(test) {
            self.sent.borrow_mut().push(
                json!({ "method": "authAnswer", "prompt": prompt, "answered": body["params"]["answer"].is_string() }),
            );
            return;
        }
        self.fire(body, cx);
        cx.notify();
    }

    fn choose_ssh(&mut self, prompt: u64, cx: &mut Context<Self>) {
        self.ops.prompts.retain(|p| p.prompt != prompt);
        self.sync_auth_modal(cx);
        self.fire(call("authUseSsh", json!({ "prompt": prompt })), cx);
        cx.notify();
    }
}
