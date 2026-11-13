//! Kernel ABI: ioctl numbers and `#[repr(C)]` layouts (FBInk `eink/mxcfb-kindle.h`, platform doc).

use crate::{Error, Geometry, Rect, Result};

pub(crate) const FBIOGET_VSCREENINFO: u32 = 0x4600;
pub(crate) const FBIOGET_FSCREENINFO: u32 = 0x4602;
pub(crate) const MXCFB_SEND_UPDATE: u32 = 0x4048_462E;
pub(crate) const MXCFB_WAIT_FOR_UPDATE_COMPLETE: u32 = 0xC008_462F;
pub(crate) const TEMP_USE_AUTO: i32 = 0x1001;
pub(crate) const HIST_BW_DU: u32 = 1;
pub(crate) const HIST_GRAY_GC16_FAST: u32 = 3;

/// EPDC waveform mode. `Raw` sends any value, for probing what the driver does with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waveform {
    Init,
    Du,
    Gc16,
    Gc16Fast,
    A2,
    Gl16,
    Gl16Fast,
    Du4,
    Reagl,
    Reagld,
    Raw(u32),
}

impl Waveform {
    pub fn to_raw(self) -> u32 {
        match self {
            Waveform::Init => 0,
            Waveform::Du => 1,
            Waveform::Gc16 => 2,
            Waveform::Gc16Fast => 3,
            Waveform::A2 => 4,
            Waveform::Gl16 => 5,
            Waveform::Gl16Fast => 6,
            Waveform::Du4 => 7,
            Waveform::Reagl => 8,
            Waveform::Reagld => 9,
            Waveform::Raw(v) => v,
        }
    }

    /// Named variant for known values, `Raw` otherwise; `from_raw(v).to_raw() == v` always.
    pub fn from_raw(v: u32) -> Waveform {
        match v {
            0 => Waveform::Init,
            1 => Waveform::Du,
            2 => Waveform::Gc16,
            3 => Waveform::Gc16Fast,
            4 => Waveform::A2,
            5 => Waveform::Gl16,
            6 => Waveform::Gl16Fast,
            7 => Waveform::Du4,
            8 => Waveform::Reagl,
            9 => Waveform::Reagld,
            other => Waveform::Raw(other),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateMode {
    Partial,
    Full,
}

impl UpdateMode {
    pub fn to_raw(self) -> u32 {
        match self {
            UpdateMode::Partial => 0,
            UpdateMode::Full => 1,
        }
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct Bitfield {
    pub offset: u32,
    pub length: u32,
    pub msb_right: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct VarInfo {
    pub xres: u32,
    pub yres: u32,
    pub xres_virtual: u32,
    pub yres_virtual: u32,
    pub xoffset: u32,
    pub yoffset: u32,
    pub bits_per_pixel: u32,
    pub grayscale: u32,
    pub red: Bitfield,
    pub green: Bitfield,
    pub blue: Bitfield,
    pub transp: Bitfield,
    pub nonstd: u32,
    pub activate: u32,
    pub height: u32,
    pub width: u32,
    pub accel_flags: u32,
    pub pixclock: u32,
    pub left_margin: u32,
    pub right_margin: u32,
    pub upper_margin: u32,
    pub lower_margin: u32,
    pub hsync_len: u32,
    pub vsync_len: u32,
    pub sync: u32,
    pub vmode: u32,
    pub rotate: u32,
    pub colorspace: u32,
    pub reserved: [u32; 4],
}

/// Layout is target-dependent through `usize` (kernel `unsigned long`), so no fixed-size assert.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct FixInfo {
    pub id: [u8; 16],
    pub smem_start: usize,
    pub smem_len: u32,
    pub typ: u32,
    pub type_aux: u32,
    pub visual: u32,
    pub xpanstep: u16,
    pub ypanstep: u16,
    pub ywrapstep: u16,
    pub line_length: u32,
    pub mmio_start: usize,
    pub mmio_len: u32,
    pub accel: u32,
    pub capabilities: u16,
    pub reserved: [u16; 2],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct RawRect {
    pub top: u32,
    pub left: u32,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct AltBuf {
    pub phys_addr: u32,
    pub width: u32,
    pub height: u32,
    pub region: RawRect,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct Update {
    pub region: RawRect,
    pub waveform_mode: u32,
    pub update_mode: u32,
    pub update_marker: u32,
    pub hist_bw: u32,
    pub hist_gray: u32,
    pub temp: i32,
    pub flags: u32,
    pub alt: AltBuf,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct Marker {
    pub update_marker: u32,
    pub collision_test: u32,
}

const _: () = assert!(core::mem::size_of::<Update>() == 72);
const _: () = assert!(core::mem::size_of::<VarInfo>() == 160);
const _: () = assert!(core::mem::size_of::<Marker>() == 8);

impl Update {
    /// Spike defaults: `hist_bw = DU`, `hist_gray = GC16_FAST`, `temp = TEMP_USE_AUTO`, `flags = 0`.
    /// `rect` must already be validated as non-negative and inside the screen.
    pub(crate) fn new(rect: Rect, wf: Waveform, mode: UpdateMode, marker: u32) -> Update {
        Update {
            region: RawRect {
                top: rect.y as u32,
                left: rect.x as u32,
                width: rect.w,
                height: rect.h,
            },
            waveform_mode: wf.to_raw(),
            update_mode: mode.to_raw(),
            update_marker: marker,
            hist_bw: HIST_BW_DU,
            hist_gray: HIST_GRAY_GC16_FAST,
            temp: TEMP_USE_AUTO,
            flags: 0,
            alt: AltBuf::default(),
        }
    }
}

/// Pure geometry check: 8 bpp only; size and stride come from the driver.
pub(crate) fn check_geometry(v: &VarInfo, f: &FixInfo) -> Result<Geometry> {
    if v.bits_per_pixel != 8 {
        return Err(Error::Unsupported(format!(
            "expected 8 bits per pixel, driver reports {}",
            v.bits_per_pixel
        )));
    }
    if v.xres == 0 || v.yres == 0 {
        return Err(Error::Unsupported(format!(
            "empty resolution {}x{}",
            v.xres, v.yres
        )));
    }
    if f.line_length < v.xres {
        return Err(Error::Unsupported(format!(
            "line_length {} smaller than xres {}",
            f.line_length, v.xres
        )));
    }
    let need = (v.yoffset as u64 + v.yres as u64) * f.line_length as u64;
    if need > f.smem_len as u64 {
        return Err(Error::Unsupported(format!(
            "smem_len {} too small for yoffset {} + yres {} rows of {} bytes",
            f.smem_len, v.yoffset, v.yres, f.line_length
        )));
    }
    Ok(Geometry {
        width: v.xres,
        height: v.yres,
        stride: f.line_length,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_raw_round_trip() {
        for v in 0..=20u32 {
            assert_eq!(Waveform::from_raw(v).to_raw(), v);
        }
        assert_eq!(Waveform::from_raw(2), Waveform::Gc16);
        assert_eq!(Waveform::Raw(77).to_raw(), 77);
        assert_eq!(Waveform::Reagld.to_raw(), 9);
    }

    fn var(bpp: u32) -> VarInfo {
        VarInfo {
            xres: 1072,
            yres: 1448,
            bits_per_pixel: bpp,
            ..Default::default()
        }
    }

    fn fix() -> FixInfo {
        FixInfo {
            line_length: 1088,
            smem_len: 1088 * 1448 * 2,
            ..Default::default()
        }
    }

    #[test]
    fn geometry_accepts_8bpp_and_reads_values() {
        let g = check_geometry(&var(8), &fix()).unwrap();
        assert_eq!(
            g,
            Geometry {
                width: 1072,
                height: 1448,
                stride: 1088
            }
        );
    }

    #[test]
    fn geometry_rejects_16bpp() {
        let e = check_geometry(&var(16), &fix()).unwrap_err();
        assert!(e.to_string().contains("16"), "{e}");
    }

    #[test]
    fn update_defaults() {
        let u = Update::new(
            Rect::new(3, 4, 5, 6),
            Waveform::Raw(42),
            UpdateMode::Full,
            9,
        );
        assert_eq!(
            (u.region.top, u.region.left, u.region.width, u.region.height),
            (4, 3, 5, 6)
        );
        assert_eq!(
            (u.waveform_mode, u.update_mode, u.update_marker),
            (42, 1, 9)
        );
        assert_eq!((u.hist_bw, u.hist_gray, u.temp, u.flags), (1, 3, 0x1001, 0));
    }
}
