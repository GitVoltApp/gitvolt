// Remote repositories are experimental for now: the Remote box's caption, its explanation's first line and "Open
// remote repository…"'s tooltip say so. `false` takes every mark out, as the desktop app's `optin::EXPERIMENTAL`
// (crates/gitvolt-gpui/src/open/remote/optin.rs), which a test there keeps in step with this file.
export const REMOTE_EXPERIMENTAL = true;
// Whether the agent the app pins (packaging/agent.json) has Windows builds, and so Windows machines can be remotes: `true`
// with the first pin that does (a Rust test compares the two).
export const REMOTE_WINDOWS = false;
export const REMOTE_EXPERIMENTAL_NOTE = 'Experimental: remote repositories are new and may change. Feedback is welcome in GitHub issues.';
export const REMOTE_CAPTION = REMOTE_EXPERIMENTAL ? 'Remote · Experimental' : 'Remote';
const OPEN_REMOTE = 'Open a repository over SSH or in a Docker or Podman container';
export const OPEN_REMOTE_TOOLTIP = REMOTE_EXPERIMENTAL ? `${OPEN_REMOTE} (experimental)` : OPEN_REMOTE;
