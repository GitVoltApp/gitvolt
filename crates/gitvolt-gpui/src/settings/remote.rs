//! Settings › Remote repositories (native only: the web UI opens no remote repository): the opt-in's switch, which
//! downloads the agents before it turns on as the Open screen's "Download and enable" does, and the agents kept, with
//! their removal. The largest preview loaded by itself stays under Diffs and editors, with the other previews.

use super::frame::plain_action;
use super::pages::{Binding, Ctl, Def};
use crate::app::GitVolt;
use crate::theme;
use crate::ui::arm;
use gpui::prelude::*;
use gpui::*;
use serde_json::json;

pub(crate) const PAGE_SUMMARY: &str = "Opening repositories over SSH and in Docker or Podman containers, through \
                                       GitVolt's agent there. The largest preview loaded by itself is under Diffs \
                                       and editors.";

/// The page's summary: experimental for now (`optin::EXPERIMENTAL`).
pub(crate) fn page_summary() -> String {
    match crate::open::remote::optin::EXPERIMENTAL {
        true => format!("Experimental. {PAGE_SUMMARY}"),
        false => PAGE_SUMMARY.to_string(),
    }
}
pub(crate) const REMOVE: &str = "Remove downloaded agents";

pub(crate) fn defs() -> Vec<Def> {
    let d = |id, label, keywords, description: &str, control, binding| Def {
        id,
        label,
        page: "remote",
        group: "Remote repositories",
        keywords,
        description: description.to_string(),
        control,
        binding,
    };
    vec![
        d(
            "remoteRepositories",
            "Remote repositories",
            "remote ssh docker podman container agent download enable opt in",
            "Open repositories on other machines over SSH, or in Docker or Podman containers. Turning it on downloads \
             GitVolt's agents first (about 4 MB each); off, GitVolt downloads none, not even after an update.",
            Ctl::Switch,
            Binding::Computed {
                get: |this| json!(this.remote_enabled()),
                set: |this, v, cx| match v == true {
                    true => this.enable_remote(cx),
                    false => this.disable_remote(cx),
                },
                default: || json!(false),
            },
        ),
        d(
            "remoteAgents",
            "Downloaded agents",
            "remote agent gitvolt-agent download cache remove delete disk size version",
            "GitVolt's agent for each kind of machine, from the GitHub release of the agent version this app pins, \
             checked against the checksums built into the app. Removing them turns remote repositories off.",
            Ctl::Custom(agents_control),
            Binding::None,
        ),
    ]
}

/// What's kept: one line per agent (`gitvolt-agent-2.0.1-linux-x86_64.xz, 3.8 MB`), then where.
pub(crate) fn agent_lines(
    local: Option<&std::path::Path>,
    files: &[(String, u64)],
    dir: &std::path::Path,
) -> Vec<String> {
    if let Some(path) = local {
        return vec![format!("GITVOLT_AGENT_BINARY's build: {}", path.display())];
    }
    if files.is_empty() {
        return vec!["None downloaded".into()];
    }
    let mut out: Vec<String> =
        files.iter().map(|(name, size)| format!("{name}, {}", crate::format::format_bytes(Some(*size)))).collect();
    out.push(format!("In {}", dir.display()));
    out
}

/// The agents' lines, the download's progress or failure, and "Remove downloaded agents", armed in place.
fn agents_control(this: &mut GitVolt, _: &'static Def, window: &mut Window, cx: &mut Context<GitVolt>) -> AnyElement {
    let (busy, error) = (this.remote_optin.busy.clone(), this.remote_optin.error.clone());
    let (lines, any) = match this.api.agents() {
        Some(a) => {
            let files = a.downloads.downloaded();
            (agent_lines(a.local.as_deref(), &files, &a.downloads.version_dir()), !files.is_empty())
        }
        None => (vec!["None downloaded".into()], false),
    };
    let desc = |t: &str| crate::ui::right_aligned(t, 12., cx).text_color(theme::text_secondary());
    let mut col = div().flex().flex_col().items_end().gap(px(2.)).min_w_0().text_right();
    match &busy {
        Some(step) => col = col.child(desc(step)),
        None => col = col.children(lines.iter().map(|l| desc(l))),
    }
    if let Some(e) = &error {
        col = col.child(crate::ui::right_aligned(e, 12., cx).text_color(theme::stats_deleted_bright()));
    }
    let can_remove = busy.is_none() && (any || this.remote_enabled());
    let run = |_: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>| {
        let weak = cx.weak_entity();
        arm::request(
            arm::ArmRequest {
                body:
                    "Remote repositories turn off, and the agents GitVolt downloaded are deleted from this computer. \
                       Connections open now stay up."
                        .into(),
                ..arm::ArmRequest::danger(
                    "Click again to remove the agents and turn remote repositories off",
                    "Remove downloaded agents?",
                    "Remove",
                )
            },
            arm::Origin::control("setting:remoteAgents"),
            move |answer, _, cx| {
                if answer.ok {
                    weak.update(cx, |this, cx| this.remove_remote_agents(cx)).ok();
                }
            },
            window,
            cx,
        );
    };
    col.child(div().mt(px(4.)).child(crate::ui::anchor(
        "setting:remoteAgents",
        plain_action(this, "input-remoteAgents", REMOVE, can_remove, run, window, cx),
    )))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Agents;
    use crate::open::remote::tests::{Release, Scratch};
    use crate::settings::test_support::open_on;
    use gitvolt_core::updates::agent::{AgentDownloads, AgentPins};
    use std::path::Path;
    use std::prelude::v1::test;
    use std::sync::Arc;

    /// Experimental for now (`optin::EXPERIMENTAL`): the page's summary says so first.
    #[test]
    fn the_page_says_it_is_experimental() {
        assert!(page_summary().starts_with("Experimental. Opening repositories over SSH"), "{}", page_summary());
    }

    #[test]
    fn the_agents_say_what_is_kept_and_where() {
        let dir = Path::new("/home/ada/.local/share/gitvolt/remote-agent/2.1.0");
        let files = [("gitvolt-agent-2.1.0-linux-x86_64.xz".to_string(), 4_000_000)];
        assert_eq!(
            agent_lines(None, &files, dir),
            ["gitvolt-agent-2.1.0-linux-x86_64.xz, 3.8 MB", "In /home/ada/.local/share/gitvolt/remote-agent/2.1.0"]
        );
        assert_eq!(agent_lines(None, &[], dir), ["None downloaded"]);
        assert_eq!(
            agent_lines(Some(Path::new("/home/ada/agent")), &files, dir),
            ["GITVOLT_AGENT_BINARY's build: /home/ada/agent"]
        );
    }

    /// Remove downloaded agents arms in place, then deletes the kept agents and turns remote repositories off.
    #[gpui::test]
    fn remove_downloaded_agents_arms_then_deletes_and_turns_off(cx: &mut TestAppContext) {
        let scratch = Scratch::new("remove");
        let dir = scratch.path().join("remote-agent");
        std::fs::create_dir_all(dir.join("2.1.0")).unwrap();
        std::fs::write(dir.join("2.1.0").join("gitvolt-agent-2.1.0-linux-x86_64.xz"), b"a fictional agent").unwrap();
        let (window, mut cx, _rt) = open_on("remote", json!({ "remoteRepositories": true }), json!({}), cx);
        let downloads = Arc::new(AgentDownloads::new(
            Arc::new(Release::default()),
            "https://github.example",
            Some(AgentPins::from_sums("2.1.0", "")),
            dir.clone(),
        ));
        window
            .update(&mut cx, |v, _, cx| {
                v.api.set_agents(Agents { downloads: downloads.clone(), local: None });
                v.sync_remote_enabled();
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert!(downloads.enabled());
        let at = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor("setting:remoteAgents")).expect("the button");
        cx.simulate_click(at.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| arm::is_armed(cx)), "the first click arms it");
        assert!(dir.exists(), "nothing removed yet");
        cx.update(|_, cx| arm::age_for_test(cx));
        cx.simulate_click(at.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(!dir.exists(), "the second click removes them");
        assert!(!window.read_with(&cx, |v, _| v.remote_enabled()).unwrap());
        assert!(!downloads.enabled(), "and nothing downloads any more");
    }
}
