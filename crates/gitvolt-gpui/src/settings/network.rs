//! Settings › Network (web: `pages/network.tsx`): the certificates and proxy GitVolt's own requests use, per profile,
//! and git's own network config, read-only.

use super::frame::input_box;
use super::pages::{Binding, Ctl, Def};
use crate::app::GitVolt;
use crate::theme;
use crate::ui::arm;
use crate::ui::controls::{self, OnSelect};
use gitvolt_core::api::Request;
use gpui::prelude::*;
use gpui::*;
use serde_json::{Value, json};
use std::rc::Rc;

pub(crate) const PAGE_SUMMARY: &str =
    "The certificates and proxy GitVolt's own requests use. git keeps its own config.";
const PROXY_MODES: [(&str, &str); 3] =
    [("environment", "From the environment"), ("none", "None"), ("manual", "Manual")];
const MANUAL_ONLY: [&str; 3] = ["proxyUrl", "proxyPassword", "proxyBypass"];

pub(crate) fn defs() -> Vec<Def> {
    let d = |id, label, group, keywords, description: &str, control, binding| Def {
        id,
        label,
        page: "network",
        group,
        keywords,
        description: description.to_string(),
        control,
        binding,
    };
    vec![
        d(
            "systemCertificates",
            "Use the system's trusted certificates",
            "Certificates",
            "tls https certificate ca trust store root keychain windows certificate store linux bundle internal self-signed",
            &system_certificates_description(),
            Ctl::Switch,
            Binding::Profile("systemCertificates", || json!(true)),
        ),
        d(
            "extraCaFile",
            "Extra CA certificates",
            "Certificates",
            "tls ca certificate pem file internal self-signed root custom trust",
            "A PEM file with one or more CA certificates to trust as well, either way: your internal CA's.",
            Ctl::Custom(extra_ca),
            Binding::Profile("extraCaFile", || Value::Null),
        ),
        d(
            "proxyMode",
            "Proxy",
            "Proxy",
            "proxy http https socks socks5 environment https_proxy http_proxy all_proxy no_proxy corporate firewall",
            "For GitVolt's own requests. From the environment: HTTPS_PROXY, HTTP_PROXY, ALL_PROXY and NO_PROXY, as GitVolt was started with.",
            Ctl::Custom(proxy_mode),
            Binding::Profile("proxyMode", || json!("environment")),
        ),
        d(
            "proxyUrl",
            "Proxy URL",
            "Proxy",
            "proxy url host port http https socks4 socks5",
            "http, https, socks4, socks5 or socks5h. A password in it goes to the keyring.",
            Ctl::Custom(proxy_url),
            Binding::Profile("proxyUrl", || Value::Null),
        ),
        d(
            "proxyPassword",
            "Proxy password",
            "Proxy",
            "proxy password authentication credentials keyring basic",
            "Kept in the system keyring, never in GitVolt's settings files.",
            Ctl::Custom(proxy_password),
            Binding::None,
        ),
        d(
            "proxyBypass",
            "No proxy for",
            "Proxy",
            "no_proxy bypass exceptions direct hosts",
            "Hosts reached directly, comma-separated: a host or IP address (git.example.com, 10.0.0.5), .example.com for its subdomains, or * for all.",
            Ctl::Custom(proxy_bypass),
            Binding::Profile("proxyBypass", || Value::Null),
        ),
        d(
            "gitNetwork",
            "git's own network settings",
            "Git",
            "git http.proxy http.sslcainfo http.sslbackend schannel openssl push pull fetch clone certificate",
            "Read-only. Push, pull, fetch and clone run git, which uses its own config, not the settings above.",
            Ctl::Custom(git_network),
            Binding::None,
        ),
    ]
}

/// The two lines under the system-certificates switch; the bundled store's version and size are the build's
/// own (the web UI spells them out, and a test keeps both the same).
fn system_certificates_description() -> String {
    format!(
        "• On: GitVolt's own HTTPS (forge APIs, images, update checks) trusts what your system trusts: the Windows certificate store, the macOS Keychain, the Linux CA bundle, plus any extra CA below.\n• Off: only Mozilla's root store, bundled with GitVolt (webpki-roots {} of {}, {} certificates), plus any extra CA below.",
        gitvolt_forge::net::BUNDLED_ROOTS_VERSION,
        gitvolt_forge::net::BUNDLED_ROOTS_RELEASED,
        gitvolt_forge::net::bundled_roots_count()
    )
}

/// The manual proxy's rows show only with the manual proxy; a search finds them all the same.
pub(crate) fn on_its_page(this: &GitVolt, id: &str) -> bool {
    !MANUAL_ONLY.contains(&id) || this.profile["proxyMode"] == "manual"
}

/// `http://ada:secret@host` → `http://ada@host` and `secret`.
fn split_password(url: &str) -> (String, Option<String>) {
    gitvolt_core::network::split_password(url)
}

/// What the extra CA row says under its box: its error, or how many certificates it has.
pub(crate) fn extra_ca_note(status: Option<&Value>, file: &str) -> Option<(String, bool)> {
    let s = status.filter(|_| !file.is_empty())?;
    if let Some(e) = s["extraCaError"].as_str() {
        return Some((e.to_string(), true));
    }
    s["extraCaCount"]
        .as_u64()
        .map(|n| (if n == 1 { "Read: 1 certificate.".to_string() } else { format!("Read: {n} certificates.") }, false))
}

/// What the proxy row says under its choice, from the environment.
pub(crate) fn environment_note(status: Option<&Value>, mode: &str) -> Option<String> {
    let s = status.filter(|_| mode == "environment")?;
    Some(match s["environmentProxy"].as_str() {
        Some(p) => format!("Now: {p}"),
        None => "None set in GitVolt's environment.".to_string(),
    })
}

/// git's values, `key: value` (or "not set"), then where they come from.
pub(crate) fn git_lines(status: Option<&Value>, repo: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = status.and_then(|s| s["git"].as_array()).map_or(Vec::new(), |rows| {
        rows.iter()
            .map(|g| format!("{}: {}", g["key"].as_str().unwrap_or_default(), g["value"].as_str().unwrap_or("not set")))
            .collect()
    });
    let from = match repo {
        Some(r) => format!("From {r}'s git config"),
        None => "From your global git config".to_string(),
    };
    out.push(format!("{from}, with this profile's extra config applied. Change it there, not here."));
    out
}

fn note(text: String, error: bool) -> Div {
    div()
        .text_size(px(12.))
        .flex()
        .justify_end()
        .text_right()
        .text_color(if error { theme::status_deleted() } else { theme::text_secondary() })
        .child(text)
}

fn stack() -> Div {
    div().flex().flex_col().items_stretch().gap(px(4.)).flex_1().min_w_0()
}

fn text_of(this: &GitVolt, key: &str) -> String {
    this.profile[key].as_str().unwrap_or_default().to_string()
}

fn extra_ca(this: &mut GitVolt, _: &'static Def, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    this.read_network_status(cx);
    let value = text_of(this, "extraCaFile");
    let input = this.settings_field(
        "extraCaFile",
        &value,
        &crate::os_path::example_path("internal-ca.pem"),
        Rc::new(|v, text, cx| {
            let t = text.trim().to_string();
            if t != text_of(v, "extraCaFile") {
                v.update_profile(move |p| p["extraCaFile"] = if t.is_empty() { Value::Null } else { json!(t) }, cx);
            }
        }),
        None,
        window,
        cx,
    );
    let shown = extra_ca_note(this.settings_ui.network.as_ref(), &value);
    let invalid = shown.as_ref().is_some_and(|n| n.1);
    stack()
        .child(input_box("input-extraCaFile", input, invalid, window, cx))
        .children(shown.map(|(t, e)| note(t, e)))
        .into_any_element()
}

fn proxy_mode(this: &mut GitVolt, def: &'static Def, _: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    this.read_network_status(cx);
    let mode = this.profile["proxyMode"].as_str().unwrap_or("environment").to_string();
    let options: Vec<(String, SharedString, Option<SharedString>)> =
        PROXY_MODES.iter().map(|(v, l)| ((*v).to_string(), (*l).into(), None)).collect();
    let weak = cx.weak_entity();
    let on_change: OnSelect<String> = Rc::new(move |v, _, cx| {
        let v = v.clone();
        weak.update(cx, |this, cx| super::frame::set_bound(this, &def.binding, json!(v), cx)).ok();
    });
    let shown = environment_note(this.settings_ui.network.as_ref(), &mode);
    stack()
        .child(div().flex().justify_end().child(div().flex().flex_none().w(px(240.)).child(controls::select(
            "setting:proxyMode",
            mode,
            Rc::new(options),
            None,
            on_change,
            cx,
        ))))
        .children(shown.map(|t| note(t, false)))
        .into_any_element()
}

fn proxy_url(this: &mut GitVolt, _: &'static Def, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    this.read_network_status(cx);
    let value = text_of(this, "proxyUrl");
    let input = this.settings_field(
        "proxyUrl",
        &value,
        "http://proxy.example.com:3128",
        Rc::new(|v, text, cx| v.commit_proxy_url(text, cx)),
        None,
        window,
        cx,
    );
    let error = this
        .settings_ui
        .network_errors
        .get("proxyUrl")
        .cloned()
        .or_else(|| this.settings_ui.network.as_ref().and_then(|s| s["proxyError"].as_str().map(str::to_string)));
    stack()
        .child(input_box("input-proxyUrl", input, error.is_some(), window, cx))
        .children(error.map(|e| note(e, true)))
        .into_any_element()
}

/// The field never shows the saved password: it's empty, its placeholder says one is saved.
fn proxy_password(this: &mut GitVolt, _: &'static Def, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let saved = !this.profile["proxyPassword"].is_null();
    let placeholder = if saved { "Saved: type a new one to replace it" } else { "None" };
    let input = this.settings_field(
        "proxyPassword",
        "",
        placeholder,
        Rc::new(|v, text, cx| {
            if !text.is_empty() {
                v.set_proxy_password(Some(text.to_string()), cx);
            }
        }),
        None,
        window,
        cx,
    );
    input.update(cx, |i, _| {
        i.set_secret(true);
        i.set_placeholder(placeholder);
    });
    let error = this.settings_ui.network_errors.get("proxyPassword").cloned();
    let mut row = div().flex().gap(px(8.)).child(input_box("input-proxyPassword", input, error.is_some(), window, cx));
    if saved {
        let run = |_: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>| {
            let weak = cx.weak_entity();
            let req = arm::ArmRequest {
                body: "It's deleted from the keyring. The proxy may then refuse GitVolt's requests.".into(),
                ..arm::ArmRequest::danger(
                    "Click again to remove the password",
                    "Remove the proxy password?",
                    "Remove password",
                )
            };
            arm::request(
                req,
                arm::Origin::control("setting:proxyPassword:remove"),
                move |answer, _, cx| {
                    if answer.ok {
                        weak.update(cx, |v, cx| v.set_proxy_password(None, cx)).ok();
                    }
                },
                window,
                cx,
            );
        };
        row = row.child(crate::ui::anchor(
            "setting:proxyPassword:remove",
            super::frame::plain_action(this, "proxyPassword-remove", "Remove", true, run, window, cx)
                .text_color(theme::status_deleted()),
        ));
    }
    stack().child(row).children(error.map(|e| note(e, true))).into_any_element()
}

fn proxy_bypass(this: &mut GitVolt, _: &'static Def, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let value = text_of(this, "proxyBypass");
    let input = this.settings_field(
        "proxyBypass",
        &value,
        "localhost, .internal.example.com",
        Rc::new(|v, text, cx| {
            let t = text.trim().to_string();
            if t != text_of(v, "proxyBypass") {
                v.update_profile(move |p| p["proxyBypass"] = if t.is_empty() { Value::Null } else { json!(t) }, cx);
            }
        }),
        None,
        window,
        cx,
    );
    this.read_network_status(cx);
    let error = this.settings_ui.network.as_ref().and_then(|s| s["bypassError"].as_str().map(str::to_string));
    stack()
        .child(input_box("input-proxyBypass", input, error.is_some(), window, cx))
        .children(error.map(|e| note(e, true)))
        .into_any_element()
}

fn git_network(this: &mut GitVolt, _: &'static Def, _: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    this.read_network_status(cx);
    let repo = this.tabs.get(this.active).filter(|t| !t.is_open_tab()).map(|t| t.name.to_string());
    let lines = git_lines(this.settings_ui.network.as_ref(), repo.as_deref());
    let mut col = div().flex().flex_col().items_end().min_w_0().text_right();
    for l in lines {
        col = col.child(crate::ui::right_aligned(&l, 12., cx).text_color(theme::text_secondary()));
    }
    col.into_any_element()
}

impl GitVolt {
    /// On showing the page, and when the tab, the window focus or a setting the status reads changes (web:
    /// `useNetworkStatus`).
    pub(crate) fn read_network_status(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let tab = self.tabs.get(self.active).filter(|t| !t.is_open_tab());
        let (repo, worktree) = (tab.map(|t| t.id), tab.map(|t| t.worktree.clone()));
        let p = &self.profile;
        let key = json!([
            repo,
            worktree,
            p["id"],
            p["extraGitconfig"],
            p["extraCaFile"],
            p["proxyMode"],
            p["proxyUrl"],
            p["proxyBypass"]
        ])
        .to_string();
        if self.settings_ui.network_for.as_ref() == Some(&key) {
            return;
        }
        self.settings_ui.network_for = Some(key);
        let api = self.api.clone();
        let read = self.rt.spawn(async move {
            api.dispatch(Request::NetworkStatus { repo: repo.map(crate::app::core_repo), worktree }).await
        });
        cx.spawn(async move |this, cx| {
            let answer = read.await;
            this.update(cx, |v, cx| {
                if let Ok(Ok(s)) = answer {
                    v.settings_ui.network = Some(s);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The window came to the front: git's config may have changed meanwhile.
    pub(crate) fn network_on_focus(&mut self) {
        self.settings_ui.network_for = None;
    }

    /// The proxy URL's box: a password typed in it goes to the token store first, and only the rest is kept.
    pub(crate) fn commit_proxy_url(&mut self, text: &str, cx: &mut Context<Self>) {
        self.settings_ui.network_errors.remove("proxyUrl");
        let (bare, password) = split_password(text.trim());
        if password.is_some() {
            // The box shows what's kept, never the password.
            if let Some(f) = self.settings_ui.fields.get_mut("proxyUrl") {
                f.input.clone().update(cx, |i, cx| i.set_text(&bare, cx));
            }
            self.send_proxy_password(password, "proxyUrl", Some(bare), cx);
        } else if bare != text_of(self, "proxyUrl") {
            self.update_profile(move |p| p["proxyUrl"] = if bare.is_empty() { Value::Null } else { json!(bare) }, cx);
        }
        cx.notify();
    }

    /// The password field's Enter or blur (`Some`), or Remove (`None`): the field empties at once.
    pub(crate) fn set_proxy_password(&mut self, password: Option<String>, cx: &mut Context<Self>) {
        if let Some(f) = self.settings_ui.fields.get_mut("proxyPassword") {
            f.input.clone().update(cx, |i, cx| i.set_text("", cx));
        }
        self.send_proxy_password(password, "proxyPassword", None, cx);
    }

    /// Sends it to the core; its answer is where it went (`proxy_password_answered`). `then_url`: the URL to keep once
    /// it's stored.
    fn send_proxy_password(
        &mut self,
        password: Option<String>,
        row: &'static str,
        then_url: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.settings_ui.network_errors.remove(row);
        let api = self.api.clone();
        let password = password.map(gitvolt_core::redact::Secret::new);
        let sent = self.rt.spawn(async move { api.dispatch(Request::SetProxyPassword { password }).await });
        cx.spawn(async move |this, cx| {
            let answer = match sent.await {
                Ok(r) => r.map_err(|e| e.message),
                Err(e) => Err(e.to_string()),
            };
            this.update(cx, |v, cx| v.proxy_password_answered(answer, row, then_url, cx)).ok();
        })
        .detach();
    }

    pub(crate) fn proxy_password_answered(
        &mut self,
        answer: Result<Value, String>,
        row: &'static str,
        then_url: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(storage) => {
                self.update_profile(
                    move |p| {
                        p["proxyPassword"] = storage;
                        if let Some(url) = then_url {
                            p["proxyUrl"] = if url.is_empty() { Value::Null } else { json!(url) };
                        }
                    },
                    cx,
                );
            }
            Err(e) => {
                self.settings_ui.network_errors.insert(row, e);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::test_support::{field, open_on};
    use std::prelude::v1::test;

    #[test]
    fn the_system_certificates_text_is_two_bullets_and_the_web_uis_the_same() {
        let text = system_certificates_description();
        assert_eq!(text.lines().count(), 2);
        assert!(text.lines().all(|l| l.starts_with("• ")));
        assert!(text.contains(&format!(
            "webpki-roots {} of {}, ",
            gitvolt_forge::net::BUNDLED_ROOTS_VERSION,
            gitvolt_forge::net::BUNDLED_ROOTS_RELEASED
        )));
        let web = include_str!("../../../../ui/src/settings/pages/network.tsx");
        assert!(web.contains(&text.replace('\n', "\\n")), "the web UI's text differs");
    }

    #[test]
    fn the_notes_say_what_the_status_found() {
        let s = json!({ "extraCaError": null, "extraCaCount": 2, "environmentProxy": "HTTPS_PROXY: http://***@proxy.example.com:3128", "git": [{ "key": "http.proxy", "value": null }, { "key": "http.sslCAInfo", "value": "/etc/ssl/internal-ca.pem" }] });
        assert_eq!(extra_ca_note(Some(&s), "/ca.pem"), Some(("Read: 2 certificates.".into(), false)));
        assert_eq!(extra_ca_note(Some(&s), ""), None, "no file, no note");
        let bad =
            json!({ "extraCaError": "/ca.pem has no certificate (a PEM file's -----BEGIN CERTIFICATE----- blocks)" });
        assert!(extra_ca_note(Some(&bad), "/ca.pem").unwrap().1);
        assert_eq!(
            environment_note(Some(&s), "environment").as_deref(),
            Some("Now: HTTPS_PROXY: http://***@proxy.example.com:3128")
        );
        assert_eq!(environment_note(Some(&s), "manual"), None);
        assert_eq!(
            environment_note(Some(&json!({ "environmentProxy": null })), "environment").as_deref(),
            Some("None set in GitVolt's environment.")
        );
        assert_eq!(
            git_lines(Some(&s), Some("orbital")),
            [
                "http.proxy: not set",
                "http.sslCAInfo: /etc/ssl/internal-ca.pem",
                "From orbital's git config, with this profile's extra config applied. Change it there, not here."
            ]
        );
    }

    #[gpui::test]
    fn the_manual_proxys_rows_show_only_with_the_manual_proxy(cx: &mut TestAppContext) {
        let (window, mut cx, _rt) =
            open_on("network", json!({}), json!({ "name": "Work", "proxyMode": "environment" }), cx);
        let shown = |cx: &mut VisualTestContext| {
            window.read_with(cx, |v, _| MANUAL_ONLY.iter().filter(|id| on_its_page(v, id)).count()).unwrap()
        };
        assert_eq!(shown(&mut cx), 0);
        assert!(window.read_with(&cx, |v, _| on_its_page(v, "systemCertificates")).unwrap());
        window.update(&mut cx, |v, _, _| v.profile["proxyMode"] = json!("manual")).unwrap();
        assert_eq!(shown(&mut cx), 3);
    }

    #[gpui::test]
    fn a_password_typed_into_the_url_never_stays_in_it_and_the_password_field_never_shows_one(cx: &mut TestAppContext) {
        // Enter sends the password to the core on the tokio runtime, whose thread wakes the task waiting for the answer:
        // GPUI's test scheduler fails a test for that unless it's allowed.
        cx.executor().allow_parking();
        let profile = json!({ "name": "Work", "proxyMode": "manual", "proxyUrl": null, "proxyPassword": "keyring" });
        let (window, mut cx, _rt) = open_on("network", json!({}), profile, cx);
        let url = field(&window, "proxyUrl", &mut cx);
        window.update(&mut cx, |v, _, cx| v.commit_proxy_url("http://ada:FAKE-pw@proxy.example.com:3128", cx)).unwrap();
        assert_eq!(url.read_with(&cx, |i, _| i.text().to_string()), "http://ada@proxy.example.com:3128");
        // Kept once the core stored the password.
        window
            .update(&mut cx, |v, _, cx| {
                v.proxy_password_answered(
                    Ok(json!("keyring")),
                    "proxyUrl",
                    Some("http://ada@proxy.example.com:3128".into()),
                    cx,
                )
            })
            .unwrap();
        let p = window.read_with(&cx, |v, _| v.profile.clone()).unwrap();
        assert_eq!(p["proxyUrl"], "http://ada@proxy.example.com:3128");
        window.update(&mut cx, |v, _, cx| v.commit_proxy_url("http://ada:FAKE/pw@proxy.example.com:3128", cx)).unwrap();
        assert_eq!(
            url.read_with(&cx, |i, _| i.text().to_string()),
            "http://ada@proxy.example.com:3128",
            "a / in it too"
        );
        assert!(!p.to_string().contains("FAKE-pw"));

        let pw = field(&window, "proxyPassword", &mut cx);
        assert_eq!(pw.read_with(&cx, |i, _| i.text().to_string()), "", "a saved password isn't shown");
        window.update(&mut cx, |_, window, cx| window.focus(&pw.read(cx).focus.clone(), cx)).unwrap();
        cx.simulate_input("FAKE-new-pw");
        cx.simulate_keystrokes("enter");
        assert_eq!(pw.read_with(&cx, |i, _| i.text().to_string()), "", "the field empties once sent");
        window
            .update(&mut cx, |v, _, cx| {
                v.proxy_password_answered(
                    Err("GitVolt can't send a proxy password with @, /, ?, #, % or a space in it".into()),
                    "proxyPassword",
                    None,
                    cx,
                )
            })
            .unwrap();
        let errors = window.read_with(&cx, |v, _| v.settings_ui.network_errors.clone()).unwrap();
        assert!(errors["proxyPassword"].starts_with("GitVolt can't send a proxy password"));
        window
            .update(&mut cx, |v, _, cx| v.proxy_password_answered(Ok(Value::Null), "proxyPassword", None, cx))
            .unwrap();
        assert_eq!(window.read_with(&cx, |v, _| v.profile["proxyPassword"].clone()).unwrap(), Value::Null);
    }
}
