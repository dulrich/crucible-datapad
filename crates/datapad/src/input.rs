//! Touch input: 16-byte armv7 `input_event` decode (copied from `probe::evdev`) and a gesture recogniser
//! for MT type B slot 0 (taps, and the long-press exit in the top-right corner).

use screen::{to_logical_point, Orientation};

pub const EVENT_SIZE: usize = 16;
pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
pub const KEY_POWER: u16 = 116;
pub const SYN_REPORT: u16 = 0;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;

pub const TAP_MAX_MS: u64 = 600;
pub const TAP_MAX_TRAVEL: i32 = 40;
pub const HOLD_MS: u64 = 1500;
/// A swipe needs at least this much horizontal logical travel (about a ninth of the 1072 px panel
/// width: clearly deliberate, still easy with a thumb), ...
pub const SWIPE_MIN_PX: i32 = 120;
/// ... at least `SWIPE_RATIO` times as much horizontal as vertical travel, ...
pub const SWIPE_RATIO: i32 = 2;
/// ... and a duration no longer than this (a slow drag is not a flick).
pub const SWIPE_MAX_MS: u64 = 800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawEvent {
    pub typ: u16,
    pub code: u16,
    pub value: i32,
}

/// An event0 record that is a power-key press (value 1; release 0 and autorepeat 2 are not).
pub fn is_power_press(e: RawEvent) -> bool {
    e.typ == EV_KEY && e.code == KEY_POWER && e.value == 1
}

/// Decode `u32 sec, u32 usec, u16 type, u16 code, i32 value` (little-endian); timestamps are unused.
pub fn decode_event(b: &[u8; EVENT_SIZE]) -> RawEvent {
    RawEvent {
        typ: u16::from_le_bytes([b[8], b[9]]),
        code: u16::from_le_bytes([b[10], b[11]]),
        value: i32::from_le_bytes([b[12], b[13], b[14], b[15]]),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    /// Touch-down at a logical point (for the highlight).
    Down(i32, i32),
    Tap(i32, i32),
    /// A horizontal flick, decided in logical coordinates: `Left` = the finger moved left.
    Swipe(Dir),
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
struct Down {
    t0: u64,
    x0: i32,
    y0: i32,
    max_travel: i32,
    fired: bool,
}

/// Feed events with a monotonic millisecond clock; call [`Recogniser::poll`] while a touch is down so a
/// hold fires without waiting for further events.
#[derive(Debug)]
pub struct Recogniser {
    phys_w: u32,
    phys_h: u32,
    orientation: Orientation,
    corner: i32,
    slot: i32,
    x: i32,
    y: i32,
    pending_down: bool,
    pending_up: bool,
    down: Option<Down>,
}

impl Recogniser {
    /// Raw touches are 1:1 with the `phys_w` x `phys_h` portrait panel; taps and the exit corner are
    /// reported and tested in `orientation`'s logical coordinates.
    pub fn new(phys_w: u32, phys_h: u32, corner: u32, orientation: Orientation) -> Recogniser {
        Recogniser {
            phys_w,
            phys_h,
            orientation,
            corner: corner as i32,
            slot: 0,
            x: 0,
            y: 0,
            pending_down: false,
            pending_up: false,
            down: None,
        }
    }

    pub fn is_down(&self) -> bool {
        self.down.is_some()
    }

    pub fn set_orientation(&mut self, o: Orientation) {
        self.orientation = o;
    }

    fn logical(&self, x: i32, y: i32) -> (i32, i32) {
        to_logical_point(self.orientation, self.phys_w, self.phys_h, x, y)
    }

    fn in_corner(&self, x: i32, y: i32) -> bool {
        let (x, y) = self.logical(x, y);
        let width = self.orientation.logical_size(self.phys_w, self.phys_h).0 as i32;
        x >= width - self.corner && x < width && (0..self.corner).contains(&y)
    }

    pub fn event(&mut self, e: RawEvent, now_ms: u64) -> Option<Gesture> {
        match (e.typ, e.code) {
            (EV_ABS, ABS_MT_SLOT) => self.slot = e.value,
            (EV_ABS, ABS_MT_TRACKING_ID) if self.slot == 0 => {
                if e.value < 0 {
                    self.pending_up = true;
                } else {
                    self.pending_down = true;
                }
            }
            (EV_ABS, ABS_MT_POSITION_X) if self.slot == 0 => self.x = e.value,
            (EV_ABS, ABS_MT_POSITION_Y) if self.slot == 0 => self.y = e.value,
            (EV_SYN, SYN_REPORT) => return self.sync(now_ms),
            _ => {}
        }
        None
    }

    fn sync(&mut self, now: u64) -> Option<Gesture> {
        if std::mem::take(&mut self.pending_down) && self.down.is_none() {
            self.down = Some(Down {
                t0: now,
                x0: self.x,
                y0: self.y,
                max_travel: 0,
                fired: false,
            });
            if !self.pending_up {
                let (x, y) = self.logical(self.x, self.y);
                return Some(Gesture::Down(x, y));
            }
        }
        if let Some(d) = self.down.as_mut() {
            let t = (self.x - d.x0).abs().max((self.y - d.y0).abs());
            d.max_travel = d.max_travel.max(t);
        }
        if std::mem::take(&mut self.pending_up) {
            let d = self.down.take()?;
            if !d.fired && now.saturating_sub(d.t0) <= TAP_MAX_MS && d.max_travel <= TAP_MAX_TRAVEL
            {
                let (x, y) = self.logical(d.x0, d.y0);
                return Some(Gesture::Tap(x, y));
            }
            if !d.fired && now.saturating_sub(d.t0) <= SWIPE_MAX_MS {
                let (sx, sy) = self.logical(d.x0, d.y0);
                let (ex, ey) = self.logical(self.x, self.y);
                let (dx, dy) = (ex - sx, ey - sy);
                if dx.abs() >= SWIPE_MIN_PX && dx.abs() >= SWIPE_RATIO * dy.abs() {
                    return Some(Gesture::Swipe(if dx < 0 { Dir::Left } else { Dir::Right }));
                }
            }
            return None;
        }
        self.poll(now)
    }

    /// Fire the exit once a press has been held ≥ 1.5 s inside the corner (start and current position).
    pub fn poll(&mut self, now: u64) -> Option<Gesture> {
        let (x, y) = (self.x, self.y);
        let d = self.down?;
        if !d.fired
            && now.saturating_sub(d.t0) >= HOLD_MS
            && self.in_corner(d.x0, d.y0)
            && self.in_corner(x, y)
        {
            if let Some(dm) = self.down.as_mut() {
                dm.fired = true;
            }
            return Some(Gesture::Exit);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use screen::to_physical_point;

    fn abs(code: u16, value: i32) -> RawEvent {
        RawEvent {
            typ: EV_ABS,
            code,
            value,
        }
    }
    const SYN: RawEvent = RawEvent {
        typ: EV_SYN,
        code: SYN_REPORT,
        value: 0,
    };

    fn press(r: &mut Recogniser, x: i32, y: i32, t: u64) -> Option<Gesture> {
        r.event(abs(ABS_MT_SLOT, 0), t);
        r.event(abs(ABS_MT_TRACKING_ID, 7), t);
        r.event(abs(ABS_MT_POSITION_X, x), t);
        r.event(abs(ABS_MT_POSITION_Y, y), t);
        r.event(SYN, t)
    }
    fn mv(r: &mut Recogniser, x: i32, y: i32, t: u64) -> Option<Gesture> {
        r.event(abs(ABS_MT_POSITION_X, x), t);
        r.event(abs(ABS_MT_POSITION_Y, y), t);
        r.event(SYN, t)
    }
    fn lift(r: &mut Recogniser, t: u64) -> Option<Gesture> {
        r.event(abs(ABS_MT_TRACKING_ID, -1), t);
        r.event(SYN, t)
    }

    #[test]
    fn decode() {
        let mut b = [0u8; 16];
        b[8] = 3;
        b[10] = 0x39;
        b[12..16].copy_from_slice(&(-1i32).to_le_bytes());
        assert_eq!(decode_event(&b), abs(ABS_MT_TRACKING_ID, -1));
    }

    #[test]
    fn tap() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        assert_eq!(press(&mut r, 100, 200, 0), Some(Gesture::Down(100, 200)));
        assert_eq!(mv(&mut r, 110, 205, 100), None);
        assert_eq!(lift(&mut r, 300), Some(Gesture::Tap(100, 200)));
        assert!(!r.is_down());
    }

    #[test]
    fn drag_and_slow_press_rejected() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        press(&mut r, 100, 200, 0);
        mv(&mut r, 200, 200, 100);
        mv(&mut r, 100, 200, 200);
        assert_eq!(lift(&mut r, 300), None);
        press(&mut r, 100, 200, 1000);
        assert_eq!(lift(&mut r, 1700), None);
    }

    #[test]
    fn swipes_left_and_right_and_never_tap() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        press(&mut r, 800, 700, 0);
        mv(&mut r, 600, 710, 100);
        mv(&mut r, 500, 720, 200);
        assert_eq!(lift(&mut r, 250), Some(Gesture::Swipe(Dir::Left)));
        press(&mut r, 300, 700, 1000);
        mv(&mut r, 500, 700, 1100);
        assert_eq!(lift(&mut r, 1150), Some(Gesture::Swipe(Dir::Right)));
    }

    #[test]
    fn short_press_is_still_a_tap_not_a_swipe() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        press(&mut r, 300, 700, 0);
        mv(&mut r, 330, 700, 50);
        assert_eq!(lift(&mut r, 100), Some(Gesture::Tap(300, 700)));
    }

    #[test]
    fn slow_vertical_and_short_drags_are_not_swipes() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        press(&mut r, 800, 700, 0);
        mv(&mut r, 500, 700, 100);
        assert_eq!(lift(&mut r, SWIPE_MAX_MS + 100), None, "slow");
        press(&mut r, 800, 400, 2000);
        mv(&mut r, 650, 700, 2100);
        assert_eq!(lift(&mut r, 2200), None, "too vertical");
        press(&mut r, 800, 400, 3000);
        mv(&mut r, 700, 400, 3100);
        assert_eq!(lift(&mut r, 3200), None, "too short");
    }

    #[test]
    fn exit_hold_then_release_is_not_a_swipe() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        press(&mut r, 1000, 50, 0);
        assert_eq!(r.poll(1500), Some(Gesture::Exit));
        mv(&mut r, 1000, 50, 1550);
        assert_eq!(lift(&mut r, 1600), None);
    }

    #[test]
    fn swipe_direction_is_logical_in_landscape() {
        let o = Orientation::Landscape;
        let mut r = Recogniser::new(1072, 1448, 160, o);
        let (ax, ay) = to_physical_point(o, 1072, 1448, 1200, 700);
        let (bx, by) = to_physical_point(o, 1072, 1448, 900, 700);
        press(&mut r, ax, ay, 0);
        mv(&mut r, bx, by, 100);
        assert_eq!(lift(&mut r, 150), Some(Gesture::Swipe(Dir::Left)));
        press(&mut r, bx, by, 1000);
        mv(&mut r, ax, ay, 1100);
        assert_eq!(lift(&mut r, 1150), Some(Gesture::Swipe(Dir::Right)));
    }

    #[test]
    fn other_slots_ignored() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        r.event(abs(ABS_MT_SLOT, 1), 0);
        r.event(abs(ABS_MT_TRACKING_ID, 3), 0);
        r.event(SYN, 0);
        assert!(!r.is_down());
    }

    #[test]
    fn long_press_exit_in_corner_fires_on_hold() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        press(&mut r, 1000, 50, 0);
        assert_eq!(r.poll(1000), None);
        assert_eq!(r.poll(1500), Some(Gesture::Exit));
        assert_eq!(r.poll(1600), None, "fires once");
        assert_eq!(lift(&mut r, 1700), None, "no tap after exit");
    }

    #[test]
    fn long_press_outside_corner_does_nothing() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        press(&mut r, 500, 50, 0);
        assert_eq!(r.poll(2000), None);
        assert_eq!(lift(&mut r, 2100), None);
        // starts in the corner, slides out
        press(&mut r, 1000, 50, 3000);
        mv(&mut r, 1000, 400, 3100);
        assert_eq!(r.poll(5000), None);
    }

    #[test]
    fn landscape_logical_top_right_is_the_exit_corner() {
        let o = Orientation::Landscape;
        let mut r = Recogniser::new(1072, 1448, 160, o);
        let (px, py) = to_physical_point(o, 1072, 1448, 1440, 10);
        press(&mut r, px, py, 0);
        assert_eq!(lift(&mut r, 100), Some(Gesture::Tap(1440, 10)));
        press(&mut r, px, py, 1000);
        assert_eq!(r.poll(2500), Some(Gesture::Exit));
        lift(&mut r, 2600);
        // The portrait corner (physical top-right) is not the landscape corner.
        press(&mut r, 1000, 50, 3000);
        assert_eq!(r.poll(5000), None);
        r.set_orientation(Orientation::Portrait);
        assert_eq!(r.poll(5000), Some(Gesture::Exit));
    }

    #[test]
    fn short_tap_in_corner_is_a_tap_not_exit() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        press(&mut r, 1000, 50, 0);
        assert_eq!(lift(&mut r, 200), Some(Gesture::Tap(1000, 50)));
    }

    #[test]
    fn power_key_press_only() {
        let k = |code, value| RawEvent {
            typ: EV_KEY,
            code,
            value,
        };
        assert!(is_power_press(k(KEY_POWER, 1)));
        assert!(!is_power_press(k(KEY_POWER, 0)), "release");
        assert!(!is_power_press(k(KEY_POWER, 2)), "autorepeat");
        assert!(!is_power_press(k(0x14a, 1)), "BTN_TOUCH");
        assert!(!is_power_press(abs(KEY_POWER, 1)));
        let mut b = [0u8; 16];
        b[8] = 1;
        b[10] = 116;
        b[12] = 1;
        assert!(is_power_press(decode_event(&b)));
    }

    #[test]
    fn down_in_logical_coordinates_then_tap() {
        let mut r = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        assert_eq!(press(&mut r, 300, 400, 0), Some(Gesture::Down(300, 400)));
        assert_eq!(mv(&mut r, 302, 401, 50), None, "one Down per touch");
        assert_eq!(lift(&mut r, 100), Some(Gesture::Tap(300, 400)));
        let o = Orientation::Landscape;
        let mut r = Recogniser::new(1072, 1448, 160, o);
        let (px, py) = to_physical_point(o, 1072, 1448, 1200, 900);
        assert_eq!(press(&mut r, px, py, 0), Some(Gesture::Down(1200, 900)));
        assert_eq!(lift(&mut r, 100), Some(Gesture::Tap(1200, 900)));
    }
}
