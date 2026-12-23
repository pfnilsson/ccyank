//! What the TUI shows for a text, as visible characters that remember where in the
//! source they came from.
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use std::ops::Range;

const ROMAN: [&str; 10] = ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x"];

/// Whitespace in front of a character.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Gap {
    None,
    Space,
    Newline,
    Blank,
}

pub struct Glyph {
    pub c: char,
    pub gap: Gap,
    /// Bytes of the source this character stands for.
    pub src: Range<usize>,
}

/// A construct whose markers are not shown, such as `**bold**`.
pub struct Element {
    pub glyphs: Range<usize>,
    pub src: Range<usize>,
    pub open: Range<usize>,
    pub close: Range<usize>,
    /// Tables and rows: also take the outer pipes when exactly the content is selected.
    pub table: bool,
}

pub struct Rendered {
    pub glyphs: Vec<Glyph>,
    pub elements: Vec<Element>,
    gap: Gap,
    /// Right behind a list marker, where a paragraph does not start a new line.
    marker: bool,
}

impl Rendered {
    fn new() -> Self {
        Rendered {
            glyphs: Vec::new(),
            elements: Vec::new(),
            gap: Gap::None,
            marker: false,
        }
    }

    /// The text exactly as it is: tool inputs, and selections themselves.
    pub fn literal(s: &str) -> Self {
        let mut r = Self::new();
        r.push_str(s, 0);
        r
    }

    fn space(&mut self, gap: Gap) {
        if self.marker {
            return;
        }
        self.gap = match (self.gap, gap) {
            (Gap::Newline | Gap::Blank, Gap::Newline) => Gap::Blank,
            (a, b) => a.max(b),
        };
    }

    fn push(&mut self, c: char, src: Range<usize>) {
        self.glyphs.push(Glyph {
            c,
            gap: self.gap,
            src,
        });
        self.gap = Gap::None;
        self.marker = false;
    }

    fn push_str(&mut self, s: &str, offset: usize) {
        for (i, c) in s.char_indices() {
            match c {
                '\n' => self.space(Gap::Newline),
                c if c.is_whitespace() => self.space(Gap::Space),
                c => self.push(c, offset + i..offset + i + c.len_utf8()),
            }
        }
    }

    /// Rendered markdown. Links are shown as `text (url)`, or as only `text` in
    /// terminals that support hyperlinks: `urls` picks which.
    pub fn markdown(raw: &str, urls: bool) -> Self {
        let mut r = Self::new();
        let mut open: Vec<usize> = Vec::new(); // unclosed elements
        let mut fresh = 0; // elements from here on have no content yet
        let mut last_end = 0; // end of the last content seen
        let mut link_urls = Vec::new();
        let mut lists: Vec<Option<u64>> = Vec::new();
        // strikethrough and task lists are left out: the TUI shows their markers
        for (event, src) in Parser::new_ext(raw, Options::ENABLE_TABLES).into_offset_iter() {
            if !matches!(event, Event::End(_)) {
                for e in &mut r.elements[fresh..] {
                    e.open.end = src.start;
                }
                fresh = r.elements.len();
            }
            match event {
                Event::Start(tag) => {
                    let inline = matches!(
                        tag,
                        Tag::Strong | Tag::Emphasis | Tag::Link { .. } | Tag::Image { .. }
                    );
                    let table = matches!(tag, Tag::Table(_) | Tag::TableHead | Tag::TableRow);
                    if matches!(tag, Tag::TableCell) {
                        r.space(Gap::Space);
                    } else if !inline {
                        r.space(Gap::Newline);
                    }
                    if inline || table || matches!(tag, Tag::CodeBlock(_)) {
                        let at = r.glyphs.len();
                        open.push(r.elements.len());
                        r.elements.push(Element {
                            glyphs: at..at,
                            src: src.clone(),
                            open: src.start..src.start,
                            close: src.end..src.end,
                            table,
                        });
                        last_end = src.start;
                    }
                    match tag {
                        Tag::List(first) => lists.push(first),
                        Tag::Item => r.item(raw, &src, &mut lists),
                        Tag::Link {
                            link_type,
                            dest_url,
                            ..
                        } => link_urls.push(
                            (urls && link_type == LinkType::Inline).then(|| dest_url.to_string()),
                        ),
                        _ => {}
                    }
                }
                Event::End(tag) => {
                    let inline = matches!(
                        tag,
                        TagEnd::Strong | TagEnd::Emphasis | TagEnd::Link | TagEnd::Image
                    );
                    let table = matches!(tag, TagEnd::Table | TagEnd::TableHead | TagEnd::TableRow);
                    if inline || table || tag == TagEnd::CodeBlock {
                        if let Some(i) = open.pop() {
                            let glyphs = r.glyphs.len();
                            let e = &mut r.elements[i];
                            e.glyphs.end = glyphs;
                            e.close.start = last_end.max(e.open.end).min(e.close.end);
                        }
                    }
                    if tag == TagEnd::Link {
                        if let Some(Some(url)) = link_urls.pop() {
                            r.url(raw, &url);
                        }
                    }
                    if matches!(tag, TagEnd::List(_)) {
                        lists.pop();
                    }
                    if !inline && tag != TagEnd::TableCell {
                        r.space(Gap::Newline);
                    }
                    fresh = r.elements.len();
                    last_end = src.end;
                }
                Event::Code(_) => {
                    let text = &raw[src.clone()];
                    let ticks = text.len() - text.trim_start_matches('`').len();
                    let inner = src.start + ticks..src.end - ticks;
                    let at = r.glyphs.len();
                    r.push_str(&raw[inner.clone()], inner.start);
                    r.elements.push(Element {
                        glyphs: at..r.glyphs.len(),
                        open: src.start..inner.start,
                        close: inner.end..src.end,
                        src: src.clone(),
                        table: false,
                    });
                    fresh = r.elements.len();
                    last_end = src.end;
                }
                Event::SoftBreak | Event::HardBreak => r.space(Gap::Newline),
                // from the source, since the TUI does not decode entities
                _ => {
                    r.push_str(&raw[src.clone()], src.start);
                    last_end = src.end;
                }
            }
        }
        r
    }

    /// Is any of `hit` in a table?
    pub fn has_table(&self, hit: &Range<usize>) -> bool {
        self.elements
            .iter()
            .any(|e| e.table && e.glyphs.start < hit.end && hit.start < e.glyphs.end)
    }

    /// A list marker the way the TUI draws it: `-`, `1.`, `a.` one level down, `i.` below that.
    fn item(&mut self, raw: &str, src: &Range<usize>, lists: &mut [Option<u64>]) {
        let depth = lists.len();
        let marker = match lists.last_mut() {
            Some(Some(n)) => {
                let number = *n;
                *n += 1;
                let index = usize::try_from(number).ok().and_then(|i| i.checked_sub(1));
                let label = match (depth, index) {
                    (2, Some(i)) => ('a'..='z').nth(i).map(String::from),
                    (3, Some(i)) => ROMAN.get(i).map(|&numeral| numeral.into()),
                    _ => None,
                };
                // past the last letter or numeral, use the plain number
                format!("{}.", label.unwrap_or_else(|| number.to_string()))
            }
            _ => "-".into(),
        };
        let text = &raw[src.clone()];
        let start = src.start + text.len() - text.trim_start().len();
        let len = raw[start..src.end]
            .find(char::is_whitespace)
            .unwrap_or(src.end - start);
        for c in marker.chars() {
            self.push(c, start..start + len);
        }
        self.space(Gap::Space);
        self.marker = true;
    }

    /// The ` (url)` after a link that was just closed.
    fn url(&mut self, raw: &str, url: &str) {
        let Some(link) = self
            .elements
            .iter_mut()
            .rev()
            .find(|e| raw[e.src.clone()].starts_with('['))
        else {
            return;
        };
        let from = link.close.start;
        let Some(at) = raw[from..link.src.end]
            .find(&format!("({url}"))
            .map(|i| from + i)
        else {
            return;
        };
        if url.is_empty() || raw[link.glyphs_src(&self.glyphs)].trim() == url {
            return;
        }
        link.close.end = at; // the url is visible, only the brackets are markers
        let end = link.src.end;
        self.space(Gap::Space);
        self.push_str(&raw[at..at + 1 + url.len()], at);
        self.push(')', end - 1..end);
    }
}

impl Element {
    fn glyphs_src(&self, all: &[Glyph]) -> Range<usize> {
        match all.get(self.glyphs.clone()) {
            Some([first, .., last]) => first.src.start..last.src.end,
            Some([only]) => only.src.clone(),
            _ => self.src.start..self.src.start,
        }
    }
}
