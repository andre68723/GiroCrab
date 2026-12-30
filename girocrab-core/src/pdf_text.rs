//! Text of PDFs whose fonts show glyph numbers instead of characters (Type0/Identity-H). Their
//! `/ToUnicode` map says which character a number stands for; [`crate::documents::extract_pdf_text`]
//! does not read it and returns noise for such files.
//!
//! Follows the page tree, so pages and their parts come in reading order as the file draws them.
//! PDFs are untrusted input: a broken or hostile one yields less text, never an endless loop.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::LazyLock;

use regex::bytes::Regex;

/// Bytes all streams of one file may inflate to, with the character maps built from them, and one
/// stream.
const MAX_INFLATED: usize = 32 * 1024 * 1024;
const MAX_STREAM: usize = 8 * 1024 * 1024;
const MAX_TEXT: usize = 1024 * 1024;
/// Bytes of the text one character code may stand for (UTF-16, the limit of the PDF format).
const MAX_CODE_TEXT: usize = 512;
/// What an entry of a character map takes besides its text, roughly.
const MAP_ENTRY: usize = 48;
const MAX_OBJECTS: usize = 50_000;
const MAX_PAGES: usize = 200;
/// Nesting of the page tree and of forms drawn inside forms.
const MAX_DEPTH: usize = 8;
/// Streams drawn in one file, pages and forms together.
const MAX_DRAWN: usize = 2_000;
/// A gap in a line (thousandths of the font size) that stands for a space.
const SPACE_GAP: f64 = -200.0;

/// The text of `bytes`, one line per positioned piece. Empty when it is no readable PDF; a glyph
/// without a known character is U+FFFD.
pub(crate) fn extract(bytes: &[u8]) -> String {
    let mut pdf = Pdf::read(bytes);
    let mut out = String::new();
    for (contents, resources) in pdf.pages() {
        pdf.draw(&contents, &resources, 0, &mut out);
        out.push('\n');
    }
    out
}

#[derive(Default)]
struct Object {
    /// The object without its stream.
    head: Vec<u8>,
    stream: Option<Range<usize>>,
}

struct Pdf<'a> {
    bytes: &'a [u8],
    objects: HashMap<u32, Object>,
    fonts: HashMap<u32, Rc<Font>>,
    /// The font without a map, shared by all that have none.
    plain: Rc<Font>,
    budget: usize,
    drawn: usize,
}

/// Character code to text.
struct Font {
    /// Bytes per code.
    width: usize,
    map: HashMap<u32, String>,
}

impl<'a> Pdf<'a> {
    fn read(bytes: &'a [u8]) -> Self {
        static OBJ: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(\d{1,8})\s+\d+\s+obj").unwrap());
        let mut pdf = Pdf {
            bytes,
            objects: HashMap::new(),
            fonts: HashMap::new(),
            plain: Rc::new(Font::plain()),
            budget: MAX_INFLATED,
            drawn: 0,
        };
        // the text of an encrypted file is not readable without its key
        if find(bytes, b"/Encrypt", 0).is_some() {
            return pdf;
        }
        let mut at = 0;
        while let Some(c) = OBJ.captures_at(bytes, at) {
            if pdf.objects.len() >= MAX_OBJECTS {
                break;
            }
            let start = c.get(0).unwrap().end();
            let end = skip_value(bytes, start);
            let mut object = Object {
                head: bytes[start..end].to_vec(),
                stream: None,
            };
            at = end.max(start);
            let next = skip_space(bytes, end);
            if bytes[next..].starts_with(b"stream") {
                let mut from = next + 6;
                if bytes.get(from) == Some(&b'\r') {
                    from += 1;
                }
                if bytes.get(from) == Some(&b'\n') {
                    from += 1;
                }
                let Some(to) = find(bytes, b"endstream", from) else {
                    break;
                };
                object.stream = Some(from..to);
                at = to;
            }
            if let Some(number) = number(&c[1]) {
                // a later one replaces it (the file was changed by appending)
                pdf.objects.insert(number, object);
            }
        }
        pdf.unpack();
        pdf
    }

    /// Adds the objects that are packed in object streams.
    fn unpack(&mut self) {
        let mut packed: Vec<u32> = self
            .objects
            .iter()
            .filter(|(_, o)| entry(&o.head, b"/Type").is_some_and(|t| t == b"/ObjStm"))
            .map(|(n, _)| *n)
            .collect();
        // the newest first: it has the current version of an object
        packed.sort_by_key(|n| {
            std::cmp::Reverse(self.objects[n].stream.as_ref().map_or(0, |s| s.start))
        });
        for n in packed {
            let head = &self.objects[&n].head;
            let first = entry(head, b"/First").and_then(number);
            let Some(first) = first.map(|f| f as usize) else {
                continue;
            };
            let data = self.stream(n);
            let Some(index) = data.get(..first) else {
                continue;
            };
            let index: Vec<u32> = index
                .split(u8::is_ascii_whitespace)
                .filter_map(number)
                .collect();
            for pair in index.as_chunks::<2>().0 {
                let start = first.saturating_add(pair[1] as usize);
                if start >= data.len() || self.objects.len() >= MAX_OBJECTS {
                    continue;
                }
                let head = data[start..skip_value(&data, start)].to_vec();
                self.objects
                    .entry(pair[0])
                    .or_insert(Object { head, stream: None });
            }
        }
    }

    /// The content of the stream of object `n`, empty when it has none or it is not readable.
    fn stream(&mut self, n: u32) -> Vec<u8> {
        let Some(object) = self.objects.get(&n) else {
            return Vec::new();
        };
        let Some(range) = object.stream.clone() else {
            return Vec::new();
        };
        let raw = &self.bytes[range];
        let data = match entry(&object.head, b"/Filter") {
            None => raw[..raw.len().min(MAX_STREAM).min(self.budget)].to_vec(),
            Some(f) if f == b"/FlateDecode" || f.trim_ascii_start() == b"[/FlateDecode]" => {
                let limit = MAX_STREAM.min(self.budget);
                match miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(raw, limit) {
                    Ok(data) => data,
                    // over the limit or broken: dropped, but the work counts
                    Err(e) => {
                        self.budget -= e.output.len().min(self.budget);
                        return Vec::new();
                    }
                }
            }
            Some(_) => return Vec::new(),
        };
        self.budget -= data.len().min(self.budget);
        data
    }

    /// `value` itself, or what it refers to.
    fn resolve(&self, value: &[u8]) -> Vec<u8> {
        match reference(value) {
            Some(n) => self.objects.get(&n).map_or(Vec::new(), |o| o.head.clone()),
            None => value.to_vec(),
        }
    }

    fn resolved(&self, dict: &[u8], key: &[u8]) -> Option<Vec<u8>> {
        entry(dict, key).map(|v| self.resolve(v))
    }

    /// Content streams and resources of each page, in order.
    fn pages(&self) -> Vec<(Vec<u32>, Vec<u8>)> {
        let mut catalogs: Vec<_> = self
            .objects
            .iter()
            .filter(|(_, o)| entry(&o.head, b"/Type").is_some_and(|t| t == b"/Catalog"))
            .collect();
        catalogs.sort_by_key(|(n, _)| **n);
        let root = catalogs
            .last()
            .and_then(|(_, o)| entry(&o.head, b"/Pages"))
            .and_then(reference);
        let mut out = Vec::new();
        if let Some(root) = root {
            self.walk(root, &[], 0, &mut out);
        }
        out
    }

    fn walk(&self, n: u32, inherited: &[u8], depth: usize, out: &mut Vec<(Vec<u32>, Vec<u8>)>) {
        let Some(node) = self.objects.get(&n).filter(|_| depth < MAX_DEPTH) else {
            return;
        };
        let resources = self
            .resolved(&node.head, b"/Resources")
            .unwrap_or(inherited.to_vec());
        if let Some(kids) = self.resolved(&node.head, b"/Kids") {
            for kid in references(&kids) {
                if out.len() >= MAX_PAGES {
                    return;
                }
                self.walk(kid, &resources, depth + 1, out);
            }
        } else if let Some(contents) = entry(&node.head, b"/Contents") {
            let list = match reference(contents) {
                // one stream, or a list kept as an object of its own
                Some(n) => match self.objects.get(&n) {
                    Some(o) if o.stream.is_none() => references(&o.head),
                    _ => vec![n],
                },
                None => references(contents),
            };
            out.push((list, resources));
        }
    }

    fn font(&mut self, n: u32) -> Rc<Font> {
        if let Some(font) = self.fonts.get(&n) {
            return font.clone();
        }
        let map = self
            .objects
            .get(&n)
            .and_then(|o| entry(&o.head, b"/ToUnicode"))
            .and_then(reference);
        let font = match map {
            Some(map) => {
                let data = self.stream(map);
                Rc::new(read_map(&data, &mut self.budget))
            }
            None => self.plain.clone(),
        };
        self.fonts.insert(n, font.clone());
        font
    }

    /// Appends the text the streams `contents` show.
    fn draw(&mut self, contents: &[u32], resources: &[u8], depth: usize, out: &mut String) {
        self.drawn += 1;
        if depth >= MAX_DEPTH || self.drawn > MAX_DRAWN {
            return;
        }
        let mut data = Vec::new();
        for &n in contents {
            data.extend(self.stream(n));
            data.push(b'\n');
        }
        let fonts = self.resolved(resources, b"/Font").unwrap_or_default();
        let forms = self.resolved(resources, b"/XObject").unwrap_or_default();
        let mut font = self.plain.clone();
        // operands of the next operator, as places in `data`
        let mut operands: Vec<Range<usize>> = Vec::new();
        let mut i = skip_space(&data, 0);
        while i < data.len() && out.len() < MAX_TEXT {
            let end = skip_value(&data, i);
            let token = &data[i..end];
            let operand = matches!(
                token[0],
                b'(' | b'<' | b'[' | b'/' | b'+' | b'-' | b'.' | b'0'..=b'9'
            );
            if operand {
                operands.push(i..end);
                i = skip_space(&data, end);
                continue;
            }
            let last = operands.last().map(|r| &data[r.clone()]);
            let mut next = end;
            match token {
                b"Tf" => {
                    let name = operands
                        .iter()
                        .map(|r| &data[r.clone()])
                        .find(|t| t[0] == b'/');
                    let n = name
                        .and_then(|name| entry(&fonts, name))
                        .and_then(reference);
                    font = match n {
                        Some(n) => self.font(n),
                        None => self.plain.clone(),
                    };
                }
                b"Tj" | b"TJ" => {
                    if let Some(shown) = last {
                        font.show(shown, out);
                    }
                }
                b"'" | b"\"" => {
                    out.push('\n');
                    if let Some(shown) = last {
                        font.show(shown, out);
                    }
                }
                b"Td" | b"TD" | b"Tm" | b"T*" | b"ET" => {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                b"Do" => {
                    let form = last
                        .and_then(|name| entry(&forms, name))
                        .and_then(reference);
                    if let Some(n) = form
                        && let Some(head) = self.objects.get(&n).map(|o| &o.head)
                        && entry(head, b"/Subtype").is_some_and(|t| t == b"/Form")
                    {
                        let own = self.resolved(head, b"/Resources");
                        let own = own.unwrap_or_else(|| resources.to_vec());
                        self.draw(&[n], &own, depth + 1, out);
                    }
                }
                // the bytes of a picture are no operators
                b"ID" => next = find(&data, b"EI", end).map_or(data.len(), |p| p + 2),
                _ => {}
            }
            operands.clear();
            i = skip_space(&data, next);
        }
    }
}

impl Font {
    /// A font without a map: one byte per character, Latin-1.
    fn plain() -> Self {
        Font {
            width: 1,
            map: (0..=255u8)
                .map(|b| (b.into(), char::from(b).to_string()))
                .collect(),
        }
    }

    /// `shown`: a string, or a list of strings and gaps.
    fn show(&self, shown: &[u8], out: &mut String) {
        if shown[0] != b'[' {
            return self.decode(shown, out);
        }
        let mut i = skip_space(shown, 1);
        while i < shown.len() && shown[i] != b']' {
            let end = skip_value(shown, i);
            let part = &shown[i..end];
            if matches!(part[0], b'(' | b'<') {
                self.decode(part, out);
            } else if std::str::from_utf8(part)
                .ok()
                .and_then(|n| n.parse::<f64>().ok())
                .is_some_and(|gap| gap < SPACE_GAP)
            {
                out.push(' ');
            }
            i = skip_space(shown, end);
        }
    }

    /// Adds what `code` stands for, `false` when `budget` is used up.
    fn insert(&mut self, code: u32, text: String, budget: &mut usize) -> bool {
        let Some(left) = budget.checked_sub(MAP_ENTRY + text.len()) else {
            *budget = 0;
            return false;
        };
        *budget = left;
        self.map.insert(code, text);
        true
    }

    fn decode(&self, string: &[u8], out: &mut String) {
        for code in string_bytes(string).chunks(self.width) {
            // one code may stand for many characters
            if out.len() >= MAX_TEXT {
                return;
            }
            match self.map.get(&big_endian(code)) {
                Some(text) => out.push_str(text),
                None => out.push('\u{fffd}'),
            }
        }
    }
}

/// Reads a `/ToUnicode` map. A range of a few bytes names up to 65536 codes, so what it becomes
/// counts against `budget`; the map ends where that is used up.
fn read_map(data: &[u8], budget: &mut usize) -> Font {
    static SPACE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"begincodespacerange\s*<([0-9A-Fa-f]+)>").unwrap());
    static BLOCK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s-u)beginbf(char|range)(.*?)endbf").unwrap());
    let width = SPACE.captures(data).map_or(2, |c| c[1].len().div_ceil(2));
    let mut font = Font {
        width: width.clamp(1, 4),
        map: HashMap::new(),
    };
    for block in BLOCK.captures_iter(data) {
        let body = &block[2];
        let mut values = Vec::new();
        let mut i = skip_space(body, 0);
        while i < body.len() {
            let end = skip_value(body, i);
            values.push(&body[i..end]);
            i = skip_space(body, end);
        }
        if &block[1] == b"char" {
            for pair in values.as_chunks::<2>().0 {
                if !font.insert(code(pair[0]), code_text(pair[1]), budget) {
                    return font;
                }
            }
            continue;
        }
        for range in values.as_chunks::<3>().0 {
            let (from, to) = (code(range[0]), code(range[1]));
            // codes have two bytes at most here, so a range has no more than that
            let to = to.min(from.saturating_add(0xffff));
            if range[2][0] == b'[' {
                let mut i = skip_space(range[2], 1);
                for c in from..=to {
                    if range[2].get(i).is_none_or(|b| *b == b']') {
                        break;
                    }
                    let end = skip_value(range[2], i);
                    if !font.insert(c, code_text(&range[2][i..end]), budget) {
                        return font;
                    }
                    i = skip_space(range[2], end);
                }
            } else {
                let base = code_text(range[2]);
                let Some(last) = base.chars().last() else {
                    continue;
                };
                let head = &base[..base.len() - last.len_utf8()];
                for c in from..=to {
                    if let Some(ch) = char::from_u32((last as u32).saturating_add(c - from))
                        && !font.insert(c, format!("{head}{ch}"), budget)
                    {
                        return font;
                    }
                }
            }
        }
    }
    font
}

fn code(string: &[u8]) -> u32 {
    big_endian(&string_bytes(string))
}

fn big_endian(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |n, b| (n << 8) | u32::from(*b))
}

/// The text a map gives for a code.
fn code_text(string: &[u8]) -> String {
    let bytes = string_bytes(string);
    let bytes = &bytes[..bytes.len().min(MAX_CODE_TEXT)];
    let units: Vec<u16> = bytes.chunks(2).map(|c| big_endian(c) as u16).collect();
    String::from_utf16_lossy(&units)
}

/// The bytes of a `(literal)` or `<hex>` string.
fn string_bytes(string: &[u8]) -> Vec<u8> {
    if string.first() == Some(&b'<') {
        let digits: Vec<u8> = string
            .iter()
            .filter_map(|b| char::from(*b).to_digit(16).map(|d| d as u8))
            .collect();
        return digits
            .chunks(2)
            .map(|p| (p[0] << 4) | p.get(1).unwrap_or(&0))
            .collect();
    }
    let inner = string.strip_prefix(b"(").unwrap_or(string);
    let inner = inner.strip_suffix(b")").unwrap_or(inner);
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        let b = inner[i];
        i += 1;
        if b != b'\\' {
            out.push(b);
            continue;
        }
        let Some(&escaped) = inner.get(i) else {
            break;
        };
        i += 1;
        match escaped {
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'b' => out.push(8),
            b'f' => out.push(12),
            // a line break in the source only
            b'\n' => {}
            b'\r' => i += usize::from(inner.get(i) == Some(&b'\n')),
            b'0'..=b'7' => {
                let mut n = u32::from(escaped - b'0');
                for _ in 0..2 {
                    match inner.get(i) {
                        Some(d @ b'0'..=b'7') => n = n * 8 + u32::from(d - b'0'),
                        _ => break,
                    }
                    i += 1;
                }
                out.push(n as u8);
            }
            other => out.push(other),
        }
    }
    out
}

// ---------------------------------------------------------------- syntax

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let rest = hay.get(from..)?;
    rest.windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// The first place from `i` on that is neither white space nor in a comment.
fn skip_space(b: &[u8], mut i: usize) -> usize {
    while i < b.len() {
        match b[i] {
            0 | 9 | 10 | 12 | 13 | 32 => i += 1,
            b'%' => {
                while i < b.len() && !matches!(b[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            _ => break,
        }
    }
    i.min(b.len())
}

/// The end of the value, name or operator at `i` (after white space); past `i` unless at the end.
fn skip_value(b: &[u8], i: usize) -> usize {
    let mut i = skip_space(b, i);
    let mut depth = 0usize;
    loop {
        i = skip_space(b, i);
        let Some(&c) = b.get(i) else {
            return b.len();
        };
        match c {
            b'(' => i = skip_literal(b, i),
            b'<' if b.get(i + 1) == Some(&b'<') => {
                depth += 1;
                i += 2;
            }
            b'<' => i = find(b, b">", i).map_or(b.len(), |p| p + 1),
            b'>' if b.get(i + 1) == Some(&b'>') => {
                depth = depth.saturating_sub(1);
                i += 2;
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ => {
                i += 1;
                while i < b.len() && !is_delimiter(b[i]) {
                    i += 1;
                }
            }
        }
        if depth == 0 {
            return i;
        }
    }
}

fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        0 | 9 | 10 | 12 | 13 | 32 | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'/' | b'%'
    )
}

fn skip_literal(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// The value of `key` in the dictionary `dict`, not in one inside it. A reference comes whole.
fn entry<'d>(dict: &'d [u8], key: &[u8]) -> Option<&'d [u8]> {
    let mut i = skip_space(dict, 0);
    if !dict.get(i..)?.starts_with(b"<<") {
        return None;
    }
    i += 2;
    loop {
        i = skip_space(dict, i);
        if i >= dict.len() || dict[i] == b'>' {
            return None;
        }
        let name_end = skip_value(dict, i);
        let start = skip_space(dict, name_end);
        let mut end = skip_value(dict, start);
        // `12 0 R`
        let second = skip_value(dict, end);
        let third = skip_value(dict, second);
        if reference(&dict[start..third]).is_some() {
            end = third;
        }
        if &dict[i..name_end] == key {
            return Some(&dict[start..end]);
        }
        i = end;
    }
}

fn number(b: &[u8]) -> Option<u32> {
    std::str::from_utf8(b).ok()?.trim().parse().ok()
}

fn reference(value: &[u8]) -> Option<u32> {
    let mut parts = value
        .split(u8::is_ascii_whitespace)
        .filter(|p| !p.is_empty());
    let n = number(parts.next()?)?;
    number(parts.next()?)?;
    (parts.next() == Some(b"R") && parts.next().is_none()).then_some(n)
}

/// All references in a list.
fn references(list: &[u8]) -> Vec<u32> {
    static REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\s+\d+\s+R\b").unwrap());
    REF.captures_iter(list)
        .filter_map(|c| number(&c[1]))
        .collect()
}

/// A PDF as the banks' print services make them: glyph numbers, a `/ToUnicode` map and the
/// objects packed in an object stream. Each item of `lines` is positioned on its own.
#[cfg(test)]
pub(crate) fn glyph_pdf(lines: &[&str]) -> Vec<u8> {
    let deflate = |data: &[u8]| miniz_oxide::deflate::compress_to_vec_zlib(data, 6);
    // glyph number = code point + 700, so nothing is readable without the map
    let glyphs = |s: &str| -> String {
        s.encode_utf16()
            .map(|u| format!("{:04X}", u + 700))
            .collect()
    };
    let content: String = lines
        .iter()
        .map(|l| format!("BT /F1 9 Tf 1 0 0 1 50 700 Tm <{}> Tj ET\n", glyphs(l)))
        .collect();
    let map = format!(
        "1 begincodespacerange <0000> <FFFF> endcodespacerange \
         1 beginbfrange <{:04X}> <{:04X}> <0020> endbfrange",
        0x20 + 700,
        0xff + 700
    );
    let packed = [
        (1, "<</Type/Catalog/Pages 2 0 R>>"),
        (2, "<</Type/Pages/Count 1/Kids[3 0 R]>>"),
        (
            3,
            "<</Type/Page/Parent 2 0 R/Contents 6 0 R/Resources<</XObject<</X1 7 0 R>>>>>>",
        ),
        (4, "<</Font<</F1 5 0 R>>>>"),
        (
            5,
            "<</Type/Font/Subtype/Type0/Encoding/Identity-H/ToUnicode 8 0 R>>",
        ),
    ];
    let (mut index, mut body) = (String::new(), String::new());
    for (n, object) in packed {
        index.push_str(&format!("{n} {} ", body.len()));
        body.push_str(object);
        body.push(' ');
    }
    let mut out = b"%PDF-1.6\n".to_vec();
    let mut stream = |n: u32, dict: &str, data: &[u8]| {
        let data = deflate(data);
        let len = data.len();
        out.extend(
            format!("{n} 0 obj\n<<{dict}/Filter/FlateDecode/Length {len}>>\nstream\n").bytes(),
        );
        out.extend(data);
        out.extend(b"\nendstream\nendobj\n");
    };
    let dict = format!("/Type/ObjStm/N {}/First {}", packed.len(), index.len());
    stream(9, &dict, format!("{index}{body}").as_bytes());
    stream(6, "", b"q /X1 Do Q");
    stream(
        7,
        "/Type/XObject/Subtype/Form/Resources 4 0 R",
        content.as_bytes(),
    );
    stream(8, "", map.as_bytes());
    out.extend(b"%%EOF");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_numbers_become_text_in_order() {
        let pdf = glyph_pdf(&["Stück 1,5", "Ausmachender Betrag"]);
        assert!(!crate::documents::extract_pdf_text(&pdf).contains("Betrag"));
        let text = extract(&pdf);
        let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines, ["Stück 1,5", "Ausmachender Betrag"]);
    }

    /// A page whose single content stream is `content`, with one plain font.
    fn page(content: &str, resources: &str) -> Vec<u8> {
        format!(
            "%PDF-1.4\n1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
             2 0 obj <</Type/Pages/Kids[3 0 R]>> endobj\n\
             3 0 obj <</Type/Page/Contents 4 0 R/Resources<<{resources}>>>> endobj\n\
             4 0 obj <</Subtype/Form/Length 1>> stream\n{content}\nendstream endobj\n"
        )
        .into_bytes()
    }

    #[test]
    fn strings_gaps_and_escapes_are_read() {
        let pdf = page(
            r"BT [(Kurs)-20(wert)-300(1,00)] TJ T* (\(a\051 \\) Tj ET",
            "",
        );
        assert_eq!(extract(&pdf).trim(), "Kurswert 1,00\n(a) \\");
    }

    #[test]
    fn broken_and_hostile_files_end() {
        for bytes in [
            &b""[..],
            b"%PDF-1.4",
            b"1 0 obj <</Type/Catalog/Pages 1 0 R/Kids[1 0 R 1 0 R 1 0 R]>>",
            b"1 0 obj << /Type /Catalog /Pages",
            b"1 0 obj <</Type/ObjStm/First 99999999/N 5>> stream\nx\nendstream",
        ] {
            assert_eq!(extract(bytes).trim(), "");
        }
        // a form that draws itself twice
        let text = extract(&page("(x) Tj /A Do /A Do", "/XObject<</A 4 0 R>>"));
        assert!(text.contains('x') && text.len() < 10_000);
        let whole = glyph_pdf(&["Text"]);
        for end in 0..whole.len() {
            extract(&whole[..end]);
        }
    }

    #[test]
    fn a_map_that_grows_beyond_the_budget_ends() {
        // each range is a few bytes and names 65536 codes
        let ranges: String = (0..2_000u32)
            .map(|n| format!("<{n:04X}0000> <{n:04X}FFFF> <0041>\n"))
            .collect();
        let map = format!("begincodespacerange <00000000> beginbfrange {ranges} endbfrange");
        let mut budget = 1_000_000;
        let font = read_map(map.as_bytes(), &mut budget);
        assert_eq!(budget, 0);
        assert!(!font.map.is_empty() && font.map.len() <= 1_000_000 / MAP_ENTRY);

        // the text of one code is limited too, and what a page shows with it
        let long = format!(
            "begincodespacerange <00> beginbfchar <41> <{}> endbfchar",
            "0042".repeat(100_000)
        );
        let font = read_map(long.as_bytes(), &mut MAX_INFLATED.clone());
        assert_eq!(font.map[&0x41].len(), MAX_CODE_TEXT / 2);
        let mut out = String::new();
        font.show(format!("({})", "A".repeat(100_000)).as_bytes(), &mut out);
        assert!(out.len() < MAX_TEXT + MAX_CODE_TEXT);
    }

    #[test]
    fn an_encrypted_file_has_no_text() {
        let mut pdf = page("(geheim) Tj", "");
        assert!(extract(&pdf).contains("geheim"));
        pdf.extend(b"trailer <</Encrypt 9 0 R>>");
        assert_eq!(extract(&pdf), "");
    }
}
