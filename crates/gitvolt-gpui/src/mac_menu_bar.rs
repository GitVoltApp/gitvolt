//! The macOS menu bar.

use crate::app::GitVolt;
use gpui::*;

actions!(
    mac_menu_bar,
    [
        About,
        Settings,
        CheckForUpdates,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        Minimize,
        Zoom,
        FullScreen,
        KeyboardShortcuts
    ]
);

/// No element has this context: the items show their keys, and the window still handles them.
const CONTEXT: Option<&str> = Some("MacMenuBar");

pub(crate) fn set(window: AnyWindowHandle, app: WeakEntity<GitVolt>, cx: &mut App) {
    command::<About>("help.about", window, &app, cx);
    command::<Settings>("file.settings", window, &app, cx);
    command::<CheckForUpdates>("help.checkUpdates", window, &app, cx);
    command::<Quit>("file.quit", window, &app, cx);
    command::<KeyboardShortcuts>("help.shortcuts", window, &app, cx);
    press::<Undo>("cmd-z", window, cx);
    press::<Redo>("cmd-shift-z", window, cx);
    press::<Cut>("cmd-x", window, cx);
    press::<Copy>("cmd-c", window, cx);
    press::<Paste>("cmd-v", window, cx);
    press::<SelectAll>("cmd-a", window, cx);
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    on_window::<Minimize>(window, cx, |window| window.minimize_window());
    on_window::<Zoom>(window, cx, |window| window.zoom_window());
    on_window::<FullScreen>(window, cx, |window| window.toggle_fullscreen());
    cx.bind_keys([
        KeyBinding::new("cmd-,", Settings, CONTEXT),
        KeyBinding::new("cmd-h", Hide, CONTEXT),
        KeyBinding::new("alt-cmd-h", HideOthers, CONTEXT),
        KeyBinding::new("cmd-q", Quit, CONTEXT),
        KeyBinding::new("cmd-z", Undo, CONTEXT),
        KeyBinding::new("cmd-shift-z", Redo, CONTEXT),
        KeyBinding::new("cmd-x", Cut, CONTEXT),
        KeyBinding::new("cmd-c", Copy, CONTEXT),
        KeyBinding::new("cmd-v", Paste, CONTEXT),
        KeyBinding::new("cmd-a", SelectAll, CONTEXT),
        KeyBinding::new("cmd-m", Minimize, CONTEXT),
        KeyBinding::new("ctrl-cmd-f", FullScreen, CONTEXT),
        KeyBinding::new("cmd-/", KeyboardShortcuts, CONTEXT),
    ]);
    cx.set_menus(menus());
}

fn menus() -> [Menu; 4] {
    [
        Menu::new("GitVolt").items([
            MenuItem::action("About GitVolt", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", Settings),
            MenuItem::action("Check for Updates…", CheckForUpdates),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide GitVolt", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit GitVolt", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            MenuItem::action("Enter Full Screen", FullScreen),
        ]),
        Menu::new("Help").items([MenuItem::action("Keyboard Shortcuts", KeyboardShortcuts)]),
    ]
}

/// Deferred: a menu action arrives inside the window's own update.
fn on_window<A: Action>(window: AnyWindowHandle, cx: &mut App, run: fn(&mut Window)) {
    cx.on_action(move |_: &A, cx| {
        cx.defer(move |cx| {
            window.update(cx, |_, window, _| run(window)).ok();
        });
    });
}

fn command<A: Action>(id: &'static str, window: AnyWindowHandle, app: &WeakEntity<GitVolt>, cx: &mut App) {
    let app = app.clone();
    cx.on_action(move |_: &A, cx| {
        let app = app.clone();
        cx.defer(move |cx| {
            if crate::ui::Ui::get(cx).captures_keys() {
                return;
            }
            window
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    app.update(cx, |v, cx| crate::commands::invoke(id, v, window, cx)).ok();
                })
                .ok();
        });
    });
}

/// Under a native file panel, Cmd+Z must not undo in the repository.
fn press<A: Action>(chord: &'static str, window: AnyWindowHandle, cx: &mut App) {
    cx.on_action(move |_: &A, cx| {
        cx.defer(move |cx| {
            if cx.active_window() == Some(window)
                && let Ok(key) = Keystroke::parse(chord)
            {
                window.update(cx, |_, window, cx| window.dispatch_keystroke(key, cx)).ok();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[gpui::test]
    fn the_menu_bar_runs_the_apps_commands_and_leaves_the_window_its_keys(cx: &mut gpui::TestAppContext) {
        let (window, mut cx, _rt) = crate::app::tests::with_rows(cx, 1);
        let app = window.update(&mut cx, |_, window, cx| {
            window.activate_window();
            cx.entity().downgrade()
        });
        cx.update(|_, cx| set(window.into(), app.unwrap(), cx));
        let quits = |cx: &mut gpui::VisualTestContext| {
            window.update(cx, |v, _, _| v.sent.borrow().iter().filter(|b| b["method"] == "quit").count()).unwrap()
        };

        let titles = cx.update(|_, cx| cx.get_menus().unwrap().iter().map(|m| m.name.to_string()).collect::<Vec<_>>());
        assert_eq!(titles, ["GitVolt", "Edit", "Window", "Help"]);
        if cfg!(target_os = "macos") {
            cx.simulate_keystrokes("cmd-q");
            assert_eq!(quits(&mut cx), 1, "the window's own Quit, once");
        }
        let before = quits(&mut cx);
        cx.dispatch_action(Quit);
        cx.run_until_parked();
        assert_eq!(quits(&mut cx), before + 1, "the menu item runs the command");
    }
}
