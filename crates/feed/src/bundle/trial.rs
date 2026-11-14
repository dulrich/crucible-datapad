//! `datapad-feed image-trial`: contact sheets that tile one source encoded with several
//! e-ink option variants, so the tuning can be judged on the panel itself.

use super::image::{render_gray, Dither, EncodeOpts, Fit, Tone};
use std::path::{Path, PathBuf};

/// Panel size of the Kindle Paperwhite 3.
pub const SHEET_W: u32 = 1072;
pub const SHEET_H: u32 = 1448;
const COLS: u32 = 2;
const ROWS: u32 = 3;
const GUTTER: u32 = 16;

/// The six trial variants, row-major (`r1c1`, `r1c2`, `r2c1`, ...). The first is the 0.1.x
/// encode ([`EncodeOpts::LEGACY`]); the rest come from `references/eink-image-research-2026-11-13.md`.
/// `r3c2` is the 0.2.0 default (`EncodeOpts::default()`).
pub fn variants() -> Vec<EncodeOpts> {
    let tone = Tone {
        gamma: 1.2,
        contrast: 1.15,
    };
    let base = EncodeOpts::LEGACY;
    vec![
        base,
        EncodeOpts { tone, ..base },
        EncodeOpts {
            tone,
            dither: Dither::Atkinson,
            ..base
        },
        EncodeOpts {
            tone,
            dither: Dither::Bayer,
            ..base
        },
        EncodeOpts {
            tone,
            sharpen: Some(0.5),
            ..base
        },
        EncodeOpts {
            tone,
            sharpen: Some(0.5),
            dither: Dither::Atkinson,
            ..base
        },
    ]
}

/// Tile rectangles `(x, y, w, h)` in row-major order; always inside the sheet.
pub fn trial_layout() -> Vec<(u32, u32, u32, u32)> {
    let tw = (SHEET_W - GUTTER * (COLS + 1)) / COLS;
    let th = (SHEET_H - GUTTER * (ROWS + 1)) / ROWS;
    let mut v = Vec::new();
    for r in 0..ROWS {
        for c in 0..COLS {
            v.push((
                GUTTER + c * (tw + GUTTER),
                GUTTER + r * (th + GUTTER),
                tw,
                th,
            ));
        }
    }
    v
}

/// Tile label `r<row>c<col>` (1-based) for tile index `i`.
pub fn tile_name(i: usize) -> String {
    format!("r{}c{}", i / COLS as usize + 1, i % COLS as usize + 1)
}

/// Renders the sheet for one source as `(PGM bytes, legend lines)`. Each tile is the source
/// fitted (Fit, never upscaled) inside its tile box and centred on a white background.
pub fn trial_sheet(src: &[u8]) -> Option<(Vec<u8>, Vec<String>)> {
    let mut sheet = vec![255u8; (SHEET_W * SHEET_H) as usize];
    let mut legend = Vec::new();
    for (i, (o, (tx, ty, tw, th))) in variants().into_iter().zip(trial_layout()).enumerate() {
        let o = EncodeOpts {
            box_w: tw,
            box_h: th,
            fit: Fit::Fit,
            ..o
        };
        let (w, h, px) = render_gray(src, &o)?;
        let (ox, oy) = (tx + (tw - w) / 2, ty + (th - h) / 2);
        for row in 0..h {
            let d = ((oy + row) * SHEET_W + ox) as usize;
            let s = (row * w) as usize;
            sheet[d..d + w as usize].copy_from_slice(&px[s..s + w as usize]);
        }
        legend.push(format!("  {} -> {}", tile_name(i), o.describe()));
    }
    let mut out = format!("P5\n{SHEET_W} {SHEET_H}\n255\n").into_bytes();
    out.extend_from_slice(&sheet);
    Some((out, legend))
}

/// Writes `<out>/<stem>-trial.pgm` per source; returns the stdout legend. Undecodable
/// sources are reported on stderr and skipped; an error only if no sheet was written.
pub fn run_trial(sources: &[PathBuf], out: &Path) -> Result<String, String> {
    std::fs::create_dir_all(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut text = String::new();
    let mut written = 0;
    for src in sources {
        let stem = src
            .file_stem()
            .map_or_else(|| "image".into(), |s| s.to_string_lossy().into_owned());
        let sheet = std::fs::read(src)
            .map_err(|e| e.to_string())
            .and_then(|b| trial_sheet(&b).ok_or_else(|| "cannot decode".to_string()));
        let (pgm, legend) = match sheet {
            Ok(s) => s,
            Err(e) => {
                eprintln!("datapad-feed: {}: {e}; skipped", src.display());
                continue;
            }
        };
        let dest = out.join(format!("{stem}-trial.pgm"));
        if let Err(e) = std::fs::write(&dest, pgm) {
            eprintln!("datapad-feed: write {}: {e}; skipped", dest.display());
            continue;
        }
        written += 1;
        text.push_str(&format!("{}:\n", dest.display()));
        for l in legend {
            text.push_str(&l);
            text.push('\n');
        }
    }
    if written == 0 {
        return Err("no trial sheet written".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheet_is_panel_sized_and_tiles_in_bounds() {
        let layout = trial_layout();
        assert_eq!(layout.len(), variants().len());
        for &(x, y, w, h) in &layout {
            assert!(x + w <= SHEET_W && y + h <= SHEET_H);
        }
        for (i, a) in layout.iter().enumerate() {
            for b in &layout[i + 1..] {
                let apart =
                    a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1;
                assert!(apart, "tiles overlap");
            }
        }
        let mut png = Vec::new();
        image::RgbImage::from_fn(300, 200, |x, y| image::Rgb([x as u8, y as u8, 7]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let (pgm, legend) = trial_sheet(&png).unwrap();
        let head = format!("P5\n{SHEET_W} {SHEET_H}\n255\n");
        assert!(pgm.starts_with(head.as_bytes()));
        assert_eq!(pgm.len(), head.len() + (SHEET_W * SHEET_H) as usize);
        assert!(pgm[head.len()..].iter().all(|v| v % 17 == 0));
        assert_eq!(legend.len(), 6);
        assert!(legend[0].starts_with("  r1c1 -> dither=floyd-steinberg gamma=1 contrast=1"));
    }
}
