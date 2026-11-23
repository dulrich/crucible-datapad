//! Throwaway WP-1 mocks of the reader chrome (deleted in WP-2): immersive page, shown-controls
//! arrangements, light labelling and tap zones, as PGM files in `runs/spike/datapad-reader-chrome/`.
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
    let (on, off) = (18, 12);
    let mut x = r.x;
    while x < r.x + r.w as i32 {
        let w = on.min(r.x + r.w as i32 - x);
        s.fill_rect(Rect::new(x, r.y, w as u32, t as u32), BLACK);
        s.fill_rect(
            Rect::new(x, r.y + r.h as i32 - t, w as u32, t as u32),
            BLACK,
        );
        x += on + off;
    }
    let mut y = r.y;
    while y < r.y + r.h as i32 {
        let h = on.min(r.y + r.h as i32 - y);
        s.fill_rect(Rect::new(r.x, y, t as u32, h as u32), BLACK);
        s.fill_rect(
            Rect::new(r.x + r.w as i32 - t, y, t as u32, h as u32),
            BLACK,
        );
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
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runs/spike/datapad-reader-chrome");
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
