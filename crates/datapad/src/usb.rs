//! USB host handling state, shared process-wide: the configured mode (`usb.mode`), the live link
//! state (drives the dashboard control and the storage-silent restore in `finish()`), the relaunch
//! request (the button) and the charger read the watchdog uses. Pure decisions are tested here.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::OnceLock;

use crate::config::UsbMode;

/// The charger presence file (`1` = a cable with power is plugged).
pub const CHARGER_PRESENT: &str = "/sys/class/power_supply/max77696-charger/present";

/// The link as the session knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// No cable (or a cable that went offline).
    None,
    /// Powered at start with no `online` edge seen yet: the host may already be enumerated.
    Replug,
    /// The UDC reported `online`: a host is connected and storage can be handed back.
    Button,
}

impl Link {
    fn code(self) -> u8 {
        match self {
            Link::None => 0,
            Link::Replug => 1,
            Link::Button => 2,
        }
    }
    fn from_code(c: u8) -> Link {
        match c {
            1 => Link::Replug,
            2 => Link::Button,
            _ => Link::None,
        }
    }
    /// The dashboard control for this link in `mode` (always hidden in handback mode).
    pub fn control(self, mode: UsbMode) -> ui::UsbControl {
        match (mode, self) {
            (UsbMode::Handback, _) | (_, Link::None) => ui::UsbControl::Hidden,
            (UsbMode::Button, Link::Replug) => ui::UsbControl::ReplugHint,
            (UsbMode::Button, Link::Button) => ui::UsbControl::Button,
        }
    }
}

/// The link at session start.
pub fn start_link(charger_present: bool) -> Link {
    if charger_present {
        Link::Replug
    } else {
        Link::None
    }
}

/// The link after a UDC edge (`online` true, `offline` false).
pub fn edge_link(online: bool) -> Link {
    if online {
        Link::Button
    } else {
        Link::None
    }
}

/// What the event loop does with a UDC edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeAction {
    /// Handback mode, `online`: today's immediate hand-back.
    HandBack,
    /// Handback mode, `offline`: nothing.
    Ignore,
    /// Button mode: record the new link (and redraw the dashboard if shown).
    SetLink(Link),
}

pub fn edge_action(mode: UsbMode, online: bool) -> EdgeAction {
    match (mode, online) {
        (UsbMode::Handback, true) => EdgeAction::HandBack,
        (UsbMode::Handback, false) => EdgeAction::Ignore,
        (UsbMode::Button, o) => EdgeAction::SetLink(edge_link(o)),
    }
}

/// The USB button acts only in button mode with a host online.
pub fn button_acts(mode: UsbMode, link: Link) -> bool {
    mode == UsbMode::Button && link == Link::Button
}

/// `finish()` writes the marker before restoring exactly when the restore CONTs a frozen volumd
/// while a host is online (it would export the drive at once).
pub fn marker_before_restore(mode: UsbMode, link: Link) -> bool {
    button_acts(mode, link)
}

/// The charger file's contents mean "present" (`1`, trimmed).
pub fn parse_charger(contents: Option<&str>) -> bool {
    contents.is_some_and(|s| s.trim() == "1")
}

pub fn charger_present_at(p: &Path) -> bool {
    parse_charger(std::fs::read_to_string(p).ok().as_deref())
}

pub fn charger_present() -> bool {
    charger_present_at(Path::new(CHARGER_PRESENT))
}

static MODE: OnceLock<UsbMode> = OnceLock::new();
static LINK: AtomicU8 = AtomicU8::new(0);
static RELAUNCH: AtomicBool = AtomicBool::new(false);

/// Set once by `run()` after the config is loaded. Before that (and in the watchdog) the mode reads
/// as handback, which never writes a marker from `finish()`.
pub fn set_mode(m: UsbMode) {
    let _ = MODE.set(m);
}

pub fn mode() -> UsbMode {
    MODE.get().copied().unwrap_or(UsbMode::Handback)
}

pub fn link() -> Link {
    Link::from_code(LINK.load(Ordering::SeqCst))
}

pub fn set_link(l: Link) {
    LINK.store(l.code(), Ordering::SeqCst);
}

pub fn request_relaunch() {
    RELAUNCH.store(true, Ordering::SeqCst);
}

pub fn relaunch_requested() -> bool {
    RELAUNCH.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::UsbControl;

    #[test]
    fn link_transitions() {
        assert_eq!(start_link(false), Link::None);
        assert_eq!(start_link(true), Link::Replug);
        assert_eq!(edge_link(true), Link::Button);
        assert_eq!(edge_link(false), Link::None);
        // online again after offline
        assert_eq!(edge_link(true), Link::Button);
        for l in [Link::None, Link::Replug, Link::Button] {
            assert_eq!(Link::from_code(l.code()), l);
            assert_eq!(l.control(UsbMode::Handback), UsbControl::Hidden);
        }
        assert_eq!(Link::None.control(UsbMode::Button), UsbControl::Hidden);
        assert_eq!(
            Link::Replug.control(UsbMode::Button),
            UsbControl::ReplugHint
        );
        assert_eq!(Link::Button.control(UsbMode::Button), UsbControl::Button);
    }

    #[test]
    fn edges_per_mode() {
        assert_eq!(edge_action(UsbMode::Handback, true), EdgeAction::HandBack);
        assert_eq!(edge_action(UsbMode::Handback, false), EdgeAction::Ignore);
        assert_eq!(
            edge_action(UsbMode::Button, true),
            EdgeAction::SetLink(Link::Button)
        );
        assert_eq!(
            edge_action(UsbMode::Button, false),
            EdgeAction::SetLink(Link::None)
        );
    }

    #[test]
    fn finish_guard_and_button_gate() {
        for (m, l, want) in [
            (UsbMode::Button, Link::Button, true),
            (UsbMode::Button, Link::Replug, false),
            (UsbMode::Button, Link::None, false),
            (UsbMode::Handback, Link::Button, false),
            (UsbMode::Handback, Link::None, false),
        ] {
            assert_eq!(marker_before_restore(m, l), want, "{m:?} {l:?}");
            assert_eq!(button_acts(m, l), want, "{m:?} {l:?}");
        }
    }

    #[test]
    fn charger_parse() {
        assert!(parse_charger(Some("1\n")));
        assert!(!parse_charger(Some("0\n")));
        assert!(!parse_charger(Some("")));
        assert!(!parse_charger(None));
        assert!(!charger_present_at(Path::new(
            "/nonexistent/datapad/charger"
        )));
    }
}
