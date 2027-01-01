//! A light look at how much text the pages show, without decoding pictures or looking up fonts.

use super::text::split_value;
use crate::TextCount;
use hayro_interpret::font::GlyphRun;
use hayro_interpret::{
    BlendMode, ClipPath, Device, DrawMode, DrawProps, Image, ImageDrawProps, SoftMask,
};
use kurbo::{BezPath, Rect, Shape};

/// A picture over this share of the page is a picture of the page.
const WHOLE_PAGE: f64 = 0.9;

/// Counts the text of one page.
pub(super) struct CountDevice {
    page: Rect,
    count: TextCount,
    clips: Vec<Rect>,
    /// Whether each open transparency group lets what is below it show through.
    groups: Vec<bool>,
}

impl CountDevice {
    pub(super) fn new(width: f32, height: f32) -> Self {
        CountDevice {
            page: Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
            count: TextCount::default(),
            clips: Vec::new(),
            groups: Vec::new(),
        }
    }

    pub(super) fn into_count(self) -> TextCount {
        self.count
    }
}

impl<'a> Device<'a> for CountDevice {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}

    fn push_clip_path(&mut self, clip: &ClipPath) {
        self.clips.push(clip.path.bounding_box());
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn push_transparency_group(
        &mut self,
        opacity: f32,
        mask: Option<SoftMask<'a>>,
        blend: BlendMode,
        _: bool,
        _: bool,
    ) {
        self.groups
            .push(opacity < 1.0 || mask.is_some() || blend != BlendMode::Normal);
    }

    fn pop_transparency_group(&mut self) {
        self.groups.pop();
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, _: DrawProps<'a>, mode: &DrawMode) {
        let n = run
            .glyphs()
            .iter()
            .flat_map(|g| split_value(g.as_unicode()).0)
            .filter(|c| TextCount::counts(*c))
            .count();
        if matches!(mode, DrawMode::Invisible) {
            self.count.hidden += n;
        } else {
            self.count.visible += n;
        }
    }

    /// Text under an opaque picture of the whole page cannot be seen.
    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        let Image::Raster(raster) = &image else {
            return;
        };
        let size = Rect::new(
            0.0,
            0.0,
            f64::from(image.width()),
            f64::from(image.height()),
        );
        let shown = self
            .clips
            .iter()
            .fold(props.transform.transform_rect_bbox(size), |r, clip| {
                r.intersect(*clip)
            })
            .intersect(self.page);
        let dict = raster.stream().dict();
        let see_through = self.groups.contains(&true)
            || props.soft_mask.is_some()
            || props.blend_mode != BlendMode::Normal
            || ["SMask", "Mask", "SMaskInData"]
                .iter()
                .any(|k| dict.contains_key(k));
        if !see_through && shown.area() >= WHOLE_PAGE * self.page.area() {
            self.count.hidden += std::mem::take(&mut self.count.visible);
        }
    }
}
