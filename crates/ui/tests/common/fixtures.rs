//! The fixture table: every golden frame by name, with the `-landscape` twins generated.

use super::*;
use feeds::models::BookCollection;
use ui::{BrowseBody, BrowseInput, BrowseRow};

/// The orientations a fixture row renders. `Both` renders the builder in portrait under `name` and
/// in landscape under `name-landscape`; `Portrait` and `Landscape` render one frame under `name`
/// as written (a landscape-only name carries its own suffix).
#[derive(Clone, Copy)]
enum Os {
    Portrait,
    Landscape,
    Both,
}

/// One fixture table row: the name, the orientations, and a builder taking the orientation.
type Row<'a> = (
    &'static str,
    Os,
    bool,
    Box<dyn Fn(Orientation) -> Frame + 'a>,
);

/// A row whose frame has no top strip (the classic header, Settings, the away screens, a hidden
/// reader page).
fn row<'a>(name: &'static str, os: Os, build: impl Fn(Orientation) -> Frame + 'a) -> Row<'a> {
    (name, os, false, Box::new(build))
}

/// A row whose frame draws the shared top strip (dashboard, queue lists, Bookshelf, search, a
/// reader page with the controls shown); the flag is stated here, never inferred from the pixels.
fn strip_row<'a>(name: &'static str, os: Os, build: impl Fn(Orientation) -> Frame + 'a) -> Row<'a> {
    (name, os, true, Box::new(build))
}

fn expand(
    name: &'static str,
    os: Os,
    strip: bool,
    build: Box<dyn Fn(Orientation) -> Frame + '_>,
) -> Vec<(&'static str, bool, Frame)> {
    match os {
        Os::Portrait => vec![(name, strip, build(P))],
        Os::Landscape => vec![(name, strip, build(L))],
        Os::Both => {
            // Test-only: the derived names live for the process, like the literal ones.
            let twin: &'static str = Box::leak(format!("{name}-landscape").into_boxed_str());
            vec![(name, strip, build(P)), (twin, strip, build(L))]
        }
    }
}

/// Every golden frame, by name: the single fixture list for the golden test and the preview.
pub fn fixtures(f: &Fonts) -> Vec<(&'static str, Frame)> {
    golden_fixtures(f)
        .into_iter()
        .map(|(n, _, fr)| (n, fr))
        .collect()
}

/// The fixture list with each frame's explicit top-strip flag: `(name, has_strip, frame)`.
pub fn golden_fixtures(f: &Fonts) -> Vec<(&'static str, bool, Frame)> {
    let long = item(
        "An extraordinarily long title that must wrap across several lines without ever overflowing the page width or colliding with anything else Supercalifragilisticexpialidocious",
        30,
    );
    let mut long_input = dashboard_input(Some(30));
    long_input.reading = Feed::Fresh(Cached {
        value: ReadingIndex {
            items: vec![ReadingEntry {
                title: "An extraordinarily long reading title that must wrap and be ellipsized in the small card without overflow at all".into(),
                ..entries(1).items.remove(0)
            }],
        },
        fetched_at: 0,
        age_secs: 5,
    });
    long_input.date =
        "Wednesday 30 September with a deliberately overlong date string for the header".into();
    let item = item("Three page item", 30);
    let pages = reading_item(f, &item, 0, P).pages;
    assert!(pages >= 3, "fixture must span 3+ pages, got {pages}");
    let rows = vec![
        strip_row("dashboard-fresh", Os::Both, |o| {
            dashboard(f, &dashboard_input(Some(30)), o)
        }),
        strip_row("dashboard-stale", Os::Portrait, |_| {
            dashboard(f, &dashboard_input(Some(7200)), P)
        }),
        strip_row("dashboard-missing", Os::Both, |o| {
            dashboard(f, &dashboard_input(None), o)
        }),
        strip_row("dashboard-long-title", Os::Portrait, |_| {
            dashboard(f, &long_input, P)
        }),
        row("reading-item-long-title", Os::Portrait, |_| {
            reading_item(f, &long, 0, P)
        }),
        row("reading-item-p1", Os::Both, |o| {
            reading_item(f, &item, 0, o)
        }),
        row("reading-item-last", Os::Portrait, |_| {
            reading_item(f, &item, pages - 1, P)
        }),
        strip_row("reading-index", Os::Both, |o| {
            reading_index(f, &idx_feed(12), None, 0, o, &IndexMarks::default(), 0)
        }),
        strip_row("reading-index-missing", Os::Portrait, |_| {
            reading_index(
                f,
                &Feed::Missing(None),
                None,
                0,
                P,
                &IndexMarks::default(),
                0,
            )
        }),
        strip_row("dashboard-busy", Os::Both, |o| {
            dashboard(f, &busy_input(), o)
        }),
        strip_row("dashboard-usb-hint", Os::Both, |o| {
            dashboard(f, &usb_input(UsbControl::ReplugHint), o)
        }),
        strip_row("dashboard-usb-button", Os::Both, |o| {
            dashboard(f, &usb_input(UsbControl::Button), o)
        }),
        row("reading-item-marked", Os::Both, |o| {
            ItemLayout::new(f, &item, o, 1, &|_| None).page_frame(
                f,
                0,
                &BarNav::default(),
                None,
                &|_| None,
            )
        }),
        strip_row("reading-index-pending", Os::Portrait, |_| {
            reading_index(
                f,
                &idx_feed(12),
                None,
                0,
                P,
                &IndexMarks {
                    pending: Some("item-1".to_string()),
                    ..Default::default()
                },
                0,
            )
        }),
        strip_row("reading-index-read-filtered", Os::Portrait, |_| {
            reading_index(
                f,
                &idx_feed(12),
                None,
                0,
                P,
                &IndexMarks {
                    read: ids(&["item-0", "item-2", "item-5"]),
                    ..Default::default()
                },
                0,
            )
        }),
        strip_row("dashboard-tab-works", Os::Portrait, |_| {
            dashboard(f, &tab_input(QueueId::Works), P)
        }),
        strip_row("dashboard-tab-backlog-landscape", Os::Landscape, |_| {
            dashboard(f, &tab_input(QueueId::Backlog), L)
        }),
        strip_row("dashboard-bookshelf", Os::Both, |o| {
            dashboard(f, &tab_input(QueueId::Bookshelf), o)
        }),
        strip_row("dashboard-queue-empty", Os::Both, |o| {
            dashboard(f, &empty_queue_input(), o)
        }),
        strip_row("dashboard-astro-missing", Os::Both, |o| {
            dashboard(f, &astro_missing_input(), o)
        }),
        strip_row("dashboard-moon-waning", Os::Both, |o| {
            dashboard(f, &moon_input(astro_waning(), "20:40"), o)
        }),
        strip_row("dashboard-before-sunrise", Os::Portrait, |_| {
            dashboard(f, &moon_input(astro(), "05:30"), P)
        }),
        strip_row("dashboard-astro-partial", Os::Portrait, |_| {
            dashboard(f, &astro_partial_input(), P)
        }),
        row("away-portrait", Os::Portrait, |_| away(f, P, "14:05")),
        row("away-landscape", Os::Landscape, |_| away(f, L, "14:05")),
        row("away-gallery", Os::Portrait, |_| {
            away_with(f, P, "14:05", &away_content(P, false))
        }),
        row("away-quote", Os::Portrait, |_| {
            away_with(f, P, "14:05", &away_content(P, true).no_image())
        }),
        row("away-gallery-quote", Os::Both, |o| {
            away_with(f, o, "14:05", &away_content(o, true))
        }),
        row("away-gallery-quote-top", Os::Both, |o| {
            away_with(f, o, "14:05", &in_region(o, TOP_BAND))
        }),
        row("away-gallery-quote-bottom", Os::Both, |o| {
            away_with(f, o, "14:05", &in_region(o, BOTTOM_BAND))
        }),
        row("away-gallery-quote-column", Os::Both, |o| {
            away_with(f, o, "14:05", &in_region(o, COLUMN))
        }),
        row("reading-item-callout", Os::Portrait, |_| {
            reading_item(f, &callout_item(), 0, P)
        }),
        row("reading-item-nested-list", Os::Portrait, |_| {
            reading_item(f, &nested_list_item(), 0, P)
        }),
        row("reading-item-image", Os::Portrait, |_| {
            let buf = gradient(600, 300);
            let it = image_item(Some("item-0/img/0.pgm"), 600, 300, "gradient");
            let look = |_: &str| {
                Some(Gray {
                    w: 600,
                    h: 300,
                    data: &buf[..],
                })
            };
            let sizes = dims(&look);
            ItemLayout::new(f, &it, P, 1, &sizes).page_frame(f, 0, &BarNav::default(), None, &look)
        }),
        row("reading-item-image-placeholder", Os::Portrait, |_| {
            let buf = gradient(100, 50);
            let mut it = image_item(None, 600, 300, "A missing picture");
            it.blocks.insert(
                2,
                Block {
                    kind: BlockKind::Image,
                    src: Some("item-0/img/1.pgm".into()),
                    w: Some(600),
                    h: Some(300),
                    alt: Some("wrong-size buffer".into()),
                    ..Default::default()
                },
            );
            let look = |_: &str| {
                Some(Gray {
                    w: 100,
                    h: 50,
                    data: &buf[..],
                })
            };
            let sizes = dims(&look);
            ItemLayout::new(f, &it, P, 1, &sizes).page_frame(f, 0, &BarNav::default(), None, &look)
        }),
        strip_row("reading-index-today", Os::Both, |o| {
            reading_index(
                f,
                &idx_feed(40),
                Some(QueueId::Today),
                0,
                o,
                &IndexMarks::default(),
                0,
            )
        }),
        strip_row("reading-index-works", Os::Portrait, |_| {
            reading_index(
                f,
                &idx_feed(40),
                Some(QueueId::Works),
                0,
                P,
                &IndexMarks::default(),
                0,
            )
        }),
        strip_row("bookshelf-index", Os::Both, |o| {
            bookshelf_index(f, &bookshelf(), 0, o, None, 0)
        }),
        strip_row("bookshelf-index-empty", Os::Portrait, |_| {
            bookshelf_index(f, &[], 0, P, None, 0)
        }),
        row("reading-item-italic", Os::Portrait, |_| {
            ItemLayout::from_blocks(f, "Italics", None, &book_blocks(), P, 1, &|_| None).page_frame(
                f,
                0,
                &BarNav::default(),
                None,
                &|_| None,
            )
        }),
        row("reading-item-progress", Os::Portrait, |_| {
            ItemLayout::new(f, &item, P, 1, &|_| None).page_frame(
                f,
                0,
                &BarNav {
                    progress: Some(42),
                    ..nav(7)
                },
                None,
                &|_| None,
            )
        }),
        row("book-page-noteref", Os::Portrait, |_| {
            book_layout(f, P).page_frame(f, 0, &book_nav(), None, &|_| None)
        }),
        row("book-page-landscape", Os::Landscape, |_| {
            book_layout(f, L).page_frame(f, 0, &BarNav::default(), None, &|_| None)
        }),
        row("toc-index", Os::Portrait, |_| toc_index(f, &toc(), 0, P)),
        row("toc-index-page2", Os::Portrait, |_| {
            toc_index(f, &toc(), 1, P)
        }),
        row("toc-index-empty", Os::Portrait, |_| toc_index(f, &[], 0, P)),
        row("note-page", Os::Portrait, |_| {
            note_page(f, &note(), 0, P, 1)
        }),
        strip_row("bookshelf-index-converted", Os::Portrait, |_| {
            bookshelf_index(f, &converted_shelf(), 0, P, None, 0)
        }),
        strip_row("reading-index-progress", Os::Portrait, |_| {
            reading_index(
                f,
                &idx_feed(12),
                None,
                0,
                P,
                &IndexMarks {
                    progress: progress_map(),
                    ..Default::default()
                },
                0,
            )
        }),
        strip_row("dashboard-bookshelf-converted", Os::Portrait, |_| {
            let mut i = tab_input(QueueId::Bookshelf);
            i.bookshelf = converted_shelf();
            dashboard(f, &i, P)
        }),
        strip_row("dashboard-queue-progress", Os::Portrait, |_| {
            let mut i = dashboard_input(Some(30));
            i.progress = progress_map();
            dashboard(f, &i, P)
        }),
        strip_row("reading-item-bar-first", Os::Portrait, |_| {
            bar_frame(f, &item, P, 1, 0, nav(1))
        }),
        strip_row("reading-item-bar-middle", Os::Portrait, |_| {
            bar_frame(f, &item, P, 1, 1, nav(50))
        }),
        strip_row("reading-item-bar-last", Os::Portrait, |_| {
            bar_frame(f, &item, P, 1, 1, nav(98))
        }),
        strip_row("reading-item-bar-landscape", Os::Landscape, |_| {
            bar_frame(f, &item, L, 1, 1, nav(50))
        }),
        row("reading-item-small", Os::Both, |o| {
            hidden_frame(f, &item, o, 0, 1, nav(50))
        }),
        row("reading-item-large", Os::Both, |o| {
            hidden_frame(f, &item, o, 2, 1, nav(50))
        }),
        row("reading-item-hidden-progress", Os::Both, |o| {
            hidden_frame(
                f,
                &item,
                o,
                1,
                1,
                BarNav {
                    progress: Some(42),
                    ..nav(50)
                },
            )
        }),
        strip_row("reading-item-shown", Os::Both, |o| {
            bar_frame(
                f,
                &item,
                o,
                1,
                1,
                BarNav {
                    progress: Some(42),
                    ..nav(50)
                },
            )
        }),
        strip_row("reading-item-shown-long-title", Os::Both, |o| {
            let ctl = ui::ReaderControls {
                title: &long.title,
                source: ui::Source::Note {
                    queue: Some(ui::QueueId::Today),
                    publication: Some("Synthetic Weekly"),
                    date: Some("Nov 18"),
                    marked: true,
                },
                ..controls()
            };
            ItemLayout::new(f, &long, o, 1, &|_| None).page_frame(
                f,
                0,
                &nav(3),
                Some(&ctl),
                &|_| None,
            )
        }),
        strip_row("reading-item-shown-short-title", Os::Both, |o| {
            let ctl = ui::ReaderControls {
                title: "Short",
                source: ui::Source::Note {
                    queue: Some(ui::QueueId::Today),
                    publication: None,
                    date: None,
                    marked: false,
                },
                ..controls()
            };
            ItemLayout::new(f, &item, o, 1, &|_| None).page_frame(
                f,
                1,
                &nav(3),
                Some(&ctl),
                &|_| None,
            )
        }),
        strip_row("book-page-shown", Os::Both, |o| {
            let ctl = ui::ReaderControls {
                light: 0,
                title: "Part One, Chapter 1",
                source: ui::Source::Book {
                    author: Some("George Orwell"),
                },
            };
            book_layout(f, o).page_frame(f, 0, &book_nav(), Some(&ctl), &|_| None)
        }),
        strip_row("dashboard-burn-arc", Os::Both, |o| {
            dashboard(f, &burn_input(BurnStyle::Arc), o)
        }),
        strip_row("dashboard-burn-ring", Os::Both, |o| {
            dashboard(f, &burn_input(BurnStyle::Ring), o)
        }),
        strip_row("dashboard-burn-bars", Os::Both, |o| {
            dashboard(f, &burn_input(BurnStyle::Bars), o)
        }),
        row("settings-reading", Os::Both, |o| {
            settings(f, &settings_input_tab(SettingsTab::Reading), o)
        }),
        row("settings-away", Os::Both, |o| {
            settings(f, &settings_input_tab(SettingsTab::Away), o)
        }),
        row("settings-system", Os::Both, |o| {
            settings(f, &settings_input_tab(SettingsTab::System), o)
        }),
        strip_row("dashboard-compact", Os::Both, |o| {
            dashboard(f, &compact_input(), o)
        }),
        strip_row("search-empty", Os::Both, |o| {
            ui::search_view(f, "", &search_rows(), 0, o, 0)
        }),
        strip_row("search-results", Os::Both, |o| {
            ui::search_view(f, "the ur", &search_rows(), 0, o, 0)
        }),
        strip_row("search-results-p2", Os::Portrait, |_| {
            ui::search_view(f, "the ur", &search_rows(), 1, P, 0)
        }),
        strip_row("search-no-match", Os::Both, |o| {
            ui::search_view(f, "zzqx", &[], 0, o, 0)
        }),
        strip_row("shelf", Os::Both, |o| {
            ui::shelf_index(f, 213, &shelf_collections(), 0, o, 0)
        }),
        strip_row("browse-rows", Os::Both, |o| {
            let rows = browse_rows_fixture(o);
            browse_frame(f, BrowseBody::Rows(&rows), Some((12_000, 88_323)), o)
        }),
        strip_row("browse-connecting", Os::Both, |o| {
            let body = BrowseBody::Notice {
                text: "Connecting to the library\u{2026}",
                retry: false,
            };
            browse_frame(f, body, None, o)
        }),
        strip_row("browse-error", Os::Both, |o| {
            let body = BrowseBody::Notice {
                text: "No connection to the library",
                retry: true,
            };
            browse_frame(f, body, Some((12_000, 88_323)), o)
        }),
        strip_row("browse-letters", Os::Both, |o| {
            let letters: Vec<char> = std::iter::once('#').chain('A'..='Z').collect();
            browse_frame(f, BrowseBody::Letters(&letters), Some((0, 88_323)), o)
        }),
    ];
    rows.into_iter()
        .flat_map(|(name, os, strip, build)| expand(name, os, strip, build))
        .collect()
}

/// Every collection, with counts of one to six digits.
fn shelf_collections() -> Vec<BookCollection> {
    [
        ("standard-ebooks", 1_204),
        ("kindle", 312),
        ("classics", 1),
        ("series", 5_877),
        ("biblioteca", 79_420),
        ("unsorted", 46),
    ]
    .into_iter()
    .map(|(name, books)| BookCollection {
        name: name.into(),
        books,
    })
    .collect()
}

/// A full page of online rows: a long title, a long author line and a busy row.
fn browse_rows_fixture(o: Orientation) -> Vec<BrowseRow> {
    (0..ui::browse_rows(o))
        .map(|i| BrowseRow {
            id: format!("on{i}"),
            title: match i {
                0 => "An extraordinarily long title that must wrap across two lines and then be cut off with an ellipsis because it goes on and on".into(),
                _ => format!("Online book number {i}"),
            },
            meta: match i {
                1 => "An Author With A Very Long Name, Another Author With A Longer Name Still \u{b7} Standard Ebooks".into(),
                _ => "Ursula K. Le Guin \u{b7} Classics".into(),
            },
            busy: i == 2,
        })
        .collect()
}

fn browse_frame(
    f: &Fonts,
    body: BrowseBody,
    range: Option<(u32, u32)>,
    orientation: Orientation,
) -> Frame {
    let input = BrowseInput {
        title: "All books",
        sort: BookSort::Author,
        letters: range.is_some(),
        range,
        body,
        light: 0,
    };
    ui::browse(f, &input, orientation)
}
