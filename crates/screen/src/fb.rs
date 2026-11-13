//! Real Linux framebuffer backend (`/dev/fb0` on the Kindle). Never opened by tests.

use crate::abi::*;
use crate::{Error, Geometry, Rect, Result, Screen, Surface, WaitOutcome};
use std::ffi::{c_ulong, c_void};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

extern "C" {
    fn ioctl(fd: i32, req: c_ulong, ...) -> i32;
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64)
        -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

const PROT_READ_WRITE: i32 = 3;
const MAP_SHARED: i32 = 1;

pub struct Framebuffer {
    file: Arc<File>,
    ptr: *mut u8,
    len: usize,
    base: usize,
    geo: Geometry,
}

impl Framebuffer {
    /// Open `path`, read geometry from the ioctls (8 bpp only) and map the whole buffer.
    pub fn open(path: &str) -> Result<Framebuffer> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| Error::Io(format!("open {path}"), e))?;
        let fd = file.as_raw_fd();
        let mut v = VarInfo::default();
        let mut x = FixInfo::default();
        // SAFETY: `v` is a live, correctly laid out (`repr(C)`, 160-byte) fb_var_screeninfo the kernel fills.
        if unsafe { ioctl(fd, FBIOGET_VSCREENINFO as c_ulong, &mut v as *mut VarInfo) } < 0 {
            return Err(Error::Ioctl(
                "FBIOGET_VSCREENINFO",
                std::io::Error::last_os_error(),
            ));
        }
        // SAFETY: `x` is a live `repr(C)` fb_fix_screeninfo the kernel fills.
        if unsafe { ioctl(fd, FBIOGET_FSCREENINFO as c_ulong, &mut x as *mut FixInfo) } < 0 {
            return Err(Error::Ioctl(
                "FBIOGET_FSCREENINFO",
                std::io::Error::last_os_error(),
            ));
        }
        let geo = check_geometry(&v, &x)?;
        let len = x.smem_len as usize;
        // SAFETY: fresh shared mapping of `len` bytes of the framebuffer fd at offset 0; result checked below.
        let p = unsafe {
            mmap(
                core::ptr::null_mut(),
                len,
                PROT_READ_WRITE,
                MAP_SHARED,
                fd,
                0,
            )
        };
        if p as isize == -1 {
            return Err(Error::Io(
                "mmap framebuffer".into(),
                std::io::Error::last_os_error(),
            ));
        }
        Ok(Framebuffer {
            file: Arc::new(file),
            ptr: p as *mut u8,
            len,
            base: v.yoffset as usize * geo.stride as usize,
            geo,
        })
    }

    fn map(&mut self) -> &mut [u8] {
        // SAFETY: `ptr`/`len` describe a live mapping owned by self until drop; `&mut self` is exclusive.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        // SAFETY: unmaps exactly the region mapped in `open`, once.
        unsafe {
            munmap(self.ptr as *mut c_void, self.len);
        }
    }
}

impl Screen for Framebuffer {
    fn geometry(&self) -> Geometry {
        self.geo
    }

    fn present(&mut self, surface: &Surface, rect: Rect) -> Result<()> {
        let g = self.geo;
        let Some((x, y, w, h)) =
            rect.clip(surface.width().min(g.width), surface.height().min(g.height))
        else {
            return Ok(());
        };
        let (base, stride, ss) = (self.base, g.stride as usize, surface.stride() as usize);
        let map = self.map();
        for r in y..y + h {
            let d = base + r * stride + x;
            map[d..d + w].copy_from_slice(&surface.data()[r * ss + x..r * ss + x + w]);
        }
        Ok(())
    }

    fn send_update(
        &mut self,
        rect: Rect,
        waveform: Waveform,
        mode: UpdateMode,
        marker: u32,
    ) -> Result<i32> {
        let g = self.geo;
        if rect.x < 0
            || rect.y < 0
            || rect.x as i64 + rect.w as i64 > g.width as i64
            || rect.y as i64 + rect.h as i64 > g.height as i64
        {
            return Err(Error::OutOfBounds(format!(
                "{rect:?} outside {}x{}",
                g.width, g.height
            )));
        }
        let upd = Update::new(rect, waveform, mode, marker);
        // SAFETY: `upd` is a live 72-byte `repr(C)` mxcfb_update_data the kernel only reads.
        let r = unsafe {
            ioctl(
                self.file.as_raw_fd(),
                MXCFB_SEND_UPDATE as c_ulong,
                &upd as *const Update,
            )
        };
        if r < 0 {
            return Err(Error::Ioctl(
                "MXCFB_SEND_UPDATE",
                std::io::Error::last_os_error(),
            ));
        }
        Ok(r)
    }

    /// The ioctl blocks in the kernel, so it runs on a short-lived thread that holds its own
    /// handle on the fd. On timeout the thread is left to finish on its own (it is not cancelled).
    fn wait(&mut self, marker: u32, timeout: Duration) -> Result<WaitOutcome> {
        let file = Arc::clone(&self.file);
        let (tx, rx) = mpsc::channel();
        let start = Instant::now();
        std::thread::spawn(move || {
            let mut m = Marker {
                update_marker: marker,
                collision_test: 0,
            };
            // SAFETY: `m` is a live 8-byte `repr(C)` mxcfb_update_marker_data; `file` keeps the fd open.
            let r = unsafe {
                ioctl(
                    file.as_raw_fd(),
                    MXCFB_WAIT_FOR_UPDATE_COMPLETE as c_ulong,
                    &mut m as *mut Marker,
                )
            };
            let res = if r < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(r)
            };
            let _ = tx.send(res);
        });
        match rx.recv_timeout(timeout) {
            Ok(Ok(raw)) => Ok(WaitOutcome {
                raw,
                elapsed: start.elapsed(),
            }),
            Ok(Err(e)) => Err(Error::Ioctl("MXCFB_WAIT_FOR_UPDATE_COMPLETE", e)),
            Err(_) => Err(Error::Timeout(timeout)),
        }
    }
}
