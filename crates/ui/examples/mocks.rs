//! Throwaway WP-1 mocks (round 1 and round 2: `round2` below) of the reader chrome (deleted in WP-2): immersive page, shown-controls
//! arrangements, light labelling and tap zones, as PGM files in `target/ui-mocks/` (never into the tree).
//! Pictures only: the page text is drawn directly from the golden fixtures' text and the chrome is
//! drawn here from the public `Fonts` and `screen::Surface` API (no hit targets, no behaviour).
#[path = "../tests/common/mod.rs"]
mod common;

use feeds::models::BlockKind;
use screen::{Orientation, Rect, Surface};
use ui::{size, Fonts, Weight, EXIT_SIZE};

const BLACK: u8 = 0;
const WHITE: u8 = 255;
const MID: u8 = 150;
const LIGHT: u8 = 225;
const M: i32 = 40;
const MEASURE: i32 = 992;
const BTN_H: i32 = 80;
const BTN_PX: f32 = 28.0;
/// Content stays clear of the exit corner: its width plus a margin.
const EXIT_CLEAR: i32 = EXIT_SIZE as i32 + 12;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Note,
    Book,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Note => "note",
            Kind::Book => "book",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Kind::Note => "Three page item",
            Kind::Book => "Nineteen Eighty-Four",
        }
    }
    /// The place line: queue position for a note, section for a book.
    fn place(self) -> &'static str {
        match self {
            Kind::Note => "Today \u{b7} item 3 of 7",
            Kind::Book => "Chapter One \u{b7} section 3 of 12",
        }
    }
    fn slim_left(self) -> &'static str {
        match self {
            Kind::Note => "Three page item",
            Kind::Book => "Chapter One \u{b7} section 3/12",
        }
    }
    fn action(self) -> &'static str {
        match self {
            Kind::Note => "Mark read",
            Kind::Book => "Contents",
        }
    }
    fn prev(self) -> &'static str {
        match self {
            Kind::Note => "\u{2039} Prev item",
            Kind::Book => "\u{2039} Section",
        }
    }
    fn next(self) -> &'static str {
        match self {
            Kind::Note => "Next item \u{203a}",
            Kind::Book => "Section \u{203a}",
        }
    }
    fn time_left(self) -> &'static str {
        match self {
            Kind::Note => "~6 min left",
            Kind::Book => "~2 h 10 min left",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Strip {
    None,
    Bottom,
    TopBottom,
}

#[derive(Clone, Copy, PartialEq)]
enum Arr {
    A,
    B,
    C,
}

#[derive(Clone, Copy, PartialEq)]
enum Labels {
    Brightness,
    Environment,
}

/// One body line: text, weight, size, extra gap before it.
struct Line {
    text: String,
    w: Weight,
    px: f32,
    gap: i32,
}

fn content(f: &Fonts, kind: Kind) -> Vec<Line> {
    let mut blocks: Vec<(bool, String)> = Vec::new();
    match kind {
        Kind::Note => {
            for b in common::item("Three page item", 30).blocks {
                match b.kind {
                    BlockKind::Other => {}
                    k => blocks.push((matches!(k, BlockKind::Heading), b.text)),
                }
            }
        }
        Kind::Book => {
            let src = common::book_blocks();
            blocks.push((true, src[0].text.clone()));
            for _ in 0..8 {
                for b in &src[1..] {
                    blocks.push((false, b.text.clone()));
                }
            }
        }
    }
    let mut out = Vec::new();
    for (heading, text) in blocks {
        let (w, px) = if heading {
            (Weight::Bold, 44.0)
        } else {
            (Weight::Regular, 32.0)
        };
        for (i, l) in f.wrap(w, &text, px, MEASURE).into_iter().enumerate() {
            out.push(Line {
                text: l,
                w,
                px,
                gap: if i == 0 { 18 } else { 0 },
            });
        }
    }
    out
}

fn draw_body(s: &mut Surface, f: &Fonts, lines: &[Line], x: i32, top: i32, bottom: i32) {
    let mut y = top;
    for l in lines {
        let pitch = (l.px * 1.45) as i32;
        y += l.gap;
        if y + pitch > bottom {
            break;
        }
        f.draw(s, l.w, &l.text, l.px, x, y + pitch - 12, BLACK);
        y += pitch;
    }
}

fn frame_r(s: &mut Surface, r: Rect, t: i32, g: u8) {
    let (w, h) = (r.w as i32, r.h as i32);
    s.fill_rect(Rect::new(r.x, r.y, r.w, t as u32), g);
    s.fill_rect(Rect::new(r.x, r.y + h - t, r.w, t as u32), g);
    s.fill_rect(Rect::new(r.x, r.y, t as u32, r.h), g);
    s.fill_rect(Rect::new(r.x + w - t, r.y, t as u32, r.h), g);
}

fn dashed_rect(s: &mut Surface, r: Rect, t: i32) {
    dashed_g(s, r, t, BLACK);
}

fn dashed_g(s: &mut Surface, r: Rect, t: i32, g: u8) {
    let (on, off) = (18, 12);
    let mut x = r.x;
    while x < r.x + r.w as i32 {
        let w = on.min(r.x + r.w as i32 - x);
        s.fill_rect(Rect::new(x, r.y, w as u32, t as u32), g);
        s.fill_rect(Rect::new(x, r.y + r.h as i32 - t, w as u32, t as u32), g);
        x += on + off;
    }
    let mut y = r.y;
    while y < r.y + r.h as i32 {
        let h = on.min(r.y + r.h as i32 - y);
        s.fill_rect(Rect::new(r.x, y, t as u32, h as u32), g);
        s.fill_rect(Rect::new(r.x + r.w as i32 - t, y, t as u32, h as u32), g);
        y += on + off;
    }
}

fn disk(s: &mut Surface, cx: i32, cy: i32, r: i32, g: u8) {
    for dy in -r..=r {
        let hw = (((r * r - dy * dy) as f64).sqrt()).round() as i32;
        s.fill_rect(Rect::new(cx - hw, cy + dy, (2 * hw + 1) as u32, 1), g);
    }
}

fn icon_moon(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    disk(s, cx, cy, 17, fg);
    disk(s, cx + 10, cy - 8, 14, bg);
}

fn icon_contrast(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    disk(s, cx, cy, 18, fg);
    disk(s, cx, cy, 15, bg);
    for dy in -15..=15i32 {
        let hw = (((225 - dy * dy) as f64).sqrt()).round() as i32;
        s.fill_rect(Rect::new(cx, cy + dy, hw as u32 + 1, 1), fg);
    }
}

fn icon_sun(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    disk(s, cx, cy, 9, fg);
    disk(s, cx, cy, 6, bg);
    s.fill_rect(Rect::new(cx - 1, cy - 20, 3, 7), fg);
    s.fill_rect(Rect::new(cx - 1, cy + 14, 3, 7), fg);
    s.fill_rect(Rect::new(cx - 20, cy - 1, 7, 3), fg);
    s.fill_rect(Rect::new(cx + 14, cy - 1, 7, 3), fg);
    for k in 10..15 {
        for (sx, sy) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            s.fill_rect(Rect::new(cx + sx * k - 1, cy + sy * k - 1, 3, 3), fg);
        }
    }
}

fn icon_rotate(s: &mut Surface, cx: i32, cy: i32) {
    frame_r(s, Rect::new(cx - 11, cy - 20, 22, 40), 3, BLACK);
    frame_r(s, Rect::new(cx - 20, cy - 11, 40, 22), 3, BLACK);
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new(x, y, w as u32, h as u32)
}

/// A bordered button; `inv` draws it inverted (selected).
fn button(s: &mut Surface, f: &Fonts, r: Rect, label: &str, inv: bool) {
    s.fill_rect(r, if inv { BLACK } else { WHITE });
    frame_r(s, r, 3, BLACK);
    let fg = if inv { WHITE } else { BLACK };
    f.draw_center(
        s,
        Weight::Medium,
        label,
        BTN_PX,
        r.x + r.w as i32 / 2,
        r.y + r.h as i32 / 2 + 10,
        fg,
    );
}

/// The three light segments with their top-left at (x, y); selection is the middle one.
fn light(s: &mut Surface, f: &Fonts, x: i32, y: i32, seg_w: i32, h: i32, labels: Labels) {
    let names = ["Dark room", "Indoor", "Daylight"];
    for i in 0..3 {
        let r = rect(x + i * seg_w - i * 3, y, seg_w, h);
        let on = i == 1;
        let (fg, bg) = if on { (WHITE, BLACK) } else { (BLACK, WHITE) };
        s.fill_rect(r, bg);
        frame_r(s, r, 3, BLACK);
        let (cx, cy) = (r.x + seg_w / 2, y + h / 2);
        match labels {
            Labels::Brightness => match i {
                0 => icon_moon(s, cx, cy, fg, bg),
                1 => icon_contrast(s, cx, cy, fg, bg),
                _ => icon_sun(s, cx, cy, fg, bg),
            },
            Labels::Environment => {
                f.draw_center(s, Weight::Medium, names[i as usize], 26.0, cx, cy + 9, fg)
            }
        }
    }
}

fn rotate_btn(s: &mut Surface, x: i32, y: i32, w: i32, h: i32) {
    let r = rect(x, y, w, h);
    s.fill_rect(r, WHITE);
    frame_r(s, r, 3, BLACK);
    icon_rotate(s, x + w / 2, y + h / 2);
}

fn ellipsize(f: &Fonts, w: Weight, s: &str, px: f32, max: i32) -> String {
    f.ellipsize(w, s, px, max)
}

/// A slim one-line info strip: `left` and `right` text on a rule, `h` tall at `y`.
#[allow(clippy::too_many_arguments)]
fn slim_line(
    s: &mut Surface,
    f: &Fonts,
    w: i32,
    y: i32,
    h: i32,
    left: &str,
    right: &str,
    top: bool,
) {
    let rule_y = if top { y + h - 2 } else { y };
    s.fill_rect(rect(M, rule_y, w - 2 * M, 2), MID);
    let base = y + h / 2 + 9;
    if top {
        let l = ellipsize(f, Weight::Medium, left, 24.0, w - 2 * M - EXIT_CLEAR);
        f.draw(s, Weight::Medium, &l, 24.0, M, base, 60);
    } else {
        let rw = f.measure(Weight::Medium, right, 24.0);
        let l = ellipsize(f, Weight::Medium, left, 24.0, w - 2 * M - rw - 30);
        f.draw(s, Weight::Medium, &l, 24.0, M, base, 60);
        f.draw_right(s, Weight::Medium, right, 24.0, w - M, base, 60);
    }
}

const SLIM_H: i32 = 60;
const STRIP_C_H: i32 = 96;

fn exit_corner(s: &mut Surface, f: &Fonts, w: i32) {
    let r = rect(w - EXIT_SIZE as i32, 0, EXIT_SIZE as i32, EXIT_SIZE as i32);
    s.fill_rect(r, LIGHT);
    dashed_rect(s, r, 3);
    f.draw_center(
        s,
        Weight::Medium,
        "Exit",
        24.0,
        r.x + r.w as i32 / 2,
        r.y + 90,
        60,
    );
}

/// Page text region for each mode, so the same text sits under every shown overlay.
fn page(f: &Fonts, kind: Kind, o: Orientation, top: i32, bottom_margin: i32) -> Surface {
    let (w, h) = size(o);
    let mut s = Surface::new(w, h, WHITE);
    let x = (w as i32 - MEASURE) / 2;
    draw_body(
        &mut s,
        f,
        &content(f, kind),
        x,
        top,
        h as i32 - bottom_margin,
    );
    s
}

fn hidden(f: &Fonts, kind: Kind, o: Orientation, strip: Strip) -> Surface {
    let (w, h) = size(o);
    let (w, h) = (w as i32, h as i32);
    let top = if strip == Strip::TopBottom {
        SLIM_H + 14
    } else {
        30
    };
    let bottom = if strip == Strip::None {
        30
    } else {
        SLIM_H + 14
    };
    let mut s = page(f, kind, o, top, bottom);
    let info = "page 4 / 12 \u{b7} 27%";
    if strip != Strip::None {
        slim_line(
            &mut s,
            f,
            w,
            h - SLIM_H,
            SLIM_H,
            kind.slim_left(),
            info,
            false,
        );
    }
    if strip == Strip::TopBottom {
        slim_line(&mut s, f, w, 0, SLIM_H, kind.title(), "", true);
    }
    s
}

/// Arrangement C's slim top strip: Back, the light segments and rotate only.
fn strip_c(s: &mut Surface, f: &Fonts, w: i32, labels: Labels) {
    s.fill_rect(rect(0, 0, w, STRIP_C_H), WHITE);
    s.fill_rect(rect(0, STRIP_C_H - 3, w, 3), BLACK);
    let y = (STRIP_C_H - 3 - BTN_H) / 2;
    button(s, f, rect(M / 2, y, 150, BTN_H), "\u{2039} Back", false);
    let lx = 230;
    light(s, f, lx, y, 120, BTN_H, labels);
    rotate_btn(s, lx + 3 * 120 - 6 + 24, y, 110, BTN_H);
}

fn hidden_c(f: &Fonts, kind: Kind, o: Orientation) -> Surface {
    let (w, _) = size(o);
    let mut s = page(f, kind, o, STRIP_C_H + 24, 30);
    strip_c(&mut s, f, w as i32, Labels::Brightness);
    s
}

fn info_lines(s: &mut Surface, f: &Fonts, kind: Kind, x: i32, y: i32, w: i32) {
    let t = ellipsize(f, Weight::Bold, kind.title(), 30.0, w);
    f.draw(s, Weight::Bold, &t, 30.0, x, y + 28, BLACK);
    let line = format!(
        "{} \u{b7} page 4 / 12 \u{b7} 27% \u{b7} {}",
        kind.place(),
        kind.time_left()
    );
    let l = ellipsize(f, Weight::Regular, &line, 26.0, w);
    f.draw(s, Weight::Regular, &l, 26.0, x, y + 68, 40);
}

fn shown(f: &Fonts, kind: Kind, o: Orientation, arr: Arr, labels: Labels) -> Surface {
    let (w, h) = size(o);
    let (w, h) = (w as i32, h as i32);
    // Under A and B the page is the full immersive page; under C the strip stays, so the body
    // starts below it (the same page as `hidden_c`).
    let top = if arr == Arr::C { STRIP_C_H + 24 } else { 30 };
    let mut s = page(f, kind, o, top, 30);
    let cw = w.min(1072) - 2 * 24;
    let cx = (w - cw) / 2;
    match arr {
        Arr::A => {
            // Top toolbar: two rows, content clear of the exit corner.
            let (r1, r2) = (88, 100);
            s.fill_rect(rect(0, 0, w, r1 + r2 + 4), WHITE);
            s.fill_rect(rect(0, r1 + r2, w, 4), BLACK);
            s.fill_rect(rect(0, r1 - 1, w - EXIT_SIZE as i32, 2), MID);
            let by = (r1 - BTN_H) / 2 + 2;
            button(&mut s, f, rect(12, by, 150, BTN_H), "\u{2039} Back", false);
            let right_edge = w - EXIT_CLEAR;
            button(
                &mut s,
                f,
                rect(right_edge - 150, by, 150, BTN_H),
                "Settings",
                false,
            );
            button(
                &mut s,
                f,
                rect(right_edge - 150 - 180 - 12, by, 180, BTN_H),
                kind.action(),
                false,
            );
            let tx = 12 + 150 + 20;
            let tw = right_edge - 150 - 180 - 12 - 20 - tx;
            let t = ellipsize(f, Weight::Bold, kind.title(), 30.0, tw);
            f.draw(
                &mut s,
                Weight::Bold,
                &t,
                30.0,
                tx,
                by + BTN_H / 2 + 10,
                BLACK,
            );
            let ly = r1 + (r2 - BTN_H) / 2;
            light(&mut s, f, 12, ly, 110, BTN_H, labels);
            rotate_btn(&mut s, 12 + 3 * 110 - 6 + 20, ly, 110, BTN_H);
            exit_corner(&mut s, f, w);
            // Bottom info panel with queue / section buttons.
            let ph = 210;
            s.fill_rect(rect(0, h - ph, w, ph), WHITE);
            s.fill_rect(rect(0, h - ph, w, 4), BLACK);
            info_lines(&mut s, f, kind, cx + 8, h - ph + 14, cw - 16);
            let by = h - ph + 104;
            button(&mut s, f, rect(cx + 8, by, 260, BTN_H), kind.prev(), false);
            button(
                &mut s,
                f,
                rect(cx + cw - 8 - 260, by, 260, BTN_H),
                kind.next(),
                false,
            );
            f.draw_center(
                &mut s,
                Weight::Medium,
                "page 4 / 12",
                26.0,
                w / 2,
                by + BTN_H / 2 + 9,
                BLACK,
            );
        }
        Arr::B => {
            let ph = 340;
            s.fill_rect(rect(0, h - ph, w, ph), WHITE);
            s.fill_rect(rect(0, h - ph, w, 4), BLACK);
            let y0 = h - ph;
            let line = format!(
                "{} \u{b7} page 4 / 12 \u{b7} 27% \u{b7} {}",
                ellipsize(f, Weight::Bold, kind.title(), 26.0, 330),
                kind.time_left()
            );
            let l = ellipsize(f, Weight::Medium, &line, 26.0, cw - 16);
            f.draw(&mut s, Weight::Medium, &l, 26.0, cx + 8, y0 + 46, 40);
            // Light segments and rotate, the largest controls (110 px tall).
            let ly = y0 + 68;
            let seg = 210;
            light(&mut s, f, cx + 8, ly, seg, 110, labels);
            rotate_btn(
                &mut s,
                cx + 8 + 3 * seg - 6 + 30,
                ly,
                cw - 16 - (3 * seg - 6 + 30),
                110,
            );
            // Back, mark-read / Contents, Settings.
            let by = ly + 110 + 24;
            let bw = (cw - 16 - 2 * 20) / 3;
            button(
                &mut s,
                f,
                rect(cx + 8, by, bw, BTN_H),
                "\u{2039} Back",
                false,
            );
            button(
                &mut s,
                f,
                rect(cx + 8 + bw + 20, by, bw, BTN_H),
                kind.action(),
                false,
            );
            button(
                &mut s,
                f,
                rect(cx + 8 + 2 * (bw + 20), by, bw, BTN_H),
                "Settings",
                false,
            );
        }
        Arr::C => {
            strip_c(&mut s, f, w, labels);
            let ph = 220;
            s.fill_rect(rect(0, h - ph, w, ph), WHITE);
            s.fill_rect(rect(0, h - ph, w, 4), BLACK);
            info_lines(&mut s, f, kind, cx + 8, h - ph + 12, cw - 16);
            let by = h - ph + 106;
            let n = 4;
            let gap = 14;
            let bw = (cw - 16 - (n - 1) * gap) / n;
            let labels4 = [kind.prev(), kind.action(), "Settings", kind.next()];
            for (i, l) in labels4.iter().enumerate() {
                button(
                    &mut s,
                    f,
                    rect(cx + 8 + i as i32 * (bw + gap), by, bw, BTN_H),
                    l,
                    false,
                );
            }
        }
    }
    s
}

fn zones(f: &Fonts, o: Orientation) -> Surface {
    let kind = Kind::Note;
    let mut s = hidden(f, kind, o, Strip::Bottom);
    let (w, h) = size(o);
    let (w, h) = (w as i32, h as i32);
    let third = w / 3;
    let names = [
        ("Previous page", "left third"),
        ("Show / hide controls", "middle third"),
        ("Next page", "right third"),
    ];
    for (i, (name, sub)) in names.iter().enumerate() {
        let x = i as i32 * third;
        let r = rect(x + 8, 8, third - 16, h - 16);
        // A white label plate keeps the labels readable over the text.
        let plate = rect(x + third / 2 - 190, h / 2 - 70, 380, 140);
        s.fill_rect(plate, WHITE);
        frame_r(&mut s, plate, 3, BLACK);
        f.draw_center(
            &mut s,
            Weight::Bold,
            name,
            28.0,
            x + third / 2,
            h / 2 - 4,
            BLACK,
        );
        f.draw_center(
            &mut s,
            Weight::Regular,
            sub,
            24.0,
            x + third / 2,
            h / 2 + 40,
            60,
        );
        dashed_rect(&mut s, r, 4);
    }
    let ex = rect(w - EXIT_SIZE as i32, 0, EXIT_SIZE as i32, EXIT_SIZE as i32);
    s.fill_rect(ex, LIGHT);
    dashed_rect(&mut s, ex, 3);
    f.draw_center(
        &mut s,
        Weight::Medium,
        "Exit",
        24.0,
        ex.x + ex.w as i32 / 2,
        90,
        60,
    );
    s
}

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-mocks");
    std::fs::create_dir_all(&dir).expect("create output dir");
    let f = Fonts::embedded();
    let save = |name: String, s: Surface| {
        let p = dir.join(format!("{name}.pgm"));
        s.write_pgm(&p).expect("write pgm");
        println!("wrote {}", p.display());
    };
    let orients = [
        (Orientation::Portrait, "portrait"),
        (Orientation::Landscape, "landscape"),
    ];
    for (o, on) in orients {
        for kind in [Kind::Note, Kind::Book] {
            let kn = kind.name();
            for (strip, sn) in [
                (Strip::None, "i"),
                (Strip::Bottom, "ii"),
                (Strip::TopBottom, "iii"),
            ] {
                save(format!("hidden-{sn}-{kn}-{on}"), hidden(&f, kind, o, strip));
            }
            save(format!("hidden-C-{kn}-{on}"), hidden_c(&f, kind, o));
            for (arr, an) in [(Arr::A, "A"), (Arr::B, "B"), (Arr::C, "C")] {
                save(
                    format!("shown-{an}-{kn}-{on}"),
                    shown(&f, kind, o, arr, Labels::Brightness),
                );
            }
        }
        save(format!("tapzones-{on}"), zones(&f, o));
    }
    round2(&f, &save);
    for (l, ln) in [
        (Labels::Brightness, "brightness"),
        (Labels::Environment, "environment"),
    ] {
        save(
            format!("light-{ln}-B-note-portrait"),
            shown(&f, Kind::Note, Orientation::Portrait, Arr::B, l),
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Round 2: arrangement C iterated (controls hidden by default, icon strip top, info panel bottom).
// ---------------------------------------------------------------------------------------------

const R2_STRIP_H: i32 = 96;
const R2_BTN: i32 = 80;
const R2_EDGE: i32 = 16;
const R2_GAP: i32 = 14;
const R2_SEG: i32 = 84;
/// The hidden state's bottom info line is also its tap target; the body stops above it.
const R2_BODY_BOTTOM: i32 = 74;
const LONG_TITLE: &str = "How to find meaning in large tech companies, and why the usual advice about impact does not survive contact with a reorg, a new manager or a planning cycle";
const SHORT_TITLE: &str = "Three page item";

#[derive(Clone, Copy, PartialEq)]
enum Row {
    A,
    B,
    C,
}

#[derive(Clone, Copy, PartialEq)]
enum Exit {
    Base,
    A,
    B,
    C,
}

/// What the strip shows at the left.
#[derive(Clone, Copy)]
enum Left<'a> {
    HomeList,
    HomeText(&'a str),
    Text(&'a str),
}

fn thick_line(s: &mut Surface, a: (i32, i32), b: (i32, i32), t: i32, g: u8) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let n = dx.abs().max(dy.abs()).max(1);
    for i in 0..=n {
        let (x, y) = (a.0 + dx * i / n, a.1 + dy * i / n);
        s.fill_rect(rect(x - t / 2, y - t / 2, t, t), g);
    }
}

fn tri(s: &mut Surface, p: [(f32, f32); 3], g: u8) {
    let min_x = p.iter().map(|q| q.0).fold(f32::MAX, f32::min).floor() as i32;
    let max_x = p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil() as i32;
    let min_y = p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor() as i32;
    let max_y = p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil() as i32;
    let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
        (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
    };
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let (d0, d1, d2) = (
                edge(p[0], p[1], fx, fy),
                edge(p[1], p[2], fx, fy),
                edge(p[2], p[0], fx, fy),
            );
            if (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0) {
                s.fill_rect(rect(x, y, 1, 1), g);
            }
        }
    }
}

fn icon_home(s: &mut Surface, cx: i32, cy: i32) {
    thick_line(s, (cx - 24, cy - 2), (cx, cy - 24), 5, BLACK);
    thick_line(s, (cx + 24, cy - 2), (cx, cy - 24), 5, BLACK);
    frame_r(s, rect(cx - 16, cy - 4, 32, 28), 5, BLACK);
    s.fill_rect(rect(cx - 5, cy + 6, 10, 18), BLACK);
}

fn icon_list(s: &mut Surface, cx: i32, cy: i32) {
    for dy in [-16, 0, 16] {
        disk(s, cx - 20, cy + dy, 4, BLACK);
        s.fill_rect(rect(cx - 9, cy + dy - 2, 32, 5), BLACK);
    }
}

fn icon_gear(s: &mut Surface, cx: i32, cy: i32) {
    disk(s, cx, cy, 15, BLACK);
    for k in 0..8 {
        let a = k as f64 * std::f64::consts::FRAC_PI_4;
        disk(
            s,
            cx + (a.cos() * 19.0).round() as i32,
            cy + (a.sin() * 19.0).round() as i32,
            5,
            BLACK,
        );
    }
    disk(s, cx, cy, 7, WHITE);
}

/// A clockwise circular arrow.
fn icon_rotate2(s: &mut Surface, cx: i32, cy: i32) {
    for dy in -21..=21i32 {
        for dx in -21..=21i32 {
            let r2 = dx * dx + dy * dy;
            if !(169..=361).contains(&r2) {
                continue;
            }
            let a = (dy as f64).atan2(dx as f64).to_degrees();
            if (-80.0..-12.0).contains(&a) {
                continue;
            }
            s.fill_rect(rect(cx + dx, cy + dy, 1, 1), BLACK);
        }
    }
    let ang = (-80.0f64).to_radians();
    let p = (
        cx as f32 + 16.0 * ang.cos() as f32,
        cy as f32 + 16.0 * ang.sin() as f32,
    );
    let t = (-ang.sin() as f32, ang.cos() as f32);
    let n = (t.1, -t.0);
    tri(
        s,
        [
            (p.0 + t.0 * 12.0, p.1 + t.1 * 12.0),
            (p.0 - n.0 * 10.0, p.1 - n.1 * 10.0),
            (p.0 + n.0 * 10.0, p.1 + n.1 * 10.0),
        ],
        BLACK,
    );
}

fn seg_box(s: &mut Surface, r: Rect) {
    s.fill_rect(r, WHITE);
    frame_r(s, r, 3, BLACK);
}

/// Cluster x positions (light, rotate, gear) for a width, `shift` px left of the right edge.
fn cluster_pos(w: i32, shift: i32) -> (i32, i32, i32) {
    let gx = w - R2_EDGE - shift - R2_BTN;
    let rx = gx - R2_GAP - R2_BTN;
    let lx = rx - R2_GAP - (3 * R2_SEG - 6);
    (lx, rx, gx)
}

/// The slim top strip: left controls or text, and the cluster `light | orientation | gear`.
fn r2_strip(s: &mut Surface, f: &Fonts, w: i32, left: Left, shift: i32) {
    s.fill_rect(rect(0, 0, w, R2_STRIP_H), WHITE);
    s.fill_rect(rect(0, R2_STRIP_H - 3, w, 3), BLACK);
    let y = (R2_STRIP_H - 3 - R2_BTN) / 2;
    let (lx, rx, gx) = cluster_pos(w, shift);
    light(s, f, lx, y, R2_SEG, R2_BTN, Labels::Brightness);
    seg_box(s, rect(rx, y, R2_BTN, R2_BTN));
    icon_rotate2(s, rx + R2_BTN / 2, y + R2_BTN / 2);
    seg_box(s, rect(gx, y, R2_BTN, R2_BTN));
    icon_gear(s, gx + R2_BTN / 2, y + R2_BTN / 2);
    let cy = y + R2_BTN / 2;
    let mut text_x = R2_EDGE;
    match left {
        Left::HomeList => {
            seg_box(s, rect(R2_EDGE, y, R2_BTN, R2_BTN));
            icon_home(s, R2_EDGE + R2_BTN / 2, cy);
            seg_box(s, rect(R2_EDGE + R2_BTN - 3, y, R2_BTN, R2_BTN));
            icon_list(s, R2_EDGE + R2_BTN - 3 + R2_BTN / 2, cy);
        }
        Left::HomeText(_) => {
            seg_box(s, rect(R2_EDGE, y, R2_BTN, R2_BTN));
            icon_home(s, R2_EDGE + R2_BTN / 2, cy);
            text_x = R2_EDGE + R2_BTN + 18;
        }
        Left::Text(_) => {}
    }
    if let Left::HomeText(t) | Left::Text(t) = left {
        let t = f.ellipsize(Weight::Medium, t, 28.0, lx - text_x - 16);
        f.draw(s, Weight::Medium, &t, 28.0, text_x, cy + 10, 40);
    }
}

#[allow(clippy::too_many_arguments)]
fn plate(s: &mut Surface, f: &Fonts, cx: i32, cy: i32, w: i32, text: &str, sub: &str, grey: u8) {
    let h = if sub.is_empty() { 50 } else { 84 };
    let r = rect(cx - w / 2, cy - h / 2, w, h);
    s.fill_rect(r, WHITE);
    frame_r(s, r, 3, grey);
    if sub.is_empty() {
        f.draw_center(s, Weight::Bold, text, 24.0, cx, cy + 8, grey.min(60));
    } else {
        f.draw_center(s, Weight::Bold, text, 26.0, cx, cy - 4, grey.min(60));
        f.draw_center(s, Weight::Regular, sub, 22.0, cx, cy + 26, 90);
    }
}

fn r2_info(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Note => (
            "Synthetic Weekly \u{b7} Nov 18",
            "Today \u{b7} item 3 of 7 \u{b7} page 4 / 12 \u{b7} 27%",
        ),
        Kind::Book => (
            "George Orwell \u{b7} Part One, Chapter 1",
            "Section 3 of 12 \u{b7} page 4 / 12 \u{b7} 27%",
        ),
    }
}

fn big_glyph(s: &mut Surface, f: &Fonts, r: Rect, g: &str) {
    f.draw_center(
        s,
        Weight::Medium,
        g,
        56.0,
        r.x + r.w as i32 / 2,
        r.y + r.h as i32 / 2 + 18,
        BLACK,
    );
}

/// Draws the bottom info panel over the page; returns (panel top, line-2 top).
fn r2_panel(
    s: &mut Surface,
    f: &Fonts,
    kind: Kind,
    o: Orientation,
    title: &str,
    row: Row,
    exit_br: bool,
) -> (i32, i32) {
    let (w, h) = size(o);
    let (w, h) = (w as i32, h as i32);
    let cw = w.min(1072) - 48;
    let cx = (w - cw) / 2;
    let x0 = cx + 8;
    let mut x1 = cx + cw - 8;
    if exit_br {
        x1 = x1.min(w - EXIT_CLEAR);
    }
    let iw = x1 - x0;
    let arrows = row == Row::C;
    let (tx0, tx1) = if arrows { (x0 + 96, x1 - 96) } else { (x0, x1) };
    let tw = tx1 - tx0;
    let sw = if arrows { tw - 162 } else { tw };
    let content_bottom = if arrows { h - 16 } else { h - 16 - R2_BTN - 14 };
    let mut tl = f.wrap(Weight::Bold, title, 30.0, tw);
    if tl.len() > 3 {
        let rest = tl[2..].join(" ");
        tl.truncate(3);
        tl[2] = f.ellipsize(Weight::Bold, &rest, 30.0, tw);
    }
    let bar_y = content_bottom - 10;
    let l3_top = bar_y - 8 - 34;
    let l2_top = l3_top - 34;
    let mut title_top = l2_top - 8 - 38 * tl.len() as i32;
    if arrows {
        title_top = title_top.min(content_bottom - 120);
    }
    let top = title_top - 14;
    s.fill_rect(rect(0, top, w, h - top), WHITE);
    s.fill_rect(rect(0, top, w, 4), BLACK);
    for (i, l) in tl.iter().enumerate() {
        f.draw(
            s,
            Weight::Bold,
            l,
            30.0,
            tx0,
            title_top + i as i32 * 38 + 28,
            BLACK,
        );
    }
    let (l2, l3) = r2_info(kind);
    let l2 = f.ellipsize(Weight::Regular, l2, 26.0, sw);
    f.draw(s, Weight::Regular, &l2, 26.0, tx0, l2_top + 26, 40);
    let l3 = f.ellipsize(Weight::Medium, l3, 26.0, sw);
    f.draw(s, Weight::Medium, &l3, 26.0, tx0, l3_top + 26, 40);
    let bar = rect(tx0, bar_y, sw, 10);
    s.fill_rect(bar, WHITE);
    frame_r(s, bar, 2, MID);
    s.fill_rect(rect(tx0 + 2, bar_y + 2, (sw - 4) * 27 / 100, 6), BLACK);
    let ry = h - 16 - R2_BTN;
    match row {
        Row::A => {
            let bw = (iw - 32) / 3;
            let labels = [kind.prev(), kind.action(), kind.next()];
            for (i, l) in labels.iter().enumerate() {
                button(
                    s,
                    f,
                    rect(x0 + i as i32 * (bw + 16), ry, bw, R2_BTN),
                    l,
                    false,
                );
            }
        }
        Row::B => {
            let aw = 120;
            let l = rect(x0, ry, aw, R2_BTN);
            let r = rect(x1 - aw, ry, aw, R2_BTN);
            for (rr, g) in [(l, "\u{2039}"), (r, "\u{203a}")] {
                seg_box(s, rr);
                big_glyph(s, f, rr, g);
            }
            button(
                s,
                f,
                rect(x0 + aw + 16, ry, iw - 2 * aw - 32, R2_BTN),
                kind.action(),
                false,
            );
        }
        Row::C => {
            let ah = content_bottom - title_top;
            let l = rect(x0, title_top, R2_BTN, ah);
            let r = rect(x1 - R2_BTN, title_top, R2_BTN, ah);
            for (rr, g) in [(l, "\u{2039}"), (r, "\u{203a}")] {
                seg_box(s, rr);
                big_glyph(s, f, rr, g);
            }
            let cb = rect(tx1 - 150, content_bottom - R2_BTN, 150, R2_BTN);
            seg_box(s, cb);
            if kind == Kind::Note {
                frame_r(s, rect(cb.x + 14, cb.y + 22, 36, 36), 4, BLACK);
                f.draw(s, Weight::Medium, "Read", 26.0, cb.x + 62, cb.y + 49, BLACK);
            } else {
                f.draw_center(
                    s,
                    Weight::Medium,
                    "Contents",
                    24.0,
                    cb.x + 75,
                    cb.y + 49,
                    BLACK,
                );
            }
        }
    }
    (top, l2_top)
}

fn hidden_r2(f: &Fonts, kind: Kind, o: Orientation) -> Surface {
    let (w, h) = size(o);
    let (w, h) = (w as i32, h as i32);
    let mut s = page(f, kind, o, 30, R2_BODY_BOTTOM);
    let left = match kind {
        Kind::Note => format!("{LONG_TITLE} \u{b7} Nov 18"),
        Kind::Book => kind.slim_left().to_string(),
    };
    slim_line(
        &mut s,
        f,
        w,
        h - SLIM_H,
        SLIM_H,
        &left,
        "page 4 / 12 \u{b7} 27%",
        false,
    );
    s
}

/// The shown state: the same page text as `hidden_r2`, the strip and the panel drawn over it.
fn shown_r2(
    f: &Fonts,
    kind: Kind,
    o: Orientation,
    title: &str,
    row: Row,
    exit: Exit,
) -> (Surface, i32, i32) {
    let (w, h) = size(o);
    let (w, h) = (w as i32, h as i32);
    let mut s = page(f, kind, o, 30, R2_BODY_BOTTOM);
    let (top, l2) = r2_panel(&mut s, f, kind, o, title, row, exit == Exit::C);
    let shift = if exit == Exit::A { EXIT_SIZE as i32 } else { 0 };
    r2_strip(&mut s, f, w, Left::HomeList, shift);
    let e = EXIT_SIZE as i32;
    match exit {
        Exit::Base => {}
        Exit::A => {
            s.fill_rect(rect(w - e, 0, e, R2_STRIP_H - 3), LIGHT);
            dashed_rect(&mut s, rect(w - e, 0, e, e), 3);
            f.draw_center(
                &mut s,
                Weight::Medium,
                "hold to exit",
                22.0,
                w - e / 2,
                56,
                BLACK,
            );
        }
        Exit::B => {
            let hb = rect(R2_EDGE - 6, 0, R2_BTN + 12, R2_STRIP_H - 3);
            dashed_rect(&mut s, hb, 3);
            plate(
                &mut s,
                f,
                R2_EDGE + 90,
                R2_STRIP_H + 30,
                190,
                "hold to exit",
                "",
                60,
            );
        }
        Exit::C => {
            let r = rect(w - e, h - e, e, e);
            s.fill_rect(r, LIGHT);
            dashed_rect(&mut s, r, 3);
            f.draw_center(
                &mut s,
                Weight::Medium,
                "hold to exit",
                22.0,
                w - e / 2,
                h - e / 2 + 8,
                BLACK,
            );
        }
    }
    (s, top, l2)
}

fn dash_view(f: &Fonts, o: Orientation, list: bool) -> Surface {
    let (w, h) = size(o);
    let (w, h) = (w as i32, h as i32);
    let name = match (list, o) {
        (false, Orientation::Portrait) => "dashboard-fresh",
        (false, Orientation::Landscape) => "dashboard-fresh-landscape",
        (true, Orientation::Portrait) => "reading-index",
        (true, Orientation::Landscape) => "reading-index-landscape",
    };
    let fr = common::fixtures(f)
        .into_iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("fixture {name}"))
        .1;
    let mut src = fr.surface;
    if list {
        // The old "Back" and heading are replaced by the strip; rows stay where they are.
        src.fill_rect(rect(0, 0, w, 150), WHITE);
        let label = format!("Reading queue \u{b7} page 1 / {}", fr.pages);
        r2_strip(&mut src, f, w, Left::HomeText(&label), 0);
        return src;
    }
    // Remove light, rotate and Settings from the bottom row; Refresh stays where it is today.
    src.fill_rect(rect(30, h - 138, 270, 112), WHITE);
    src.fill_rect(rect(396, h - 138, 340, 112), WHITE);
    let mut s = Surface::new(w as u32, h as u32, WHITE);
    // Drop the status line (the strip carries the date and time) and shift the rest down to
    // make room; the last 34 rows (the weather credit) fall off.
    let (from, to) = (62, h - 34);
    let rows = &src.data()[(from * w) as usize..(to * w) as usize];
    s.blit(rows, w as u32, (to - from) as u32, 0, R2_STRIP_H);
    r2_strip(&mut s, f, w, Left::Text("Tue 17 Nov \u{b7} 14:05"), 0);
    s
}

fn r2_tapzones(f: &Fonts, shown: bool) -> Surface {
    let o = Orientation::Portrait;
    let (w, h) = size(o);
    let (w, h) = (w as i32, h as i32);
    let third = w / 3;
    if !shown {
        let mut s = hidden_r2(f, Kind::Note, o);
        let top_band = rect(8, 6, w - 16, 84);
        dashed_rect(&mut s, top_band, 4);
        plate(
            &mut s,
            f,
            w / 2,
            48,
            500,
            "top margin: show controls",
            "",
            BLACK,
        );
        let bot = rect(8, h - 64, w - 16, 58);
        dashed_rect(&mut s, bot, 4);
        plate(
            &mut s,
            f,
            w / 2,
            h - 35,
            640,
            "bottom info line: show controls",
            "",
            BLACK,
        );
        let (y0, y1) = (104, h - R2_BODY_BOTTOM - 10);
        for (i, name) in ["page back", "nothing", "page forward"].iter().enumerate() {
            let x = i as i32 * third;
            let r = rect(x + 8, y0, third - 16, y1 - y0);
            if i == 1 {
                dashed_g(&mut s, r, 4, MID);
                plate(
                    &mut s,
                    f,
                    x + third / 2,
                    (y0 + y1) / 2,
                    250,
                    name,
                    "middle third",
                    MID,
                );
            } else {
                dashed_rect(&mut s, r, 4);
                let sub = if i == 0 { "left third" } else { "right third" };
                plate(
                    &mut s,
                    f,
                    x + third / 2,
                    (y0 + y1) / 2,
                    280,
                    name,
                    sub,
                    BLACK,
                );
            }
        }
        s
    } else {
        let (mut s, top, l2) = shown_r2(f, Kind::Note, o, LONG_TITLE, Row::A, Exit::Base);
        dashed_rect(&mut s, rect(8, 4, w - 16, R2_STRIP_H - 8), 4);
        plate(
            &mut s,
            f,
            397,
            48,
            400,
            "strip: its own controls",
            "",
            BLACK,
        );
        let body = rect(8, R2_STRIP_H + 8, w - 16, top - R2_STRIP_H - 16);
        dashed_rect(&mut s, body, 4);
        plate(
            &mut s,
            f,
            w / 2,
            (R2_STRIP_H + top) / 2,
            520,
            "body: tap hides controls",
            "page turns off while shown",
            BLACK,
        );
        dashed_rect(&mut s, rect(8, top + 10, w - 16, h - top - 18), 4);
        plate(
            &mut s,
            f,
            w - 250,
            l2 + 30,
            400,
            "panel: its own buttons",
            "",
            BLACK,
        );
        s
    }
}

fn round2(f: &Fonts, save: &dyn Fn(String, Surface)) {
    let orients = [
        (Orientation::Portrait, "portrait"),
        (Orientation::Landscape, "landscape"),
    ];
    for (o, on) in orients {
        for kind in [Kind::Note, Kind::Book] {
            let kn = kind.name();
            let title = if kind == Kind::Note {
                LONG_TITLE
            } else {
                kind.title()
            };
            save(format!("r2-hidden-{kn}-{on}"), hidden_r2(f, kind, o));
            save(
                format!("r2-shown-{kn}-{on}"),
                shown_r2(f, kind, o, title, Row::A, Exit::Base).0,
            );
        }
        save(format!("r2-dashboard-{on}"), dash_view(f, o, false));
        save(format!("r2-list-{on}"), dash_view(f, o, true));
    }
    let p = Orientation::Portrait;
    save(
        "r2-shown-note-portrait-short-title".into(),
        shown_r2(f, Kind::Note, p, SHORT_TITLE, Row::A, Exit::Base).0,
    );
    for (row, n) in [(Row::A, "a"), (Row::B, "b"), (Row::C, "c")] {
        save(
            format!("r2-bottom-{n}-note-portrait"),
            shown_r2(f, Kind::Note, p, LONG_TITLE, row, Exit::Base).0,
        );
    }
    for (ex, n) in [(Exit::A, "a"), (Exit::B, "b"), (Exit::C, "c")] {
        save(
            format!("r2-exit-{n}-note-portrait"),
            shown_r2(f, Kind::Note, p, LONG_TITLE, Row::A, ex).0,
        );
    }
    save("r2-tapzones-hidden-portrait".into(), r2_tapzones(f, false));
    save("r2-tapzones-shown-portrait".into(), r2_tapzones(f, true));
}
