//! Another machine's tabs that a start, a profile or a failed connection leaves waiting: where they are, and that nothing
//! reaches the machine before Connect.

use super::*;
use crate::ui::menu::MenuRow;

fn saved(transport: RemoteTransport, target: &str, path: &str) -> Value {
    fields(transport, target, path).saved(path, 1)
}

fn ssh(target: &str, path: &str) -> Value {
    saved(RemoteTransport::Ssh, target, path)
}

/// A tab as the profile keeps it: another machine's with its connection, else an Open tab.
fn kept(id: &str, alias: Option<&str>, remote: Option<Value>) -> Value {
    json!({ "id": id, "kind": "open", "path": null, "alias": alias, "remote": remote })
}

/// A window as a start leaves it with `tabs` in the profile, `active` the one shown.
fn started(
    cx: &mut TestAppContext,
    machine: &Machine,
    tabs: Vec<Value>,
    active: &str,
) -> (WindowHandle<GitVolt>, VisualTestContext, tokio::runtime::Runtime) {
    let (window, mut cx, rt) = crate::app::tests::with_rows(cx, 0);
    window
        .update(&mut cx, |v, _, cx| {
            v.api.set_connector_factory(machine.factory());
            v.settings = json!({ "remoteRepositories": true });
            v.profile = json!({ "id": "p", "recent": [], "tabs": tabs, "activeTab": active });
            v.tabs.clear();
            v.restore_tabs(None, cx);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    (window, cx, rt)
}

/// Each tab in the strip's order: its state id, its name, and the machine it's connected to.
fn strip(window: &WindowHandle<GitVolt>, cx: &VisualTestContext) -> Vec<(String, String, Option<String>)> {
    let of = |t: &crate::app::Tab| (t.state_id.clone(), t.name.to_string(), t.remote.as_ref().map(|r| r.to_string()));
    window.read_with(cx, |v, _| v.tabs.iter().map(of).collect()).unwrap()
}

fn connected(window: &WindowHandle<GitVolt>, cx: &VisualTestContext) -> Vec<String> {
    strip(window, cx).into_iter().filter(|t| t.2.is_some()).map(|t| t.0).collect()
}

fn tab_id(window: &WindowHandle<GitVolt>, cx: &VisualTestContext, state: &str) -> u32 {
    window.read_with(cx, |v, _| v.tabs.iter().find(|t| t.state_id == state).expect("the tab").id).unwrap()
}

fn connect(window: &WindowHandle<GitVolt>, cx: &mut VisualTestContext, state: &str) {
    let id = tab_id(window, cx, state);
    window.update(cx, |v, _, cx| v.connect_waiting(id, cx)).unwrap();
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, key: &str) {
    assert!(drawn(cx, key), "{key} isn't drawn");
    let at = cx.update(|_, cx| crate::ui::Ui::get(cx).anchor(key)).unwrap();
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// A connected tab is in the profile in its place, with its alias, its group and how its machine is reached, nothing
/// secret; a start has it back there at once, waiting.
#[gpui::test]
fn a_remote_tab_is_back_in_its_place_not_connected(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let tabs =
        vec![kept("a", None, None), kept("b", Some("Shop"), Some(ssh("devbox", "/srv/shop"))), kept("c", None, None)];
    let (window, mut cx, _rt) = started(cx, &machine, tabs, "b");
    connect(&window, &mut cx, "b");
    assert_eq!(connected(&window, &cx), ["b"]);
    let profile = window
        .update(&mut cx, |v, _, cx| {
            v.profile["tabGroups"] =
                json!([{ "id": "g", "name": "Work", "color": "cyan", "collapsed": false, "tabs": ["b", "c"] }]);
            v.save_tabs(cx);
            v.profile.clone()
        })
        .unwrap();
    let tab = &profile["tabs"][1];
    assert_eq!((&tab["id"], &tab["alias"], &profile["activeTab"]), (&json!("b"), &json!("Shop"), &json!("b")));
    // What a version without `remote` reads: an Open tab, no path of its own machine's.
    assert_eq!((&tab["kind"], &tab["path"], &tab["worktree"]), (&json!("open"), &Value::Null, &Value::Null));
    let mut how: Vec<&str> = tab["remote"].as_object().unwrap().keys().map(String::as_str).collect();
    how.sort_unstable();
    assert_eq!(how, ["folder", "keep", "openedAt", "path", "target", "transport", "user"], "how, and no secret");
    assert_eq!((&tab["remote"]["target"], &tab["remote"]["path"]), (&json!("devbox"), &json!("/srv/shop")));
    // As the core's types keep it.
    let typed: gitvolt_core::settings::TabState = serde_json::from_value(tab.clone()).unwrap();
    assert_eq!(serde_json::to_value(&typed).unwrap()["remote"], tab["remote"]);

    window
        .update(&mut cx, |v, _, cx| {
            v.tabs.clear();
            v.drop_idle_connections(cx);
            v.restore_tabs(None, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let names: Vec<_> = strip(&window, &cx).into_iter().map(|t| (t.0, t.1)).collect();
    let open = "Open repository".to_string();
    assert_eq!(names, [("a".into(), open.clone()), ("b".into(), "Shop".into()), ("c".into(), open)]);
    assert!(connected(&window, &cx).is_empty());
    assert_eq!(machine.starts(), 1, "the first Connect's only");
    window
        .update(&mut cx, |v, _, cx| {
            assert_eq!((v.active, v.groups()[0]["tabs"].clone()), (1, json!(["b", "c"])));
            // Saved again while it waits, the same.
            v.save_tabs(cx);
            assert_eq!(v.profile["tabs"][1], *tab);
        })
        .unwrap();
}

/// Shown at the start, clicked, gone to, saved, its connection looked at: nothing starts until Connect. That opens the
/// other tabs of the same machine too, each in its place and the shown one still shown, and no other machine's.
#[gpui::test]
fn nothing_reaches_a_machine_before_connect(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let docker = saved(RemoteTransport::Docker, "devbox", "/srv/shop");
    let tabs = vec![
        kept("shop", None, Some(ssh("devbox", "/srv/shop"))),
        kept("other", None, Some(ssh("build-01", "/srv/shop"))),
        kept("docs", None, Some(ssh("devbox", "/srv/docs"))),
        kept("container", None, Some(docker)),
        kept("user", None, Some(ssh("ada@devbox", "/srv/shop"))),
    ];
    let (window, mut cx, _rt) = started(cx, &machine, tabs, "docs");
    let shown = |cx: &VisualTestContext| window.read_with(cx, |v, _| v.tabs[v.active].state_id.clone()).unwrap();
    assert_eq!(shown(&cx), "docs");
    for i in 0..5 {
        click(&mut cx, &format!("tabx:{i}"));
        assert_eq!(window.read_with(&cx, |v, _| v.active).unwrap(), i);
        click(&mut cx, "waiting-edit");
        click(&mut cx, "waiting-back");
    }
    window
        .update(&mut cx, |v, _, cx| {
            for i in [0, 3, 2] {
                v.go_to_tab(i, cx);
            }
            v.save_tabs(cx);
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(3600));
    cx.run_until_parked();
    assert_eq!(machine.starts(), 0);
    assert!(window.read_with(&cx, |v, _| v.api.keys().is_empty()).unwrap());

    // The keyboard is on Connect, but for an Enter still held from what went to the tab.
    crate::zoom::set_key_held(true);
    cx.simulate_keystrokes("enter");
    crate::zoom::set_key_held(false);
    cx.run_until_parked();
    assert_eq!(machine.starts(), 0);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(machine.starts(), 1, "one start for the machine's tabs");
    assert_eq!(connected(&window, &cx), ["shop", "docs"]);
    let order: Vec<String> = strip(&window, &cx).into_iter().map(|t| t.0).collect();
    assert_eq!(order, ["shop", "other", "docs", "container", "user"]);
    assert_eq!(shown(&cx), "docs");
    window
        .update(&mut cx, |v, window, _| {
            assert!(v.tabs[0].stale.is_some(), "read once it's shown");
            assert!(v.focus.is_focused(window), "the keyboard goes on to the repository");
        })
        .unwrap();
}

/// It says why it couldn't connect, in its own tab, and Connect tries again; Cancel leaves it as it was. One closed, or
/// whose profile went, while it connects opens nothing.
#[gpui::test]
fn a_failed_or_cancelled_connect_leaves_the_tab_waiting(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let refused = BootError::Ssh { message: "ssh: connect to host devbox port 22: Connection refused".into() };
    *machine.fail.lock().unwrap() = Some(refused);
    let tabs = vec![
        kept("shop", None, Some(ssh("devbox", "/srv/shop"))),
        kept("docs", None, Some(ssh("devbox", "/srv/docs"))),
    ];
    let (window, mut cx, _rt) = started(cx, &machine, tabs.clone(), "shop");
    click(&mut cx, "waiting-connect");
    let (shop, docs) = (tab_id(&window, &cx, "shop"), tab_id(&window, &cx, "docs"));
    let error = form(&window, &mut cx, shop, |f| f.error.clone()).expect("why");
    assert!(error.contains("Connection refused"), "{error}");
    assert!(drawn(&mut cx, "waiting-error"));
    assert_eq!(form(&window, &mut cx, docs, |f| (f.error.clone(), f.busy.clone())), (None, None), "the other waits on");
    assert_eq!(machine.starts(), 1);
    window
        .update(&mut cx, |v, _, cx| {
            v.save_tabs(cx);
            assert_eq!(v.profile["tabs"][0]["remote"], ssh("devbox", "/srv/shop"));
        })
        .unwrap();

    *machine.fail.lock().unwrap() = None;
    window
        .update(&mut cx, |v, _, cx| {
            v.connect_waiting(shop, cx);
            assert!(v.tabs[0].connecting());
            v.cancel_remote(shop, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(connected(&window, &cx).is_empty());
    assert_eq!(form(&window, &mut cx, shop, |f| (f.error.clone(), f.busy.clone())), (None, None));
    assert!(window.read_with(&cx, |v, _| v.api.keys().is_empty()).unwrap(), "nothing left connected");

    // Closed meanwhile, and another profile's tabs up meanwhile.
    window
        .update(&mut cx, |v, _, cx| {
            v.connect_waiting(docs, cx);
            v.drop_tabs(&["docs".into()], [None, None], true, cx);
            assert!(v.closed_tabs.is_empty());
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(strip(&window, &cx).len(), 1);
    connect(&window, &mut cx, "shop");
    assert_eq!(connected(&window, &cx), ["shop"], "the second try");
}

/// A profile's tabs come up waiting, and the connections of the one left end.
#[gpui::test]
fn a_profile_switch_ends_the_connections_and_comes_back_waiting(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt) =
        started(cx, &machine, vec![kept("shop", None, Some(ssh("devbox", "/srv/shop")))], "shop");
    connect(&window, &mut cx, "shop");
    let state =
        |profile: Value| json!({ "profile": profile, "settings": { "remoteRepositories": true }, "profiles": [] });
    let first = window.read_with(&cx, |v, _| v.profile.clone()).unwrap();
    let other = json!({ "id": "q", "recent": [], "tabs": [kept("x", None, Some(ssh("build-01", "/srv/x")))] });
    let up = |cx: &mut VisualTestContext, profile: Value| {
        window.update(cx, |v, _, cx| v.adopt_state(state(profile), cx)).unwrap();
        cx.run_until_parked();
    };
    up(&mut cx, other.clone());
    assert_eq!(strip(&window, &cx), [("x".into(), "x".into(), None)]);
    assert!(window.read_with(&cx, |v, _| v.api.keys().is_empty()).unwrap());
    up(&mut cx, first.clone());
    assert_eq!(strip(&window, &cx), [("shop".into(), "shop".into(), None)]);
    assert_eq!(machine.starts(), 1);

    // Left while it connects: its repository doesn't open in the other profile.
    let id = tab_id(&window, &cx, "shop");
    window
        .update(&mut cx, |v, _, cx| {
            v.connect_waiting(id, cx);
            v.adopt_state(state(other), cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(strip(&window, &cx), [("x".into(), "x".into(), None)]);
}

/// Remote repositories turned off: the tab stays and shows what the Remote box does, its button included.
#[gpui::test]
fn turned_off_the_tab_stays_and_offers_to_turn_them_on(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let (window, mut cx, _rt) =
        started(cx, &machine, vec![kept("shop", None, Some(ssh("devbox", "/srv/shop")))], "shop");
    let set = |cx: &mut VisualTestContext, on: bool| {
        window
            .update(cx, |v, _, cx| {
                v.settings["remoteRepositories"] = json!(on);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
    };
    set(&mut cx, false);
    assert!(drawn(&mut cx, "waiting-what") && drawn(&mut cx, "remote-enable") && !drawn(&mut cx, "waiting-connect"));
    connect(&window, &mut cx, "shop");
    assert_eq!((machine.starts(), strip(&window, &cx).len()), (0, 1));
    set(&mut cx, true);
    assert!(drawn(&mut cx, "waiting-connect") && !drawn(&mut cx, "remote-enable"));
}

/// "Edit connection…" is the form, filled in; what Connect there asks for is what the tab is from then on.
#[gpui::test]
fn an_edited_connection_is_the_tabs(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let mut shop = ssh("devbox", "/srv/shop");
    shop["folder"] = json!("cache");
    let (window, mut cx, _rt) = started(cx, &machine, vec![kept("shop", None, Some(shop.clone()))], "shop");
    let id = tab_id(&window, &cx, "shop");
    click(&mut cx, "waiting-edit");
    let host = form(&window, &mut cx, id, |f| f.host.clone());
    assert!(window.update(&mut cx, |_, window, cx| host.read(cx).is_focused(window)).unwrap());
    type_in(&window, &mut cx, id, |f| &f.host, "devbox-2");
    let place = |cx: &VisualTestContext| window.read_with(cx, |v, _| v.tabs[0].waiting_place()).unwrap();
    click(&mut cx, "waiting-back");
    assert_eq!(place(&cx).as_deref(), Some("devbox:/srv/shop"));
    click(&mut cx, "waiting-edit");
    assert_eq!(host.read_with(&cx, |i, _| i.text().to_string()), "devbox", "filled in again");

    *machine.fail.lock().unwrap() = Some(BootError::Ssh { message: "no route".into() });
    type_in(&window, &mut cx, id, |f| &f.host, "devbox-2");
    type_in(&window, &mut cx, id, |f| &f.path, "/srv/shop-2");
    window.update(&mut cx, |v, _, cx| v.connect_remote(id, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(place(&cx).as_deref(), Some("devbox-2:/srv/shop-2"));
    let (kept, name) =
        window.read_with(&cx, |v, _| (v.profile["tabs"][0]["remote"].clone(), v.tabs[0].name.clone())).unwrap();
    assert_eq!((&kept["target"], &kept["folder"], name.as_ref()), (&json!("devbox-2"), &json!("cache"), "shop-2"));
    assert_eq!(machine.starts.lock().unwrap()[0].options.folder, AgentFolder::Cache);
}

/// The answer to one tab's `noexec` question does for the machine's others, now and at the next start.
#[gpui::test]
fn the_folder_agreed_to_is_the_other_tabs_too(cx: &mut TestAppContext) {
    let machine = Machine { noexec: true, ..Default::default() };
    let tabs = vec![
        kept("shop", None, Some(ssh("devbox", "/srv/shop"))),
        kept("docs", None, Some(ssh("devbox", "/srv/docs"))),
    ];
    let (window, mut cx, _rt) = started(cx, &machine, tabs, "shop");
    click(&mut cx, "waiting-connect");
    click(&mut cx, "remote-use-cache");
    assert_eq!(connected(&window, &cx), ["shop", "docs"]);
    let kept = window.read_with(&cx, |v, _| v.profile["tabs"].clone()).unwrap();
    assert_eq!((&kept[0]["remote"]["folder"], &kept[1]["remote"]["folder"]), (&json!("cache"), &json!("cache")));
}

/// It's another machine's repository, not a blank tab: a path opened, or Ctrl+O, leaves it; its menu copies its path there
/// and says its files aren't here; the title names it; and it's saved with its group, which connects once reopened.
#[gpui::test]
fn a_waiting_tab_is_neither_blank_nor_this_machines(cx: &mut TestAppContext) {
    let machine = Machine::default();
    let shop = ssh("devbox", "/srv/shop");
    let (window, mut cx, _rt) = started(cx, &machine, vec![kept("shop", None, Some(shop.clone()))], "shop");
    window
        .update(&mut cx, |v, window, cx| {
            v.open("/gone/x".into(), cx);
            v.go_to_tab(0, cx);
            assert!(crate::commands::invoke("file.openRepo", v, window, cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |v, _, cx| {
            assert_eq!((v.tabs.len(), v.active, v.tabs[0].state_id.as_str()), (2, 1, "shop"));
            assert_eq!(v.tabs[0].open_screen.as_ref().unwrap().error, None, "the path wasn't asked of it");
            assert_eq!(v.tabs[0].waiting_title().as_deref(), Some("devbox:shop"));
            let rows = v.tab_rows(0, &cx.weak_entity());
            let row = |id: &str| {
                let of = |r: &MenuRow| matches!(r, MenuRow::Action(a) if a.id.as_ref() == id);
                let Some(MenuRow::Action(a)) = rows.iter().find(|r| of(r)) else { panic!("no {id}") };
                (a.tooltip.to_string(), a.disabled.as_ref().map(|d| d.to_string()))
            };
            assert_eq!(row("tab.copyPath"), ("Copy \"/srv/shop\"".into(), None));
            for id in ["tab.openFolder", "tab.openEditor"] {
                assert_eq!(row(id).1.as_deref(), Some(crate::open_in::NOT_HERE), "{id}");
            }
            v.profile["tabGroups"] =
                json!([{ "id": "g", "name": "Work", "color": "cyan", "collapsed": false, "tabs": ["shop"] }]);
            v.save_and_close_group_now("g", cx);
            assert_eq!(v.profile["savedGroups"][0]["tabs"][0]["remote"], shop);
        })
        .unwrap();
    assert_eq!(machine.starts(), 0);
    window.update(&mut cx, |v, _, cx| v.reopen_saved_group("g", cx)).unwrap();
    cx.run_until_parked();
    assert_eq!((machine.starts(), connected(&window, &cx).len()), (1, 1), "reopening is the user's click");
}
