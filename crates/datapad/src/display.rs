//! The display: framebuffer updates (whole, partial, flash) and the touch-down highlight helpers.

use std::time::{Duration, Instant};

use screen::{Framebuffer, Oriented, Rect, Screen, UpdateMode, Waveform};
use ui::{Frame, Target};

use crate::config::WaitPolicy;
use crate::logf;

/// The bound of one wait, and of a whole [`Display::drain`].
pub const WAIT: Duration = Duration::from_secs(5);

/// A submitted EPDC update not yet known complete: marker, physical rect, waveform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InFlight {
    marker: u32,
    rect: Rect,
    wf: Waveform,
}

pub struct Display<S: Screen = Framebuffer> {
    pub fb: Oriented<S>,
    marker: u32,
    /// Submissions whose marker has not yet been waited to `Ok`, oldest first. An entry leaves
    /// only on an `Ok` wait on its marker (never by age, count or a failed wait).
    unresolved: Vec<InFlight>,
    /// `display.wait`: under `Critical` only critical updates wait on their own marker.
    policy: WaitPolicy,
}

/// When an update was submitted and (if waited on) completed.
#[derive(Clone, Copy, Default)]
pub struct Timing {
    pub submitted: Option<Instant>,
    pub complete: Option<Instant>,
    /// Time spent in barrier waits on intersecting in-flight updates before the draw.
    pub fence: Duration,
}

/// Whether a submission waits on its own marker.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// Under `all`, or when the update is `Full` (which makes it critical).
    Routine,
    /// Under either policy; a whole-frame draw also drains everything unresolved before its present.
    Critical,
    /// Under neither policy: the touch-down highlight.
    Never,
}

/// Positive-area overlap (touching edges do not intersect).
fn intersects(a: Rect, b: Rect) -> bool {
    let (ax1, ay1) = (a.x as i64 + a.w as i64, a.y as i64 + a.h as i64);
    let (bx1, by1) = (b.x as i64 + b.w as i64, b.y as i64 + b.h as i64);
    (a.x as i64) < bx1 && (b.x as i64) < ax1 && (a.y as i64) < by1 && (b.y as i64) < ay1
}

impl<S: Screen> Display<S> {
    pub fn new(fb: Oriented<S>) -> Self {
        Display {
            fb,
            marker: 0,
            unresolved: Vec::new(),
            policy: WaitPolicy::All,
        }
    }

    /// Set the `display.wait` policy (once, at setup).
    pub fn set_policy(&mut self, p: WaitPolicy) {
        self.policy = p;
    }

    /// The marker of the latest submission (0 before any).
    pub fn last_marker(&self) -> u32 {
        self.marker
    }

    /// No submission is unresolved (the suspend guard).
    pub fn settled(&self) -> bool {
        self.unresolved.is_empty()
    }

    /// Wait on every unresolved submission, oldest first, each bounded by what is left of `bound`;
    /// stops when `bound` is spent. Returns the number still unresolved (0 = settled). Logs
    /// nothing: the caller picks the sink (exit paths may run after the USB marker).
    pub fn drain(&mut self, bound: Duration) -> usize {
        let t0 = Instant::now();
        let mut i = 0;
        while i < self.unresolved.len() {
            let left = bound.saturating_sub(t0.elapsed());
            if left.is_zero() {
                break;
            }
            match self.fb.wait(self.unresolved[i].marker, left) {
                Ok(_) => {
                    self.unresolved.remove(i);
                }
                Err(_) => i += 1,
            }
        }
        self.unresolved.len()
    }

    fn physical(&self, rect: Rect) -> Rect {
        let g = self.fb.inner().geometry();
        screen::to_physical_rect(self.fb.orientation(), g.width, g.height, rect)
    }

    /// Wait on every unresolved submission intersecting `phys` (oldest first) before a draw over
    /// it. `Ok` resolves the entry; a failed wait keeps it and the draw proceeds.
    /// `all` fences every entry regardless of overlap (a critical whole-frame draw).
    fn fence(&mut self, phys: Rect, all: bool) -> Duration {
        let t0 = Instant::now();
        let mut i = 0;
        while i < self.unresolved.len() {
            let e = self.unresolved[i];
            if !all && !intersects(e.rect, phys) {
                i += 1;
                continue;
            }
            match self.fb.wait(e.marker, WAIT) {
                Ok(_) => {
                    self.unresolved.remove(i);
                }
                Err(err) => {
                    logf!(
                        "display: fence timeout marker={} {:?}: {err}",
                        e.marker,
                        e.rect
                    );
                    i += 1;
                }
            }
        }
        t0.elapsed()
    }

    fn next_marker(&mut self) -> u32 {
        self.marker = self.marker.wrapping_add(1).max(1);
        self.marker
    }

    /// A routine update: waits on its own marker under `all` (or when `Full`), not under `critical`.
    pub fn update(
        &mut self,
        surface: &screen::Surface,
        rect: Rect,
        wf: Waveform,
        mode: UpdateMode,
    ) -> Timing {
        self.submit(surface, rect, wf, mode, Wait::Routine)
    }

    /// A critical update (first paint, away, overlay, page turn): always waits on its own marker.
    pub fn update_critical(
        &mut self,
        surface: &screen::Surface,
        rect: Rect,
        wf: Waveform,
        mode: UpdateMode,
    ) -> Timing {
        self.submit(surface, rect, wf, mode, Wait::Critical)
    }

    /// The one submit path: fence the intersecting in-flight updates, present, send, then wait as `own` says.
    fn submit(
        &mut self,
        surface: &screen::Surface,
        rect: Rect,
        wf: Waveform,
        mode: UpdateMode,
        own: Wait,
    ) -> Timing {
        let critical = match own {
            Wait::Routine => mode == UpdateMode::Full,
            Wait::Critical => true,
            Wait::Never => false,
        };
        let wait = critical || (own == Wait::Routine && self.policy == WaitPolicy::All);
        let mut t = Timing::default();
        let phys = self.physical(rect);
        // A critical whole-frame draw drains every unresolved entry before its present.
        let g = self.fb.inner().geometry();
        let whole = phys == Rect::new(0, 0, g.width, g.height);
        t.fence = self.fence(phys, critical && whole);
        let m = self.next_marker();
        let r = self
            .fb
            .present(surface, rect)
            .and_then(|_| self.fb.send_update(rect, wf, mode, m))
            .and_then(|_| {
                self.unresolved.push(InFlight {
                    marker: m,
                    rect: phys,
                    wf,
                });
                t.submitted = Some(Instant::now());
                if wait {
                    self.fb.wait(m, WAIT).map(Some)
                } else {
                    Ok(None)
                }
            });
        match r {
            Ok(Some(_)) => {
                t.complete = Some(Instant::now());
                self.unresolved.retain(|e| e.marker != m);
            }
            Ok(None) => {}
            Err(e) => {
                let what = if own == Wait::Never {
                    "flash"
                } else {
                    "update"
                };
                logf!("display {what} {rect:?} {wf:?}: {e}");
            }
        }
        t
    }

    /// Present and submit without waiting on the marker (the touch-down highlight). Fences
    /// intersecting in-flight updates first; returns the fence wait time.
    pub fn flash(&mut self, surface: &screen::Surface, rect: Rect, wf: Waveform) -> Duration {
        self.submit(surface, rect, wf, UpdateMode::Partial, Wait::Never)
            .fence
    }

    /// The whole frame in one update.
    pub fn whole(&mut self, frame: &Frame, wf: Waveform, mode: UpdateMode) -> Timing {
        let (w, h) = frame.size();
        self.update(&frame.surface, Rect::new(0, 0, w, h), wf, mode)
    }

    /// The whole frame as a critical update (drains everything unresolved first, then waits).
    pub fn whole_critical(&mut self, frame: &Frame, wf: Waveform, mode: UpdateMode) -> Timing {
        let (w, h) = frame.size();
        self.update_critical(&frame.surface, Rect::new(0, 0, w, h), wf, mode)
    }
}

/// Invert a `border`-px outline of `r` in place (clipped to the surface). Inversion is its own
/// inverse, so a second call restores the surface.
pub fn invert_outline(s: &mut screen::Surface, r: Rect, border: u32) {
    let (sw, sh) = (s.width() as i32, s.height() as i32);
    let x0 = r.x.max(0);
    let y0 = r.y.max(0);
    let x1 = (r.x + r.w as i32).min(sw);
    let y1 = (r.y + r.h as i32).min(sh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let b = border as i32;
    for y in y0..y1 {
        let edge_row = y < r.y + b || y >= r.y + r.h as i32 - b;
        let xs: Vec<i32> = if edge_row {
            (x0..x1).collect()
        } else {
            (x0..x1)
                .filter(|x| *x < r.x + b || *x >= r.x + r.w as i32 - b)
                .collect()
        };
        // Runs of consecutive x, inverted pixel by pixel through one blit per run.
        let mut i = 0;
        while i < xs.len() {
            let start = xs[i];
            let mut row = Vec::new();
            while i < xs.len() && xs[i] == start + row.len() as i32 {
                row.push(255 - s.pixel(xs[i] as u32, y as u32).unwrap_or(255));
                i += 1;
            }
            s.blit(&row, row.len() as u32, 1, start, y);
        }
    }
}

/// The bounding box of the pixels that differ between two equal-sized surfaces (`None` when they
/// are the same, or differ in size: the caller then redraws the whole frame).
pub fn diff_rect(a: &screen::Surface, b: &screen::Surface) -> Option<Rect> {
    if (a.width(), a.height()) != (b.width(), b.height()) {
        return Some(Rect::new(0, 0, b.width(), b.height()));
    }
    let w = a.width() as usize;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
    for (i, (p, q)) in a.data().iter().zip(b.data()).enumerate() {
        if p != q {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
        }
    }
    (x0 != usize::MAX).then(|| {
        Rect::new(
            x0 as i32,
            y0 as i32,
            (x1 - x0 + 1) as u32,
            (y1 - y0 + 1) as u32,
        )
    })
}

/// The highlightable target rect under a logical touch-down. The page-turn zones are never
/// highlighted (a page-turn zone is a whole side; the turn is its own feedback); a target in the
/// top-left exit zone (the `home` icon) highlights like any other.
pub fn target_rect(frame: &Frame, x: i32, y: i32) -> Option<Rect> {
    ui::hit(frame, x, y)
        .filter(|(t, _)| !matches!(t, Target::PrevPage | Target::NextPage))
        .map(|(_, r)| r)
}

/// Milliseconds from `from` to `to`, or "-" when that stage did not happen.
pub fn ms_since(from: Instant, to: Option<Instant>) -> String {
    to.map_or_else(
        || "-".into(),
        |t| t.saturating_duration_since(from).as_millis().to_string(),
    )
}

pub const HIGHLIGHT_PX: u32 = 4;

#[cfg(test)]
mod tests {
    use super::*;
    use screen::{Geometry, Orientation, Software, WaitOutcome};
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::rc::Rc;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Ev {
        Present(Rect),
        Send(u32, Rect),
        Wait(u32),
    }

    /// Recording screen double; waits on markers in `fail` time out.
    struct Rec {
        soft: Software,
        log: Vec<Ev>,
        fail: Rc<RefCell<HashSet<u32>>>,
    }

    impl Screen for Rec {
        fn geometry(&self) -> Geometry {
            self.soft.geometry()
        }
        fn present(&mut self, s: &screen::Surface, r: Rect) -> screen::Result<()> {
            self.log.push(Ev::Present(r));
            self.soft.present(s, r)
        }
        fn send_update(
            &mut self,
            r: Rect,
            wf: Waveform,
            mode: UpdateMode,
            m: u32,
        ) -> screen::Result<i32> {
            self.log.push(Ev::Send(m, r));
            self.soft.send_update(r, wf, mode, m)
        }
        fn wait(&mut self, m: u32, t: Duration) -> screen::Result<WaitOutcome> {
            self.log.push(Ev::Wait(m));
            if self.fail.borrow().contains(&m) {
                return Err(screen::Error::Timeout(t));
            }
            Ok(WaitOutcome {
                raw: 0,
                elapsed: Duration::ZERO,
            })
        }
    }

    fn rig(o: Orientation) -> (Display<Rec>, Rc<RefCell<HashSet<u32>>>, screen::Surface) {
        let fail = Rc::new(RefCell::new(HashSet::new()));
        let rec = Rec {
            soft: Software::new(100, 200),
            log: Vec::new(),
            fail: fail.clone(),
        };
        (
            Display::new(Oriented::new(rec, o)),
            fail,
            screen::Surface::new(200, 200, 255),
        )
    }

    const WF: Waveform = Waveform::Du;
    const PM: UpdateMode = UpdateMode::Partial;

    fn pos(d: &Display<Rec>, ev: impl Fn(&Ev) -> bool) -> Option<usize> {
        d.fb.inner().log.iter().position(ev)
    }

    fn markers(d: &Display<Rec>) -> Vec<u32> {
        d.unresolved.iter().map(|e| e.marker).collect()
    }

    #[test]
    fn flash_then_intersecting_update_fences_first() {
        let (mut d, _f, s) = rig(Orientation::Portrait);
        d.flash(&s, Rect::new(0, 0, 50, 50), WF);
        assert_eq!(markers(&d), vec![1]);
        d.update(&s, Rect::new(40, 40, 30, 30), WF, PM);
        let w = pos(&d, |e| *e == Ev::Wait(1)).expect("fence wait");
        let p = pos(&d, |e| matches!(e, Ev::Present(r) if r.x == 40)).unwrap();
        assert!(w < p, "fence before present");
        assert!(markers(&d).is_empty(), "both resolved");
    }

    #[test]
    fn disjoint_update_does_not_fence() {
        let (mut d, _f, s) = rig(Orientation::Portrait);
        d.flash(&s, Rect::new(0, 0, 50, 50), WF);
        d.update(&s, Rect::new(50, 0, 30, 30), WF, PM); // touching edge only
        assert_eq!(pos(&d, |e| *e == Ev::Wait(1)), None);
        assert_eq!(markers(&d), vec![1]);
    }

    #[test]
    fn failed_wait_stays_unresolved_and_fences_next_draw() {
        let (mut d, fail, s) = rig(Orientation::Portrait);
        fail.borrow_mut().extend([1, 2]);
        let r = Rect::new(0, 0, 50, 50);
        d.update(&s, r, WF, PM);
        assert_eq!(markers(&d), vec![1], "own wait failed");
        d.update(&s, r, WF, PM); // fence on 1 fails too; its own wait (2) fails
        let log = &d.fb.inner().log;
        let presents: Vec<usize> = (0..log.len())
            .filter(|&i| matches!(log[i], Ev::Present(_)))
            .collect();
        // Wait(1) #1 is the first update's own wait; the fence wait is the second one.
        let w = log.iter().rposition(|e| *e == Ev::Wait(1)).unwrap();
        let p = presents[1];
        assert!(log.iter().filter(|e| **e == Ev::Wait(1)).count() == 2);
        assert!(w < p, "fenced before the second present");
        assert!(
            pos(&d, |e| matches!(e, Ev::Send(2, _))).is_some(),
            "draw still sent"
        );
        assert_eq!(markers(&d), vec![1, 2]);
    }

    #[test]
    fn fence_follows_physical_overlap_across_orientations() {
        let (mut d, _f, s) = rig(Orientation::Landscape);
        // Landscape logical (0,0,20,20) -> physical top-right (80,0,20,20).
        d.flash(&s, Rect::new(0, 0, 20, 20), WF);
        d.fb.set_orientation(Orientation::Portrait);
        // Portrait (0,0,20,20) is logically identical but physically disjoint: no fence.
        d.update(&s, Rect::new(0, 0, 20, 20), WF, PM);
        assert_eq!(pos(&d, |e| *e == Ev::Wait(1)), None);
        // Portrait (85,5,10,10) logically disjoint from (0,0,20,20), physically inside it.
        d.update(&s, Rect::new(85, 5, 10, 10), WF, PM);
        assert!(pos(&d, |e| *e == Ev::Wait(1)).is_some());
    }

    #[test]
    fn flash_fences_an_in_flight_predecessor() {
        let (mut d, fail, s) = rig(Orientation::Portrait);
        fail.borrow_mut().insert(1);
        let r = Rect::new(10, 10, 30, 30);
        d.update(&s, r, WF, PM);
        assert_eq!(markers(&d), vec![1]);
        fail.borrow_mut().clear();
        d.flash(&s, r, WF);
        let log = &d.fb.inner().log;
        let w = log.iter().rposition(|e| *e == Ev::Wait(1)).unwrap();
        let p = log
            .iter()
            .position(|e| matches!(e, Ev::Send(2, _)))
            .unwrap();
        let pr = log
            .iter()
            .rposition(|e| matches!(e, Ev::Present(_)))
            .unwrap();
        assert!(w < pr && pr < p, "fence wait precedes flash present");
        assert_eq!(
            markers(&d),
            vec![2],
            "predecessor resolved, flash in flight"
        );
    }

    fn own_wait(d: &Display<Rec>, m: u32) -> bool {
        pos(d, |e| *e == Ev::Wait(m)).is_some()
    }

    #[test]
    fn all_waits_critical_skips_routine_own_wait() {
        let (mut d, _f, s) = rig(Orientation::Portrait);
        let t = d.update(&s, Rect::new(0, 0, 10, 10), WF, PM);
        assert!(
            own_wait(&d, 1) && t.complete.is_some(),
            "all: routine waits"
        );
        d.set_policy(WaitPolicy::Critical);
        let t = d.update(&s, Rect::new(0, 0, 10, 10), WF, PM);
        assert!(!own_wait(&d, 2) && t.complete.is_none() && t.submitted.is_some());
        assert_eq!(markers(&d), vec![2], "routine stays unresolved");
        assert!(!d.settled());
        let t = d.update_critical(&s, Rect::new(50, 50, 10, 10), WF, PM);
        assert!(own_wait(&d, 3) && t.complete.is_some(), "critical waits");
        let t = d.update(&s, Rect::new(50, 100, 10, 10), WF, UpdateMode::Full);
        assert!(own_wait(&d, 4) && t.complete.is_some(), "Full is critical");
        assert_eq!(markers(&d), vec![2]);
    }

    #[test]
    fn critical_whole_drains_everything_before_present() {
        let (mut d, _f, s) = rig(Orientation::Portrait);
        d.set_policy(WaitPolicy::Critical);
        d.update(&s, Rect::new(0, 0, 10, 10), WF, PM);
        d.flash(&s, Rect::new(60, 150, 10, 10), WF);
        assert_eq!(markers(&d), vec![1, 2]);
        let f = Frame {
            orientation: Orientation::Portrait,
            surface: screen::Surface::new(100, 200, 255),
            dynamic: Vec::new(),
            targets: Vec::new(),
            pages: 1,
        };
        let t = d.whole_critical(&f, WF, PM);
        let p = pos(&d, |e| *e == Ev::Present(Rect::new(0, 0, 100, 200))).unwrap();
        for m in [1, 2] {
            assert!(pos(&d, |e| *e == Ev::Wait(m)).unwrap() < p);
        }
        assert!(own_wait(&d, 3) && t.complete.is_some());
        assert!(d.settled());
    }

    #[test]
    fn drain_resolves_all_and_reports_failures() {
        let (mut d, fail, s) = rig(Orientation::Portrait);
        d.set_policy(WaitPolicy::Critical);
        for i in 0..3 {
            d.update(&s, Rect::new(0, i * 20, 10, 10), WF, PM);
        }
        fail.borrow_mut().insert(2);
        assert_eq!(d.drain(WAIT), 1);
        assert_eq!(markers(&d), vec![2]);
        fail.borrow_mut().clear();
        assert_eq!(d.drain(WAIT), 0);
        assert!(d.settled());
        d.update(&s, Rect::new(0, 0, 10, 10), WF, PM);
        assert_eq!(d.drain(Duration::ZERO), 1, "a spent bound waits on nothing");
    }

    #[test]
    fn diff_rect_is_the_changed_bounding_box() {
        let a = screen::Surface::new(20, 10, 255);
        assert_eq!(diff_rect(&a, &a.clone()), None);
        let mut b = a.clone();
        b.blit(&[0, 0], 2, 1, 3, 2);
        b.blit(&[0], 1, 1, 15, 7);
        assert_eq!(diff_rect(&a, &b), Some(Rect::new(3, 2, 13, 6)));
        let c = screen::Surface::new(8, 8, 255);
        assert_eq!(diff_rect(&a, &c), Some(Rect::new(0, 0, 8, 8)));
    }

    #[test]
    fn highlight_target_and_outline() {
        let r = Rect::new(10, 10, 20, 12);
        let f = Frame {
            orientation: Orientation::Portrait,
            surface: screen::Surface::new(ui::WIDTH, ui::HEIGHT, 255),
            dynamic: Vec::new(),
            targets: vec![
                (r, Target::Back),
                (Rect::new(0, 100, 50, 50), Target::PrevPage),
                (ui::exit_rect(), Target::Home),
            ],
            pages: 1,
        };
        assert_eq!(target_rect(&f, 15, 15), Some(r));
        assert_eq!(target_rect(&f, 500, 500), None);
        assert_eq!(target_rect(&f, 20, 120), None, "page-turn zone");
        assert_eq!(target_rect(&f, ui::WIDTH as i32 - 5, 5), None, "top right");
        assert_eq!(
            target_rect(&f, 5, 5),
            Some(ui::exit_rect()),
            "a target in the exit zone highlights"
        );
        let mut s = f.surface;
        invert_outline(&mut s, r, 4);
        assert_eq!(s.pixel(10, 10), Some(0), "corner");
        assert_eq!(s.pixel(29, 21), Some(0), "far corner");
        assert_eq!(s.pixel(13, 15), Some(0), "left border");
        assert_eq!(s.pixel(14, 15), Some(255), "interior untouched");
        assert_eq!(s.pixel(30, 10), Some(255), "outside untouched");
        invert_outline(&mut s, r, 4);
        assert!(s.data().iter().all(|p| *p == 255), "second call restores");
    }
}
