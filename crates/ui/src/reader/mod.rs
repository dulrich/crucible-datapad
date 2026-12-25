//! Reading index (paginated list of items) and the item reader (paginated block model).

use crate::canvas::Canvas;
use crate::controls::outline_button;
use crate::text::{Fonts, Run, Weight};
use crate::{
    frame_rect, queue_entries, size, BookEntry, Feed, Frame, Orientation, QueueId, Target,
    READER_SIZES,
};
use feeds::models::{Block, BlockKind, Note, ReadingEntry, ReadingIndex, ReadingItem, TocEntry};
use screen::{Rect, Surface};
use std::collections::{HashMap, HashSet};

const M: i32 = 40;
const BODY_TOP: i32 = 170;
/// Body bottom sits this far above the frame bottom (1340 in portrait).
const BODY_FOOT: i32 = 108;
/// The immersive item and book page: body top (the shown strip may cover the first lines), the
/// slim info line's height, and the body bottom above the frame bottom (the info line plus a gap).
const IMM_TOP: i32 = 30;
const INFO_H: i32 = 60;
const IMM_FOOT: i32 = 74;
/// Index row pitch for a two-line title: portrait 166; landscape 158 (five fit above the footer).
/// A one-line title row is one title line (42 px) shorter, so short titles pack more rows a page.
const ROW_H: i32 = 166;
const ROW_H_LANDSCAPE: i32 = 158;
const TITLE_LINE: i32 = 42;
/// Title wrap width: the busy row's inset measure, so a row's height never changes when it
/// turns busy.
pub(crate) const TITLE_W: i32 = MEASURE - 32;
/// Text measure: the portrait content width, kept in landscape so lines stay readable.
pub(crate) const MEASURE: i32 = crate::WIDTH as i32 - 2 * M;

mod browse;
mod chrome;
mod item;
mod layout;
mod lists;
mod panel;
mod pgm;

pub use browse::{
    browse, browse_rows, collection_label, shelf_index, BrowseBody, BrowseInput, BrowseRow,
};
pub use chrome::BarNav;
use chrome::*;
pub(crate) use chrome::{back_rect, pages_of};
pub use item::{note_page, ItemLayout};
use layout::*;
pub use lists::{
    bookshelf_index, bookshelf_index_page_of, reading_index, reading_index_clamp_page,
    reading_index_page_of, toc_index, IndexMarks,
};
pub(crate) use lists::{draw_row, draw_rows, row_height, wrap_title, RowInk, RowSpec};
pub use panel::{ReaderControls, Source};
use pgm::*;
pub use pgm::{parse_pgm, Gray};
