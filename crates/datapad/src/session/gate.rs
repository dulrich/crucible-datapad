//! The touch gate: the instants a touch or power press is stale against, and the tab select a stale second tap may still open.

use crate::logf;
use crate::view::is_stale;
use std::time::Instant;
use ui::QueueId;

/// What the applier drew, for [`TouchGate::sent`] and [`TouchGate::drawn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drawn {
    /// The away screen; `by_press`: a power press caused it (not the idle timer).
    Away { by_press: bool },
    /// A whole-frame draw outside the scheduler's tick.
    Whole,
    /// A page turn's whole-frame draw.
    Turn,
    /// A show or hide of the reader controls.
    Overlay,
    /// The search rects.
    Search,
    /// The scheduler tick's whole-frame draw (where the away-exit redraw lands).
    Tick,
}

/// The quiet instants and the tab-select pair. The applier reports each draw once (`sent`, `drawn`); the tap handlers ask whether a touch is stale. The exit hold never consults it.
#[derive(Debug, Default)]
pub struct TouchGate {
    /// A page turn redraw blocks the loop; page input touched down before it finished is stale (hammering the zone) and dropped rather than queued into more turns.
    pub(super) turn_quiet: Option<Instant>,
    /// A show or hide redraw blocks the loop; any touch that went down before it finished is dropped before it is resolved (it could land on a control that was not there when the finger came down).
    pub(super) overlay_quiet: Option<Instant>,
    /// The successful submission of the last whole-frame send (navigation, page turns, the scheduler's whole tick, overlays): a tap touched down before it was aimed at the frame before.
    pub(super) nav_quiet: Option<Instant>,
    /// The successful submission of the last search redraw: in the search view a non-key tap touched down before it is dropped (keys stay live: the keyboard does not move).
    pub(super) search_quiet: Option<Instant>,
    /// A whole-frame redraw that a power press caused blocks the loop; power presses made before it finished queue up and would replay as a burst of away toggles, so they are dropped instead. Other whole-frame redraws (refresh results, ticks, navigation) do not stamp it.
    pub(super) power_quiet: Option<Instant>,
    /// Away exit asked for a redraw (the scheduler's next tick, not a draw the handler returns): the whole-frame draws up to and including that tick's count as power-caused.
    pub(super) power_run: bool,
    /// Queue tab a dashboard tap selected whose whole frame is not yet sent, and the tab whose selecting frame was the last whole send: a stale second tap in that tab's cell opens it.
    select_pending: Option<QueueId>,
    select_sent: Option<QueueId>,
}

impl TouchGate {
    /// A draw of kind `what` was sent; `submitted` = its successful submission. A whole frame makes a pending tab select the last sent frame's (a failed submission, or none pending, leaves none); any other whole-sized send replaces the select frame.
    pub fn sent(&mut self, what: Drawn, submitted: Option<Instant>) {
        match what {
            Drawn::Search => {
                self.search_quiet = submitted.or(self.search_quiet);
                return;
            }
            Drawn::Away { .. } => {}
            Drawn::Whole | Drawn::Turn | Drawn::Overlay | Drawn::Tick => {
                self.nav_quiet = submitted.or(self.nav_quiet);
            }
        }
        self.select_sent = match what {
            Drawn::Whole | Drawn::Turn => {
                self.select_pending.take().filter(|_| submitted.is_some())
            }
            _ => None,
        };
    }

    /// A draw of kind `what` finished at `at`. Only a power press's draw stamps `power_quiet`: the away screen when a press drew it (the idle timer's never does, or the first wake press, made during that draw, would be dropped as stale), and every whole-frame draw of an away-exit run up to and including the tick, which ends the run.
    pub fn drawn(&mut self, what: Drawn, at: Instant) {
        match what {
            Drawn::Away { by_press } => {
                if by_press {
                    self.power_quiet = Some(at);
                }
                return;
            }
            Drawn::Search => return,
            Drawn::Turn => self.turn_quiet = Some(at),
            Drawn::Overlay => self.overlay_quiet = Some(at),
            Drawn::Whole | Drawn::Tick => {}
        }
        if self.power_run {
            self.power_quiet = Some(at);
            self.power_run = what != Drawn::Tick;
        }
    }

    /// A dashboard tap selected tab `q`; its frame is not sent yet.
    pub fn select(&mut self, q: QueueId) {
        self.select_pending = Some(q);
    }

    /// Whether a tap touched down at `at` may act; a dropped one is never re-resolved. `in_search`: a non-key tap in the search view. `tab`: the dashboard tab cell it hit, where a second tap on the tab the last sent frame just selected passes although stale (an admitted tap consumes the select, so a third gets none).
    pub fn admit(&mut self, at: Instant, in_search: bool, tab: Option<QueueId>) -> bool {
        if is_stale(self.overlay_quiet, at) {
            logf!("tap: dropped (touched during the controls redraw)");
            return false;
        }
        if self.frame_stale(at, in_search) {
            if tab.is_none() || tab != self.select_sent {
                logf!("tap: dropped (touched before its frame)");
                return false;
            }
            logf!("tap: second tap on the just-selected tab");
        }
        self.select_sent = None;
        self.select_pending = None;
        true
    }

    /// Touched down before the frame it would hit was sent (`in_search` as in [`TouchGate::admit`]).
    pub fn frame_stale(&self, at: Instant, in_search: bool) -> bool {
        is_stale(self.nav_quiet, at) || in_search && is_stale(self.search_quiet, at)
    }

    /// Page input touched down before the last page-turn redraw finished.
    pub fn turn_stale(&self, at: Instant) -> bool {
        is_stale(self.turn_quiet, at)
    }

    /// The completion of the last page-turn redraw, for the input drain.
    pub fn turn_quiet(&self) -> Option<Instant> {
        self.turn_quiet
    }

    /// A power press made before the last power-caused redraw finished.
    pub fn power_stale(&self, at: Instant) -> bool {
        is_stale(self.power_quiet, at)
    }
}
