//! Tap tests: the Settings controls and the exit intent.

use crate::config::{Config, UsbMode};
use crate::light::Light;
use crate::net::Outbox;
use crate::sched::Wave;
use crate::session::testkit::*;
use crate::session::Session;
use crate::state::State;
use crate::sysops::tests::Fake;
use crate::view::View;
use feeds::cache::Cache;
use screen::Orientation;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use ui::{QueueId, Setting, Target};

#[test]
fn settings_round_trip_from_dashboard_and_item() {
    let mut t = session("setrt");
    let s = &mut t.s;
    let now = Instant::now();
    s.on_tap(Some(&Target::Settings), now, 0, no_drain);
    assert!(matches!(&s.view, View::Settings { from } if **from == View::Dashboard));
    s.render(0);
    assert!(s.frame.is_some());
    s.on_tap(Some(&Target::Back), now, 0, no_drain);
    assert_eq!(s.view, View::Dashboard);
    // From an item on page 1: Back returns to that very page.
    cache_index(s, 3, |_| None);
    open(s, "e01");
    s.view.set_page(1);
    let before = s.view.clone();
    s.on_tap(Some(&Target::Settings), now, 0, no_drain);
    assert!(matches!(s.view, View::Settings { .. }));
    s.on_tap(Some(&Target::Back), now, 0, no_drain);
    assert_eq!(s.view, before);
    assert_eq!(s.view.page(), 1);
}

#[test]
fn auto_away_tap_sets_and_persists_the_pref() {
    let mut t = session("autoaway");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    for (i, m) in ui::AUTO_AWAY_CHOICES_MIN.iter().enumerate() {
        let r = s.on_tap(
            Some(&Target::Set(Setting::AutoAway(i as u8))),
            now,
            0,
            no_drain,
        );
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.prefs.auto_away_min, Some(*m));
        assert_eq!(s.auto_away_min(), *m, "in force at once");
        let (st, err) = State::load(&s.state_path);
        assert_eq!(err, None);
        assert_eq!(st.prefs.auto_away_min, Some(*m), "persisted");
    }
}

#[test]
fn auto_away_out_of_range_changes_nothing_and_draws_nothing() {
    let mut t = session("autoaway-oor");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    s.on_tap(Some(&Target::Set(Setting::AutoAway(1))), now, 0, no_drain);
    let r = s.on_tap(Some(&Target::Set(Setting::AutoAway(4))), now, 0, no_drain);
    assert!(r.draws.is_empty());
    assert_eq!(s.prefs.auto_away_min, Some(5));
}

#[test]
fn settings_input_maps_auto_away_to_its_index_and_a_custom_value_to_none() {
    let mut t = session("autoaway-input");
    let s = &mut t.s;
    for (i, m) in ui::AUTO_AWAY_CHOICES_MIN.iter().enumerate() {
        s.prefs.auto_away_min = Some(*m);
        assert_eq!(s.settings_input().auto_away, i as u8, "{m} min");
    }
    s.prefs.auto_away_min = Some(7);
    assert_eq!(
        usize::from(s.settings_input().auto_away),
        ui::AUTO_AWAY_CHOICES_MIN.len(),
        "a custom 7 selects no segment"
    );
}

#[test]
fn settings_taps_persist_overrides_and_apply() {
    let mut t = session("setovr");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    assert_eq!(s.refresh_secs(), 1800);
    let stale = s.stale_after();
    assert_eq!(stale, 3600);
    let tap = |s: &mut Session, t: Target| s.on_tap(Some(&t), now, 0, no_drain);
    let r = tap(s, Target::Set(Setting::ReaderSize(2)));
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    tap(s, Target::Set(Setting::Density(0)));
    tap(s, Target::Set(Setting::Refresh(0)));
    tap(s, Target::Set(Setting::Suspend(false)));
    tap(s, Target::Set(Setting::UsbMode(1)));
    assert_eq!(s.settings_input().burn_style, 0, "default Arc");
    let r = tap(s, Target::Set(Setting::BurnStyle(2)));
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.dashboard_input(0).burn_style, ui::BurnStyle::Bars);
    let launch_usb = s.cfg.usb;
    assert_eq!(s.refresh_secs(), 900, "15 min");
    assert_eq!(
        s.stale_after(),
        1800,
        "stale follows the effective interval"
    );
    assert!(!s.suspend_enabled());
    assert_eq!(
        s.cfg.usb, launch_usb,
        "the running session keeps its launch USB mode"
    );
    // Out-of-range indices change nothing.
    tap(s, Target::Set(Setting::ReaderSize(3)));
    tap(s, Target::Set(Setting::Refresh(3)));
    tap(s, Target::Set(Setting::UsbMode(2)));
    let r = tap(s, Target::Set(Setting::BurnStyle(3)));
    assert!(r.draws.is_empty(), "out of range burn style");
    assert_eq!(s.prefs.burn_style, Some(2));
    assert_eq!(s.prefs.reader_size, Some(2));
    assert_eq!(s.prefs.refresh_min, Some(15));
    let (st, err) = State::load(&s.state_path);
    assert_eq!(err, None);
    assert_eq!(
        (
            st.prefs.reader_size,
            st.prefs.density,
            st.prefs.refresh_min,
            st.prefs.suspend
        ),
        (Some(2), Some(0), Some(15), Some(false))
    );
    assert_eq!(st.prefs.usb_mode, Some(UsbMode::Handback));
    assert_eq!(st.prefs.burn_style, Some(2), "burn style persisted");
    // The Settings frame shows the new values.
    let i = s.settings_input();
    assert_eq!(
        (i.reader_size, i.density, i.refresh, i.suspend, i.usb_mode),
        (2, 0, 0, false, 1)
    );
    // The orientation segment and the shared handlers work from Settings.
    tap(s, Target::Set(Setting::Orientation(1)));
    assert_eq!(s.orientation, Orientation::Landscape);
    let r = tap(s, Target::Set(Setting::Orientation(1)));
    assert!(r.draws.is_empty(), "already landscape");
    tap(s, Target::Light(2));
    assert_eq!(s.light.selected(), 2);
    // A new session on the saved state starts with the overrides.
    let (outbox, _) = Outbox::load(&t.dir.join("outbox2.json"));
    let mut ops = Fake::default();
    let light = Light::new(&mut ops, true, [0, 4, 8], 1);
    let s2 = Session::new(
        Config::default(),
        Cache::new(t.dir.join("cache")),
        &st,
        light,
        Box::new(ops),
        Arc::new(Mutex::new(outbox)),
        t.dir.join("state.json"),
    );
    assert_eq!((s2.prefs.reader_preset(), s2.refresh_secs()), (2, 900));
    assert!(!s2.suspend_enabled());
    assert_eq!(s2.settings_input().burn_style, 2, "burn style round trip");
    assert_eq!(s2.dashboard_input(0).burn_style, ui::BurnStyle::Bars);
}

#[test]
fn settings_from_a_list_returns_to_that_list_page() {
    for queue in [QueueId::Today, QueueId::Bookshelf] {
        let mut t = session("setlist");
        let s = &mut t.s;
        let now = Instant::now();
        let list = View::Index { queue, page: 1 };
        s.view = list.clone();
        let r = s.on_tap(Some(&Target::Settings), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert!(matches!(&s.view, View::Settings { from } if **from == list));
        let r = s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.view, list, "{queue:?}: the exact list page");
        // The strip's home icon goes to the dashboard, as Back does.
        let r = s.on_tap(Some(&Target::Home), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.view, View::Dashboard);
    }
}

#[test]
fn exit_button_yields_the_exit_intent_and_nothing_else_does() {
    let mut t = session("exitbtn");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    for other in [Target::Back, Target::Set(Setting::Density(0))] {
        s.on_tap(Some(&other), now, 0, no_drain);
        assert_eq!(s.after, crate::event_loop::After::None, "{other:?}");
        s.view = View::Settings {
            from: Box::new(View::Dashboard),
        };
    }
    let r = s.on_tap(Some(&Target::Exit), now, 0, no_drain);
    assert!(r.draws.is_empty());
    assert_eq!(s.after, crate::event_loop::After::Exit);
}

#[test]
fn after_nav_setting_is_stored_shown_persisted_and_range_checked() {
    let mut t = session("afternav");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    assert_eq!(s.settings_input().after_nav, 0, "default: stay shown");
    let r = s.on_tap(Some(&Target::Set(Setting::AfterNav(1))), now, 0, no_drain);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.settings_input().after_nav, 1);
    let r = s.on_tap(Some(&Target::Set(Setting::AfterNav(2))), now, 0, no_drain);
    assert!(r.draws.is_empty(), "out of range is refused");
    assert_eq!(s.prefs.after_nav, Some(1), "not coerced");
    let (st, err) = State::load(&s.state_path);
    assert_eq!((err, st.prefs.after_nav), (None, Some(1)));
    // The version line is built from the crate version and a 7 character build id.
    let v = s.settings_input().version;
    assert!(
        v.starts_with(concat!("datapad ", env!("CARGO_PKG_VERSION"), " (")),
        "{v}"
    );
}
