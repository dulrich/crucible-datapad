//! The one binary PGM (`P5`) header tokenizer, shared by the exporter and the device reader.
//! Each consumer keeps its own acceptance set through [`Syntax`].

/// Header dialect a caller accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    /// Exporter: any ASCII whitespace (incl. form feed) and `#` comments between tokens, numbers of
    /// any length that fit a `u32`.
    Lenient,
    /// Device: only space, tab, CR and LF between tokens, no comments, numbers of at most 9 digits.
    Strict,
}

impl Syntax {
    fn ws(self, c: u8) -> bool {
        match self {
            Syntax::Lenient => c.is_ascii_whitespace(),
            Syntax::Strict => matches!(c, b' ' | b'\t' | b'\n' | b'\r'),
        }
    }
}

/// `P5 <w> <h> 255` followed by exactly one whitespace byte: `(w, h, pixel offset)`. Any other
/// magic or maxval, a malformed token or a missing separator is `None`. Dimensions and the
/// raster length are the caller's checks.
pub fn header(b: &[u8], syn: Syntax) -> Option<(u32, u32, usize)> {
    if !b.starts_with(b"P5") {
        return None;
    }
    let mut i = 2;
    let mut nums = [0u32; 3];
    for n in &mut nums {
        loop {
            match *b.get(i)? {
                c if syn.ws(c) => i += 1,
                b'#' if syn == Syntax::Lenient => {
                    while *b.get(i)? != b'\n' {
                        i += 1;
                    }
                }
                _ => break,
            }
        }
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if syn == Syntax::Strict && i - start > 9 {
            return None;
        }
        *n = std::str::from_utf8(&b[start..i]).ok()?.parse().ok()?;
    }
    if nums[2] != 255 || !syn.ws(*b.get(i)?) {
        return None;
    }
    Some((nums[0], nums[1], i + 1))
}
