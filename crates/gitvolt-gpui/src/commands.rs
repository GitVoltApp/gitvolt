//! The one table of the app's actions (`ui/src/app/actions.ts`, `coreActions.ts` and each feature's
//! registrations): id, label, group, icon, tooltip, shortcuts, when it's usable and what it runs. The
//! hamburger menu, the shortcuts, the toolbar and the palette's actions all read it; the Keyboard
//! Shortcuts panel will too. A command with no `run` isn't ported yet: its menu rows stay, disabled.
//!
//! To add one: a row in `all_on()`. Shortcuts are named as the web UI names them, `Mod` for Ctrl (Cmd on
//! macOS). The chords here go through `dispatch`; bare keys (arrows, Esc) stay GPUI bindings.

use crate::app::GitVolt;
use crate::open_in::folder::FolderTarget;
use crate::ui::menu::{self, MenuRow};
use crate::ui::toast;
use gpui::*;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    File,
    Edit,
    View,
    Repository,
    Help,
}

type Run = fn(&mut GitVolt, &mut Window, &mut Context<GitVolt>);
type When = fn(&GitVolt, &App) -> bool;

#[derive(Clone)]
pub(crate) struct Command {
    pub(crate) id: &'static str,
    pub(crate) label: SharedString,
    pub(crate) group: Group,
    icon: &'static str,
    tooltip: SharedString,
    /// `Mod+Shift+T`; the first is what menus show.
    pub(crate) shortcuts: Vec<String>,
    when: Option<When>,
    /// Its label as things are now, where it changes (`get label()`).
    label_now: Option<fn(&GitVolt) -> SharedString>,
    /// Left out of the hamburger, still in the palette and on its keys.
    menu: bool,
    /// Its keys are the field's while one has the keyboard (Ctrl+V).
    yields_to_typing: bool,
    /// And a read-only editor's (`isTypingOrEditor`): a write on a chord that's also an editor key (Ctrl+Shift+K deletes
    /// lines) isn't run from a hand used to it.
    yields_to_editor: bool,
    /// A held chord's repeats run it again (`Action.repeats`).
    pub(crate) repeats: bool,
    pub(crate) run: Option<Run>,
}

impl Command {
    fn new(
        id: &'static str,
        label: impl Into<SharedString>,
        group: Group,
        icon: &'static str,
        tooltip: impl Into<SharedString>,
        shortcuts: &[&str],
    ) -> Self {
        Self {
            id,
            label: label.into(),
            group,
            icon,
            tooltip: tooltip.into(),
            shortcuts: shortcuts.iter().map(|s| s.to_string()).collect(),
            when: None,
            label_now: None,
            menu: true,
            yields_to_typing: false,
            yields_to_editor: false,
            repeats: true,
            run: None,
        }
    }

    fn when(mut self, when: When) -> Self {
        self.when = Some(when);
        self
    }

    fn label_now(mut self, label: fn(&GitVolt) -> SharedString) -> Self {
        self.label_now = Some(label);
        self
    }

    /// The label the palette and the actions log show now.
    pub(crate) fn label_for(&self, v: &GitVolt) -> SharedString {
        self.label_now.map_or_else(|| self.label.clone(), |l| l(v))
    }

    fn run(mut self, run: Run) -> Self {
        self.run = Some(run);
        self
    }

    fn hidden(mut self) -> Self {
        self.menu = false;
        self
    }

    fn yields(mut self) -> Self {
        self.yields_to_typing = true;
        self
    }

    fn once(mut self) -> Self {
        self.repeats = false;
        self
    }

    fn yields_to_editor(mut self) -> Self {
        self.yields_to_typing = true;
        self.yields_to_editor = true;
        self
    }

    pub(crate) fn usable(&self, v: &GitVolt, cx: &App) -> bool {
        self.run.is_some() && self.when.is_none_or(|w| w(v, cx))
    }

    /// The first chord, as menus show it.
    pub(crate) fn chord(&self) -> Option<SharedString> {
        self.shortcuts.first().map(|s| display_chord(s).into())
    }

    /// `tooltip (chord)`, as a toolbar button's.
    pub(crate) fn full_tooltip(&self) -> SharedString {
        match self.chord() {
            Some(c) => format!("{} ({c})", self.tooltip).into(),
            None => self.tooltip.clone(),
        }
    }
}

/// `Mod` for the platform's primary modifier, Cmd on macOS and Ctrl elsewhere (web: `resolveChord`). A chord written with `Ctrl` stays
/// Ctrl on a Mac too: Ctrl+Tab, where the Mac convention keeps it.
pub(crate) fn resolve_chord(chord: &str) -> String {
    resolve_on(chord, cfg!(target_os = "macos"))
}

/// A chord by its Linux names, as the CEF panel's exported list has them.
#[cfg(test)]
pub(crate) fn resolve_on_linux(chord: &str) -> String {
    resolve_on(chord, false)
}

/// The commands with their Linux keys, for the same list.
#[cfg(test)]
pub(crate) fn table_on_linux() -> Vec<Command> {
    all_on(false)
}

fn resolve_on(chord: &str, mac: bool) -> String {
    match chord.strip_prefix("Mod+") {
        Some(rest) => format!("{}+{rest}", if mac { "Cmd" } else { "Ctrl" }),
        None => chord.to_string(),
    }
}

/// A chord's keys, `["Ctrl", "Shift", "N"]`, or on macOS the glyphs in Apple's order (⌃⌥⇧⌘), `["⇧", "⌘", "N"]` (web:
/// `chordKeycaps`).
fn chord_keycaps(chord: &str) -> Vec<String> {
    keycaps_on(chord, cfg!(target_os = "macos"))
}

fn keycaps_on(chord: &str, mac: bool) -> Vec<String> {
    const MAC_MODIFIERS: [(&str, &str); 4] = [("Ctrl", "⌃"), ("Alt", "⌥"), ("Shift", "⇧"), ("Cmd", "⌘")];
    let keys = crate::ui::controls::split_chord(&resolve_on(chord, mac));
    let Some((key, mods)) = keys.split_last().filter(|_| mac) else { return keys };
    if !mods.iter().all(|m| MAC_MODIFIERS.iter().any(|(name, _)| name == m)) {
        return keys;
    }
    let key = match key.as_str() {
        "Up" => "↑",
        "Down" => "↓",
        "Left" => "←",
        "Right" => "→",
        k => k,
    };
    MAC_MODIFIERS
        .iter()
        .filter(|(name, _)| mods.iter().any(|m| m == name))
        .map(|(_, glyph)| *glyph)
        .chain([key])
        .map(str::to_string)
        .collect()
}

/// A chord as menus, tooltips and the palette show it: `Ctrl+Shift+N`, or `⇧⌘N` on macOS (web: `displayChord`).
pub(crate) fn display_chord(chord: &str) -> String {
    let caps = chord_keycaps(chord);
    if cfg!(target_os = "macos") { caps.concat() } else { caps.join("+") }
}

/// The name a key press goes by; `None` for a bare key (web: `comboOf`).
pub(crate) fn combo_of(k: &Keystroke) -> Option<String> {
    combo_on(k, cfg!(target_os = "macos"))
}

fn combo_on(k: &Keystroke, mac: bool) -> Option<String> {
    let m = &k.modifiers;
    if m.platform && (m.control || !mac) {
        return None;
    }
    // AltGr typing a character is never a chord, though Windows reports it as Ctrl+Alt: the character isn't the key's own
    // (Ctrl+Alt+F types nothing; AltGr+Q types @ on a German keyboard). Linux reports AltGr as neither.
    if !mac && m.control && m.alt && k.key_char.as_ref().is_some_and(|c| !c.is_empty() && c.to_lowercase() != k.key) {
        return None;
    }
    let primary = if m.platform {
        Some("Cmd")
    } else if m.control {
        Some("Ctrl")
    } else {
        None
    };
    // A Shift+digit by the character it types on a US or a German keyboard, a Shift+bracket on a US one: the web has the key's
    // code, a platform here gives the character and takes the Shift away (macOS' Cmd+Shift+] is Cmd+}).
    let shifted = primary.and(match k.key.as_str() {
        "!" => Some("1"),
        "@" | "\"" => Some("2"),
        "#" | "section" => Some("3"),
        "{" => Some("["),
        "}" => Some("]"),
        _ => None,
    });
    let key = match k.key.as_str() {
        _ if shifted.is_some() => shifted.unwrap_or_default().to_string(),
        "tab" => "Tab".to_string(),
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        "enter" => "Enter".to_string(),
        "space" => "Space".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        key if key.len() == 1 => key.to_uppercase(),
        key if key.starts_with('f') && key[1..].parse::<u8>().is_ok() => key.to_uppercase(),
        _ => return None,
    };
    if primary.is_none() {
        let digit = key.len() == 1 && key.as_bytes()[0].is_ascii_digit();
        let function = key.starts_with('F') && key.len() > 1;
        // Alt+← / Alt+→: Back and Forward.
        let arrow = m.alt && !m.shift && (key == "Left" || key == "Right");
        if !function && !(m.alt && digit) && !(m.alt && key == "Space") && !arrow {
            return None;
        }
    }
    let mut parts: Vec<&str> = Vec::new();
    parts.extend(primary);
    if m.alt {
        parts.push("Alt");
    }
    if m.shift || shifted.is_some() {
        parts.push("Shift");
    }
    parts.push(&key);
    Some(parts.join("+"))
}

fn has_tab(v: &GitVolt, _: &App) -> bool {
    !v.tabs.is_empty()
}

fn lfs_ready(v: &GitVolt, _: &App) -> bool {
    v.tabs.get(v.active).and_then(|t| v.lfs.status.get(&t.id)).is_some_and(|s| s.used && s.version.is_some())
}

fn has_flow(v: &GitVolt, _: &App) -> bool {
    v.tabs.get(v.active).is_some_and(|t| t.flow().is_some())
}

fn has_repo(v: &GitVolt, _: &App) -> bool {
    v.tabs.get(v.active).is_some_and(|t| !t.is_open_tab())
}

fn many_tabs(v: &GitVolt, _: &App) -> bool {
    v.tabs.len() > 1
}

fn file_open(v: &GitVolt, _: &App) -> bool {
    v.tabs.get(v.active).is_some_and(|t| t.diff.is_some())
}

fn has_graph(v: &GitVolt, _: &App) -> bool {
    v.tabs.get(v.active).and_then(|t| t.graph.as_ref()).is_some_and(|g| !g.rows.is_empty())
}

/// The open worktree's WIP row has changed files (web: `openWipCount`), as the toolbar's button shows.
fn has_wip(v: &GitVolt, _: &App) -> bool {
    v.tabs.get(v.active).and_then(|t| t.graph.as_ref()).is_some_and(|g| {
        g.rows
            .first()
            .is_some_and(|r| r.kind == gitvolt_graph::NodeKind::Wip && r.wip.as_ref().is_some_and(|w| w.files() > 0))
    })
}

/// The focus zones' keys: Ctrl+1…4 on macOS, where Option+digit types a character (¡ ™ £ ¢) and Cmd+1…8 are the tabs;
/// Alt+1…4 elsewhere (web: `zoneKey`).
fn zone_key(mac: bool, n: usize) -> &'static str {
    let keys = if mac { ["Ctrl+1", "Ctrl+2", "Ctrl+3", "Ctrl+4"] } else { ["Alt+1", "Alt+2", "Alt+3", "Alt+4"] };
    keys[n - 1]
}

/// Every action, in the order the web UI registers them; `mac`'s keys where macOS has its own.
fn all_on(mac: bool) -> Vec<Command> {
    use Group::*;
    let mut out = vec![
        Command::new(
            "file.openRepo",
            "Open repository…",
            File,
            "folder-plus",
            "Open the Open Repository screen in a new tab",
            &["Mod+O"],
        )
        .run(|v, _, cx| {
            v.open_blank_tab(cx);
        }),
        Command::new("file.clone", "Clone repository…", File, "copy-plus", "Clone a repository into a new tab", &[])
            .run(|v, _, cx| v.open_clone_tab(None, cx)),
        Command::new(
            "file.openRemote",
            "Open remote repository…",
            File,
            "server",
            crate::open::remote::optin::OPEN_TOOLTIP,
            &[],
        )
        .run(|v, _, cx| v.open_remote_form_tab(None, cx)),
        Command::new(
            "file.closeFile",
            "Close file",
            File,
            "file-x",
            "Close the open file and go back to the graph",
            &["Mod+W"],
        )
        .when(file_open)
        .hidden()
        .run(|v, _, cx| v.close_file_or_history(cx)),
        Command::new("file.closeTab", "Close tab", File, "x", "Close the current tab", &["Mod+W"])
            .when(has_tab)
            .run(|v, _, cx| v.close_tab(v.active, cx)),
        Command::new(
            "file.reopenTab",
            "Reopen closed tab",
            File,
            "rotate-ccw",
            "Reopen the most recently closed tab",
            &["Mod+Shift+T"],
        )
        .when(|v, _| !v.closed_tabs.is_empty())
        .run(|v, _, cx| v.reopen_tab(cx)),
        Command::new("file.settings", "Settings", File, "settings", "App, profile and repository settings", &["Mod+,"])
            .run(|v, window, cx| v.show_settings(None, window, cx)),
        Command::new("file.quit", "Quit", File, "log-out", "Quit GitVolt", if mac { &["Mod+Q"] } else { &[] })
            .once()
            .run(|this, _, cx| this.quit_app(cx)),
        Command::new(
            "view.nextTab",
            "Next tab",
            View,
            "arrow-right-to-line",
            "Switch to the next tab",
            if mac { &["Ctrl+Tab", "Ctrl+PageDown", "Mod+Shift+]"] } else { &["Ctrl+Tab", "Ctrl+PageDown"] },
        )
        .when(many_tabs)
        .hidden()
        .run(|v, _, cx| v.step_tab(1, cx)),
        Command::new(
            "view.prevTab",
            "Previous tab",
            View,
            "arrow-left-to-line",
            "Switch to the previous tab",
            if mac { &["Ctrl+Shift+Tab", "Ctrl+PageUp", "Mod+Shift+["] } else { &["Ctrl+Shift+Tab", "Ctrl+PageUp"] },
        )
        .when(many_tabs)
        .hidden()
        .run(|v, _, cx| v.step_tab(-1, cx)),
    ];
    macro_rules! tab_command {
        ($id:literal, $n:literal) => {
            Command::new(
                $id,
                concat!("Go to tab ", $n),
                View,
                "arrow-right-to-line",
                concat!("Switch to tab ", $n),
                &[concat!("Mod+", $n)],
            )
            .when(|v, _| v.tabs.len() >= $n)
            .hidden()
            .run(|v, _, cx| v.go_to_tab($n - 1, cx))
        };
    }
    out.extend([
        tab_command!("view.tab1", 1),
        tab_command!("view.tab2", 2),
        tab_command!("view.tab3", 3),
        tab_command!("view.tab4", 4),
        tab_command!("view.tab5", 5),
        tab_command!("view.tab6", 6),
        tab_command!("view.tab7", 7),
        tab_command!("view.tab8", 8),
    ]);
    macro_rules! theme_command {
        ($id:literal, $label:literal) => {
            Command::new(
                concat!("view.theme.", $id),
                concat!("Theme: ", $label),
                View,
                "palette",
                concat!("Switch to the ", $label, " theme"),
                &[],
            )
            .hidden()
            .run(|v, _, cx| v.set_settings(|s| crate::theme::pick_theme(s, $id.into()), cx))
        };
    }
    out.extend([
        theme_command!("default-dark", "Default Dark"),
        theme_command!("light", "Light"),
        theme_command!("monokai", "Monokai"),
        theme_command!("darcula", "Darcula"),
        theme_command!("dracula", "Dracula"),
        theme_command!("one-dark", "One Dark"),
        theme_command!("solarized-dark", "Solarized Dark"),
        theme_command!("solarized-light", "Solarized Light"),
        theme_command!("github-dark", "GitHub Dark"),
        theme_command!("nord", "Nord"),
    ]);
    out.extend([
        Command::new("view.lastTab", "Go to the last tab", View, "arrow-right-to-line", "Switch to the last tab", &["Mod+9"]).when(many_tabs).hidden().run(|v, _, cx| v.go_to_tab(v.tabs.len() - 1, cx)),
        // The journal's: the rebase plan's and staging's own come first, on the keys (`own_undo_key`).
        Command::new("edit.undo", "Undo", Edit, "undo-2", "Undo the last action", &["Mod+Z"]).yields().when(|v, _| v.tabs.get(v.active).and_then(|t| v.ops.journal(t.id, &t.worktree)).is_some_and(|s| s.undo.is_some() && s.undo_blocked.is_none())).run(|v, _, cx| {
            let ctx = v.tabs[v.active].write_target();
            v.undo(ctx, crate::ui::arm::Origin::None, cx);
        }),
        Command::new("edit.redo", "Redo", Edit, "redo-2", "Redo what was undone", &["Mod+Shift+Z"]).yields().when(|v, _| v.tabs.get(v.active).and_then(|t| v.ops.journal(t.id, &t.worktree)).is_some_and(|s| s.redo.is_some() && s.redo_blocked.is_none())).run(|v, _, cx| {
            let ctx = v.tabs[v.active].write_target();
            v.redo(ctx, crate::ui::arm::Origin::None, cx);
        }),
        Command::new("edit.filterSidebar", "Filter sidebar", Edit, "list-filter", "Focus the sidebar filter", &["Mod+Alt+F"]).when(has_tab).run(|v, window, cx| v.focus_sidebar_filter(window, cx)),
        Command::new("edit.find", "Find in graph", Edit, "search", "Find commits by message, SHA or path", &["Mod+F"]).when(|v, cx| has_graph(v, cx) && v.tabs.get(v.active).is_none_or(|t| t.merge_shown().is_none_or(crate::merge::MergeTool::textual) && !t.rebase_open())).run(|v, window, cx| v.open_find(window, cx)),
        Command::new("edit.palette", "Command palette", Edit, "command", "Search actions, branches, files, settings and tabs", &["Mod+P"]).run(|v, window, cx| v.open_palette("", window, cx)),
        Command::new("edit.gotoClipboard", "Go to what's on the clipboard", Edit, "clipboard-paste", "Go to the commit, merge request, file or branch the clipboard names", &["Mod+V"]).when(|v, _| v.tabs.iter().any(|t| !t.is_open_tab())).yields_to_editor().once().run(|v, _, cx| v.go_to_clipboard(cx)),
        Command::new("view.goToWip", "Go to working directory changes", View, "file-pen", "Show the working directory changes", &["Mod+Shift+G"]).when(has_wip).run(|v, _, cx| v.go_to_wip(cx)),
        Command::new("view.toggleSidebar", "Toggle sidebar", View, "panel-left", "Switch the sidebar between full and icon strip", &["Mod+B"]).when(has_tab).run(|v, _, cx| v.toggle_sidebar(cx)),
        Command::new("view.theme", "Theme…", View, "palette", "Choose the colour theme", &[]).run(|v, window, cx| v.show_settings(Some("theme"), window, cx)),
        // "Mouse back" and "Mouse forward" are names for the panel: the side buttons are `app.rs`'s.
        Command::new("nav.back", "Go back", View, "arrow-left", "Back to the previous MR/PR, file or commit you visited", if mac { &["Mod+[", "Alt+Left", "Mouse back"] } else { &["Alt+Left", "Mouse back"] }).yields().when(has_repo).run(|v, _, cx| v.nav_go(-1, cx)),
        Command::new("nav.forward", "Go forward", View, "arrow-right", "Forward to the next MR/PR, file or commit you visited", if mac { &["Mod+]", "Alt+Right", "Mouse forward"] } else { &["Alt+Right", "Mouse forward"] }).yields().when(has_repo).run(|v, _, cx| v.nav_go(1, cx)),
        Command::new("presets.next", "Next branch preset", View, "git-fork", "Switch the graph to the next branch preset in the cycle", &["Mod+Alt+G"]).when(has_repo).run(|v, _, cx| v.cycle_preset(cx)),
        Command::new("presets.choose", "Choose branch preset…", View, "git-fork", "List every branch preset, at the button beside the sidebar filter", &["Mod+Alt+Shift+G"]).when(|v, cx| has_repo(v, cx) && v.tabs.get(v.active).is_some_and(|t| !t.rebase_open())).run(|v, window, cx| v.choose_preset(window, cx)),
        Command::new("view.focusSidebar", "Focus the sidebar", View, "panel-left", "Put the keyboard in the sidebar", &[zone_key(mac, 1)]).when(has_tab).hidden().run(|v, window, cx| v.focus_sidebar(window, cx)),
        Command::new("view.focusGraph", "Focus the graph", View, "git-graph", "Put the keyboard in the graph (closing the open file, as Esc does)", &[zone_key(mac, 2)]).when(has_tab).hidden().run(|v, window, cx| v.focus_graph(window, cx)),
        Command::new("view.focusFiles", "Focus the file list", View, "list", "Put the keyboard in the file list", &[zone_key(mac, 3)]).when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.files.is_some())).hidden().run(|v, window, cx| v.focus_files(window, cx)),
        Command::new("diff.showHex", "Show hex", View, "type", "Switch a PDF, sound, video or font between its view and its hex", &[]).when(|v, _| v.tabs.get(v.active).and_then(|t| t.diff.as_ref()).is_some_and(|d| d.pdf.is_some() || d.media.is_some())).run(|v, _, cx| v.toggle_rich_hex(cx)),
        Command::new("details.parent", "Diff against parent…", View, "git-merge", "Choose the parent a merge's files are diffed against", &[]).when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.merge_shown_id(0).is_some())).run(|v, window, cx| v.choose_parent(window, cx)),
        Command::new("diff.playVideo", "Play or pause the video", View, "play", "Play or pause the open video: its new side's, or the only one", &[]).when(|v, _| v.video_shown()).run(|v, _, cx| v.toggle_video(cx)),
        Command::new("view.focusDiff", "Focus the diff", View, "file-code", "Put the keyboard in the open file", &[zone_key(mac, 4)]).when(file_open).hidden().run(|v, window, cx| v.focus_diff(window, cx)),
        // Shift+↓/↑ outside a field step too: the window's Extend actions take them (`app.rs`), as `changeKeys.ts`.
        Command::new("diff.nextChange", "Next change", View, "arrow-down", "Go to the next change in the diff", &["F7", "Shift+Down"]).when(file_open).hidden().run(|v, _, cx| v.step_change(true, cx)),
        Command::new("diff.prevChange", "Previous change", View, "arrow-up", "Go to the previous change in the diff", &["Shift+F7", "Shift+Up"]).when(file_open).hidden().run(|v, _, cx| v.step_change(false, cx)),
        // In a text box it's the field's (Paste as plain text).
        Command::new("diff.toggleRendered", "Toggle Source / Rendered", View, "type", "Switch the open Markdown or HTML file between its source and its rendered view, or a CSV or TSV file between its source and its table", &["Mod+Shift+V"]).yields().hidden().when(|v, _| v.can_toggle_rendered()).run(|v, _, cx| v.toggle_rendered(cx)),
        Command::new("diff.nextFile", "Next file", View, "file-down", "Open the next file in the file list", &["F8"]).when(file_open).hidden().run(|v, _, cx| v.step_files(true, cx)),
        Command::new("diff.prevFile", "Previous file", View, "file-up", "Open the previous file in the file list", &["Shift+F8"]).when(file_open).hidden().run(|v, _, cx| v.step_files(false, cx)),
        // Cmd+Shift+3 is macOS's screenshot.
        Command::new("diff.mode.hunk", "Hunk diff view", View, "type", "Show the diff as Hunk", &[if mac { "Mod+Alt+1" } else { "Mod+Shift+1" }]).when(file_open).hidden().run(|v, _, cx| v.with_diff(cx, |d| d.set_mode(crate::diff::model::Mode::Hunk))),
        Command::new("diff.mode.inline", "Inline diff view", View, "type", "Show the diff as Inline", &[if mac { "Mod+Alt+2" } else { "Mod+Shift+2" }]).when(file_open).hidden().run(|v, _, cx| v.with_diff(cx, |d| d.set_mode(crate::diff::model::Mode::Inline))),
        Command::new("diff.mode.split", "Split diff view", View, "type", "Show the diff as Split", &[if mac { "Mod+Alt+3" } else { "Mod+Shift+3" }]).when(file_open).hidden().run(|v, _, cx| v.with_diff(cx, |d| d.set_mode(crate::diff::model::Mode::Split))),
        Command::new("history.file", "File history of the open file", View, "history", "Show the commits that changed the open file", &["Mod+Shift+H"]).when(file_open).hidden().run(|v, _, cx| v.open_history(false, cx)),
        Command::new("history.blame", "Blame the open file", View, "user", "Show who last changed each line of the open file", &["Mod+Shift+B"]).when(file_open).hidden().run(|v, _, cx| v.open_history(true, cx)),
        Command::new("repo.copyPath", "Copy repository path", Repository, "copy", "Copy the current repository's directory path", &[]).when(has_repo).run(|v, _, cx| v.copy_repo_path(cx)),
        Command::new("repo.openFolder", "Open repository in file manager", Repository, "folder-open", "Open the tab's worktree directory in the file manager", &[]).when(has_repo).run(|v, _, cx| v.open_repo_folder(cx)),
        Command::new("repo.openEditor", "Open repository in editor", Repository, "code", "Open the tab's worktree directory in the default editor", &[]).when(has_repo).run(|v, _, cx| v.open_repo_in_editor(cx)),
        // One remote: its page at once; several: the palette lists them.
        Command::new("repo.visitRemote", "Open repository on its forge…", Repository, "globe", "Open a remote's project page on its forge in the browser", &[]).when(|v, _| !v.remote_pages_now().is_empty()).run(|v, window, cx| v.visit_remote(window, cx)),
        Command::new("repo.visitBranch", "Open branch on its forge", Repository, "globe", "Open the current branch's page on its upstream's forge in the browser", &[]).when(|v, _| v.branch_url_now().is_some()).run(|v, _, _| {
            if let Some(url) = v.branch_url_now() {
                v.forge_open_url(url);
            }
        }),
        Command::new("commit.openPipeline", "Open pipeline", Repository, "workflow", crate::forge::pipelines::OPEN_TIP, &[]).when(|v, _| v.selected_pipeline_url().is_some()).run(|v, _, _| {
            if let Some(url) = v.selected_pipeline_url() {
                v.forge_open_url(url);
            }
        }),
        Command::new("repo.fetch", "Fetch all", Repository, "download", "Fetch every remote of the current repository", &["Mod+L"]).yields().when(has_repo).run(|v, _, cx| {
            let repo = v.tabs[v.active].id;
            v.run_fetch(repo, false, None, cx);
        }),
        Command::new("repo.syncDefault", "Fetch", Repository, "download", "Fetch every remote", &[]).when(has_repo).run(|v, _, cx| v.sync_default(cx)),
        Command::new("worktree.switch", "Switch worktree…", Repository, "arrow-right-left", "Change the tab's active worktree", &[]).when(has_repo).run(|v, window, cx| v.choose_worktree(window, cx)),
        Command::new("branch.create", "Branch", Repository, "git-branch-plus", "Create a branch at HEAD", &["Mod+Shift+N"]).when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.head_sha().is_some())).run(|v, window, cx| {
            let Some(tab) = v.tabs.get(v.active) else { return };
            let (Some(sha), start) = (tab.head_sha(), tab.head_branch().map(|b| format!("refs/heads/{b}"))) else { return };
            v.create_branch_at(sha, start, window, cx);
        }),
        Command::new("branch.deleteSelected", "Delete selected branches", Repository, "trash-2", "Delete the branches selected in the sidebar: a dialog lists each first", &[]).when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.side.picks.values().any(|p| !p.is_empty()))).hidden().run(|v, _, cx| {
            let picked = v.side_picked(cx);
            v.open_bulk_delete(picked, cx);
        }),
        Command::new("stash.push", "Stash", Repository, "archive", "Stash every change, named from the WIP message", &["Mod+Alt+S"]).yields().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.graph.as_ref().is_some_and(|g| g.rows.iter().any(|r| r.worktree.as_deref() == Some(t.worktree.as_str()))))).run(|v, _, cx| {
            let ctx = v.tabs[v.active].write_target();
            v.stash_push(ctx, cx);
        }),
        // The open WIP file, as Stage file's Mod+Shift+S; Stash's own chord with Shift. The part is the list's it
        // was opened from, as its menu's Stash row.
        Command::new("stash.file", "Stash file", Repository, "archive", "Stash the open file’s staged changes if it was opened from Staged, its unstaged ones from Unstaged", &["Mod+Alt+Shift+S"]).yields().hidden().when(|v, _| v.open_wip_file().is_some_and(|(f, _)| match (&f.origin, v.tabs.get(v.active)) {
            (crate::details::Origin::Wip { worktree, .. }, Some(t)) => crate::sync::stash_paths_blocked(t, worktree).is_none(),
            _ => false,
        })).run(|v, _, cx| v.stash_open_file(cx)),
        Command::new("stash.pop", "Pop", Repository, "archive-restore", "Apply the newest stash and delete it", &["Mod+Alt+P"]).yields().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.sidebar["stashes"].as_array().is_some_and(|s| !s.is_empty()))).run(|v, _, cx| {
            let tab = &v.tabs[v.active];
            let (ctx, oid) = (tab.write_target(), tab.sidebar["stashes"][0]["id"].as_str().unwrap_or_default().to_string());
            v.apply_stash(ctx, oid, true, cx);
        }),
        Command::new("sync.pull", "Pull", Repository, "arrow-down-to-line", "Pull the current branch's upstream", &["Mod+Shift+L"]).yields_to_editor().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.head_branch().and_then(|h| t.local_branch(&h)).is_some_and(|b| b.upstream.is_some() && !b.gone))).run(|v, _, cx| {
            let ctx = v.tabs[v.active].write_target();
            let mode = if v.sync_mode == crate::sync::SyncMode::FetchAll { "ffOrMerge" } else { v.sync_mode.pull_mode() };
            v.pull(ctx, mode, None, crate::ui::arm::Origin::None, cx);
        }),
        Command::new("sync.push", "Push", Repository, "arrow-up-from-line", "Push the current branch", &["Mod+Shift+K"]).yields_to_editor().when(has_repo).run(|v, _, cx| v.push_head(crate::ui::arm::Origin::None, cx)),
        Command::new("gitflow.init", "Set up git flow…", Repository, "workflow", "Choose git flow's branches and prefixes for this repository", &[]).when(|v, _| v.tabs.get(v.active).is_some_and(|t| !t.is_open_tab() && t.flow().is_none())).run(|v, window, cx| v.open_gitflow_settings(window, cx)),
        Command::new("gitflow.settings", "Git flow settings…", Repository, "settings-2", "Change git flow's branches and prefixes for this repository", &[]).when(has_flow).run(|v, window, cx| v.open_gitflow_settings(window, cx)),
        Command::new("gitflow.start.feature", "Start feature…", Repository, "sparkles", "Start a git flow feature from the development branch", &[]).when(has_flow).run(|v, window, cx| v.open_gitflow_start("feature", window, cx)),
        Command::new("gitflow.start.release", "Start release…", Repository, "rocket", "Start a git flow release from the development branch", &[]).when(has_flow).run(|v, window, cx| v.open_gitflow_start("release", window, cx)),
        Command::new("gitflow.start.hotfix", "Start hotfix…", Repository, "wrench", "Start a git flow hotfix from the production branch", &[]).when(has_flow).run(|v, window, cx| v.open_gitflow_start("hotfix", window, cx)),
        Command::new("gitflow.finish", "Finish the checked-out git flow branch…", Repository, "circle-check-big", "Finish the feature, release or hotfix that's checked out", &[]).when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.head_flow_branch().is_some())).run(|v, window, cx| {
            if let Some(b) = v.tabs.get(v.active).and_then(crate::app::Tab::head_flow_branch) {
                v.open_gitflow_finish(b, window, cx);
            }
        }),
        Command::new("irebase.moveUp", "Move the selected commits up", Repository, "arrow-up", "Move the rebase plan's selected rows up a place", &["Mod+Up"]).yields().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.rebase_shown().is_some())).hidden().run(|v, _, cx| v.with_rebase(cx, |s, _| s.edit(|st| crate::irebase::model::move_selected(st, false)))),
        Command::new("irebase.moveDown", "Move the selected commits down", Repository, "arrow-down", "Move the rebase plan's selected rows down a place", &["Mod+Down"]).yields().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.rebase_shown().is_some())).hidden().run(|v, _, cx| v.with_rebase(cx, |s, _| s.edit(|st| crate::irebase::model::move_selected(st, true)))),
        Command::new("irebase.start", "Start the interactive rebase", Repository, "list-ordered", "Run the plan in the rebase editor", &[]).when(|v, _| v.tabs.get(v.active).and_then(|t| t.rebase_shown()).is_some_and(|s| crate::irebase::model::problems(&s.state, &crate::irebase::model::grouping(&s.state.rows)).is_empty())).run(|v, _, cx| v.start_rebase(crate::ui::arm::Origin::control("rebase-start"), cx)),
        Command::new("irebase.reset", "Reset the rebase plan", Repository, "rotate-ccw", "Put the plan back as it opened", &[]).when(|v, _| v.tabs.get(v.active).and_then(|t| t.rebase_shown()).is_some_and(|s| crate::irebase::model::dirty(&s.state))).run(|v, _, cx| v.with_rebase(cx, |s, _| s.edit(crate::irebase::model::reset))),
        Command::new("merge.takeCurrent", "Take all from Current", Repository, "arrow-left-to-line", "In the merge tool: every conflict's lines from the current side", &[]).when(|v, _| v.tabs.get(v.active).and_then(|t| t.merge_shown()).is_some_and(|m| m.textual())).run(|v, _, cx| v.merge_take_all(crate::merge::model::Side::Current, cx)),
        Command::new("merge.takeIncoming", "Take all from Incoming", Repository, "arrow-right-to-line", "In the merge tool: every conflict's lines from the incoming side", &[]).when(|v, _| v.tabs.get(v.active).and_then(|t| t.merge_shown()).is_some_and(|m| m.textual())).run(|v, _, cx| v.merge_take_all(crate::merge::model::Side::Incoming, cx)),
        Command::new("repo.interactiveRebase", "Interactive rebase…", Repository, "list-ordered", "Reorder, reword, squash or drop the current branch's commits on its upstream", &[]).when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.rebase_head().is_some() || t.rebase_op().is_some())).run(|v, _, cx| v.palette_rebase(cx)),
        Command::new("file.create", "Create file…", Repository, "file-plus", "Create a new, empty file in the working tree (you can undo this)", &[]).when(has_repo).run(|v, window, cx| v.open_create_file(window, cx)),
        Command::new("lfs.pull", "LFS: Pull", Repository, "cloud-download", "Download the Git LFS files of the checked-out commit and put them in the working tree (git lfs pull)", &[]).when(lfs_ready).run(|v, _, cx| v.lfs_transfer(true, cx)),
        Command::new("lfs.fetch", "LFS: Fetch", Repository, "download", "Download the Git LFS files of the checked-out commit, leaving the working tree as it is (git lfs fetch)", &[]).when(lfs_ready).run(|v, _, cx| v.lfs_transfer(false, cx)),
        Command::new("review.submit", "Submit the pending review…", Repository, "send", "Send your pending review comments as one review: Comment, Approve or Request changes", &["Mod+Alt+R"]).hidden().when(|v, _| v.tabs.get(v.active).is_some_and(|t| crate::forge::review::is_pending(t.forge.review.as_ref()))).run(|v, _, cx| v.review_toggle_submit(cx)),
        Command::new("review.comment", "Comment on the line or selection", View, "message-square", "Comment on the cursor's line, or the selected lines, of the merge request's diff", &["Mod+Alt+C"]).yields().hidden().when(|v, _| v.tabs.get(v.active).and_then(|t| t.diff.as_ref()).is_some_and(|d| d.review.is_some())).run(|v, _, cx| v.review_comment_key(cx)),
        Command::new("review.nextThread", "Next thread", View, "chevrons-down", "Go to the next comment thread in the merge request's diff", &["F9"]).hidden().when(|v, _| v.tabs.get(v.active).and_then(|t| t.diff.as_ref()).is_some_and(|d| d.review_stops())).run(|v, window, cx| v.review_step(true, window, cx)),
        Command::new("review.prevThread", "Previous thread", View, "chevrons-up", "Go to the previous comment thread in the merge request's diff", &["Shift+F9"]).hidden().when(|v, _| v.tabs.get(v.active).and_then(|t| t.diff.as_ref()).is_some_and(|d| d.review_stops())).run(|v, window, cx| v.review_step(false, window, cx)),
        Command::new("forge.createMr", "Create MR/PR…", Repository, "git-pull-request-create", "Create a merge request or pull request from the current branch", &[])
            .when(|v, _| v.create_target(v.tabs.get(v.active).and_then(|t| t.head_branch()).as_deref(), None).is_some())
            .run(|v, window, cx| {
                if let Some(b) = v.tabs.get(v.active).and_then(|t| t.head_branch()) {
                    v.forge_open_create(b, window, cx);
                }
            }),
        Command::new("forge.useAccountRemote", "Use my forge account for this remote repository", Repository, "key-round", "Let GitVolt ask the forge about this remote repository's project with your account (asked once per machine and project)", &[])
            .when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.forge.confirm.is_some()))
            .run(|v, _, cx| {
                if let Some(tab) = v.tabs.get(v.active).map(|t| t.id) {
                    v.forge_agree(tab, cx);
                }
            }),
        Command::new("forge.openMr", "Open MR/PR for the current branch", Repository, "git-pull-request", "Show the current branch's merge request or pull request", &[])
            .when(|v, _| v.current_branch_mr().is_some())
            .run(|v, _, cx| {
                if let Some((tab, number)) = v.current_branch_mr() {
                    v.forge_open_mr(tab, number, cx);
                }
            }),
        Command::new("mr.approve", "Approve the MR/PR", Repository, "check", "Approve the open merge request or pull request", &["Mod+Shift+A"]).yields().hidden().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.forge.open_mr.is_some())).run(|v, window, cx| v.mr_key("approve", window, cx)),
        Command::new("mr.merge", "Merge the MR/PR", Repository, "git-merge", "Merge the open merge request or pull request", &["Mod+Shift+M"]).yields().hidden().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.forge.lent_merge.is_some() && t.forge.open_mr.is_some())).run(|v, window, cx| v.mr_key("merge", window, cx)),
        Command::new("mr.updateBranch", "Update the MR/PR's branch", Repository, "git-pull-request-arrow", "Rebase or update the open merge request's or pull request's branch with its target", &["Mod+Alt+U"]).yields().hidden().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.forge.lent_update.is_some() && t.forge.open_mr.is_some())).run(|v, window, cx| v.mr_key("update", window, cx)),
        Command::new("mr.openInBrowser", "Open the MR/PR in the browser", Repository, "external-link", "Open the open merge request or pull request on its forge", &["Mod+Shift+O"]).yields().hidden().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.forge.open_mr.is_some())).run(|v, window, cx| v.mr_key("browser", window, cx)),
        Command::new("mr.refresh", "Refresh the MR/PR", Repository, "refresh-cw", "Ask the forge for the open merge request or pull request again", &[]).hidden().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.forge.open_mr.is_some())).run(|v, window, cx| v.mr_key("refresh", window, cx)),
        Command::new("mr.refreshList", "Refresh the MR/PR list", Repository, "refresh-cw", "Ask the forge for the repository's merge requests or pull requests again", &[]).hidden().when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.forge.kind.is_some())).run(|v, _, cx| {
            if let Some(tab) = v.tabs.get(v.active).map(|t| t.id) {
                v.forge_refresh_list_now(tab, cx);
            }
        }),
        Command::new("remote.add", "Add remote…", Repository, "plus", "Add a remote by URL, or one of the project's forks", &[]).when(has_repo).run(|v, window, cx| v.open_add_remote(window, cx)),
        Command::new("submodule.update", "Submodules: Update", Repository, "folder-sync", "Check out each submodule at its recorded commit, cloning any not initialised yet (git submodule update --init --recursive)", &["Mod+Alt+B"]).when(|v, _| v.uses_submodules()).run(|v, _, cx| v.palette_submodule_update(cx)),
        Command::new("submodule.sync", "Submodules: Sync URLs", Repository, "link-2", "Copy the submodules' URLs from .gitmodules into the config (git submodule sync --recursive)", &[]).when(|v, _| v.uses_submodules()).run(|v, _, cx| v.palette_submodule_sync(cx)),
        Command::new("submodule.open", "Submodules: Open in a tab…", Repository, "boxes", "Choose a submodule to open as a repository tab", &["Mod+Alt+O"]).when(|v, _| v.uses_submodules()).run(|v, _, cx| v.palette_submodule_open(cx)),
        Command::new("submodule.add", "Submodules: Add…", Repository, "plus", "Clone a repository into this one as a submodule (git submodule add)", &[]).when(has_repo).run(|v, window, cx| v.open_add_submodule(window, cx)),
        Command::new("file.save", "Save", File, "save", "Save the working copy being edited", &["Mod+S"]).when(|v, _| v.tabs.get(v.active).is_some_and(|t| t.merge_shown().is_some_and(|m| m.textual() && m.base.is_some()) || t.diff.as_ref().is_some_and(|d| d.edit.is_some()))).hidden().run(|v, _, cx| {
            if v.tabs.get(v.active).and_then(|t| t.merge_shown()).is_some() {
                v.merge_save(false, cx);
            } else {
                v.save_working_copy(None, cx);
            }
        }),
        Command::new("stage.file", "Stage file", Repository, "file-plus", "Stage the open file", &["Mod+Shift+S"]).when(|v, _| v.open_wip_file().is_some_and(|f| f.1 == Some(false))).hidden().run(|v, _, cx| v.stage_open_file(cx)),
        Command::new("stage.unstageFile", "Unstage file", Repository, "file-minus", "Move the open file back to Unstaged", &["Mod+Shift+S"]).when(|v, _| v.open_wip_file().is_some_and(|f| f.1 == Some(true))).hidden().run(|v, _, cx| v.stage_open_file(cx)),
        Command::new("stage.hunk", "Stage the hunk or lines at the cursor", Repository, "square-split-vertical", "The lines selected in the diff, else the hunk the cursor is in (F7 moves it to the next change)", &["Mod+Shift+D"]).label_now(|v| if v.open_wip_file().is_some_and(|f| f.1 == Some(true)) { "Unstage the hunk or lines at the cursor".into() } else { "Stage the hunk or lines at the cursor".into() }).when(|v, _| v.tabs.get(v.active).and_then(|t| t.diff.as_ref()).and_then(|d| d.hunks.as_ref()).is_some_and(|h| !h.hunks.is_empty())).hidden().run(|v, _, cx| v.stage_at_cursor(cx)),
        Command::new("stage.all", "Stage all changes", Repository, "list-plus", "Stage every unstaged change", &[]).when(|v, _| v.panel_ctx().is_some() && v.wip_counts().is_some_and(|c| c.1 > 0)).hidden().run(|v, _, cx| {
            if let Some(ctx) = v.panel_ctx() {
                v.stage_all_guarded(&ctx, cx);
            }
        }),
        Command::new("stage.unstageAll", "Unstage all changes", Repository, "list-minus", "Move every staged change back to Unstaged", &[]).when(|v, _| v.panel_ctx().is_some() && v.wip_counts().is_some_and(|c| c.0 > 0)).hidden().run(|v, _, cx| {
            if let Some(ctx) = v.panel_ctx() {
                v.unstage_all(&ctx, cx);
            }
        }),
        Command::new("commit.commit", "Commit", Repository, "git-commit-horizontal", "Commit with the message in the commit box", &["Mod+Enter"]).when(|v, _| v.panel_ctx().is_some()).hidden().yields().run(|v, _, cx| v.commit_key(cx)),
        Command::new("view.zoomIn", "Zoom in", View, "zoom-in", "Zoom the app in, or the open file's text", &["Mod+="]).hidden().run(|v, _, cx| v.zoom_key(1, cx)),
        Command::new("view.zoomInPlus", "Zoom in", View, "zoom-in", "Zoom the app in, or the open file's text", &["Mod++"]).hidden().run(|v, _, cx| v.zoom_key(1, cx)),
        Command::new("view.zoomOut", "Zoom out", View, "zoom-out", "Zoom the app out, or the open file's text", &["Mod+-"]).hidden().run(|v, _, cx| v.zoom_key(-1, cx)),
        Command::new("view.zoomReset", "Reset zoom", View, "scaling", "Back to 100%, or the open file's own text size", &["Mod+0"]).hidden().run(|v, _, cx| v.zoom_key(0, cx)),
        Command::new("help.about", "About GitVolt", Help, "info", "Version information", &[]).run(|v, window, cx| v.open_about(window, cx)),
        Command::new("help.activityLog", "Activity log", Help, "history", "Every finished fetch and clone, with git's message", &[]).run(|v, window, cx| v.open_activity(None, window, cx)),
        Command::new("help.debug", "Debug…", Help, "bug", "The git commands GitVolt ran, the actions you ran, diagnostics and the perf overlay", &[]).run(|v, window, cx| v.open_debug(None, window, cx)),
        Command::new("help.shortcuts", "Keyboard shortcuts", Help, "keyboard", "Every keyboard shortcut, filterable", &["Mod+/"]).run(|v, window, cx| v.open_shortcuts(window, cx)),
        Command::new("help.checkUpdates", "Check for updates", Help, "refresh-cw", "Ask GitHub for a newer GitVolt release (GitVolt's own; nothing about your repositories)", &[]).run(|v, window, cx| v.check_for_updates(window, cx)),
        Command::new("help.whatsNew", "What's new", Help, "sparkles", "This version's changes, from the notes that come with GitVolt", &[]).run(|v, window, cx| v.show_whats_new_now(window, cx)),
    ]);
    out
}

thread_local! {
    static TABLE: Rc<Vec<Command>> = Rc::new(all_on(cfg!(target_os = "macos")));
}

pub(crate) fn table() -> Rc<Vec<Command>> {
    TABLE.with(Rc::clone)
}

pub(crate) fn get(id: &str) -> Option<Command> {
    table().iter().find(|c| c.id == id).cloned()
}

/// Runs `id` if it's usable.
pub(crate) fn invoke(id: &str, v: &mut GitVolt, window: &mut Window, cx: &mut Context<GitVolt>) -> bool {
    let Some(c) = get(id).filter(|c| c.usable(v, cx)) else { return false };
    if let Some(run) = c.run {
        let label = c.label_for(v);
        tracked(c.id, &label, run, v, window, cx);
    }
    true
}

/// Runs a command's action, recorded in the Debug window's Actions tab (`actionLog.ts`'s `track`).
pub(crate) fn tracked(
    id: &str,
    label: &str,
    run: Run,
    v: &mut GitVolt,
    window: &mut Window,
    cx: &mut Context<GitVolt>,
) {
    let outer = v.begin_action(id, label, false);
    run(v, window, cx);
    v.end_action(outer);
}

/// A row for a menu: its action through the view. Disabled while it isn't ported, or isn't usable.
fn row(c: &Command, this: &WeakEntity<GitVolt>, usable: bool) -> MenuRow {
    let (run, weak, id, label) = (c.run, this.clone(), c.id, c.label.clone());
    let row = MenuRow::action(c.id, c.label.clone(), c.icon, c.tooltip.clone(), move |window, cx| {
        if let Some(run) = run {
            let (id, label) = (id, label.clone());
            weak.update(cx, |v, cx| tracked(id, &label, run, v, window, cx)).ok();
        }
    });
    let row = match c.chord() {
        Some(chord) => row.shortcut(chord),
        None => row,
    };
    if c.run.is_none() {
        row.disabled(menu::NOT_YET)
    } else if usable {
        row
    } else {
        row.disabled(c.tooltip.clone())
    }
}

/// The app menu: File, Edit, View, Repository, Help; Quit last, after a separator.
pub(crate) fn hamburger_rows(this: &WeakEntity<GitVolt>, v: &GitVolt, cx: &App) -> Vec<MenuRow> {
    let list = table();
    [
        (Group::File, "File", "file-text", "Repositories, tabs and settings"),
        (Group::Edit, "Edit", "pencil", "Find, filter and the command palette"),
        (Group::View, "View", "layout-panel-left", "Tabs and panels"),
        (Group::Repository, "Repository", "folder-git-2", "Actions on the current repository"),
        (Group::Help, "Help", "circle-help", "About GitVolt"),
    ]
    .into_iter()
    .map(|(group, label, icon, tooltip)| {
        let mut rows = Vec::new();
        for c in list.iter().filter(|c| c.group == group && c.menu && c.id != "file.quit") {
            // What isn't usable now isn't listed, as in the web UI; what isn't ported stays, disabled.
            if c.run.is_none() || c.usable(v, cx) {
                rows.push(row(c, this, true));
            }
        }
        if group == Group::File
            && let Some(quit) = list.iter().find(|c| c.id == "file.quit")
        {
            rows.push(MenuRow::Separator);
            rows.push(row(quit, this, true));
        }
        MenuRow::submenu(format!("menu.{label}"), label, icon, tooltip, rows)
    })
    .collect()
}

impl GitVolt {
    /// The app layer of the key router: a chord that names a usable command runs it.
    pub(crate) fn app_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if k.key == "escape" && !k.modifiers.modified() && self.cancel_drag(cx) {
            return true;
        }
        let Some(combo) = combo_of(k) else { return false };
        // Quit (⌘Q) goes past every owner of the keys below: it quits from wherever the focus is.
        let quit = table().iter().any(|c| c.id == "file.quit" && c.shortcuts.iter().any(|s| resolve_chord(s) == combo));
        // The floating theme editor's own controls keep their keys (Alt+← moves it, not back).
        if !quit && self.float_has_keys(window) {
            return false;
        }
        // Settings owns the keys while it's open, except for Quit.
        if !quit && self.settings_ui.open && !self.settings_ui.floating {
            return self.settings_chord(&combo, window, cx);
        }
        let typing = crate::ui::input::is_typing(window);
        if !typing && self.own_undo_key(&combo, cx) {
            return true;
        }
        let Some(c) = table()
            .iter()
            .find(|c| c.usable(self, cx) && c.shortcuts.iter().any(|s| resolve_chord(s) == combo))
            .cloned()
        else {
            return false;
        };
        if c.yields_to_typing && typing || c.yields_to_editor && self.editor_has_keys() {
            return false;
        }
        // The caret's own keys in a read-only text: on macOS Option+←/→ move it by words, not Back and Forward.
        if self.editor_has_keys() && crate::diff::view::text_key(k, cfg!(target_os = "macos")).is_some() {
            return false;
        }
        // A held chord runs again on each repeat but is logged once, on its press.
        let held = crate::zoom::key_held();
        if held && !c.repeats {
            return true;
        }
        match c.run {
            Some(run) if held => run(self, window, cx),
            Some(run) => {
                let label = c.label_for(self);
                tracked(c.id, &label, run, self, window, cx)
            }
            None => {}
        }
        true
    }

    /// The active tab's checked-out branch's MR/PR, by its upstream (`currentBranchMr`).
    pub(crate) fn current_branch_mr(&self) -> Option<(u32, u64)> {
        let tab = self.tabs.get(self.active)?;
        tab.forge.kind?;
        let upstream = tab.head_branch().and_then(|b| tab.local_branch(&b)).and_then(|l| l.upstream)?;
        tab.forge.by_ref.get(&upstream).map(|mr| (tab.id, mr.number))
    }

    /// Copies, and says so.
    pub(crate) fn copy_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
        toast::show("Copied", cx);
    }

    fn copy_repo_path(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.tabs.get(self.active).map(|t| t.repo_path.clone()) {
            self.copy_text(path, cx);
        }
    }

    /// Opens the tab's worktree in the file manager.
    fn open_repo_folder(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let folder = FolderTarget { repo: tab.id, worktree: tab.worktree.clone(), path: None };
        self.open_folder(folder, None, cx);
    }

    /// The next or previous tab the strip shows: a collapsed group's are skipped, but the active one (web: `cycleTab`).
    pub(crate) fn step_tab(&mut self, by: i64, cx: &mut Context<Self>) {
        let groups = self.groups();
        let hidden: Vec<&str> = groups
            .iter()
            .filter(|g| g["collapsed"] == true)
            .flat_map(|g| g["tabs"].as_array().into_iter().flatten().filter_map(|t| t.as_str()))
            .collect();
        let shown: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| i == self.active || !hidden.contains(&self.tabs[i].state_id.as_str()))
            .collect();
        let n = shown.len() as i64;
        if n > 0 {
            let at = shown.iter().position(|&i| i == self.active).unwrap_or(0) as i64;
            self.active = shown[(at + by).rem_euclid(n) as usize];
            self.save_tabs(cx);
            cx.notify();
        }
    }

    pub(crate) fn go_to_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = ix;
            self.save_tabs(cx);
            cx.notify();
        }
    }

    fn close_file_or_history(&mut self, cx: &mut Context<Self>) {
        if self.tabs.get(self.active).is_some_and(|t| t.history.is_some()) {
            self.close_history(cx);
        } else {
            self.close_file(cx);
        }
    }

    /// The WIP row, as a click on it would select it; nothing while it's selected. The open file stays open on the WIP's
    /// side once its lists are in, if the WIP changes it; any other closes (web: `jumpToWip`).
    pub(crate) fn go_to_wip(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if tab.selected == Some(0) && tab.compare.is_none() && tab.picks.rows.is_empty() {
            return;
        }
        // Asked here, not in `select`: the follow below is set up once the edits are saved or discarded (`leaveThen`).
        if self.ask_unsaved(|v, cx| v.go_to_wip(cx), cx) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let open = tab.diff.as_ref().map(|d| (d.file.clone(), d.view));
        self.select(0, cx);
        if let Some(tab) = self.tabs.get_mut(self.active).filter(|t| t.selected == Some(0)) {
            tab.keys = crate::app::KeyArea::Graph;
            tab.wip_follow = open;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn key(s: &'static str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[test]
    fn a_key_goes_by_the_web_uis_name() {
        assert_eq!(combo_of(&key("ctrl-shift-t")).as_deref(), Some("Ctrl+Shift+T"));
        assert_eq!(combo_of(&key("ctrl-alt-f")).as_deref(), Some("Ctrl+Alt+F"));
        assert_eq!(combo_of(&key("f7")).as_deref(), Some("F7"));
        assert_eq!(combo_of(&key("shift-f8")).as_deref(), Some("Shift+F8"));
        assert_eq!(combo_of(&key("alt-1")).as_deref(), Some("Alt+1"));
        assert_eq!(combo_of(&key("alt-left")).as_deref(), Some("Alt+Left"));
        assert_eq!(combo_of(&key("alt-right")).as_deref(), Some("Alt+Right"));
        assert_eq!(combo_of(&key("left")), None);
        assert_eq!(combo_of(&key("alt-shift-left")), None);
        // Ctrl+Shift+digit as a platform gives it: the character, no Shift. US, then German.
        let typed = |c: &str| Keystroke { modifiers: Modifiers::control(), key: c.into(), key_char: Some(c.into()) };
        for (c, combo) in [
            ("!", "Ctrl+Shift+1"),
            ("@", "Ctrl+Shift+2"),
            ("#", "Ctrl+Shift+3"),
            ("\"", "Ctrl+Shift+2"),
            ("section", "Ctrl+Shift+3"),
        ] {
            assert_eq!(combo_of(&typed(c)).as_deref(), Some(combo));
        }
        assert_eq!(combo_of(&key("ctrl-tab")).as_deref(), Some("Ctrl+Tab"));
        assert_eq!(combo_of(&key("ctrl-,")).as_deref(), Some("Ctrl+,"));
        assert_eq!(combo_of(&key("a")), None);
        assert_eq!(combo_of(&key("down")), None);
        assert_eq!(combo_of(&key("alt-a")), None);
    }

    #[test]
    fn every_id_is_unique_and_every_chord_resolves() {
        let list = all_on(false);
        let mut ids: Vec<&str> = list.iter().map(|c| c.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), list.len());
        assert_eq!(resolve_on("Mod+Shift+T", false), "Ctrl+Shift+T");
        assert_eq!(resolve_on("Mod+Shift+T", true), "Cmd+Shift+T");
        assert_eq!(resolve_on("Ctrl+Tab", true), "Ctrl+Tab", "written Ctrl, it stays Ctrl on a Mac");
        assert_eq!(resolve_chord("Alt+1"), "Alt+1");
        for c in list.iter().chain(&all_on(true)) {
            for s in &c.shortcuts {
                assert!(!s.starts_with("Cmd+"), "{}: Mod, so it's Ctrl off macOS", c.id);
            }
        }
    }

    #[test]
    fn macos_has_its_own_keys_for_back_forward_the_tabs_and_the_zones() {
        let keys = |mac: bool, id: &str| -> Vec<String> {
            let c = all_on(mac).into_iter().find(|c| c.id == id).unwrap();
            c.shortcuts.iter().map(|s| resolve_on(s, mac)).collect()
        };
        assert_eq!(keys(true, "nav.back"), ["Cmd+[", "Alt+Left", "Mouse back"]);
        assert_eq!(keys(true, "nav.forward"), ["Cmd+]", "Alt+Right", "Mouse forward"]);
        assert_eq!(keys(true, "view.nextTab"), ["Ctrl+Tab", "Ctrl+PageDown", "Cmd+Shift+]"]);
        assert_eq!(keys(true, "view.prevTab"), ["Ctrl+Shift+Tab", "Ctrl+PageUp", "Cmd+Shift+["]);
        assert_eq!(keys(true, "file.quit"), ["Cmd+Q"]);
        assert_eq!(keys(true, "view.focusSidebar"), ["Ctrl+1"]);
        assert_eq!(keys(true, "view.focusDiff"), ["Ctrl+4"]);
        assert_eq!(keys(false, "nav.back"), ["Alt+Left", "Mouse back"]);
        assert!(keys(false, "file.quit").is_empty());
        assert_eq!(keys(false, "view.nextTab"), ["Ctrl+Tab", "Ctrl+PageDown"]);
        assert_eq!(keys(false, "view.focusSidebar"), ["Alt+1"]);
        // As macOS' GPUI gives them: Cmd+Shift+] is Cmd+} with no Shift.
        let cmd = |key: &str| Keystroke { modifiers: Modifiers::command(), key: key.into(), key_char: None };
        assert_eq!(combo_on(&cmd("["), true).as_deref(), Some("Cmd+["));
        assert_eq!(combo_on(&cmd("]"), true).as_deref(), Some("Cmd+]"));
        assert_eq!(combo_on(&cmd("}"), true).as_deref(), Some("Cmd+Shift+]"));
        assert_eq!(combo_on(&cmd("{"), true).as_deref(), Some("Cmd+Shift+["));
        let ctrl = Keystroke { modifiers: Modifiers::control(), key: "1".into(), key_char: None };
        assert_eq!(combo_on(&ctrl, true).as_deref(), Some("Ctrl+1"));
        // Cmd+Shift+3 is macOS' screenshot: the web's keys too (`diff/keyActions.ts`).
        assert_eq!(keys(true, "diff.mode.split"), ["Cmd+Alt+3"]);
        assert_eq!(keys(false, "diff.mode.split"), ["Ctrl+Shift+3"]);
    }

    /// Settings owns the keys while it's open, but ⌘Q still quits.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cmd_q_quits_while_settings_has_the_keys(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, window, cx| {
                v.settings_ui.open = true;
                assert!(v.app_key(&key("cmd-q"), window, cx));
                let quit = v.sent.borrow().iter().any(|b| b["method"] == "quit");
                assert!(quit, "it quits");
            })
            .unwrap();
    }

    /// Ctrl+Shift+D's label says what it does to the open file's list (`stage/keyActions.ts`).
    #[gpui::test]
    fn the_hunk_key_unstages_on_a_staged_diff_and_says_so(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        window
            .update(&mut cx, |v, _, _| {
                let label = |v: &GitVolt| get("stage.hunk").unwrap().label_for(v).to_string();
                for (staged, said) in [(true, "Unstage"), (false, "Stage")] {
                    let file = crate::details::FileChange {
                        path: "a.rs".into(),
                        old_path: None,
                        status: 'M',
                        additions: None,
                        deletions: None,
                        old: serde_json::Value::Null,
                        new: serde_json::Value::Null,
                        conflict: None,
                        submodule: None,
                        origin: crate::details::Origin::Wip { worktree: "/w".into(), staged },
                    };
                    v.tabs[0].diff = Some(crate::diff::view::DiffState::new(file));
                    assert_eq!(label(v), format!("{said} the hunk or lines at the cursor"));
                }
            })
            .unwrap();
    }

    #[test]
    fn altgr_typing_a_character_is_never_a_chord_though_windows_reports_it_as_ctrl_alt() {
        let ctrl_alt = |key: &str, typed: Option<&str>| Keystroke {
            modifiers: Modifiers { control: true, alt: true, ..Default::default() },
            key: key.into(),
            key_char: typed.map(str::to_string),
        };
        assert_eq!(combo_on(&ctrl_alt("q", Some("@")), false), None, "AltGr+Q on a German keyboard");
        assert_eq!(combo_on(&ctrl_alt("2", Some("²")), false), None);
        assert_eq!(combo_on(&ctrl_alt("f", None), false).as_deref(), Some("Ctrl+Alt+F"), "types nothing: a chord");
        assert_eq!(combo_on(&ctrl_alt("1", Some("1")), false).as_deref(), Some("Ctrl+Alt+1"), "Linux's own character");
    }

    #[test]
    fn a_chord_reads_as_keycaps_and_on_macos_as_apples_glyphs() {
        assert_eq!(keycaps_on("Mod+Shift+N", false), ["Ctrl", "Shift", "N"]);
        assert_eq!(keycaps_on("Mod+Shift+N", true), ["⇧", "⌘", "N"]);
        assert_eq!(keycaps_on("Mod+Alt+Up", true), ["⌥", "⌘", "↑"]);
        assert_eq!(keycaps_on("Ctrl+Tab", true), ["⌃", "Tab"]);
        assert_eq!(keycaps_on("F7", true), ["F7"]);
        assert_eq!(keycaps_on("Mod++", true), ["⌘", "+"]);
    }
}
