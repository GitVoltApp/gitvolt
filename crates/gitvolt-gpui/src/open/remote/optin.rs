//! Remote repositories are opt-in (docs/decisions/remote-agent.md): until they're turned on, the Open screen's Remote box
//! says what the feature is and what it implies, with one button, "Download and enable". It downloads GitVolt's agents
//! (both architectures', each checked against the SHA-256 the build carries), then turns the `remoteRepositories`
//! setting on and the form shows. Settings › Remote repositories has the same switch, the agents kept, and their
//! removal. Off, GitVolt downloads no agent: not for a connection, not after an update (`AgentDownloads::set_enabled`).

use super::super::view::{actions_row, error_text, heading, hint, open_btn, section_box, stop_of};
use crate::app::GitVolt;
use crate::theme;
use gitvolt_core::error::{GbError, GbErrorKind};
use gitvolt_core::updates::agent::AgentArch;
use gpui::prelude::*;
use gpui::*;
use serde_json::json;

/// Remote repositories are experimental for now: the Remote box's caption, the explanation's first line, Settings › Remote
/// repositories' summary and "Open remote repository…"'s tooltip say so. `false` takes every mark out (and the web UI's
/// `REMOTE_EXPERIMENTAL`, ui/src/open/remoteExperimental.ts).
pub(crate) const EXPERIMENTAL: bool = true;
/// The explanation's first line while [`EXPERIMENTAL`].
pub(crate) const EXPERIMENTAL_NOTE: &str =
    "Experimental: remote repositories are new and may change. Feedback is welcome in GitHub issues.";
/// The Remote box's caption (drawn uppercase).
pub(crate) const CAPTION: &str = if EXPERIMENTAL { "Remote · Experimental" } else { "Remote" };
/// "Open remote repository…"'s tooltip, in the command palette and the tab strip's menu.
pub(crate) const OPEN_TOOLTIP: &str = if EXPERIMENTAL {
    "Open a repository over SSH or in a Docker or Podman container (experimental)"
} else {
    "Open a repository over SSH or in a Docker or Podman container"
};
/// What the feature is: the explanation's first line after [`EXPERIMENTAL_NOTE`].
pub(crate) const WHAT: &str =
    "Open a repository on another machine over SSH, or inside a Docker or Podman container, from this app.";
/// How it works and what it implies, short and factual (PRIVACY.md and SECURITY.md say it at length).
pub(crate) const HOW: [&str; 5] = [
    "GitVolt downloads a small helper program, gitvolt-agent (about 4 MB for each of Linux x86_64 and ARM64), from \
     its GitHub release, and keeps it only if it matches the checksums built into the app.",
    "When you connect, it's copied to the machine's temporary folder and runs there as your user, over your SSH \
     connection (or docker exec, podman exec): no port is opened. It's removed when you disconnect, unless you keep it.",
    // On one line: `just parity-strings` finds the web UI's copy of it.
    "Your repository's files and git commands stay on that machine. Forge accounts and tokens stay on this computer, and are used for a remote repository only after you allow it.",
    "Actions that need local files, like Open in editor and the file manager, aren't available in remote tabs.",
    "The machine's SSH host key must already be known: connect once with ssh in a terminal.",
];
pub(crate) const ENABLE: &str = "Download and enable";
/// A build without the agents' SHA-256s (from source) has nothing to download.
pub(crate) const FROM_SOURCE: &str = "Builds from source don't include remote agents: set GITVOLT_AGENT_BINARY to a \
                                      local build of gitvolt-agent, and start GitVolt again.";
const NO_AGENTS: &str = "This build of GitVolt has no remote agent.";

/// "Download and enable" while it runs, and how it last ended.
#[derive(Default)]
pub(crate) struct OptIn {
    /// Downloading: what it's at.
    pub(crate) busy: Option<String>,
    pub(crate) error: Option<String>,
    task: Option<tokio::task::AbortHandle>,
    /// Each run's number: a cancelled one's progress and end are ignored.
    attempt: u64,
}

/// The download's step, as the box says it: the architecture, and what's come so far.
pub(crate) fn fetch_text(arch: AgentArch, received: u64) -> String {
    let name = match arch {
        AgentArch::X86_64 => "x86_64",
        AgentArch::Aarch64 => "ARM64",
    };
    match received {
        0 => format!("Downloading the {name} agent…"),
        n => format!("Downloading the {name} agent ({})…", crate::format::format_bytes(Some(n))),
    }
}

/// A failed download, as the box says it: what happened, and what to do about it.
pub(crate) fn fetch_error_text(e: &GbError) -> String {
    match e.kind {
        GbErrorKind::Network => format!(
            "{}. Check that this computer is online, and the proxy and certificates in Settings › Network.",
            e.message.trim_end_matches('.')
        ),
        _ => e.message.clone(),
    }
}

impl GitVolt {
    /// Remote repositories are on: the Remote box shows its form, and connections may download an agent.
    pub(crate) fn remote_enabled(&self) -> bool {
        self.settings["remoteRepositories"] == true
    }

    /// The setting, told to the downloads: off, they ask the network for nothing.
    pub(crate) fn sync_remote_enabled(&self) {
        if let Some(a) = self.api.agents() {
            a.downloads.set_enabled(self.remote_enabled());
        }
    }

    /// "Download and enable": both agents downloaded and checked, then the setting on. A local build
    /// (`GITVOLT_AGENT_BINARY`, in a build from source) needs no download.
    pub(crate) fn enable_remote(&mut self, cx: &mut Context<Self>) {
        if self.remote_optin.busy.is_some() {
            return;
        }
        self.remote_optin.error = None;
        let Some(agents) = self.api.agents() else {
            self.remote_optin.error = Some(NO_AGENTS.into());
            return cx.notify();
        };
        if agents.local.is_some() {
            return self.set_settings(|s| s["remoteRepositories"] = json!(true), cx);
        }
        if !agents.downloads.has_pins() {
            self.remote_optin.error = Some(FROM_SOURCE.into());
            return cx.notify();
        }
        let downloads = agents.downloads.clone();
        let o = &mut self.remote_optin;
        o.attempt += 1;
        let attempt = o.attempt;
        o.busy = Some(fetch_text(AgentArch::X86_64, 0));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(AgentArch, u64)>();
        let job = self.rt.spawn(async move {
            downloads
                .fetch(std::sync::Arc::new(move |arch, n| {
                    let _ = tx.send((arch, n));
                }))
                .await
        });
        self.remote_optin.task = Some(job.abort_handle());
        cx.notify();
        cx.spawn(async move |this, cx| {
            while let Some(mut step) = rx.recv().await {
                // Only the latest of what's come meanwhile: a fast download sends a step per chunk.
                while let Ok(next) = rx.try_recv() {
                    step = next;
                }
                if this.update(cx, |this, cx| this.remote_fetch_progress(attempt, step, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        // A test waits for the download here, as the form's connect does.
        #[cfg(test)]
        let job = std::future::ready(self.rt.block_on(job));
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| this.remote_fetched(attempt, result, cx)).ok();
        })
        .detach();
    }

    pub(crate) fn remote_fetch_progress(&mut self, attempt: u64, (arch, n): (AgentArch, u64), cx: &mut Context<Self>) {
        let o = &mut self.remote_optin;
        if o.attempt == attempt && o.busy.is_some() {
            o.busy = Some(fetch_text(arch, n));
            cx.notify();
        }
    }

    fn remote_fetched(
        &mut self,
        attempt: u64,
        result: Result<Result<Vec<gitvolt_core::updates::agent::AgentFile>, GbError>, tokio::task::JoinError>,
        cx: &mut Context<Self>,
    ) {
        let o = &mut self.remote_optin;
        if o.attempt != attempt {
            return;
        }
        o.busy = None;
        o.task = None;
        match result {
            Ok(Ok(_)) => self.set_settings(|s| s["remoteRepositories"] = json!(true), cx),
            Ok(Err(e)) => o.error = Some(fetch_error_text(&e)),
            // Cancelled.
            Err(_) => {}
        }
        cx.notify();
    }

    /// Cancel: the download stops; what it had finished stays, checked.
    pub(crate) fn cancel_enable_remote(&mut self, cx: &mut Context<Self>) {
        let o = &mut self.remote_optin;
        if let Some(task) = o.task.take() {
            task.abort();
        }
        o.busy = None;
        o.attempt += 1;
        cx.notify();
    }

    /// The switch off (Settings): the form gives way to the explanation; the agents stay until removed.
    pub(crate) fn disable_remote(&mut self, cx: &mut Context<Self>) {
        self.cancel_enable_remote(cx);
        self.set_settings(|s| s["remoteRepositories"] = json!(false), cx);
    }

    /// "Remove downloaded agents": the feature off, and every kept agent deleted. Connections open stay up.
    pub(crate) fn remove_remote_agents(&mut self, cx: &mut Context<Self>) {
        self.disable_remote(cx);
        self.remote_optin.error = None;
        let Some(downloads) = self.api.agents().map(|a| a.downloads.clone()) else { return };
        let job = self.rt.spawn(async move { downloads.remove_all().await });
        #[cfg(test)]
        let job = std::future::ready(self.rt.block_on(job));
        cx.spawn(async move |this, cx| {
            let failed = match job.await {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e.to_string()),
                Err(e) => Some(e.to_string()),
            };
            this.update(cx, |this, cx| {
                this.remote_optin.error = failed.map(|e| format!("Couldn't remove the downloaded agents: {e}"));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// The Remote box while remote repositories are off: what they are, what they imply, and "Download and enable", whose
/// progress takes the button's row (Cancel in its place), so nothing moves.
pub(crate) fn explanation(this: &mut GitVolt, id: u32, cx: &mut Context<GitVolt>) -> AnyElement {
    let weak = cx.weak_entity();
    let (busy, error) = (this.remote_optin.busy.clone(), this.remote_optin.error.clone());
    let Some(f) = this.remote_form_mut(id) else { return div().into_any_element() };
    let focus = f.stop("enable", cx);
    let bullets = HOW.iter().map(|line| {
        div().flex().flex_none().gap(px(6.)).child(hint("•").flex_none()).child(hint(*line).flex_1().min_w_0())
    });
    let w = weak.clone();
    let idle = busy.is_none();
    let button = open_btn("remote-enable", idle, true)
        .when(idle, |d| d.child(ENABLE).on_click(cx.listener(|this, _, _, cx| this.enable_remote(cx))))
        .when(!idle, |d| d.child("Cancel").on_click(cx.listener(|this, _, _, cx| this.cancel_enable_remote(cx))));
    let button = crate::ui::anchor(
        "remote-enable",
        stop_of(button, &focus, move |_, cx| {
            w.update(cx, |this, cx| {
                if this.remote_optin.busy.is_none() { this.enable_remote(cx) } else { this.cancel_enable_remote(cx) }
            })
            .ok();
        }),
    );
    let progress = busy.map(|step| {
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .child(crate::commit_box::spinner("remote-enable-spin", 14., theme::text_secondary()))
            .child(div().flex_1().min_w_0().truncate().child(step))
    });
    section_box("open-box-remote")
        .flex_none()
        .child(heading(CAPTION))
        .when(EXPERIMENTAL, |d| {
            d.child(div().flex_none().mb(px(4.)).text_color(theme::text_selected()).child(EXPERIMENTAL_NOTE))
        })
        .child(div().flex_none().mb(px(8.)).text_color(theme::text_selected()).child(WHAT))
        .child(div().flex().flex_col().flex_none().gap(px(4.)).mb(px(8.)).children(bullets))
        .children(error.map(error_text))
        .child(actions_row(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(8.))
                .children(progress)
                .child(div().flex().flex_1().justify_end().when(!idle, |d| d.flex_none()).child(button)),
        ))
        .into_any_element()
}
