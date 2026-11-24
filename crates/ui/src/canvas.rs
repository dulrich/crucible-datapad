//! The drawing canvas every frame builder shares: the surface, the fonts and the hit targets being
//! collected, with the text, fill, shape and button helpers on top.

use crate::controls::{centered_x, outline_button};
use crate::icons::{disk, ring};
use crate::text::{Fonts, Weight};
use crate::{frame_rect, size, Frame, Orientation, Target};
use screen::{Rect, Surface};

pub(crate) struct Canvas<'a> {
    pub(crate) s: Surface,
    pub(crate) f: &'a Fonts,
    pub(crate) targets: Vec<(Rect, Target)>,
    o: Orientation,
}

impl<'a> Canvas<'a> {
    /// A white canvas the size of `o`, with no targets.
    pub(crate) fn new(f: &'a Fonts, o: Orientation) -> Canvas<'a> {
        let (w, h) = size(o);
        Canvas {
            s: Surface::new(w, h, 255),
            f,
            targets: Vec::new(),
            o,
        }
    }

    /// The finished frame: the surface, the collected targets, `dynamic` rects and the page count.
    pub(crate) fn finish(self, dynamic: Vec<Rect>, pages: usize) -> Frame {
        Frame {
            orientation: self.o,
            surface: self.s,
            dynamic,
            targets: self.targets,
            pages,
        }
    }

    pub(crate) fn text(&mut self, w: Weight, t: &str, px: f32, x: i32, y: i32, g: u8) -> i32 {
        self.f.draw(&mut self.s, w, t, px, x, y, g)
    }
    pub(crate) fn right(&mut self, w: Weight, t: &str, px: f32, x: i32, y: i32, g: u8) {
        self.f.draw_right(&mut self.s, w, t, px, x, y, g)
    }
    /// `t` centred on `cx` (the left edge is `cx - width / 2`).
    pub(crate) fn center(&mut self, w: Weight, t: &str, px: f32, cx: i32, y: i32, g: u8) {
        self.f.draw_center(&mut self.s, w, t, px, cx, y, g);
    }
    /// `t` centred on `mid2 / 2` (twice the centre, so an odd centre keeps its half pixel: the left
    /// edge is `(mid2 - width) / 2`).
    pub(crate) fn center2(&mut self, w: Weight, t: &str, px: f32, mid2: i32, y: i32, g: u8) {
        let tw = self.f.measure(w, t, px);
        self.text(w, t, px, (mid2 - tw) / 2, y, g);
    }
    /// `t` centred in the span `x..x + width`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn center_in(
        &mut self,
        w: Weight,
        t: &str,
        px: f32,
        x: i32,
        width: i32,
        y: i32,
        g: u8,
    ) {
        let x = centered_x(self.f, w, t, px, x, width);
        self.text(w, t, px, x, y, g);
    }
    /// Draw `t` ellipsized to `max_w`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fit(&mut self, w: Weight, t: &str, px: f32, x: i32, y: i32, max_w: i32, g: u8) {
        let t = self.f.ellipsize(w, t, px, max_w);
        self.text(w, &t, px, x, y, g);
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fit_right(
        &mut self,
        w: Weight,
        t: &str,
        px: f32,
        x: i32,
        y: i32,
        max_w: i32,
        g: u8,
    ) {
        let t = self.f.ellipsize(w, t, px, max_w);
        self.right(w, &t, px, x, y, g);
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fit_center(
        &mut self,
        w: Weight,
        t: &str,
        px: f32,
        cx: i32,
        y: i32,
        max_w: i32,
        g: u8,
    ) {
        let t = self.f.ellipsize(w, t, px, max_w);
        self.center(w, &t, px, cx, y, g);
    }
    /// Draw `t` ellipsized to `max_w`, centred like [`Canvas::center2`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fit_mid(
        &mut self,
        w: Weight,
        t: &str,
        px: f32,
        mid2: i32,
        y: i32,
        max_w: i32,
        g: u8,
    ) {
        let t = self.f.ellipsize(w, t, px, max_w);
        self.center2(w, &t, px, mid2, y, g);
    }
    pub(crate) fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, g: u8) {
        if w > 0 && h > 0 {
            self.s.fill_rect(Rect::new(x, y, w as u32, h as u32), g);
        }
    }
    pub(crate) fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, t: u32, g: u8) {
        if w > 0 && h > 0 {
            frame_rect(&mut self.s, Rect::new(x, y, w as u32, h as u32), t, g);
        }
    }
    pub(crate) fn disk(&mut self, cx: i32, cy: i32, r: i32, g: u8) {
        disk(&mut self.s, cx, cy, r, i32::MIN, g);
    }
    /// A ring of thickness `t` in `g`, its hole knocked out to white.
    pub(crate) fn ring(&mut self, cx: i32, cy: i32, r: i32, t: i32, g: u8) {
        ring(&mut self.s, cx, cy, r, t, g, 255);
    }
    /// Outlined button with a centred label and a hit target.
    pub(crate) fn button(&mut self, r: Rect, label: &str, px: f32, target: Target) {
        self.targets.extend(outline_button(
            &mut self.s,
            self.f,
            r,
            label,
            px,
            Some(target),
        ));
    }
}
