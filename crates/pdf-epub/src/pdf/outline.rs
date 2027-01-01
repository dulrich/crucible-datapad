//! The document outline and its destinations.

use super::text::doc_string;
use crate::OutlineEntry;
use hayro_syntax::object::{Array, Dict, Name, Object, String as PdfString};
use hayro_syntax::Pdf;
use kurbo::{Affine, Point};
use std::collections::{HashMap, HashSet};

const MAX_LEVEL: u8 = 32;
const MAX_ENTRIES: usize = 5000;
const MAX_TREE_DEPTH: u32 = 32;
const MAX_TREE_NODES: usize = 20_000;

struct Reader<'a> {
    catalog: Dict<'a>,
    pages: HashMap<(u32, i32), usize>,
    /// Per page: page-space transform and the left edge of the visible page.
    transforms: &'a [(Affine, f64)],
    names: Option<HashMap<Vec<u8>, Object<'a>>>,
}

/// Depth-first entries and whether a bound cut them; `transforms` is one entry per page.
pub(super) fn read<'a>(pdf: &'a Pdf, transforms: &'a [(Affine, f64)]) -> (Vec<OutlineEntry>, bool) {
    let xref = pdf.xref();
    let Some(catalog) = xref.get::<Dict<'a>>(xref.root_id()) else {
        return (Vec::new(), false);
    };
    let Some(first) = catalog
        .get::<Dict<'a>>("Outlines")
        .and_then(|o| o.get::<Dict<'a>>("First"))
    else {
        return (Vec::new(), false);
    };
    let pages = pdf
        .pages()
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            p.raw()
                .obj_id()
                .map(|id| ((id.obj_number, id.gen_number), i))
        })
        .collect();
    let mut reader = Reader {
        catalog,
        pages,
        transforms,
        names: None,
    };

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut cut = false;
    let mut todo = vec![(first, 0u8)];
    while let Some((node, level)) = todo.pop() {
        let new = node
            .obj_id()
            .is_none_or(|id| seen.insert((id.obj_number, id.gen_number)));
        if !new || out.len() >= MAX_ENTRIES {
            cut = true;
            continue;
        }
        let title = node
            .get::<PdfString<'a>>("Title")
            .map(|s| doc_string(s.as_bytes()))
            .unwrap_or_default();
        let title = title
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<std::string::String>()
            .trim()
            .to_string();
        let (page, y) = reader.target(&node);
        out.push(OutlineEntry {
            title,
            level,
            page,
            y,
        });
        // A reference that gives no dictionary is a loop (hayro does not follow one back to
        // an ancestor) or a lost object: either way entries are missing.
        let mut link = |key: &str| {
            let dict = node.get::<Dict<'a>>(key);
            cut |= dict.is_none() && node.get_ref(key).is_some();
            dict
        };
        let (next, child) = (link("Next"), link("First"));
        // The next sibling goes under the children on the stack.
        if let Some(next) = next {
            todo.push((next, level));
        }
        if let Some(child) = child {
            if level < MAX_LEVEL {
                todo.push((child, level + 1));
            } else {
                cut = true;
            }
        }
    }
    (out, cut)
}

impl<'a> Reader<'a> {
    fn target(&mut self, node: &Dict<'a>) -> (Option<usize>, Option<f32>) {
        let dest = node.get::<Object<'a>>("Dest").or_else(|| {
            let action = node.get::<Dict<'a>>("A")?;
            (action.get::<Name<'_>>("S").as_deref() == Some(b"GoTo"))
                .then(|| action.get::<Object<'a>>("D"))
                .flatten()
        });
        let array = match dest {
            Some(Object::Array(a)) => Some(a),
            Some(Object::Name(n)) => self.named(n.as_ref()),
            Some(Object::String(s)) => self.named(s.as_bytes()),
            _ => None,
        };
        let Some(array) = array else {
            return (None, None);
        };
        let page = array
            .raw_iter()
            .next()
            .and_then(|r| r.as_obj_ref())
            .and_then(|r| self.pages.get(&(r.obj_number, r.gen_number)).copied());
        let Some(page) = page else {
            return (None, None);
        };
        (Some(page), self.height(&array, page))
    }

    /// `y` of an `XYZ` or `FitH` destination, in page coordinates.
    fn height(&self, array: &Array<'a>, page: usize) -> Option<f32> {
        let items: Vec<Object<'a>> = array.iter::<Object<'a>>().skip(1).take(3).collect();
        let number = |o: Option<&Object<'a>>| match o {
            Some(Object::Number(n)) => Some(n.as_f64()),
            _ => None,
        };
        let Some(Object::Name(kind)) = items.first() else {
            return None;
        };
        let &(transform, left) = self.transforms.get(page)?;
        let (x, top) = match kind.as_ref() {
            b"XYZ" => (number(items.get(1)).unwrap_or(left), number(items.get(2))?),
            b"FitH" => (left, number(items.get(1))?),
            _ => return None,
        };
        let y = (transform * Point::new(x, top)).y as f32;
        y.is_finite().then_some(y)
    }

    /// A named destination: the catalog's `Dests`, then the `Names`/`Dests` tree.
    fn named(&mut self, name: &[u8]) -> Option<Array<'a>> {
        let direct = self
            .catalog
            .get::<Dict<'a>>("Dests")
            .and_then(|d| d.get::<Object<'a>>(name));
        let value = match direct {
            Some(v) => v,
            None => {
                if self.names.is_none() {
                    self.names = Some(name_tree(&self.catalog));
                }
                self.names.as_ref()?.get(name)?.clone()
            }
        };
        match value {
            Object::Array(a) => Some(a),
            Object::Dict(d) => d.get::<Array<'a>>("D"),
            _ => None,
        }
    }
}

fn name_tree<'a>(catalog: &Dict<'a>) -> HashMap<Vec<u8>, Object<'a>> {
    let mut out = HashMap::new();
    let root = catalog
        .get::<Dict<'a>>("Names")
        .and_then(|n| n.get::<Dict<'a>>("Dests"));
    let mut todo: Vec<(Dict<'a>, u32)> = root.into_iter().map(|d| (d, 0)).collect();
    let mut seen = HashSet::new();
    let mut nodes = 0;
    while let Some((node, depth)) = todo.pop() {
        nodes += 1;
        let new = node
            .obj_id()
            .is_none_or(|id| seen.insert((id.obj_number, id.gen_number)));
        // A name that a bound cuts off stays unresolved, which its entry shows.
        if !new || nodes > MAX_TREE_NODES {
            continue;
        }
        if let Some(names) = node.get::<Array<'a>>("Names") {
            let mut items = names.iter::<Object<'a>>();
            while let (Some(key), Some(value)) = (items.next(), items.next()) {
                if let Object::String(key) = key {
                    out.entry(key.as_bytes().to_vec()).or_insert(value);
                }
            }
        }
        if depth < MAX_TREE_DEPTH {
            if let Some(kids) = node.get::<Array<'a>>("Kids") {
                todo.extend(kids.iter::<Dict<'a>>().map(|k| (k, depth + 1)));
            }
        }
    }
    out
}
