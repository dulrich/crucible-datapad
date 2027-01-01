//! Pictures: raster images placed upright or flipped top to bottom, soft masks flattened on white.

use crate::{Image, ImageFormat, Picture};
use hayro_interpret::font::GlyphRun;
use hayro_interpret::{
    BlendMode, CacheKey, ClipPath, Device, DrawMode, DrawProps, ImageData, ImageDrawProps,
    LumaData, MaskType, RasterImage, SoftMask,
};
use hayro_syntax::object::{Array, Dict, Object};
use hayro_syntax::Filter;
use image::{DynamicImage, GrayImage, RgbImage};
use kurbo::{Affine, BezPath};
use std::collections::HashMap;

/// The exporter's largest accepted member.
pub(crate) const MAX_BYTES: usize = 16 * 1024 * 1024;
/// Longest side of a re-encoded picture.
const MAX_SIDE: u32 = 2000;
/// Largest source image decoded.
const MAX_PIXELS: u64 = 100_000_000;

/// Opacity values of a soft mask's image.
struct Alpha {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Alpha {
    /// The value under pixel `(x, y)` of a `w` x `h` image covering the same area.
    fn at(&self, x: u32, y: u32, w: u32, h: u32) -> u8 {
        let scale = |v: u32, from: u32, to: u32| u64::from(v) * u64::from(to) / u64::from(from);
        let i = scale(y, h, self.height) * u64::from(self.width) + scale(x, w, self.width);
        self.data.get(i as usize).copied().unwrap_or(255)
    }
}

impl From<LumaData> for Alpha {
    fn from(l: LumaData) -> Self {
        Alpha {
            width: l.width,
            height: l.height,
            data: l.data,
        }
    }
}

/// Every decoded image of the document, each once.
#[derive(Default)]
pub(super) struct ImageStore {
    images: Vec<Image>,
    /// By (image stream key, mask image key, flipped): the index, or why it was left out.
    done: HashMap<(u128, u128, bool), Result<usize, String>>,
    masks: HashMap<(u128, bool), Option<std::rc::Rc<Alpha>>>,
}

/// Left, top, right, bottom on the page, and whether the image shows flipped top to bottom.
type Placement = ([f32; 4], bool);

/// Where a `w` x `h` image under `t` lies. `None` when rotated, skewed or mirrored left to right.
fn placement(t: Affine, w: u32, h: u32) -> Option<Placement> {
    let [a, b, c, d, e, f] = t.as_coeffs();
    let square = a > 0.0 && d != 0.0 && b.abs() <= 1e-3 * a && c.abs() <= 1e-3 * d.abs();
    square.then(|| {
        let end = f + d * f64::from(h);
        let rect = [
            e as f32,
            f.min(end) as f32,
            (e + a * f64::from(w)) as f32,
            f.max(end) as f32,
        ];
        (rect, d < 0.0)
    })
}

impl ImageStore {
    pub(super) fn into_images(self) -> Vec<Image> {
        self.images
    }

    /// `Ok(None)`: a rule, skipped. `Err`: left out, with the reason.
    pub(super) fn place<'a>(
        &mut self,
        image: &hayro_interpret::Image<'a, '_>,
        transform: Affine,
        masks: &[&SoftMask<'a>],
    ) -> Result<Option<Picture>, String> {
        let raster = match image {
            hayro_interpret::Image::Stencil(_) => {
                let (w, h) = (image.width(), image.height());
                if w > 4 && h > 4 {
                    return Err(format!("stencil mask {w}x{h}"));
                }
                return Ok(None);
            }
            hayro_interpret::Image::Raster(r) => r,
        };
        let (width, height) = (image.width(), image.height());
        let ([x0, y0, x1, y1], flipped) = placement(transform, width, height)
            .ok_or_else(|| "rotated, mirrored or skewed".to_string())?;
        if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
            return Err("placed at no finite position".into());
        }
        let dict = raster.stream().dict();
        let own_mask = dict.contains_key("SMask");
        let smask_in_data = dict.get::<i32>("SMaskInData").is_some_and(|v| v != 0);
        if !own_mask && (dict.contains_key("Mask") || smask_in_data) {
            return Err("unsupported kind of mask".into());
        }
        let drawn = match masks {
            [] => None,
            [mask] => Some(self.drawn_mask(mask, [x0, y0, x1, y1], flipped)?),
            _ => return Err("more than one drawn soft mask".into()),
        };
        let mask_key = drawn.as_ref().map_or(0, |d| d.0);
        let key = (raster.cache_key(), mask_key, flipped);
        let index = match self.done.get(&key) {
            Some(done) => done.clone(),
            None => {
                let drawn = drawn.as_ref().map(|d| &*d.1);
                let built = build(raster, width, height, drawn, flipped);
                let done = built.map(|image| self.store(image));
                self.done.insert(key, done.clone());
                done
            }
        }?;
        Ok(Some(Picture {
            image: index,
            x0,
            y0,
            x1,
            y1,
        }))
    }

    fn store(&mut self, image: Image) -> usize {
        self.images
            .iter()
            .position(|i| *i == image)
            .unwrap_or_else(|| {
                self.images.push(image);
                self.images.len() - 1
            })
    }

    /// The mask's image key and opacity, if its group is one raster image at `rect`, the same
    /// way up as the picture.
    fn drawn_mask<'a>(
        &mut self,
        mask: &SoftMask<'a>,
        rect: [f32; 4],
        flipped: bool,
    ) -> Result<(u128, std::rc::Rc<Alpha>), String> {
        if mask.transfer_function().is_some() {
            return Err("soft mask with a transfer function".into());
        }
        let mut seen = MaskDevice {
            cache: &mut self.masks,
            luminosity: mask.mask_type() == MaskType::Luminosity,
            images: Vec::new(),
            other: false,
        };
        mask.interpret(&mut seen);
        let (other, images) = (seen.other, seen.images);
        match images.as_slice() {
            [(key, Some((at, mask_flipped)))] if !other => {
                if at.iter().zip(rect).any(|(a, b)| (a - b).abs() > 1.0) {
                    return Err("soft mask is not at the image's place".into());
                }
                if *mask_flipped != flipped {
                    return Err("soft mask is flipped against the image".into());
                }
                match self
                    .masks
                    .get(&(*key, mask.mask_type() == MaskType::Luminosity))
                {
                    Some(Some(alpha)) => Ok((*key, alpha.clone())),
                    _ => Err("soft mask image does not decode".into()),
                }
            }
            _ => Err("soft mask is not a single upright image".into()),
        }
    }
}

/// Records what a soft mask's group draws.
struct MaskDevice<'s> {
    cache: &'s mut HashMap<(u128, bool), Option<std::rc::Rc<Alpha>>>,
    luminosity: bool,
    /// Image key and [`placement`].
    images: Vec<(u128, Option<Placement>)>,
    /// Anything that is not a plain raster image.
    other: bool,
}

impl<'a> Device<'a> for MaskDevice<'_> {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {
        self.other = true;
    }
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn pop_clip(&mut self) {}
    fn push_transparency_group(
        &mut self,
        opacity: f32,
        mask: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
        self.other |= mask.is_some() || opacity < 1.0;
    }
    fn pop_transparency_group(&mut self) {}
    fn draw_glyph_run(&mut self, _: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {
        self.other = true;
    }
    fn draw_image(&mut self, image: hayro_interpret::Image<'a, '_>, props: ImageDrawProps<'a>) {
        let hayro_interpret::Image::Raster(raster) = &image else {
            self.other = true;
            return;
        };
        let (key, luminosity) = (raster.cache_key(), self.luminosity);
        let at = placement(props.transform, image.width(), image.height());
        self.images.push((key, at));
        self.cache.entry((key, luminosity)).or_insert_with(|| {
            let pixels = u64::from(image.width()) * u64::from(image.height());
            let (data, alpha) = decode(raster).filter(|_| pixels <= MAX_PIXELS)?;
            let values = if luminosity {
                match data {
                    ImageData::Luma(l) => Alpha::from(l),
                    ImageData::Rgb(c) => Alpha {
                        width: c.width,
                        height: c.height,
                        data: c
                            .data
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .map(|p| {
                                let sum = 30 * u32::from(p[0])
                                    + 59 * u32::from(p[1])
                                    + 11 * u32::from(p[2]);
                                (sum / 100) as u8
                            })
                            .collect(),
                    },
                }
            } else {
                match alpha {
                    Some(a) => Alpha::from(a),
                    None => Alpha {
                        width: 1,
                        height: 1,
                        data: vec![255],
                    },
                }
            };
            Some(std::rc::Rc::new(values))
        });
    }
}

fn decode(raster: &RasterImage<'_>) -> Option<(ImageData, Option<LumaData>)> {
    let mut out = None;
    raster.with_rgba(|data, alpha| out = Some((data, alpha)), None);
    out
}

/// A grey or RGB colour space given as an array. An ICC profile of four components is CMYK,
/// which the JPEG decoder would turn into RGB by its own rules, not the profile's.
fn plain_array(space: &Array<'_>) -> bool {
    let mut items = space.iter::<Object<'_>>();
    match items.next() {
        Some(Object::Name(n)) if n.as_ref() == b"ICCBased" => matches!(
            items.next(),
            Some(Object::Stream(s)) if matches!(s.dict().get::<i32>("N"), Some(1 | 3))
        ),
        Some(Object::Name(n)) => matches!(n.as_ref(), b"CalRGB" | b"CalGray"),
        _ => false,
    }
}

/// The original JPEG data, when it can stand for the picture unchanged.
fn kept_jpeg(dict: &Dict<'_>, raw: &[u8], filters: &[Filter], w: u32, h: u32) -> Option<Image> {
    let plain_name = |n: &[u8]| {
        matches!(
            n,
            b"DeviceRGB" | b"DeviceGray" | b"CalRGB" | b"CalGray" | b"RGB" | b"G"
        )
    };
    let space = dict
        .get::<Object<'_>>("ColorSpace")
        .or_else(|| dict.get::<Object<'_>>("CS"));
    let plain = match space {
        Some(Object::Name(n)) => plain_name(n.as_ref()),
        Some(Object::Array(a)) => plain_array(&a),
        _ => false,
    };
    let masked = ["SMask", "Mask", "SMaskInData", "Decode", "D"]
        .iter()
        .any(|k| dict.contains_key(k));
    if !plain || masked || filters != [Filter::DctDecode] || raw.len() > MAX_BYTES {
        return None;
    }
    let decoded = image::load_from_memory_with_format(raw, image::ImageFormat::Jpeg).ok()?;
    let fits = matches!(
        decoded,
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageRgb8(_)
    );
    (fits && decoded.width() == w && decoded.height() == h).then(|| Image {
        format: ImageFormat::Jpeg,
        width: w,
        height: h,
        bytes: raw.to_vec(),
    })
}

fn build(
    raster: &RasterImage<'_>,
    width: u32,
    height: u32,
    drawn: Option<&Alpha>,
    flipped: bool,
) -> Result<Image, String> {
    let stream = raster.stream();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!("too large ({width}x{height})"));
    }
    if drawn.is_none() && !flipped {
        let raw = stream.raw_data();
        if let Some(image) = kept_jpeg(stream.dict(), &raw, &stream.filters(), width, height) {
            return Ok(image);
        }
    }
    let failed = || "does not decode".to_string();
    let (data, alpha) = decode(raster).ok_or_else(failed)?;
    let alpha = alpha.map(Alpha::from);
    let (mut data, w, h, channels) = match data {
        ImageData::Luma(l) => (l.data, l.width, l.height, 1usize),
        ImageData::Rgb(c) => (c.data, c.width, c.height, 3usize),
    };
    if w == 0 || h == 0 || data.len() != w as usize * h as usize * channels {
        return Err(failed());
    }
    if alpha.is_some() || drawn.is_some() {
        for (i, pixel) in data.chunks_exact_mut(channels).enumerate() {
            let (x, y) = ((i % w as usize) as u32, (i / w as usize) as u32);
            let own = alpha.as_ref().map_or(255, |a| a.at(x, y, w, h));
            let other = drawn.map_or(255, |a| a.at(x, y, w, h));
            let a = (u32::from(own) * u32::from(other) + 127) / 255;
            for v in pixel {
                *v = ((u32::from(*v) * a + 255 * (255 - a) + 127) / 255) as u8;
            }
        }
    }
    let mut picture = if channels == 1 {
        DynamicImage::ImageLuma8(GrayImage::from_raw(w, h, data).ok_or_else(failed)?)
    } else {
        DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, data).ok_or_else(failed)?)
    };
    // Both masks are flattened by now, so they turn with the picture.
    if flipped {
        picture = picture.flipv();
    }
    if w.max(h) > MAX_SIDE {
        picture = picture.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle);
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|e| format!("does not encode ({e})"))?;
    let bytes = bytes.into_inner();
    if bytes.len() > MAX_BYTES {
        return Err("over 16 MiB".into());
    }
    Ok(Image {
        format: ImageFormat::Png,
        width: picture.width(),
        height: picture.height(),
        bytes,
    })
}
