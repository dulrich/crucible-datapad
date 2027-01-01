//! A minimal PDF builder for the reader tests.

/// Helvetica with WinAnsi encoding, not embedded.
pub const HELV: &str = "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>";

/// Objects 1 and 2 are the catalog and the page tree.
#[derive(Default)]
pub struct PdfBuilder {
    objs: Vec<Vec<u8>>,
    pages: Vec<u32>,
    /// Extra catalog entries.
    pub catalog: String,
    /// Extra trailer entries.
    pub trailer: String,
}

impl PdfBuilder {
    pub fn new() -> Self {
        PdfBuilder {
            objs: vec![Vec::new(), Vec::new()],
            ..PdfBuilder::default()
        }
    }

    /// The object number the next `add` returns.
    pub fn next(&self) -> u32 {
        self.objs.len() as u32 + 1
    }

    pub fn add(&mut self, body: &str) -> u32 {
        self.objs.push(body.as_bytes().to_vec());
        self.objs.len() as u32
    }

    /// A stream object; `dict` holds the entries besides `Length`.
    pub fn stream(&mut self, dict: &str, data: &[u8]) -> u32 {
        let mut body = format!("<<{dict}/Length {}>>stream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.objs.push(body);
        self.objs.len() as u32
    }

    /// A 612 x 792 page (unless `extra` overrides the box); returns its object number.
    pub fn page(&mut self, resources: &str, content: &[u8], extra: &str) -> u32 {
        let contents = self.stream("", content);
        let media = if extra.contains("/MediaBox") {
            ""
        } else {
            "/MediaBox[0 0 612 792]"
        };
        let n = self.add(&format!(
            "<</Type/Page/Parent 2 0 R{media}/Contents {contents} 0 R/Resources<<{resources}>>{extra}>>"
        ));
        self.pages.push(n);
        n
    }

    pub fn build(mut self) -> Vec<u8> {
        self.objs[0] = format!("<</Type/Catalog/Pages 2 0 R{}>>", self.catalog).into_bytes();
        let kids: Vec<String> = self.pages.iter().map(|p| format!("{p} 0 R")).collect();
        self.objs[1] = format!(
            "<</Type/Pages/Kids[{}]/Count {}>>",
            kids.join(" "),
            kids.len()
        )
        .into_bytes();
        let mut out = b"%PDF-1.5\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in self.objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n", i + 1).into_bytes());
            out.extend(o);
            out.extend(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", self.objs.len() + 1).into_bytes());
        for o in offsets {
            out.extend(format!("{o:010} 00000 n \n").into_bytes());
        }
        out.extend(
            format!(
                "trailer\n<</Size {}/Root 1 0 R{}>>\nstartxref\n{xref}\n%%EOF\n",
                self.objs.len() + 1,
                self.trailer
            )
            .into_bytes(),
        );
        out
    }
}

/// One page with one font named `F1`.
pub fn one_font(font: &str, content: &[u8]) -> Vec<u8> {
    let mut b = PdfBuilder::new();
    let f = b.add(font);
    b.page(&format!("/Font<</F1 {f} 0 R>>"), content, "");
    b.build()
}
