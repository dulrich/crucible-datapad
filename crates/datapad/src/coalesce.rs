//! Page-turn coalescing: after a page turn resolves, fold the already-queued page turns into one
//! net move so a burst of taps/swipes renders once. The folding is pure over a "next queued item"
//! source and a classifier, so the I/O drain in `event_loop.rs` stays thin.

use ui::Target;

/// What one drained queue item means for the pending page turn.
#[derive(Debug, PartialEq, Eq)]
pub enum Step<T> {
    /// Nothing semantic (no gesture yet, or a touch-down): keep draining.
    Skip,
    /// A page turn of this many pages (+1 next, -1 previous).
    Turn(i32),
    /// Any other semantic event: stop draining and hand it back, to be processed next.
    Barrier(T),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Drained<T> {
    /// Net page delta including the first turn.
    pub delta: i32,
    /// Number of page turns folded (including the first).
    pub turns: usize,
    /// The barrier event that stopped the drain, if any.
    pub barrier: Option<T>,
}

/// Page delta of a target: +1 next, -1 previous.
pub fn turn_of(t: &Target) -> Option<i32> {
    match t {
        Target::NextPage => Some(1),
        Target::PrevPage => Some(-1),
        _ => None,
    }
}

/// Drain `next` (non-blocking: `None` = empty) starting from `first` (the already-resolved turn).
pub fn drain<S, T>(
    first: i32,
    mut next: impl FnMut() -> Option<S>,
    mut classify: impl FnMut(S) -> Step<T>,
) -> Drained<T> {
    let mut d = Drained {
        delta: first,
        turns: 1,
        barrier: None,
    };
    while let Some(item) = next() {
        match classify(item) {
            Step::Skip => {}
            Step::Turn(n) => {
                d.delta += n;
                d.turns += 1;
            }
            Step::Barrier(b) => {
                d.barrier = Some(b);
                break;
            }
        }
    }
    d
}

/// What one drained queue item means for a pending run of search keys.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyStep<T> {
    /// Nothing semantic (no gesture yet, or a touch-down): keep draining.
    Skip,
    /// A search key tap, applied in order.
    Key(Target),
    /// Any other semantic event: stop draining and hand it back, to be processed next.
    Barrier(T),
}

#[derive(Debug, PartialEq, Eq)]
pub struct KeyBatch<T> {
    /// The folded keys, in the order tapped (the first, already handled key not included).
    pub keys: Vec<Target>,
    /// The barrier event that stopped the drain, if any.
    pub barrier: Option<T>,
}

/// Whether a target is a search keyboard key (a letter, backspace or clear).
pub fn is_key(t: &Target) -> bool {
    matches!(t, Target::Key(_) | Target::KeyBackspace | Target::KeyClear)
}

/// Drain `next` (non-blocking: `None` = empty), collecting key taps in order until a barrier.
pub fn drain_keys<S, T>(
    mut next: impl FnMut() -> Option<S>,
    mut classify: impl FnMut(S) -> KeyStep<T>,
) -> KeyBatch<T> {
    let mut b = KeyBatch {
        keys: Vec::new(),
        barrier: None,
    };
    while let Some(item) = next() {
        match classify(item) {
            KeyStep::Skip => {}
            KeyStep::Key(k) => b.keys.push(k),
            KeyStep::Barrier(x) => {
                b.barrier = Some(x);
                break;
            }
        }
    }
    b
}

/// The page to show after applying `delta` to `page`, clamped to `[0, pages-1]`.
pub fn final_page(page: usize, delta: i32, pages: usize) -> usize {
    let last = pages.max(1) as i64 - 1;
    (page as i64 + delta as i64).clamp(0, last) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::*;
    use evdev::*;
    use screen::Orientation;
    use std::collections::VecDeque;

    #[derive(Debug, PartialEq, Eq)]
    enum Item {
        Raw(RawEvent),
        Power,
    }

    fn abs(code: u16, value: i32) -> Item {
        Item::Raw(RawEvent {
            sec: 0,
            usec: 0,
            typ: EV_ABS,
            code,
            value,
        })
    }
    const SYN: Item = Item::Raw(RawEvent {
        sec: 0,
        usec: 0,
        typ: EV_SYN,
        code: SYN_REPORT,
        value: 0,
    });

    /// Raw press+release of a quick tap at (x, y).
    fn tap(q: &mut VecDeque<Item>, x: i32, y: i32) {
        q.extend([
            abs(ABS_MT_SLOT, 0),
            abs(ABS_MT_TRACKING_ID, 7),
            abs(ABS_MT_POSITION_X, x),
            abs(ABS_MT_POSITION_Y, y),
            SYN,
            abs(ABS_MT_TRACKING_ID, -1),
            SYN,
        ]);
    }

    /// Fake frame: left third = Prev, right third = Next, top strip = Back, else nothing.
    fn hit(x: i32, y: i32) -> Option<Target> {
        if y < 100 {
            Some(Target::Back)
        } else if x < 300 {
            Some(Target::PrevPage)
        } else if x >= 700 {
            Some(Target::NextPage)
        } else {
            None
        }
    }

    const NEXT: (i32, i32) = (900, 700);
    const PREV: (i32, i32) = (100, 700);

    /// Run the classifier shape `view::drain_step` uses over a queue.
    fn run(q: &mut VecDeque<Item>, first: i32) -> Drained<String> {
        let mut rec = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        let mut t = 0u64;
        drain(
            first,
            || q.pop_front(),
            |it| match it {
                Item::Power => Step::Barrier("power".to_string()),
                Item::Raw(e) => {
                    t += 10;
                    match rec.event(e, t) {
                        None | Some(Gesture::Down(..)) => Step::Skip,
                        Some(Gesture::Tap(x, y)) => match hit(x, y).as_ref().and_then(turn_of) {
                            Some(n) => Step::Turn(n),
                            None => Step::Barrier(format!("tap {x},{y}")),
                        },
                        Some(Gesture::Swipe(Dir::Left)) => Step::Turn(1),
                        Some(Gesture::Swipe(Dir::Right)) => Step::Turn(-1),
                        Some(Gesture::Exit) => Step::Barrier("exit".to_string()),
                    }
                }
            },
        )
    }

    #[test]
    fn nets_three_next_and_one_prev() {
        let mut q = VecDeque::new();
        for p in [NEXT, NEXT, PREV, NEXT] {
            tap(&mut q, p.0, p.1);
        }
        // The first turn (+1) was already resolved by the caller.
        let d = run(&mut q, 1);
        assert_eq!((d.delta, d.turns, d.barrier), (3, 5, None));
        assert!(q.is_empty());
    }

    #[test]
    fn clamps_at_both_ends() {
        assert_eq!(final_page(2, 5, 4), 3);
        assert_eq!(final_page(1, -4, 4), 0);
        assert_eq!(final_page(0, 0, 0), 0);
        assert_eq!(final_page(1, 1, 3), 2);
    }

    #[test]
    fn barrier_stops_the_drain_and_the_rest_stays_queued_in_order() {
        let mut q = VecDeque::new();
        tap(&mut q, NEXT.0, NEXT.1);
        tap(&mut q, 500, 50); // Back: a non-page target
        tap(&mut q, NEXT.0, NEXT.1);
        q.push_back(Item::Power);
        let d = run(&mut q, 1);
        assert_eq!(d.delta, 2);
        assert_eq!(d.barrier.as_deref(), Some("tap 500,50"));
        // What is left is untouched and in order: the later tap's 7 records, then Power.
        assert_eq!(q.len(), 8);
        assert_eq!(q.back(), Some(&Item::Power));
    }

    #[test]
    fn power_and_empty_taps_are_barriers_and_downs_are_not() {
        let mut q = VecDeque::new();
        // A lone touch-down (no release) is a non-barrier, then Power.
        q.extend([
            abs(ABS_MT_TRACKING_ID, 3),
            abs(ABS_MT_POSITION_X, 500),
            abs(ABS_MT_POSITION_Y, 700),
            SYN,
            Item::Power,
        ]);
        let d = run(&mut q, -1);
        assert_eq!((d.delta, d.barrier.as_deref()), (-1, Some("power")));
        let mut q = VecDeque::new();
        tap(&mut q, 500, 700); // middle: hits nothing
        assert_eq!(run(&mut q, 1).barrier.as_deref(), Some("tap 500,700"));
    }

    /// Run the key classifier over a queue (same fake frame; a key is the middle band).
    fn run_keys(q: &mut VecDeque<Item>) -> KeyBatch<String> {
        let mut rec = Recogniser::new(1072, 1448, 160, Orientation::Portrait);
        let mut t = 0u64;
        drain_keys(
            || q.pop_front(),
            |it| match it {
                Item::Power => KeyStep::Barrier("power".to_string()),
                Item::Raw(e) => {
                    t += 10;
                    match rec.event(e, t) {
                        None | Some(Gesture::Down(..)) => KeyStep::Skip,
                        Some(Gesture::Tap(x, y)) => {
                            let k = match (x, y) {
                                (500, 700) => Some(Target::Key('a')),
                                (500, 800) => Some(Target::KeyBackspace),
                                _ => hit(x, y),
                            };
                            match k.filter(is_key) {
                                Some(k) => KeyStep::Key(k),
                                None => KeyStep::Barrier(format!("tap {x},{y}")),
                            }
                        }
                        Some(Gesture::Swipe(_)) => KeyStep::Barrier("swipe".to_string()),
                        Some(Gesture::Exit) => KeyStep::Barrier("exit".to_string()),
                    }
                }
            },
        )
    }

    #[test]
    fn keys_fold_in_order_downs_skip_and_a_non_key_tap_is_a_barrier() {
        let mut q = VecDeque::new();
        tap(&mut q, 500, 700);
        tap(&mut q, 500, 800);
        tap(&mut q, 500, 50); // Back: a barrier
        tap(&mut q, 500, 700);
        let b = run_keys(&mut q);
        assert_eq!(b.keys, [Target::Key('a'), Target::KeyBackspace]);
        assert_eq!(b.barrier.as_deref(), Some("tap 500,50"));
        assert_eq!(q.len(), 7, "the later tap stays queued untouched");
    }
}
