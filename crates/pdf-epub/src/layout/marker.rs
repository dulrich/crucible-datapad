//! The number or the note symbols that a line, a note or a title starts with. This only reads
//! the marker; which ones count, and what may follow them, is the rule of each caller.

/// Longer numbers are years and quantities, not notes or list items.
const MOST_DIGITS: usize = 3;

pub(super) enum Marker<'t> {
    /// One or more note symbols, each in its usual form.
    Symbols(String),
    Number(Number<'t>),
}

pub(super) struct Number<'t> {
    pub digits: &'t str,
    /// An opening parenthesis stands before the digits.
    pub opened: bool,
    /// The text behind the digits.
    pub rest: &'t str,
}

impl Number<'_> {
    /// The value, when it is short enough for a note or a list item.
    pub fn value(&self) -> Option<u32> {
        (self.digits.len() <= MOST_DIGITS).then(|| self.digits.parse().ok())?
    }
}

/// A note symbol in its usual form: some books set the asterisk operator.
pub(super) fn symbol(c: char) -> Option<char> {
    match c {
        '*' | '∗' => Some('*'),
        '†' | '‡' | '§' => Some(c),
        _ => None,
    }
}

pub(super) fn leading(text: &str) -> Option<Marker<'_>> {
    let symbols: String = text.chars().map_while(symbol).collect();
    if !symbols.is_empty() {
        return Some(Marker::Symbols(symbols));
    }
    leading_number(text).map(Marker::Number)
}

pub(super) fn leading_number(text: &str) -> Option<Number<'_>> {
    let t = text.strip_prefix('(').unwrap_or(text);
    let end = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (digits, rest) = t.split_at(end);
    (!digits.is_empty()).then_some(Number {
        digits,
        opened: t.len() < text.len(),
        rest,
    })
}
