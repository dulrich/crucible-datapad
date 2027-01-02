use super::*;

impl Prefs {
    /// The after-prev/next choice in force as its `state.json` index.
    fn after_nav_preset(&self) -> u8 {
        self.after_nav().index()
    }
}

#[test]
fn state_round_trip_missing_and_malformed() {
    let d = std::env::temp_dir().join(format!("datapad-state-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("state.json");
    let (s, e) = State::load(&p);
    assert_eq!(s, State::default());
    assert!(e.is_some());
    let st = State {
        orientation: Orientation::Landscape,
        light: 2,
        away_next: 7,
        away_mode: Some(AwayMode::Mixed),
        ..State::default()
    };
    st.save(&p).unwrap();
    assert_eq!(State::load(&p), (st, None));
    let full = State {
        prefs: Prefs {
            reader_size: Some(2),
            density: Some(0),
            refresh_min: Some(15),
            suspend: Some(false),
            auto_away_min: Some(5),
            usb_mode: Some(UsbMode::Handback),
            burn_style: Some(2),
            after_nav: Some(1),
            ..Prefs::default()
        },
        ..State::default()
    };
    full.save(&p).unwrap();
    assert_eq!(State::load(&p), (full, None));
    for bad in [
        "{",
        r#"{"orientation":"sideways","light":0}"#,
        r#"{"orientation":"portrait","light":3}"#,
    ] {
        std::fs::write(&p, bad).unwrap();
        let (s, e) = State::load(&p);
        assert_eq!(s, State::default());
        assert!(e.is_some());
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn legacy_pages_key_loads_and_the_next_save_drops_it() {
    let st = State::parse(
            r#"{"orientation":"portrait","light":2,"pages":[{"id":"a","page":2,"o":"portrait","preset":1}]}"#,
        )
        .unwrap();
    assert_eq!(st.light, 2);
    assert!(!st.to_json().contains("pages"));
}

#[test]
fn state_overrides_old_file_and_garbage_fields() {
    // An old file without the new fields parses with every override unset.
    let old = State::parse(r#"{"orientation":"landscape","light":1,"away_next":3}"#).unwrap();
    assert_eq!(
        old,
        State {
            orientation: Orientation::Landscape,
            light: 1,
            away_next: 3,
            ..State::default()
        }
    );
    // Garbage in a new field drops only that field; the rest is kept.
    let s = State::parse(
        r#"{"orientation":"portrait","light":2,"away_next":9,"reader_size":7,
            "density":"wide","refresh_min":20,"suspend":"yes","usb_mode":5}"#,
    )
    .unwrap();
    assert_eq!((s.light, s.away_next), (2, 9));
    assert_eq!(
        (
            s.prefs.reader_size,
            s.prefs.density,
            s.prefs.refresh_min,
            s.prefs.suspend,
            s.prefs.usb_mode
        ),
        (None, None, None, None, None)
    );
    let ok = State::parse(
        r#"{"orientation":"portrait","light":0,"reader_size":0,"density":1,
            "refresh_min":60,"suspend":true,"usb_mode":"button"}"#,
    )
    .unwrap();
    assert_eq!(
        (
            ok.prefs.reader_size,
            ok.prefs.density,
            ok.prefs.refresh_min,
            ok.prefs.suspend
        ),
        (Some(0), Some(1), Some(60), Some(true))
    );
    assert_eq!(ok.prefs.usb_mode, Some(UsbMode::Button));
    // The burn style: a valid index loads, a wrong value drops only that field.
    let b = State::parse(r#"{"orientation":"portrait","light":0,"burn_style":1,"reader_size":2}"#)
        .unwrap();
    assert_eq!(
        (b.prefs.burn_style, b.prefs.reader_size),
        (Some(1), Some(2))
    );
    assert_eq!(b.prefs.burn_style(), ui::BurnStyle::Ring);
    for bad in ["3", "-1", "\"ring\"", "1.5", "null", "true"] {
        let t = format!(r#"{{"orientation":"portrait","light":0,"burn_style":{bad},"density":0}}"#);
        let s = State::parse(&t).unwrap();
        assert_eq!(
            (s.prefs.burn_style, s.prefs.density),
            (None, Some(0)),
            "{bad}"
        );
        assert_eq!(s.prefs.burn_style(), ui::BurnStyle::Arc);
    }
    // An old file (no burn_style) loads unchanged.
    let old = State::parse(r#"{"orientation":"landscape","light":1}"#).unwrap();
    assert_eq!(old.prefs.burn_style, None);
    // The after-prev/next choice: a valid index loads, an old file has none (stay shown),
    // a wrong value drops only that field.
    let n =
        State::parse(r#"{"orientation":"portrait","light":0,"after_nav":1,"density":0}"#).unwrap();
    assert_eq!(
        (n.prefs.after_nav, n.prefs.after_nav_preset()),
        (Some(1), 1)
    );
    assert_eq!(
        (old.prefs.after_nav, old.prefs.after_nav_preset()),
        (None, 0)
    );
    for bad in ["2", "-1", "\"hide\"", "0.5", "null", "false"] {
        let t = format!(r#"{{"orientation":"portrait","light":0,"after_nav":{bad},"density":0}}"#);
        let s = State::parse(&t).unwrap();
        assert_eq!(
            (s.prefs.after_nav, s.prefs.density),
            (None, Some(0)),
            "{bad}"
        );
        assert_eq!(s.prefs.after_nav_preset(), 0);
    }
    assert!(n.to_json().contains(r#""after_nav":1"#));
    // The quote size: a valid index loads and round-trips, an old file has none (size A), a
    // wrong value drops only that field.
    let z =
        State::parse(r#"{"orientation":"portrait","light":0,"quote_size":2,"density":0}"#).unwrap();
    assert_eq!(z.prefs.quote_size, Some(2));
    assert_eq!(z.prefs.quote_size(), ui::QuoteSize::C);
    assert!(z.to_json().contains(r#""quote_size":2"#));
    assert_eq!(
        State::parse(&z.to_json()).unwrap().prefs.quote_size,
        Some(2)
    );
    assert_eq!(
        (old.prefs.quote_size, old.prefs.quote_size()),
        (None, ui::QuoteSize::A)
    );
    for bad in ["3", "-1", "\"b\"", "0.5", "null", "false"] {
        let t = format!(r#"{{"orientation":"portrait","light":0,"quote_size":{bad},"density":0}}"#);
        let s = State::parse(&t).unwrap();
        assert_eq!(
            (s.prefs.quote_size, s.prefs.density),
            (None, Some(0)),
            "{bad}"
        );
        assert_eq!(s.prefs.quote_size(), ui::QuoteSize::A);
    }
    // Unset overrides are not written.
    let j = State::default().to_json();
    assert!(
        !j.contains("reader_size")
            && !j.contains("usb_mode")
            && !j.contains("burn_style")
            && !j.contains("after_nav")
            && !j.contains("quote_size"),
        "{j}"
    );
}

#[test]
fn effective_values_override_else_config() {
    let cfg = Config {
        refresh_secs: 1800,
        ..Config::default()
    };
    assert!(cfg.away.suspend, "config default");
    let mut s = State::default();
    assert_eq!((s.prefs.reader_preset(), s.prefs.density_preset()), (1, 1));
    assert_eq!(s.prefs.refresh_secs(&cfg), 1800);
    assert!(s.prefs.suspend_enabled(&cfg));
    s.prefs.reader_size = Some(2);
    s.prefs.density = Some(0);
    s.prefs.refresh_min = Some(15);
    s.prefs.suspend = Some(false);
    assert_eq!((s.prefs.reader_preset(), s.prefs.density_preset()), (2, 0));
    assert_eq!(s.prefs.refresh_secs(&cfg), 900);
    assert!(!s.prefs.suspend_enabled(&cfg));
}

#[test]
fn usb_resolution_override_config_garbage() {
    let cfg = |usb| Config {
        usb,
        ..Config::default()
    };
    let over = |s: &str| {
        State::parse(&format!(
            r#"{{"orientation":"portrait","light":0,"usb_mode":{s}}}"#
        ))
        .unwrap()
    };
    let b = cfg(UsbMode::Button);
    assert_eq!(State::default().prefs.usb_mode(&b), UsbMode::Button);
    assert_eq!(over("\"handback\"").prefs.usb_mode(&b), UsbMode::Handback);
    // Any spelling loads; the canonical lowercase name is what is saved.
    let st = over("\"Button\"");
    assert_eq!(st.prefs.usb_mode(&cfg(UsbMode::Handback)), UsbMode::Button);
    assert!(st.to_json().contains(r#""usb_mode":"button""#));
    // An unknown override drops at load (like an unknown away_mode): the config value applies.
    let st = over("\"garbage\"");
    assert_eq!(st.prefs.usb_mode, None);
    assert_eq!(
        st.prefs.usb_mode(&cfg(UsbMode::Handback)),
        UsbMode::Handback
    );
    assert!(!st.to_json().contains("usb_mode"));
}

#[test]
fn state_old_file_without_away_next_loads() {
    let old = r#"{"orientation":"landscape","light":1}"#;
    let s = State::parse(old).unwrap();
    assert_eq!(
        (s.orientation, s.light, s.away_next),
        (Orientation::Landscape, 1, 0)
    );
    assert_eq!(s.away_mode, None);
    let new = State { away_next: 9, ..s };
    assert_eq!(State::parse(&new.to_json()), Some(new));
    // An unchanged old state round-trips textually (no away_mode key written).
    let text = "{\"orientation\":\"landscape\",\"light\":1,\"away_next\":4}\n";
    assert_eq!(State::parse(text).unwrap().to_json(), text);
}

#[test]
fn away_mode_persists_and_overrides_config() {
    let mut cfg = Config::default();
    cfg.away.mode = AwayMode::Gallery;
    assert_eq!(State::default().effective_mode(&cfg), AwayMode::Gallery);
    for m in [
        AwayMode::None,
        AwayMode::Gallery,
        AwayMode::Quote,
        AwayMode::GalleryQuote,
        AwayMode::Mixed,
    ] {
        let st = State {
            away_mode: Some(m),
            ..State::default()
        };
        assert_eq!(State::parse(&st.to_json()), Some(st.clone()));
        assert_eq!(st.effective_mode(&cfg), m, "state overrides config");
        assert_eq!(AwayMode::from_index(m.index()), Some(m));
        assert_eq!(AwayMode::parse(m.name()), Some(m));
    }
    let bad = r#"{"orientation":"portrait","light":0,"away_mode":"slideshow"}"#;
    assert_eq!(State::parse(bad).unwrap().away_mode, None);
    assert_eq!(AwayMode::from_index(5), None);
    assert_eq!(
        Config::parse(r#"{"away":{"mode":"mixed"}}"#).0.away.mode,
        AwayMode::Mixed
    );
}

#[test]
fn anchors_are_bounded_separately_and_round_trip() {
    let mut st = State::default();
    let book = |i: usize| BookAnchor {
        id: format!("b{i}"),
        rev: "r".into(),
        section: i as u32,
        block: 2,
        char: 3,
        percent: 50,
    };
    let note = |i: usize| NoteAnchor {
        id: format!("n{i}"),
        block: 1,
        char: 0,
        percent: 7,
    };
    st.prefs.remember_book(book(0));
    // Note churn never evicts a book.
    for i in 0..(NOTE_ANCHORS_MAX + 30) {
        st.prefs.remember_note(note(i));
    }
    assert_eq!(st.prefs.note_anchors.len(), NOTE_ANCHORS_MAX);
    assert_eq!(
        st.prefs.note_anchors.last().unwrap().id,
        format!("n{}", NOTE_ANCHORS_MAX + 29)
    );
    assert!(st.prefs.book_anchor("b0", "r").is_some());
    assert_eq!(st.prefs.book_anchor("b0", "other"), None, "rev must match");
    // The newest books are kept; one entry per id.
    for i in 1..(BOOK_ANCHORS_MAX + 10) {
        st.prefs.remember_book(book(i));
    }
    st.prefs.remember_book(book(5));
    assert_eq!(st.prefs.book_anchors.len(), BOOK_ANCHORS_MAX);
    assert_eq!(st.prefs.book_anchors.last().unwrap().id, "b5");
    assert!(
        st.prefs.book_anchor("b0", "r").is_none(),
        "oldest book aged out"
    );
    for i in 0..(BOOK_READS_MAX + 5) {
        st.prefs.remember_read(&format!("b{i}"), 100 + i as u64);
    }
    assert_eq!(st.prefs.book_reads.len(), BOOK_READS_MAX);
    assert_eq!(State::parse(&st.to_json()), Some(st));
}

#[test]
fn malformed_anchor_entries_drop_only_themselves() {
    let st = State::parse(
            r#"{"orientation":"portrait","light":0,
            "books":[{"id":"a","rev":"r","s":1,"b":2,"c":3,"pct":40},{"id":1,"rev":"r","s":1,"b":2,"c":3,"pct":4},
                     {"id":"c","rev":"r","s":1,"b":2,"c":3,"pct":101},{"id":"d","rev":"r","s":1,"b":-2,"c":3,"pct":4},
                     {"id":"e","rev":"r","s":0,"b":0,"c":0,"pct":0}],
            "notes":[{"id":"n","b":1,"c":2,"pct":9},{"id":"bad"},"x"],
            "last_read":[{"id":"a","at":5},{"id":"b","at":"no"}]}"#,
        )
        .unwrap();
    let ids: Vec<_> = st
        .prefs
        .book_anchors
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    assert_eq!(ids, ["a", "e"]);
    assert_eq!(st.prefs.note_anchors.len(), 1);
    assert_eq!(st.prefs.book_reads.len(), 1);
    // Not a list at all: dropped without failing the file.
    let st = State::parse(r#"{"orientation":"portrait","light":0,"books":5,"notes":{}}"#).unwrap();
    assert!(st.prefs.book_anchors.is_empty() && st.prefs.note_anchors.is_empty());
}

fn pinned_full_state() -> State {
    let book = |id: &str, rev: &str, section, percent| BookAnchor {
        id: id.into(),
        rev: rev.into(),
        section,
        block: 12,
        char: 345,
        percent,
    };
    let note = |id: &str, block, percent| NoteAnchor {
        id: id.into(),
        block,
        char: 7,
        percent,
    };
    State {
        orientation: Orientation::Landscape,
        light: 2,
        away_next: 41,
        away_mode: Some(AwayMode::GalleryQuote),
        rotation: Rotation::default(),
        prefs: Prefs {
            reader_size: Some(2),
            density: Some(0),
            refresh_min: Some(15),
            suspend: Some(false),
            auto_away_min: None,
            usb_mode: Some(UsbMode::Handback),
            burn_style: Some(1),
            after_nav: None,
            quote_size: None,
            quote_sets: None,
            light_levels: None,
            book_anchors: vec![book("b1", "r1", 4, 0), book("b2", "r9", 0, 100)],
            note_anchors: vec![note("n1", 0, 0), note("n/2", 9, 63)],
            book_reads: vec![
                BookRead {
                    id: "b2".into(),
                    at: 1_763_400_000,
                },
                BookRead {
                    id: "b1".into(),
                    at: 1_763_499_999,
                },
            ],
        },
    }
}

#[test]
fn light_levels_override_round_trips_and_invalid_is_dropped() {
    let mut st = pinned_full_state();
    st.prefs.light_levels = Some([3, 4, 8]);
    let j = st.to_json();
    assert!(
        j.contains(r#""burn_style":1,"light_levels":[3,4,8],"books""#),
        "{j}"
    );
    assert_eq!(State::parse(&j), Some(st));
    let base = |l: &str| {
        State::parse(&format!(
            r#"{{"orientation":"portrait","light":0,"light_levels":{l}}}"#
        ))
        .unwrap()
        .prefs
        .light_levels
    };
    assert_eq!(base("[0,1,25]"), Some([0, 1, 25]));
    for bad in [
        "[4,4,8]",
        "[8,4,0]",
        "[0,4,26]",
        "[0,4]",
        "[0,4,8,9]",
        "[0,4,-1]",
        "[0,4,300]",
        "\"x\"",
        "5",
        "null",
    ] {
        assert_eq!(base(bad), None, "{bad}");
    }
    let none = State::parse(r#"{"orientation":"portrait","light":0}"#).unwrap();
    assert_eq!(none.prefs.light_levels, None);
    assert!(!none.to_json().contains("light_levels"));
}

#[test]
fn light_override_beats_config() {
    let cfg = Config::default();
    let mut p = Prefs::default();
    assert_eq!(p.light_levels_or(&cfg), cfg.light_levels);
    p.light_levels = Some([1, 2, 3]);
    assert_eq!(p.light_levels_or(&cfg), [1, 2, 3]);
}

#[test]
fn quote_sets_round_trip_and_sanitize() {
    let st = |v: &str| {
        State::parse(&format!(
            r#"{{"orientation":"portrait","light":0,"quote_sets":{v}}}"#
        ))
        .unwrap()
        .prefs
    };
    let p = st(r#"["321-ideas","wisdom"]"#);
    assert_eq!(
        p.quote_sets,
        Some(vec!["321-ideas".into(), "wisdom".into()])
    );
    assert_eq!(p.quote_sets(), vec!["321-ideas", "wisdom"]);
    let j = State {
        prefs: p,
        ..State::default()
    }
    .to_json();
    assert!(j.contains(r#""quote_sets":["321-ideas","wisdom"]"#), "{j}");
    assert_eq!(
        State::parse(&j).unwrap().prefs.quote_sets,
        Some(vec!["321-ideas".into(), "wisdom".into()])
    );
    // invalid entries drop; first of a duplicate stays
    let long = "x".repeat(65);
    let p = st(&format!(r#"["a",1,"",null,"a","{long}","b",["c"]]"#));
    assert_eq!(p.quote_sets, Some(vec!["a".into(), "b".into()]));
    let ok64 = "y".repeat(64);
    assert_eq!(st(&format!(r#"["{ok64}"]"#)).quote_sets, Some(vec![ok64]));
    // at most 8 kept
    let many: Vec<String> = (0..12).map(|i| format!("\"s{i}\"")).collect();
    let p = st(&format!("[{}]", many.join(",")));
    assert_eq!(p.quote_sets.as_ref().map(Vec::len), Some(8));
    assert_eq!(p.quote_sets.unwrap()[7], "s7");
    // absent, empty, all-invalid or a wrong type: the default
    for v in ["[]", r#"[1,""]"#, "\"321-ideas\"", "null", "3"] {
        let p = st(v);
        assert_eq!(p.quote_sets, None, "{v}");
        assert_eq!(p.quote_sets(), vec!["321-quotes"], "{v}");
    }
    // a 0.18 file (no key) round-trips byte-identically: nothing is written for `None`
    let old = State::default().to_json();
    assert!(!old.contains("quote_sets"), "{old}");
    assert_eq!(State::parse(&old).unwrap().to_json(), old);
    assert_eq!(State::default().prefs.quote_sets(), vec!["321-quotes"]);
}

#[test]
fn state_bytes_pinned_full() {
    let want = concat!(
        r#"{"orientation":"landscape","light":2,"away_next":41,"away_mode":"gallery+quote","#,
        r#""reader_size":2,"density":0,"refresh_min":15,"suspend":false,"usb_mode":"handback","#,
        r#""burn_style":1,"#,
        r#""books":[{"b":12,"c":345,"id":"b1","pct":0,"rev":"r1","s":4},"#,
        r#"{"b":12,"c":345,"id":"b2","pct":100,"rev":"r9","s":0}],"#,
        r#""notes":[{"b":0,"c":7,"id":"n1","pct":0},{"b":9,"c":7,"id":"n/2","pct":63}],"#,
        r#""last_read":[{"at":1763400000,"id":"b2"},{"at":1763499999,"id":"b1"}]}"#,
        "\n"
    );
    let st = pinned_full_state();
    assert_eq!(st.to_json(), want);
    assert_eq!(State::parse(want), Some(st));
}

#[test]
fn auto_away_pref_round_trips_and_resolves() {
    let cfg = Config::default();
    let mut p = Prefs::default();
    assert_eq!(p.auto_away_min(&cfg), 10, "config default");
    p.auto_away_min = Some(0);
    assert_eq!(p.auto_away_min(&cfg), 0, "override beats config; 0 is off");
    let st = State {
        prefs: Prefs {
            auto_away_min: Some(15),
            ..Prefs::default()
        },
        ..State::default()
    };
    let json = st.to_json();
    assert!(json.contains(r#""auto_away_min":15"#));
    assert_eq!(State::parse(&json), Some(st));
    // An old file without the key loads as None; garbage drops only the field.
    let old = State::parse(r#"{"orientation":"portrait","light":0}"#).unwrap();
    assert_eq!(old.prefs.auto_away_min, None);
    for bad in ["\"x\"", "-1", "300", "2.5", "true"] {
        let t = format!(r#"{{"orientation":"portrait","light":1,"auto_away_min":{bad}}}"#);
        let s = State::parse(&t).unwrap();
        assert_eq!((s.light, s.prefs.auto_away_min), (1, None), "{bad}");
    }
}

#[test]
fn state_bytes_pinned_default() {
    let want = "{\"orientation\":\"portrait\",\"light\":0,\"away_next\":0}\n";
    assert_eq!(State::default().to_json(), want);
}

#[test]
fn rotation_round_trips_and_a_016_file_is_unchanged() {
    let old =
        "{\"orientation\":\"portrait\",\"light\":1,\"away_next\":4,\"away_mode\":\"mixed\"}\n";
    let s = State::parse(old).unwrap();
    assert_eq!(s.rotation, Rotation::default());
    assert_eq!(s.to_json(), old, "no cursor keys written while unset");
    let mut st = s;
    st.rotation = Rotation {
        quote_cursor: Some(QuoteCursor {
            h: u64::MAX,
            t: "a \"quote\"".into(),
        }),
        mixed_share: Some(MixedShare { n: 40, q: 9 }),
    };
    let j = st.to_json();
    assert!(
            j.contains(r#""quote_cursor":{"h":18446744073709551615,"t":"a \"quote\""},"mixed_share":{"n":40,"q":9}"#),
            "{j}"
        );
    assert_eq!(State::parse(&j), Some(st.clone()));
    // Malformed values drop only themselves.
    let bad = r#"{"orientation":"portrait","light":2,"quote_cursor":{"h":"x"},"mixed_share":{"n":1,"q":5}}"#;
    let s = State::parse(bad).unwrap();
    assert_eq!((s.light, s.rotation), (2, Rotation::default()));
}

#[test]
fn an_array_shaped_file_loads_by_position() {
    let st = State::parse(r#"["landscape",2,7,"mixed",null,{"n":4,"q":1},2,"x",15]"#).unwrap();
    assert_eq!(
        st,
        State {
            orientation: Orientation::Landscape,
            light: 2,
            away_next: 7,
            away_mode: Some(AwayMode::Mixed),
            rotation: Rotation {
                quote_cursor: None,
                mixed_share: Some(MixedShare { n: 4, q: 1 }),
            },
            prefs: Prefs {
                reader_size: Some(2),
                refresh_min: Some(15),
                ..Prefs::default()
            },
        }
    );
    assert_eq!(State::parse(r#"["portrait"]"#), None);
}
