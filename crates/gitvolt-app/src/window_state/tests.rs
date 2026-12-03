use super::*;

fn screen(name: &str, x: f64, y: f64, w: f64, h: f64) -> Screen {
    // A 32 px top bar, like GNOME's.
    Screen { name: Some(name.into()), bounds: Rect::new(x, y, w, h), work_area: Rect::new(x, y + 32.0, w, h - 32.0) }
}

fn laptop() -> Screen {
    screen("eDP-1", 0.0, 0.0, 1920.0, 1200.0)
}

fn external() -> Screen {
    screen("DP-1", 1920.0, 0.0, 2560.0, 1440.0)
}

fn saved_on(s: &Screen, x: f64, y: f64, w: f64, h: f64) -> WindowGeometry {
    WindowGeometry { x: Some(x), y: Some(y), width: w, height: h, maximized: false, monitor: Some(s.identity()) }
}

#[test]
fn a_window_on_a_monitor_still_there_comes_back_in_place() {
    let g = saved_on(&external(), 2100.0, 100.0, 1600.0, 900.0);
    let p = placement(&g, &[laptop(), external()], Some(0), true).unwrap();
    assert_eq!(p, Placement { position: Some((2100.0, 100.0)), size: (1600.0, 900.0), maximized: false });
}

#[test]
fn a_monitor_that_moved_in_the_layout_takes_the_window_with_it() {
    let g = saved_on(&external(), 2100.0, 100.0, 1600.0, 900.0);
    // The external monitor is now left of the laptop.
    let moved = screen("DP-1", -2560.0, 0.0, 2560.0, 1440.0);
    let p = placement(&g, &[laptop(), moved], Some(0), true).unwrap();
    assert_eq!(p.position, Some((-2560.0 + 180.0, 100.0)));
}

#[test]
fn a_monitor_that_is_gone_centres_the_window_on_the_primary_one() {
    let g = saved_on(&external(), 2100.0, 100.0, 1600.0, 900.0);
    let p = placement(&g, &[laptop()], Some(0), true).unwrap();
    // Work area 0,32 1920x1168.
    assert_eq!(p, Placement { position: Some((160.0, 166.0)), size: (1600.0, 900.0), maximized: false });
}

#[test]
fn the_fallback_clamps_the_saved_size_to_the_work_area() {
    let g = saved_on(&external(), 1920.0, 32.0, 2560.0, 1400.0);
    let p = placement(&g, &[laptop()], Some(0), true).unwrap();
    assert_eq!(p, Placement { position: Some((0.0, 32.0)), size: (1920.0, 1168.0), maximized: false });
}

#[test]
fn a_window_mostly_offscreen_is_recentred() {
    // On its monitor by name, but 90 % off the right edge of everything.
    let g = saved_on(&laptop(), 1800.0, 100.0, 1200.0, 800.0);
    let p = placement(&g, &[laptop()], Some(0), true).unwrap();
    assert_eq!(p.position, Some((360.0, 216.0)));
    // Half on screen is enough to stay.
    let g = saved_on(&laptop(), 1320.0, 100.0, 1200.0, 800.0);
    assert_eq!(placement(&g, &[laptop()], Some(0), true).unwrap().position, Some((1320.0, 100.0)));
}

#[test]
fn a_window_too_big_for_its_smaller_monitor_shrinks_onto_it() {
    // Same connector, lower resolution now.
    let g = saved_on(&external(), 1940.0, 40.0, 2500.0, 1380.0);
    let smaller = screen("DP-1", 1920.0, 0.0, 1920.0, 1080.0);
    let p = placement(&g, &[laptop(), smaller], Some(0), true).unwrap();
    assert_eq!(p, Placement { position: Some((1920.0, 32.0)), size: (1920.0, 1048.0), maximized: false });
}

#[test]
fn the_primary_monitor_is_the_fallback_not_the_first() {
    let g = saved_on(&screen("HDMI-1", 5000.0, 0.0, 1920.0, 1080.0), 5100.0, 100.0, 1000.0, 600.0);
    let p = placement(&g, &[laptop(), external()], Some(1), true).unwrap();
    // DP-1's work area: 1920,32 2560x1408.
    assert_eq!(p.position, Some((1920.0 + 780.0, 32.0 + 404.0)));
}

#[test]
fn maximized_comes_back_on_top_of_the_normal_rect_even_on_fallback() {
    let mut g = saved_on(&external(), 2100.0, 100.0, 1600.0, 900.0);
    g.maximized = true;
    assert!(placement(&g, &[laptop(), external()], Some(0), true).unwrap().maximized);
    let p = placement(&g, &[laptop()], Some(0), true).unwrap();
    assert!(p.maximized);
    assert_eq!(p.position, Some((160.0, 166.0)));
}

#[test]
fn without_self_positioning_only_the_size_comes_back() {
    let mut g = saved_on(&external(), 2100.0, 100.0, 2400.0, 900.0);
    g.maximized = true;
    let p = placement(&g, &[laptop(), external()], Some(0), false).unwrap();
    assert_eq!(p, Placement { position: None, size: (1920.0, 900.0), maximized: true });
    // Saved on Wayland: no position at all.
    let g = WindowGeometry { width: 1200.0, height: 700.0, ..Default::default() };
    assert_eq!(placement(&g, &[laptop()], Some(0), true).unwrap().position, None);
}

#[test]
fn a_monitor_saved_without_a_name_is_matched_by_its_rect() {
    let mut g = saved_on(&external(), 2100.0, 100.0, 1600.0, 900.0);
    g.monitor.as_mut().unwrap().name = None;
    let unnamed = Screen { name: None, ..external() };
    assert_eq!(placement(&g, &[laptop(), unnamed], Some(0), true).unwrap().position, Some((2100.0, 100.0)));
    // Different rect: gone.
    let other = Screen { name: None, ..screen("", 1920.0, 0.0, 1920.0, 1080.0) };
    assert_eq!(placement(&g, &[laptop(), other], Some(0), true).unwrap().position, Some((160.0, 166.0)));
}

#[test]
fn unusable_or_screenless_geometry() {
    let g = WindowGeometry { width: 0.0, height: 700.0, ..Default::default() };
    assert_eq!(placement(&g, &[laptop()], Some(0), true), None);
    let g = WindowGeometry { width: f64::NAN, height: 700.0, ..Default::default() };
    assert_eq!(placement(&g, &[laptop()], Some(0), true), None);
    let g = saved_on(&laptop(), 10.0, 40.0, 1000.0, 700.0);
    assert_eq!(
        placement(&g, &[], None, true),
        Some(Placement { position: None, size: (1000.0, 700.0), maximized: false })
    );
}

/// A monitor with no panel or dock: its work area is all of it.
fn bare(name: &str, x: f64, y: f64, w: f64, h: f64) -> Screen {
    Screen { name: Some(name.into()), bounds: Rect::new(x, y, w, h), work_area: Rect::new(x, y, w, h) }
}

fn covers(p: &Placement, s: &Screen) -> bool {
    let (x, y) = p.position.unwrap();
    Rect::new(x, y, p.size.0, p.size.1).same_as(&s.bounds)
}

#[test]
fn a_window_never_comes_back_as_all_of_a_monitor_with_no_panel() {
    // Saved at exactly the monitor's rect (mutter fitted it there after a change of monitors):
    // asked for again, mutter would make it full screen. 90 % of it, in its middle.
    let side = bare("HDMI-1", 1920.0, 0.0, 1280.0, 800.0);
    let g = saved_on(&side, 1920.0, 0.0, 1280.0, 800.0);
    let p = placement(&g, &[laptop(), side.clone()], Some(0), true).unwrap();
    assert_eq!(p, Placement { position: Some((1920.0 + 64.0, 40.0)), size: (1152.0, 720.0), maximized: false });
    assert!(!covers(&p, &side));
    // Bigger than it: the same.
    let g = saved_on(&side, 1900.0, -20.0, 1500.0, 900.0);
    assert_eq!(placement(&g, &[laptop(), side.clone()], Some(0), true).unwrap().size, (1152.0, 720.0));
    // Its maximized state stays.
    let g = WindowGeometry { maximized: true, ..saved_on(&side, 1920.0, 0.0, 1280.0, 800.0) };
    assert!(placement(&g, &[laptop(), side.clone()], Some(0), true).unwrap().maximized);
    // The same centred on a bare primary monitor, its own gone.
    let g = saved_on(&external(), 1920.0, 0.0, 2560.0, 1440.0);
    let p = placement(&g, std::slice::from_ref(&side), Some(0), true).unwrap();
    assert!(!covers(&p, &side));
    // Anything that leaves some of the monitor out is kept, as is all of a work area that a
    // panel makes smaller than its monitor.
    let g = saved_on(&side, 1920.0, 0.0, 1280.0, 799.0);
    assert_eq!(placement(&g, &[laptop(), side.clone()], Some(0), true).unwrap().size, (1280.0, 799.0));
    let g = saved_on(&laptop(), 0.0, 32.0, 1920.0, 1168.0);
    assert_eq!(
        placement(&g, &[laptop()], Some(0), true).unwrap(),
        Placement { position: Some((0.0, 32.0)), size: (1920.0, 1168.0), maximized: false }
    );
}

#[test]
fn a_window_put_back_on_a_monitor_with_no_panel_is_never_all_of_it() {
    // The dock's strut isn't back yet when the window is put back: no work area to keep off.
    let primary = bare("eDP-1", 0.0, 0.0, 1280.0, 800.0);
    let now = observed(1915.0, 100.0, 2400.0, 1300.0, &primary);
    let p = back_on_screen(&now, std::slice::from_ref(&primary), Some(0)).unwrap();
    assert_eq!(p, Placement { position: Some((64.0, 40.0)), size: (1152.0, 720.0), maximized: false });
    assert!(!covers(&p, &primary));
}

fn observed(x: f64, y: f64, w: f64, h: f64, monitor: &Screen) -> Observed {
    Observed {
        position: Some((x, y)),
        size: (w, h),
        maximized: false,
        minimized: false,
        monitor: Some(monitor.identity()),
    }
}

#[test]
fn a_window_left_at_the_edge_by_an_unplugged_monitor_is_centred_on_the_primary_one() {
    // On the external monitor, unplugged: macOS left its left edge at the laptop's right edge.
    let now = observed(1915.0, 100.0, 1600.0, 900.0, &laptop());
    let p = back_on_screen(&now, &[laptop()], Some(0)).unwrap();
    assert_eq!(p, Placement { position: Some((160.0, 166.0)), size: (1600.0, 900.0), maximized: false });
    // Larger than what's left: fitted to its work area.
    let now = observed(1915.0, 100.0, 2400.0, 1300.0, &laptop());
    assert_eq!(
        back_on_screen(&now, &[laptop()], Some(0)).unwrap(),
        Placement { position: Some((0.0, 32.0)), size: (1920.0, 1168.0), maximized: false }
    );
}

#[test]
fn a_window_still_mostly_on_screen_stays_after_the_monitors_change() {
    let now = observed(2100.0, 100.0, 1600.0, 900.0, &external());
    assert_eq!(back_on_screen(&now, &[laptop(), external()], Some(0)), None);
    // Half on screen is enough, as at startup.
    let now = observed(1320.0, 100.0, 1200.0, 800.0, &laptop());
    assert_eq!(back_on_screen(&now, &[laptop()], Some(0)), None);
}

#[test]
fn a_maximized_minimized_or_unplaced_window_is_left_to_the_system() {
    let off = observed(1915.0, 100.0, 1600.0, 900.0, &laptop());
    assert_eq!(back_on_screen(&Observed { maximized: true, ..off.clone() }, &[laptop()], Some(0)), None);
    assert_eq!(back_on_screen(&Observed { minimized: true, ..off.clone() }, &[laptop()], Some(0)), None);
    assert_eq!(back_on_screen(&Observed { position: None, ..off.clone() }, &[laptop()], Some(0)), None);
    assert_eq!(back_on_screen(&off, &[], None), None);
}

#[test]
fn a_normal_window_saves_what_it_sees() {
    let g = next_saved(None, observed(100.0, 50.0, 1400.0, 800.0, &laptop()), (1600.0, 900.0)).unwrap();
    assert_eq!(g, saved_on(&laptop(), 100.0, 50.0, 1400.0, 800.0));
}

#[test]
fn maximized_keeps_the_last_normal_rect() {
    let prev = saved_on(&laptop(), 100.0, 50.0, 1400.0, 800.0);
    let now = Observed { maximized: true, ..observed(0.0, 32.0, 1920.0, 1168.0, &laptop()) };
    let g = next_saved(Some(&prev), now, (1600.0, 900.0)).unwrap();
    assert_eq!(g, WindowGeometry { maximized: true, ..prev });
}

#[test]
fn maximized_with_nothing_saved_yet_keeps_the_default_size() {
    let now = Observed { maximized: true, ..observed(0.0, 32.0, 1920.0, 1168.0, &laptop()) };
    let g = next_saved(None, now, (1600.0, 900.0)).unwrap();
    assert_eq!(
        g,
        WindowGeometry {
            x: None,
            y: None,
            width: 1600.0,
            height: 900.0,
            maximized: true,
            monitor: Some(laptop().identity())
        }
    );
}

#[test]
fn maximized_onto_another_monitor_moves_the_normal_rect_along() {
    let prev = saved_on(&laptop(), 100.0, 50.0, 1400.0, 800.0);
    let now = Observed { maximized: true, ..observed(1920.0, 32.0, 2560.0, 1408.0, &external()) };
    let g = next_saved(Some(&prev), now, (1600.0, 900.0)).unwrap();
    assert_eq!(g, WindowGeometry { maximized: true, ..saved_on(&external(), 2020.0, 50.0, 1400.0, 800.0) });
    // And it restores there, maximized.
    let p = placement(&g, &[laptop(), external()], Some(0), true).unwrap();
    assert_eq!(p, Placement { position: Some((2020.0, 50.0)), size: (1400.0, 800.0), maximized: true });
}

#[test]
fn minimized_saves_nothing() {
    let prev = saved_on(&laptop(), 100.0, 50.0, 1400.0, 800.0);
    let now = Observed { minimized: true, ..observed(-32000.0, -32000.0, 160.0, 28.0, &laptop()) };
    assert_eq!(next_saved(Some(&prev), now, (1600.0, 900.0)), None);
}

#[test]
fn self_positioning_only_on_x11() {
    assert!(can_self_position(Some("x11"), Some("wayland-0")));
    assert!(can_self_position(Some("x11,wayland"), None));
    assert!(!can_self_position(Some("wayland"), None));
    assert!(!can_self_position(Some("wayland,x11"), Some("wayland-0")));
    assert!(can_self_position(None, None));
    assert!(can_self_position(Some(""), Some("")));
    assert!(!can_self_position(None, Some("wayland-0")));
}

/// Wider than the external monitor, right of it.
fn wide() -> Screen {
    screen("DP-2", 4480.0, 0.0, 3440.0, 1440.0)
}

fn asked(x: f64, y: f64, w: f64, h: f64) -> Placement {
    Placement { position: Some((x, y)), size: (w, h), maximized: false }
}

#[test]
fn the_screen_holding_a_rect_is_the_one_with_most_of_it() {
    let screens = [laptop(), external(), wide()];
    let on = |x, w| screen_holding(&Rect::new(x, 100.0, w, 800.0), &screens).and_then(|s| s.name.clone());
    assert_eq!(on(4620.0, 3182.0), Some("DP-2".into()));
    // Straddling: the larger share wins.
    assert_eq!(on(1700.0, 1000.0), Some("DP-1".into()));
    assert_eq!(on(-5000.0, 1000.0), None);
}

#[test]
fn a_window_shown_where_it_was_asked_is_left_alone() {
    let place = asked(4620.0, 66.0, 3182.0, 1296.0);
    let now = observed(4620.0, 66.0, 3182.0, 1296.0, &wide());
    assert_eq!(fixes(&place, Some(&wide().identity()), &now), vec![]);
    // Off by a pixel of rounding is still there.
    let now = observed(4621.0, 65.0, 3181.0, 1296.0, &wide());
    assert_eq!(fixes(&place, Some(&wide().identity()), &now), vec![]);
}

#[test]
fn a_window_shown_on_another_monitor_is_moved_back_then_resized() {
    // The window manager placed it on the monitor it chose, fitted to it.
    let place = asked(4620.0, 66.0, 3182.0, 1296.0);
    let now = observed(1920.0, 32.0, 2560.0, 1296.0, &external());
    assert_eq!(
        fixes(&place, Some(&wide().identity()), &now),
        vec![Fix::Move(4620.0, 66.0), Fix::Resize(3182.0, 1296.0)]
    );
}

#[test]
fn a_window_the_window_manager_maximized_is_unmaximized_before_it_is_put_back() {
    // The user's 3189x1299 on a 3440x1440 monitor: mutter maximizes a window that maps over
    // 80 % of the work area.
    let place = asked(4624.0, 76.0, 3189.0, 1299.0);
    let target = wide().identity();
    let now = Observed { maximized: true, ..observed(4480.0, 0.0, 3440.0, 1401.0, &wide()) };
    assert_eq!(fixes(&place, Some(&target), &now), vec![Fix::Unmaximize]);
    // Unmaximized, it's at mutter's own restore rect, 80 % of the work area: now moved and
    // resized, not before, or mutter's late restore undoes it.
    let now = observed(4662.0, 75.0, 3076.0, 1251.0, &wide());
    assert_eq!(fixes(&place, Some(&target), &now), vec![Fix::Move(4624.0, 76.0), Fix::Resize(3189.0, 1299.0)]);
    // Then it's where it was asked: at the size it was closed at.
    let now = observed(4624.0, 76.0, 3189.0, 1299.0, &wide());
    assert_eq!(fixes(&place, Some(&target), &now), vec![]);
    // Each step is checked once it has gone quiet, a few times at most, then shown.
    assert_eq!(reveal_after(&[Fix::Unmaximize], 1), None);
    assert_eq!(next_step(1, SETTLE_DEADLINE + Duration::from_millis(1)), Next::Check);
    assert_eq!(reveal_after(&[], 3), Some(Reveal::PutBack));
    assert_eq!(next_step(MAX_CHECKS, Duration::from_millis(900)), Next::Reveal(Reveal::PutBack));
}

#[test]
fn a_window_shown_on_its_monitor_but_moved_or_shrunk_is_put_back() {
    let place = asked(4620.0, 66.0, 3182.0, 1296.0);
    let want = vec![Fix::Move(4620.0, 66.0), Fix::Resize(3182.0, 1296.0)];
    let target = wide().identity();
    assert_eq!(fixes(&place, Some(&target), &observed(4800.0, 66.0, 3182.0, 1296.0, &wide())), want);
    assert_eq!(fixes(&place, Some(&target), &observed(4620.0, 66.0, 2560.0, 1296.0, &wide())), want);
    // No position reported: it can't be shown to be in place.
    let now = Observed { position: None, ..observed(0.0, 0.0, 3182.0, 1296.0, &wide()) };
    assert_eq!(fixes(&place, Some(&target), &now), want);
}

#[test]
fn a_maximized_window_only_has_to_be_on_its_monitor() {
    let place = Placement { maximized: true, ..asked(4620.0, 66.0, 3182.0, 1296.0) };
    let target = wide().identity();
    let now = Observed { maximized: true, ..observed(4480.0, 32.0, 3440.0, 1408.0, &wide()) };
    assert_eq!(fixes(&place, Some(&target), &now), vec![]);
    // Maximized on the wrong one: unmaximized, then back to the normal rect on the right one,
    // then maximized there.
    let now = Observed { maximized: true, ..observed(1920.0, 32.0, 2560.0, 1408.0, &external()) };
    assert_eq!(fixes(&place, Some(&target), &now), vec![Fix::Unmaximize]);
    let now = observed(2000.0, 100.0, 2048.0, 1126.0, &external());
    assert_eq!(
        fixes(&place, Some(&target), &now),
        vec![Fix::Move(4620.0, 66.0), Fix::Resize(3182.0, 1296.0), Fix::Maximize]
    );
}

#[test]
fn a_window_built_without_a_position_is_where_the_window_manager_put_it() {
    let place = Placement { position: None, size: (1200.0, 700.0), maximized: false };
    assert_eq!(fixes(&place, None, &observed(10.0, 40.0, 900.0, 700.0, &laptop())), vec![]);
}

#[test]
fn without_a_known_monitor_the_rect_decides() {
    let place = asked(2100.0, 100.0, 1600.0, 900.0);
    let now = Observed { monitor: None, ..observed(2100.0, 100.0, 1600.0, 900.0, &external()) };
    assert_eq!(fixes(&place, Some(&external().identity()), &now), vec![]);
    let now = observed(160.0, 166.0, 1600.0, 900.0, &laptop());
    assert_eq!(fixes(&place, None, &now).len(), 2);
}

#[test]
fn only_a_window_built_with_a_position_is_hidden_until_placed() {
    assert_eq!(veiled(Some(&asked(4620.0, 66.0, 3182.0, 1296.0))), cfg!(target_os = "linux"));
    // Wayland, or no saved position: the window manager's place stands, nothing to hide.
    assert!(!veiled(Some(&Placement { position: None, size: (1200.0, 700.0), maximized: false })));
    // First launch: nothing saved.
    assert!(!veiled(None));
}

#[test]
fn a_window_mutter_would_maximize_is_built_smaller_then_given_its_size() {
    let screens = [external(), wide()];
    let place = asked(4624.0, 76.0, 3189.0, 1299.0);
    let (w, h) = build_size(&place, &screens);
    if cfg!(target_os = "linux") {
        // Under 70 % of the smaller monitor's work area (2560x1408), in proportion.
        assert_eq!((w, h), (2488.0, 1013.0));
        // With a 39 px title bar it maps well under mutter's 80 % on either monitor.
        assert!(w * (h + 39.0) < 0.8 * 2560.0 * 1408.0);
        // Settling then gives it its size.
        let now = observed(4580.0, 199.0, w, h, &wide());
        assert_eq!(
            fixes(&place, Some(&wide().identity()), &now),
            vec![Fix::Move(4624.0, 76.0), Fix::Resize(3189.0, 1299.0)]
        );
    } else {
        assert_eq!((w, h), place.size);
    }
    // A window small enough, a maximized one, or one that won't be settled (no position):
    // built at its size.
    assert_eq!(build_size(&asked(4624.0, 76.0, 1600.0, 900.0), &screens), (1600.0, 900.0));
    let maximized = Placement { maximized: true, ..place.clone() };
    assert_eq!(build_size(&maximized, &screens), (3189.0, 1299.0));
    let unplaced = Placement { position: None, ..place };
    assert_eq!(build_size(&unplaced, &screens), (3189.0, 1299.0));
    assert_eq!(build_size(&asked(0.0, 0.0, 3189.0, 1299.0), &[]), (3189.0, 1299.0));
}

#[test]
fn a_quiet_window_is_checked_then_shown() {
    assert_eq!(next_step(0, Duration::from_millis(300)), Next::Check);
    // Put back: checked again once its moves have gone quiet, up to MAX_CHECKS times.
    assert_eq!(next_step(1, Duration::from_millis(600)), Next::Check);
    assert_eq!(next_step(MAX_CHECKS, Duration::from_millis(1200)), Next::Reveal(Reveal::PutBack));
    // Shown too late to check: left where it is, and shown.
    assert_eq!(next_step(0, SETTLE_DEADLINE + Duration::from_millis(1)), Next::Reveal(Reveal::Fallback));
}

#[test]
fn a_window_in_place_is_shown_at_once_one_put_back_once_checked_again() {
    assert_eq!(reveal_after(&[], 1), Some(Reveal::InPlace));
    assert_eq!(reveal_after(&[Fix::Move(4620.0, 66.0), Fix::Resize(3182.0, 1296.0)], 1), None);
    assert_eq!(reveal_after(&[], 2), Some(Reveal::PutBack));
}

#[test]
fn the_veil_lifts_once_whichever_reason_comes_first() {
    let lifts = Arc::new(AtomicU64::new(0));
    let counted = lifts.clone();
    let veil = Veil::new(move || _ = counted.fetch_add(1, Ordering::SeqCst));
    assert!(!veil.lifted());
    assert!(veil.lift(Reveal::PutBack));
    assert!(veil.lifted());
    // The fallback timer, firing after it settled, does nothing.
    assert!(!veil.lift(Reveal::Fallback));
    assert_eq!(lifts.load(Ordering::SeqCst), 1);
}
