//! Which character of one text answers for which of the other: in order first, then moved.

/// Letter groups that anchor the in-order match, longest first. Only groups that occur once on
/// each side of the gap under study count.
const ANCHORS: [usize; 4] = [32, 16, 10, 6];
/// Shorter groups are common words; they count only between rests of similar length.
const SURE: usize = 16;
/// Gaps up to this many cells are settled letter by letter.
const CELLS: usize = 1_000_000;
/// Two short rests are the same text when this share of the longer one matches.
const SAME_SHARE: f32 = 0.6;
/// Shortest stretch that is recognised at another place.
pub(super) const MOVED: usize = 12;

const NONE: usize = usize::MAX;

pub(super) struct Matches {
    /// Place in `b` for every place in `a`; `None` = unmatched.
    of_a: Vec<usize>,
    of_b: Vec<usize>,
}

impl Matches {
    pub fn b_of(&self, i: usize) -> Option<usize> {
        self.of_a.get(i).copied().filter(|p| *p != NONE)
    }

    pub fn a_of(&self, j: usize) -> Option<usize> {
        self.of_b.get(j).copied().filter(|p| *p != NONE)
    }

    fn pair(&mut self, i: usize, j: usize) {
        self.of_a[i] = j;
        self.of_b[j] = i;
    }

    fn free_runs(of: &[usize]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < of.len() {
            let n = of[i..].iter().take_while(|p| **p == NONE).count();
            if n > 0 {
                out.push((i, i + n));
            }
            i += n.max(1);
        }
        out
    }

    /// Stretches of `a` without a match.
    pub fn free_a(&self) -> Vec<(usize, usize)> {
        Self::free_runs(&self.of_a)
    }

    pub fn free_b(&self) -> Vec<(usize, usize)> {
        Self::free_runs(&self.of_b)
    }
}

/// Every group of `k` letters in `t[from..to]` as (hash, place), sorted.
fn groups(t: &[char], from: usize, to: usize, k: usize) -> Vec<(u64, usize)> {
    const BASE: u64 = 0x0000_0100_0000_01b3;
    if to - from < k {
        return Vec::new();
    }
    let top = (1..k).fold(1u64, |p, _| p.wrapping_mul(BASE));
    let code = |c: char| u64::from(u32::from(c)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut h = 0u64;
    let mut out = Vec::with_capacity(to - from);
    for i in from..to {
        if i >= from + k {
            h = h.wrapping_sub(code(t[i - k]).wrapping_mul(top));
        }
        h = h.wrapping_mul(BASE).wrapping_add(code(t[i]));
        if i + 1 >= from + k {
            out.push((h, i + 1 - k));
        }
    }
    out.sort_unstable();
    out
}

/// Groups that occur exactly once.
fn single(g: &[(u64, usize)]) -> Vec<(u64, usize)> {
    (0..g.len())
        .filter(|&i| (i == 0 || g[i - 1].0 != g[i].0) && g.get(i + 1).is_none_or(|n| n.0 != g[i].0))
        .map(|i| g[i])
        .collect()
}

/// The longest rising run of pairs, in order.
fn rising(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut ends: Vec<usize> = Vec::new();
    let mut back = vec![NONE; pairs.len()];
    for (i, p) in pairs.iter().enumerate() {
        let at = ends.partition_point(|&e| pairs[e].1 < p.1);
        if at > 0 {
            back[i] = ends[at - 1];
        }
        if at == ends.len() {
            ends.push(i);
        } else {
            ends[at] = i;
        }
    }
    let mut out = Vec::new();
    let mut i = ends.last().copied().unwrap_or(NONE);
    while i != NONE {
        out.push(pairs[i]);
        i = back[i];
    }
    out.reverse();
    out
}

type Gap = ((usize, usize), (usize, usize));

/// Matches letter by letter when the two rests are mostly the same.
fn settle(a: &[char], b: &[char], ((a0, a1), (b0, b1)): Gap, m: &mut Matches) {
    let (n, w) = (a1 - a0, b1 - b0);
    if n == 0 || w == 0 || n.saturating_mul(w) > CELLS {
        return;
    }
    // Longest common subsequence of the rests, from the end.
    let mut best = vec![0u32; (n + 1) * (w + 1)];
    let at = |i: usize, j: usize| i * (w + 1) + j;
    for i in (0..n).rev() {
        for j in (0..w).rev() {
            best[at(i, j)] = if a[a0 + i] == b[b0 + j] {
                best[at(i + 1, j + 1)] + 1
            } else {
                best[at(i + 1, j)].max(best[at(i, j + 1)])
            };
        }
    }
    if (best[0] as f32) < SAME_SHARE * n.max(w) as f32 {
        return;
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < w {
        if a[a0 + i] == b[b0 + j] {
            m.pair(a0 + i, b0 + j);
            i += 1;
            j += 1;
        } else if best[at(i + 1, j)] >= best[at(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

fn in_order(a: &[char], b: &[char], m: &mut Matches) {
    let mut todo: Vec<(Gap, usize)> = vec![(((0, a.len()), (0, b.len())), 0)];
    while let Some((((mut a0, mut a1), (mut b0, mut b1)), level)) = todo.pop() {
        while a0 < a1 && b0 < b1 && a[a0] == b[b0] {
            m.pair(a0, b0);
            a0 += 1;
            b0 += 1;
        }
        while a0 < a1 && b0 < b1 && a[a1 - 1] == b[b1 - 1] {
            a1 -= 1;
            b1 -= 1;
            m.pair(a1, b1);
        }
        if a0 == a1 || b0 == b1 {
            continue;
        }
        let (short, long) = ((a1 - a0).min(b1 - b0), (a1 - a0).max(b1 - b0));
        let alike = long <= 4 * short;
        let Some(&k) = ANCHORS.get(level).filter(|k| alike || **k >= SURE) else {
            settle(a, b, ((a0, a1), (b0, b1)), m);
            continue;
        };
        let (ga, gb) = (single(&groups(a, a0, a1, k)), single(&groups(b, b0, b1, k)));
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        let mut j = 0;
        for (h, i) in ga {
            while gb.get(j).is_some_and(|g| g.0 < h) {
                j += 1;
            }
            if let Some(g) = gb
                .get(j)
                .filter(|g| g.0 == h && a[i..i + k] == b[g.1..g.1 + k])
            {
                pairs.push((i, g.1));
            }
        }
        pairs.sort_unstable();
        let (mut ea, mut eb) = (a0, b0);
        let mut any = false;
        for (i, j) in rising(&pairs) {
            if i < ea || j < eb {
                // Inside the last match, or overlapping its end on one side.
                continue;
            }
            let n = a[i..a1]
                .iter()
                .zip(&b[j..b1])
                .take_while(|(x, y)| x == y)
                .count();
            (0..n).for_each(|x| m.pair(i + x, j + x));
            todo.push((((ea, i), (eb, j)), level));
            (ea, eb) = (i + n, j + n);
            any = true;
        }
        todo.push((((ea, a1), (eb, b1)), if any { level } else { level + 1 }));
    }
}

/// Free stretches of `a` without the places in `skip`.
pub(super) fn open_a(m: &Matches, skip: &[bool]) -> Vec<(usize, usize)> {
    let taken: Vec<usize> = m
        .of_a
        .iter()
        .zip(skip)
        .map(|(p, s)| if *s { 0 } else { *p })
        .collect();
    Matches::free_runs(&taken)
}

/// Finds stretches of `a` that are still free (and not in `skip`) at free places of `b`; the
/// place right after the last match first, else the longest match. Returns their ranges in `a`.
pub(super) fn moved(a: &[char], b: &[char], m: &mut Matches, skip: &[bool]) -> Vec<(usize, usize)> {
    let mut index: Vec<(u64, usize)> = Vec::new();
    for (from, to) in m.free_b() {
        index.extend(groups(b, from, to, MOVED));
    }
    index.sort_unstable();
    let free = |m: &Matches, i: usize| m.of_a[i] == NONE && !skip[i];
    let run = |m: &Matches, i: usize, j: usize| {
        (0..)
            .take_while(|&x| {
                i + x < a.len()
                    && j + x < b.len()
                    && free(m, i + x)
                    && m.of_b[j + x] == NONE
                    && a[i + x] == b[j + x]
            })
            .count()
    };
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut next = NONE;
    let mut i = 0;
    while i < a.len() {
        if !free(m, i) {
            i += 1;
            continue;
        }
        let end = (i..a.len()).find(|&x| !free(m, x)).unwrap_or(a.len());
        let follow = if next == NONE { 0 } else { run(m, i, next) };
        let mut best = (follow, next);
        let whole = end - i;
        if follow < whole.min(MOVED) && whole >= MOVED {
            best = (0, NONE);
            if let Some(&(h, _)) = groups(a, i, i + MOVED, MOVED).first() {
                let from = index.partition_point(|g| g.0 < h);
                for g in index[from..].iter().take_while(|g| g.0 == h) {
                    let n = run(m, i, g.1);
                    if n > best.0 {
                        best = (n, g.1);
                    }
                }
            }
        }
        if best.0 >= whole.min(MOVED) && best.0 > 0 {
            (0..best.0).for_each(|x| m.pair(i + x, best.1 + x));
            out.push((i, i + best.0));
            next = best.1 + best.0;
            i += best.0;
        } else {
            i += 1;
        }
    }
    close_seams(a, b, m, skip);
    // Short leftovers that are the whole of a free stretch on both sides.
    for (from, to) in open_a(m, skip) {
        if to - from >= MOVED {
            continue;
        }
        let hit = m
            .free_b()
            .into_iter()
            .find(|(x, y)| b[*x..*y] == a[from..to]);
        if let Some((x, _)) = hit {
            (0..to - from).for_each(|n| m.pair(from + n, x + n));
            out.push((from, to));
        }
    }
    out.sort_unstable();
    out
}

/// Matched runs shorter than this between long differences are chance.
const CHANCE: usize = 6;

/// Undoes chance matches, then lets the matches beside them grow into the room.
fn drop_chance(a: &[char], b: &[char], m: &mut Matches) {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in 0..a.len() {
        let Some(j) = m.b_of(i) else {
            continue;
        };
        match runs.last_mut() {
            Some((s, n)) if *s + *n == i && m.of_a[*s] + *n == j => *n += 1,
            _ => runs.push((i, 1)),
        }
    }
    let ends = |r: Option<&(usize, usize)>| r.map_or((0, 0), |(s, n)| (s + n, m.of_a[*s] + n));
    let mut chance = Vec::new();
    for (x, &(s, n)) in runs.iter().enumerate() {
        let j = m.of_a[s];
        let (pa, pb) = ends(x.checked_sub(1).and_then(|p| runs.get(p)));
        let (na, nb) = runs
            .get(x + 1)
            .map_or((a.len(), b.len()), |r| (r.0, m.of_a[r.0]));
        let before = (s - pa).max(j.saturating_sub(pb));
        let after = (na - s - n).max(nb.saturating_sub(j + n));
        if n < CHANCE
            && before.max(after) > 3 * n
            && before + after > MOVED
            && (before > 0 || s == 0)
            && (after > 0 || na == a.len())
        {
            chance.push((s, n));
        }
    }
    for (s, n) in chance {
        for i in s..s + n {
            let j = std::mem::replace(&mut m.of_a[i], NONE);
            m.of_b[j] = NONE;
        }
    }
    for (i, c) in a.iter().enumerate().skip(1) {
        if let (NONE, Some(j)) = (m.of_a[i], m.b_of(i - 1)) {
            if j + 1 < b.len() && m.of_b[j + 1] == NONE && *c == b[j + 1] {
                m.pair(i, j + 1);
            }
        }
    }
    for i in (1..a.len()).rev() {
        if let (NONE, Some(j)) = (m.of_a[i - 1], m.b_of(i)) {
            if j > 0 && m.of_b[j - 1] == NONE && a[i - 1] == b[j - 1] {
                m.pair(i - 1, j - 1);
            }
        }
    }
}

/// Where two stretches meet in one text only, the letters at the seam can be counted to
/// either side, which leaves the same few letters free on both sides. Gives them back.
fn close_seams(a: &[char], b: &[char], m: &mut Matches, skip: &[bool]) {
    let free_b = m.free_b();
    for (p, q) in open_a(m, skip) {
        let n = q - p;
        if n >= MOVED {
            continue;
        }
        for &(x, y) in free_b
            .iter()
            .filter(|(x, y)| y - x == n && b[*x..*y] == a[p..q])
        {
            if m.of_b[x] != NONE {
                continue;
            }
            // The place in `b` this stretch belongs to by its neighbours, now taken by another.
            let before = m.b_of(q).and_then(|j| j.checked_sub(n));
            let after = p.checked_sub(1).and_then(|i| m.b_of(i)).map(|j| j + 1);
            let seam = [before, after].into_iter().flatten().find_map(|t| {
                let s = *m.of_b.get(t)?;
                let fits = t + n <= b.len()
                    && s != NONE
                    && b[t..t + n] == a[p..q]
                    && (0..n).all(|k| m.of_b[t + k] == s + k)
                    && (m.b_of(s + n) == Some(y)
                        || (s > 0 && x > 0 && m.b_of(s - 1) == Some(x - 1)));
                fits.then_some((t, s))
            });
            if let Some((t, s)) = seam {
                for k in 0..n {
                    m.pair(s + k, x + k);
                    m.pair(p + k, t + k);
                }
                break;
            }
        }
    }
}

pub(super) fn align(a: &[char], b: &[char]) -> Matches {
    let mut m = Matches {
        of_a: vec![NONE; a.len()],
        of_b: vec![NONE; b.len()],
    };
    in_order(a, b, &mut m);
    drop_chance(a, b, &mut m);
    m
}
