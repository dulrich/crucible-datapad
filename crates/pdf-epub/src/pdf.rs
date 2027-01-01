//! PDF -> [`Document`] with `hayro`.
//!
//! Characters stay in drawing order and only the page content is read (no annotations). Fonts
//! are named by joining the font key of drawn glyphs to the font dictionaries of the page
//! resources and form XObjects. Text inside Type 3 glyphs and patterns is not inspected, and
//! content in optional-content groups that are switched off is not read.

mod count;
pub(crate) mod images;
mod outline;
mod text;

use crate::{Document, Page, PdfError, TextCount};
use count::CountDevice;
use hayro_interpret::font::{Glyph, GlyphRun};
use hayro_interpret::{
    interpret_page, BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, ImageDrawProps,
    InterpreterCache, InterpreterSettings, RenderContent, SoftMask,
};
use hayro_syntax::object::{Array, Dict, Name};
use hayro_syntax::page::Page as PdfPage;
pub use hayro_syntax::Pdf;
use hayro_syntax::{DecryptionError, LoadPdfError};
use images::ImageStore;
use kurbo::{Affine, BezPath, Rect};
use text::{BrokenText, FontTable, Overprint};

/// Opens a PDF. A file that opens without a password is read, whatever restrictions it carries.
pub fn open(data: Vec<u8>) -> Result<Pdf, PdfError> {
    let pdf = Pdf::new(data).map_err(|e| match e {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) => PdfError::NeedsPassword,
        LoadPdfError::Decryption(e) => {
            PdfError::Unreadable(format!("unsupported or damaged encryption ({e:?})"))
        }
        LoadPdfError::Invalid => PdfError::Unreadable("not a valid PDF".into()),
    })?;
    if pdf.pages().is_empty() {
        return Err(PdfError::Unreadable("the PDF has no pages".into()));
    }
    Ok(pdf)
}

fn settings() -> InterpreterSettings {
    InterpreterSettings {
        render_content: RenderContent::PAGE,
        ..InterpreterSettings::default()
    }
}

/// Page space to page coordinates, and a context that starts there.
fn context<'a>(
    pdf: &'a Pdf,
    page: &PdfPage<'a>,
    cache: &InterpreterCache<'a>,
    settings: &InterpreterSettings,
) -> (Affine, Context<'a>) {
    let initial = Affine::new(page.initial_transform(true).as_coeffs());
    let everything = Rect::new(-1e5, -1e5, 1e5, 1e5);
    let context = Context::new(initial, everything, cache, pdf.xref(), settings.clone());
    (initial, context)
}

/// Counts the text of each page, in order, until `enough` says that the pages so far settle it.
/// Much faster than [`read`]: a scan is known before any of its pictures is decoded.
pub fn count_text(pdf: &Pdf, enough: impl Fn(&[TextCount]) -> bool) -> Vec<TextCount> {
    let (settings, cache) = (settings(), InterpreterCache::new());
    let mut counts = Vec::new();
    for page in pdf.pages().iter() {
        let (width, height) = page.render_dimensions();
        let (_, mut context) = context(pdf, page, &cache, &settings);
        let mut out = CountDevice::new(width, height);
        interpret_page(page, &mut context, &mut out);
        counts.push(out.into_count());
        if enough(&counts) {
            break;
        }
    }
    counts
}

/// Reads an open PDF.
pub fn read(pdf: &Pdf) -> Document {
    let settings = settings();
    let mut fonts = FontTable::collect(pdf, &settings);
    let mut images = ImageStore::default();
    let cache = InterpreterCache::new();
    let mut doc = Document {
        title: text::info_string(pdf.metadata().title.as_deref()),
        author: text::info_string(pdf.metadata().author.as_deref()),
        ..Document::default()
    };
    let mut transforms = Vec::new();

    for page in pdf.pages().iter() {
        let (width, height) = page.render_dimensions();
        let (initial, mut context) = context(pdf, page, &cache, &settings);
        transforms.push((initial, page.intersected_crop_box().x0));
        let mut out = PageDevice {
            page: Page {
                width,
                height,
                ..Page::default()
            },
            fonts: &mut fonts,
            images: &mut images,
            overprint: Overprint::default(),
            groups: Vec::new(),
        };
        interpret_page(page, &mut context, &mut out);
        let mut read = out.page;
        text::mark_superscripts(&mut read.chars);
        read.issues.broken_font_text = BrokenText::count(page, &fonts, &settings);
        read.issues.annotations = annotations(page.raw());
        doc.pages.push(read);
    }

    (doc.outline, doc.outline_cut) = outline::read(pdf, &transforms);
    doc.fonts = fonts.into_fonts();
    doc.images = images.into_images();
    doc
}

/// Annotations whose content is not read.
fn annotations(page: &Dict<'_>) -> u32 {
    let Some(list) = page.get::<Array<'_>>("Annots") else {
        return 0;
    };
    let n = list
        .filter_iter::<Dict<'_>>()
        .filter(|a| {
            !matches!(
                a.get::<Name<'_>>("Subtype").as_deref(),
                Some(b"Link" | b"Popup")
            )
        })
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

struct PageDevice<'s, 'a> {
    page: Page,
    fonts: &'s mut FontTable<'a>,
    images: &'s mut ImageStore,
    overprint: Overprint,
    /// Soft masks of the open transparency groups.
    groups: Vec<Option<SoftMask<'a>>>,
}

impl<'a> Device<'a> for PageDevice<'_, 'a> {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn pop_clip(&mut self) {}

    fn push_transparency_group(
        &mut self,
        _: f32,
        mask: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
        self.groups.push(mask);
    }

    fn pop_transparency_group(&mut self) {
        self.groups.pop();
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
        let hidden = matches!(mode, DrawMode::Invisible);
        let vertical = run.writing_mode() == hayro_cmap::WritingMode::Vertical;
        for glyph in run.glyphs() {
            let transform = props.transform * glyph.transform();
            let (advance, code) = match &**glyph {
                Glyph::Outline(g) => (g.advance_width(), g.char_code()),
                Glyph::Type3(g) => (g.advance_width(), g.char_code()),
            };
            let advance = advance.unwrap_or(0.0);
            let (key, stretch) = match &**glyph {
                Glyph::Outline(g) => {
                    let key = g.identifier().font_key();
                    (Some(key), self.fonts.stretch(key, g, advance))
                }
                Glyph::Type3(_) => (None, 1.0),
            };
            let value = glyph.as_unicode();
            text::Placed {
                transform,
                advance: f64::from(advance),
                stretch,
                code,
                value,
                key,
                hidden,
                vertical,
            }
            .add(&mut self.page, self.fonts, &mut self.overprint);
        }
    }

    fn draw_image(&mut self, image: hayro_interpret::Image<'a, '_>, props: ImageDrawProps<'a>) {
        let masks: Vec<&SoftMask<'a>> = self.groups.iter().flatten().collect();
        match self.images.place(&image, props.transform, &masks) {
            Ok(Some(picture)) => self.page.pictures.push(picture),
            Ok(None) => {}
            Err(reason) => self.page.issues.pictures.push(reason),
        }
    }
}
