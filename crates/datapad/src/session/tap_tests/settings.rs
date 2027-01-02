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
    assert!(matches!(&s.view, View::Settings { from, .. } if **from == View::Dashboard));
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
        tab: ui::SettingsTab::System,
    };
    for m in ui::AUTO_AWAY_CHOICES_MIN.iter() {
        let r = s.on_tap(Some(&Target::Set(Setting::AutoAway(*m))), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.prefs.auto_away_min, Some(*m));
        assert_eq!(s.auto_away_min(), *m, "in force at once");
        let (st, err) = State::load(&s.state_path);
        assert_eq!(err, None);
        assert_eq!(st.prefs.auto_away_min, Some(*m), "persisted");
    }
}

#[test]
fn settings_input_maps_auto_away_to_its_index_and_a_custom_value_to_none() {
    let mut t = session("autoaway-input");
    let s = &mut t.s;
    for m in ui::AUTO_AWAY_CHOICES_MIN.iter() {
        s.prefs.auto_away_min = Some(*m);
        assert_eq!(s.settings_input().auto_away_min, *m, "{m} min");
    }
    s.prefs.auto_away_min = Some(7);
    assert!(
        !ui::AUTO_AWAY_CHOICES_MIN.contains(&s.settings_input().auto_away_min),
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
        tab: ui::SettingsTab::System,
    };
    assert_eq!(s.refresh_secs(), 1800);
    let stale = s.stale_after();
    assert_eq!(stale, 3600);
    let tap = |s: &mut Session, t: Target| s.on_tap(Some(&t), now, 0, no_drain);
    let r = tap(s, Target::Set(Setting::ReaderSize(ui::ReaderSize::Large)));
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    tap(s, Target::Set(Setting::Density(ui::Density::Compact)));
    tap(s, Target::Set(Setting::Refresh(15)));
    tap(s, Target::Set(Setting::Suspend(false)));
    tap(s, Target::Set(Setting::UsbMode(UsbMode::Handback)));
    assert_eq!(
        s.settings_input().burn_style,
        ui::BurnStyle::Arc,
        "default Arc"
    );
    let r = tap(s, Target::Set(Setting::BurnStyle(ui::BurnStyle::Bars)));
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
        (
            i.reader_size,
            i.density,
            i.refresh_min,
            i.suspend,
            i.usb_mode
        ),
        (
            ui::ReaderSize::Large,
            ui::Density::Compact,
            15,
            false,
            UsbMode::Handback
        )
    );
    // The orientation segment and the shared handlers work from Settings.
    tap(s, Target::Set(Setting::Orientation(Orientation::Landscape)));
    assert_eq!(s.orientation, Orientation::Landscape);
    let r = tap(s, Target::Set(Setting::Orientation(Orientation::Landscape)));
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
        sys(ops),
        Arc::new(Mutex::new(outbox)),
        t.dir.join("state.json"),
    );
    assert_eq!((s2.prefs.reader_preset(), s2.refresh_secs()), (2, 900));
    assert!(!s2.suspend_enabled());
    assert_eq!(
        s2.settings_input().burn_style,
        ui::BurnStyle::Bars,
        "burn style round trip"
    );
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
        assert!(matches!(&s.view, View::Settings { from, .. } if **from == list));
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
        tab: ui::SettingsTab::System,
    };
    for other in [
        Target::Back,
        Target::Set(Setting::Density(ui::Density::Compact)),
    ] {
        s.on_tap(Some(&other), now, 0, no_drain);
        assert_eq!(s.after, crate::event_loop::After::None, "{other:?}");
        s.view = View::Settings {
            from: Box::new(View::Dashboard),
            tab: ui::SettingsTab::System,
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
        tab: ui::SettingsTab::System,
    };
    assert_eq!(
        s.settings_input().after_nav,
        ui::AfterNav::Show,
        "default: stay shown"
    );
    let r = s.on_tap(
        Some(&Target::Set(Setting::AfterNav(ui::AfterNav::Hide))),
        now,
        0,
        no_drain,
    );
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.settings_input().after_nav, ui::AfterNav::Hide);
    let (st, err) = State::load(&s.state_path);
    assert_eq!((err, st.prefs.after_nav), (None, Some(1)));
    // The version line is built from the crate version and a 7 character build id.
    let v = s.settings_input().version;
    assert!(
        v.starts_with(concat!("datapad ", env!("CARGO_PKG_VERSION"), " (")),
        "{v}"
    );
}

#[test]
fn every_settings_override_saves_the_pinned_state_bytes() {
    let mut t = session("setbytes");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
        tab: ui::SettingsTab::System,
    };
    for set in [
        Setting::Orientation(Orientation::Landscape),
        Setting::ReaderSize(ui::ReaderSize::Large),
        Setting::Density(ui::Density::Compact),
        Setting::Refresh(15),
        Setting::AutoAway(15),
        Setting::Suspend(false),
        Setting::UsbMode(UsbMode::Handback),
        Setting::BurnStyle(ui::BurnStyle::Bars),
        Setting::AfterNav(ui::AfterNav::Hide),
    ] {
        s.on_tap(Some(&Target::Set(set)), now, 0, no_drain);
    }
    let saved = std::fs::read_to_string(&s.state_path).unwrap();
    assert_eq!(
        saved,
        concat!(
            r#"{"orientation":"landscape","light":1,"away_next":0,"reader_size":2,"density":0,"#,
            r#""refresh_min":15,"suspend":false,"usb_mode":"handback","auto_away_min":15,"#,
            r#""burn_style":2,"after_nav":1}"#,
            "\n"
        )
    );
}

#[test]
fn light_step_applies_persists_and_refusal_saves_nothing() {
    let mut t = session("lightstep");
    let s = &mut t.s;
    let path = t.dir.join("state.json");
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
        tab: ui::SettingsTab::System,
    };
    // Contrast 4 (neighbours 0 and 8): up to 7, then refused at 7 (Sun is 8).
    for want in [5, 6, 7] {
        let r = s.on_tap(Some(&Target::Set(Setting::LightStep(1))), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.light.levels()[1], want);
    }
    assert!(!s.settings_input().light_up && s.settings_input().light_down);
    assert_eq!(s.settings_input().light_level, 7);
    let (st, _) = State::load(&path);
    assert_eq!(st.prefs.light_levels, Some([0, 7, 8]));
    std::fs::remove_file(&path).unwrap();
    let r = s.on_tap(Some(&Target::Set(Setting::LightStep(1))), now, 0, no_drain);
    assert!(r.draws.is_empty(), "refused step draws nothing");
    assert_eq!(s.light.levels(), [0, 7, 8]);
    assert!(!path.exists(), "refused step saves nothing");
    // The saved override beats the config at the next launch.
    let cfg = Config::default();
    let mut prefs = st.prefs.clone();
    assert_eq!(prefs.light_levels_or(&cfg), [0, 7, 8]);
    prefs.light_levels = None;
    assert_eq!(prefs.light_levels_or(&cfg), cfg.light_levels);
}

#[test]
fn light_step_with_control_off_does_nothing() {
    let mut t = session("lightoff");
    let mut ops = Fake::default();
    t.s.light = Light::new(&mut ops, false, [0, 4, 8], 1);
    let now = Instant::now();
    for d in [-1, 1] {
        let r =
            t.s.on_tap(Some(&Target::Set(Setting::LightStep(d))), now, 0, no_drain);
        assert!(r.draws.is_empty());
    }
    let i = t.s.settings_input();
    assert!(!i.light_down && !i.light_up);
    assert_eq!(t.s.light.levels(), [0, 4, 8]);
    assert!(!t.dir.join("state.json").exists());
}

#[test]
fn quote_size_cycles_a_b_c_persists_and_leaves_the_cursor() {
    let mut t = session("quotesize");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
        tab: ui::SettingsTab::System,
    };
    assert_eq!(s.settings_input().quote_size, ui::QuoteSize::A, "default A");
    let cursor = s.rotation.clone();
    for (v, idx) in [
        (ui::QuoteSize::A, 0),
        (ui::QuoteSize::B, 1),
        (ui::QuoteSize::C, 2),
    ] {
        s.on_tap(Some(&Target::Set(Setting::QuoteSize(v))), now, 0, no_drain);
        assert_eq!(s.settings_input().quote_size, v);
        assert_eq!(s.prefs.quote_size(), v);
        let (st, err) = State::load(&s.state_path);
        assert_eq!(err, None);
        assert_eq!(st.prefs.quote_size, Some(idx), "persisted");
    }
    assert_eq!(s.rotation, cursor, "the quote rotation cursor is not reset");
}

fn away_tab(s: &mut Session) {
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
        tab: ui::SettingsTab::Away,
    };
}

fn cache_sets(s: &Session, ids: &[&str]) {
    let sets: Vec<feeds::models::QuoteSet> = ids
        .iter()
        .map(|i| feeds::models::QuoteSet {
            id: i.to_string(),
            label: format!("label {i}"),
            count: 3,
        })
        .collect();
    s.cache
        .write(
            crate::away::K_AWAY_SETS,
            &serde_json::to_string(&sets).unwrap(),
        )
        .unwrap();
}

fn tap_set(s: &mut Session, i: u8) -> usize {
    let now = Instant::now();
    s.on_tap(Some(&Target::Set(Setting::QuoteSet(i))), now, 0, no_drain)
        .draws
        .len()
}

#[test]
fn quote_set_toggles_persist_and_leave_the_cursor() {
    let mut t = session("qsets");
    let s = &mut t.s;
    away_tab(s);
    cache_sets(s, &["321-quotes", "321-ideas", "wisdom"]);
    let cursor = s.rotation.clone();
    let shown = s.settings_input().quote_sets;
    assert_eq!(
        shown,
        [
            ("label 321-quotes".to_string(), true),
            ("label 321-ideas".to_string(), false),
            ("label wisdom".to_string(), false)
        ]
    );
    assert_eq!(tap_set(s, 2), 1, "turning on redraws");
    let (st, err) = State::load(&s.state_path);
    assert_eq!(err, None);
    assert_eq!(
        st.prefs.quote_sets,
        Some(vec!["321-quotes".into(), "wisdom".into()])
    );
    assert_eq!(tap_set(s, 0), 1, "turning off another is allowed");
    let (st, _) = State::load(&s.state_path);
    assert_eq!(st.prefs.quote_sets, Some(vec!["wisdom".into()]));
    assert_eq!(s.rotation, cursor, "the cursor is not reset");
}

#[test]
fn turning_off_the_last_effective_set_is_refused() {
    let mut t = session("qsets-last");
    let s = &mut t.s;
    away_tab(s);
    cache_sets(s, &["321-quotes", "wisdom"]);
    assert_eq!(tap_set(s, 0), 0, "the only enabled set cannot go off");
    assert!(!t.dir.join("state.json").exists(), "nothing written");
    // a saved list of ids that left the index: effective is 321-quotes, still the last
    let s = &mut t.s;
    s.prefs.quote_sets = Some(vec!["gone".into()]);
    assert_eq!(tap_set(s, 0), 0);
    assert_eq!(
        s.prefs.quote_sets,
        Some(vec!["gone".into()]),
        "not rewritten"
    );
    assert!(!t.dir.join("state.json").exists());
}

#[test]
fn without_cached_sets_only_321_quotes_shows_and_stays_on() {
    let mut t = session("qsets-none");
    let s = &mut t.s;
    away_tab(s);
    assert_eq!(
        s.settings_input().quote_sets,
        [("3-2-1 quotes".to_string(), true)]
    );
    assert_eq!(tap_set(s, 0), 0, "cannot be turned off");
    assert_eq!(tap_set(s, 1), 0, "no second toggle");
    assert!(!t.dir.join("state.json").exists());
    // other tabs do not read the sets
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
        tab: ui::SettingsTab::System,
    };
    assert!(s.settings_input().quote_sets.is_empty());
}

fn tab_of(s: &Session) -> ui::SettingsTab {
    match &s.view {
        View::Settings { tab, .. } => *tab,
        v => panic!("not Settings: {v:?}"),
    }
}

/// A dashboard or list opens Settings on the session's last tab (System first); a note page opens
/// it on Reading; a tab tap moves the memo, so the next dashboard open follows it across Back.
#[test]
fn settings_tab_landing_and_session_memo() {
    use ui::SettingsTab::{Away, Reading, System};
    let mut t = session("settab-memo");
    let s = &mut t.s;
    let now = Instant::now();
    s.on_tap(Some(&Target::Settings), now, 0, no_drain);
    assert_eq!(tab_of(s), System, "first open from the dashboard");
    s.on_tap(Some(&Target::SettingsTab(Away)), now, 0, no_drain);
    assert_eq!(tab_of(s), Away);
    s.on_tap(Some(&Target::Back), now, 0, no_drain);
    assert_eq!(s.view, View::Dashboard);
    s.on_tap(Some(&Target::Settings), now, 0, no_drain);
    assert_eq!(tab_of(s), Away, "the memo follows the tab tap across Back");
    s.on_tap(Some(&Target::Back), now, 0, no_drain);
    // From a note page: Reading, and the memo follows.
    cache_index(s, 3, |_| None);
    open(s, "e01");
    s.on_tap(Some(&Target::Settings), now, 0, no_drain);
    assert_eq!(tab_of(s), Reading);
    s.on_tap(Some(&Target::Back), now, 0, no_drain);
    assert!(matches!(s.view, View::Item { .. }));
    s.on_tap(Some(&Target::Home), now, 0, no_drain);
    s.on_tap(Some(&Target::Settings), now, 0, no_drain);
    assert_eq!(
        tab_of(s),
        Reading,
        "reopened from the dashboard: the last tab"
    );
}

/// A tab tap redraws the whole frame, writes no state and changes no setting; Back from any tab
/// returns to `from`; rotating inside Settings keeps the tab.
#[test]
fn settings_tab_tap_writes_nothing_and_back_returns() {
    let mut t = session("settab-tap");
    let s = &mut t.s;
    let now = Instant::now();
    s.on_tap(Some(&Target::Settings), now, 0, no_drain);
    let state_before = std::fs::read(&s.state_path).ok();
    let input = s.settings_input();
    for tab in ui::SettingsTab::ALL {
        let r = s.on_tap(Some(&Target::SettingsTab(tab)), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)], "{tab:?}");
        assert_eq!(tab_of(s), tab);
        assert_eq!(
            s.settings_input(),
            ui::SettingsInput {
                tab,
                // only the Away tab reads the cached sets
                quote_sets: if tab == ui::SettingsTab::Away {
                    vec![("3-2-1 quotes".to_string(), true)]
                } else {
                    Vec::new()
                },
                ..input.clone()
            },
            "{tab:?}: no setting changed"
        );
        assert_eq!(std::fs::read(&s.state_path).ok(), state_before, "{tab:?}");
        s.render(0);
        assert!(s.frame.is_some());
    }
    s.on_tap(
        Some(&Target::SettingsTab(ui::SettingsTab::Away)),
        now,
        0,
        no_drain,
    );
    s.on_tap(Some(&Target::Rotate), now, 0, no_drain);
    assert_eq!(tab_of(s), ui::SettingsTab::Away, "rotation keeps the tab");
    s.on_tap(Some(&Target::Back), now, 0, no_drain);
    assert_eq!(s.view, View::Dashboard);
    // A tab target outside Settings does nothing.
    let r = s.on_tap(
        Some(&Target::SettingsTab(ui::SettingsTab::Reading)),
        now,
        0,
        no_drain,
    );
    assert!(r.draws.is_empty());
    assert_eq!(s.view, View::Dashboard);
}
