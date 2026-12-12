//! Makes HTML acceptable to an XML parser, on the fly.
//!
//! Port of `Html5Normalizer.cpp` of the C++ firmware, byte for byte in behaviour:
//!
//! - void elements are self-closed: `<img src="x">` becomes `<img src="x" />`, and their
//!   closing tags (`</br>`) are dropped;
//! - `<` inside a quoted attribute value becomes `&lt;`;
//! - bare attributes get a value: `defer` becomes `defer=""`;
//! - a `<` among the attributes closes the tag that was open;
//! - a missing space between attributes is inserted.
//!
//! The C++ code converts a file into another file; this one wraps a reader, so nothing is
//! written to the card. It keeps a few dozen bytes of state whatever the input.
//!
//! One addition: a run of text longer than [`TEXT_RUN_BYTES`] is cut by an empty comment
//! `<!---->`, at a character boundary outside any entity reference. Expat hands such text to
//! the C++ parser in pieces; the XML reader used here collects a run of text whole, and would
//! need memory for a paragraph of any length. The comment produces no text, and the parser
//! keeps a word that spans the cut.

use std::io::{self, Read};

const VOID_ELEMENTS: [&[u8]; 14] = [
    b"img", b"br", b"hr", b"input", b"meta", b"link", b"area", b"base", b"col", b"embed", b"param", b"source",
    b"track", b"wbr",
];
/// Longer tag names are cut to this length for the void-element check; none of those is longer.
const MAX_TAG_NAME_LENGTH: usize = 8;
/// A bare attribute name is cut to this length.
const MAX_ATTR_NAME_LENGTH: usize = 32;
/// White space kept between the name of a closing tag and its `>`.
const MAX_CLOSING_TAG_SPACE: usize = 8;
const READ_SIZE: usize = 1024;
/// Text between tags is cut after this many bytes.
pub const TEXT_RUN_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Normal,
    InTagStart,
    InTagName,
    InTagAttrs,
    InQuote,
    InClosingTagName,
    InClosingTagRest,
}

fn is_void_element(name: &[u8]) -> bool {
    VOID_ELEMENTS.iter().any(|void| void.eq_ignore_ascii_case(name))
}

/// `isspace` of the C locale.
fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

fn is_name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b':'
}

fn is_attr_name_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn is_attr_name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b':' | b'.' | b'_')
}

/// The state machine: bytes in, bytes out.
struct Machine {
    state: State,
    tag_name: [u8; MAX_TAG_NAME_LENGTH],
    tag_name_len: usize,
    closing_tag_space: [u8; MAX_CLOSING_TAG_SPACE],
    closing_tag_space_len: usize,
    current_tag_is_void: bool,
    quote: u8,
    previous: u8,
    attr_name: [u8; MAX_ATTR_NAME_LENGTH],
    attr_name_len: usize,
    in_attr_name: bool,
    /// Bytes of text since the last tag or cut.
    text_run: usize,
    /// Inside `&...;` of the text: no cut there.
    in_reference: bool,
}

impl Machine {
    fn new() -> Self {
        Self {
            state: State::Normal,
            tag_name: [0; MAX_TAG_NAME_LENGTH],
            tag_name_len: 0,
            closing_tag_space: [0; MAX_CLOSING_TAG_SPACE],
            closing_tag_space_len: 0,
            current_tag_is_void: false,
            quote: 0,
            previous: 0,
            attr_name: [0; MAX_ATTR_NAME_LENGTH],
            attr_name_len: 0,
            in_attr_name: false,
            text_run: 0,
            in_reference: false,
        }
    }

    fn flush_bare_attr(&mut self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.attr_name[..self.attr_name_len]);
        out.extend_from_slice(b"=\"\"");
        self.attr_name_len = 0;
        self.in_attr_name = false;
    }

    fn flush_attr_name_raw(&mut self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.attr_name[..self.attr_name_len]);
        self.attr_name_len = 0;
        self.in_attr_name = false;
    }

    fn close_current_tag(&mut self, out: &mut Vec<u8>) {
        if self.current_tag_is_void && self.previous != b'/' {
            out.extend_from_slice(b" /");
        }
        out.push(b'>');
    }

    fn write_closing_tag_start(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"</");
        out.extend_from_slice(&self.tag_name[..self.tag_name_len]);
    }

    fn start_attrs(&mut self) {
        self.state = State::InTagAttrs;
        self.in_attr_name = false;
        self.attr_name_len = 0;
    }

    fn feed(&mut self, c: u8, out: &mut Vec<u8>) {
        match self.state {
            State::Normal => {
                if c == b'<' {
                    self.state = State::InTagStart;
                    self.tag_name_len = 0;
                    self.current_tag_is_void = false;
                    self.text_run = 0;
                    self.in_reference = false;
                } else {
                    // A cut goes before a character that starts, not inside one or a reference.
                    let starts_character = !(0x80..0xC0).contains(&c);
                    if self.text_run >= TEXT_RUN_BYTES && starts_character && !self.in_reference {
                        out.extend_from_slice(b"<!---->");
                        self.text_run = 0;
                    }
                    if c == b'&' {
                        self.in_reference = true;
                    } else if self.in_reference && !(c.is_ascii_alphanumeric() || c == b'#') {
                        self.in_reference = false;
                    }
                    self.text_run += 1;
                    out.push(c);
                }
            }
            State::InTagStart => {
                if c == b'/' {
                    self.state = State::InClosingTagName;
                    self.tag_name_len = 0;
                    self.closing_tag_space_len = 0;
                } else {
                    // Comments, declarations, processing instructions and stray `<` pass through.
                    self.state = State::Normal;
                    if c.is_ascii_alphabetic() {
                        self.state = State::InTagName;
                        self.tag_name[0] = c;
                        self.tag_name_len = 1;
                    }
                    out.extend_from_slice(&[b'<', c]);
                }
            }
            State::InTagName => {
                if is_name_char(c) {
                    if self.tag_name_len < MAX_TAG_NAME_LENGTH {
                        self.tag_name[self.tag_name_len] = c;
                        self.tag_name_len += 1;
                    }
                    out.push(c);
                } else {
                    self.current_tag_is_void = is_void_element(&self.tag_name[..self.tag_name_len]);
                    if c == b'>' {
                        self.close_current_tag(out);
                        self.state = State::Normal;
                    } else if is_space(c) || c == b'/' {
                        self.start_attrs();
                        out.push(c);
                    } else {
                        out.push(c);
                        self.state = State::Normal;
                    }
                }
            }
            State::InTagAttrs => {
                if c == b'"' || c == b'\'' {
                    if self.in_attr_name {
                        self.flush_bare_attr(out);
                    }
                    self.state = State::InQuote;
                    self.quote = c;
                    out.push(c);
                } else if c == b'=' {
                    if self.in_attr_name {
                        self.flush_attr_name_raw(out);
                    }
                    out.push(c);
                } else if c == b'>' {
                    if self.in_attr_name {
                        self.flush_bare_attr(out);
                    }
                    self.close_current_tag(out);
                    self.state = State::Normal;
                } else if c == b'<' {
                    if self.in_attr_name {
                        self.flush_bare_attr(out);
                    }
                    self.close_current_tag(out);
                    self.state = State::InTagStart;
                    self.tag_name_len = 0;
                    self.current_tag_is_void = false;
                } else if is_attr_name_start(c) && !self.in_attr_name {
                    if self.previous == b'"' || self.previous == b'\'' {
                        out.push(b' ');
                    }
                    self.in_attr_name = true;
                    self.attr_name[0] = c;
                    self.attr_name_len = 1;
                } else if self.in_attr_name && is_attr_name_char(c) {
                    if self.attr_name_len < MAX_ATTR_NAME_LENGTH {
                        self.attr_name[self.attr_name_len] = c;
                        self.attr_name_len += 1;
                    }
                } else if is_space(c) {
                    if self.in_attr_name {
                        self.flush_bare_attr(out);
                    }
                    out.push(c);
                } else {
                    if self.in_attr_name {
                        self.flush_attr_name_raw(out);
                    }
                    out.push(c);
                }
            }
            State::InQuote => {
                if c == self.quote {
                    self.start_attrs();
                    out.push(c);
                } else if c == b'<' {
                    out.extend_from_slice(b"&lt;");
                } else {
                    out.push(c);
                }
            }
            State::InClosingTagName => {
                if is_name_char(c) {
                    if self.tag_name_len < MAX_TAG_NAME_LENGTH {
                        self.tag_name[self.tag_name_len] = c;
                        self.tag_name_len += 1;
                    } else {
                        // Too long to be a void element: the rest passes through.
                        self.write_closing_tag_start(out);
                        out.push(c);
                        self.state = State::InClosingTagRest;
                    }
                } else if c == b'>' {
                    // The closing tag of a void element is dropped.
                    if !is_void_element(&self.tag_name[..self.tag_name_len]) {
                        self.write_closing_tag_start(out);
                        out.extend_from_slice(&self.closing_tag_space[..self.closing_tag_space_len]);
                        out.push(b'>');
                    }
                    self.state = State::Normal;
                } else if is_space(c) {
                    if self.closing_tag_space_len < MAX_CLOSING_TAG_SPACE {
                        self.closing_tag_space[self.closing_tag_space_len] = c;
                        self.closing_tag_space_len += 1;
                    }
                } else {
                    self.write_closing_tag_start(out);
                    out.push(c);
                    self.state = State::Normal;
                }
            }
            State::InClosingTagRest => {
                out.push(c);
                if c == b'>' {
                    self.state = State::Normal;
                }
            }
        }
        self.previous = c;
    }

    /// The end of the input: closes what was left open.
    fn finish(&mut self, out: &mut Vec<u8>) {
        match self.state {
            State::InTagAttrs | State::InTagName => {
                if self.in_attr_name {
                    self.flush_bare_attr(out);
                }
                self.close_current_tag(out);
            }
            State::InQuote => {
                out.push(self.quote);
                self.close_current_tag(out);
            }
            State::InTagStart => out.push(b'<'),
            State::InClosingTagName => {
                self.write_closing_tag_start(out);
                out.extend_from_slice(&self.closing_tag_space[..self.closing_tag_space_len]);
            }
            State::Normal | State::InClosingTagRest => {}
        }
        self.state = State::Normal;
    }
}

/// A reader that yields the normalized form of the HTML it reads.
pub struct Html5Normalizer<R> {
    inner: R,
    machine: Machine,
    /// Normalized bytes not yet handed out, from `position` on.
    pending: Vec<u8>,
    position: usize,
    finished: bool,
}

impl<R: Read> Html5Normalizer<R> {
    pub fn new(inner: R) -> Self {
        Self { inner, machine: Machine::new(), pending: Vec::new(), position: 0, finished: false }
    }

    pub fn get_ref(&self) -> &R {
        &self.inner
    }
}

impl<R: Read> Read for Html5Normalizer<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.position == self.pending.len() && !self.finished {
            self.pending.clear();
            self.position = 0;
            let mut chunk = [0u8; READ_SIZE];
            let read = self.inner.read(&mut chunk)?;
            if read == 0 {
                self.machine.finish(&mut self.pending);
                self.finished = true;
            }
            for byte in &chunk[..read] {
                self.machine.feed(*byte, &mut self.pending);
            }
        }
        let count = buffer.len().min(self.pending.len() - self.position);
        buffer[..count].copy_from_slice(&self.pending[self.position..self.position + count]);
        self.position += count;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalize_bytes(input: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        Html5Normalizer::new(input).read_to_end(&mut out).unwrap();
        out
    }

    fn normalize(input: &str) -> String {
        String::from_utf8(normalize_bytes(input.as_bytes())).unwrap()
    }

    // The cases of Html5NormalizerTest.cpp, in its order.
    #[test]
    fn void_elements_are_self_closed() {
        for (input, expected) in [
            ("<img src=\"x\">", "<img src=\"x\" />"),
            ("<br>", "<br />"),
            ("<hr>", "<hr />"),
            ("<img src=\"x\" />", "<img src=\"x\" />"),
            ("<meta charset=\"utf-8\">", "<meta charset=\"utf-8\" />"),
            ("<link rel=\"stylesheet\" href=\"s.css\">", "<link rel=\"stylesheet\" href=\"s.css\" />"),
            ("<input type=\"text\" value=\"hello\">", "<input type=\"text\" value=\"hello\" />"),
            ("text</br>more", "textmore"),
            ("text</img>more", "textmore"),
            ("<BR>", "<BR />"),
        ] {
            assert_eq!(normalize(input), expected, "{input}");
        }
    }

    #[test]
    fn other_elements_are_kept() {
        for input in ["<div class=\"x\">text</div>", "<p>hello</p>", "<a href=\"url\">link</a>"] {
            assert_eq!(normalize(input), input);
        }
    }

    #[test]
    fn angle_brackets_in_quoted_values_are_escaped() {
        for (input, expected) in [
            ("<div class=\"a<b\">text</div>", "<div class=\"a&lt;b\">text</div>"),
            ("<div class=\"a<b<c\">text</div>", "<div class=\"a&lt;b&lt;c\">text</div>"),
            ("<div class='a<b'>text</div>", "<div class='a&lt;b'>text</div>"),
            ("<div class=\"no angle\">text</div>", "<div class=\"no angle\">text</div>"),
        ] {
            assert_eq!(normalize(input), expected, "{input}");
        }
    }

    #[test]
    fn bare_attributes_get_a_value() {
        for (input, expected) in [
            ("<script defer></script>", "<script defer=\"\"></script>"),
            ("<script async defer></script>", "<script async=\"\" defer=\"\"></script>"),
            ("<input disabled type=\"text\">", "<input disabled=\"\" type=\"text\" />"),
            ("<div hidden>text</div>", "<div hidden=\"\">text</div>"),
            ("<input type=\"text\" disabled>", "<input type=\"text\" disabled=\"\" />"),
        ] {
            assert_eq!(normalize(input), expected, "{input}");
        }
    }

    #[test]
    fn an_angle_bracket_among_attributes_closes_the_tag() {
        assert_eq!(normalize("<div foo <p>text</p>"), "<div foo=\"\" ><p>text</p>");
        assert_eq!(normalize("<span x <em>text</em>"), "<span x=\"\" ><em>text</em>");
    }

    #[test]
    fn a_space_is_inserted_between_attributes() {
        assert_eq!(normalize("<div class=\"a\"id=\"b\">text</div>"), "<div class=\"a\" id=\"b\">text</div>");
        assert_eq!(normalize("<div class=\"a\" id=\"b\">text</div>"), "<div class=\"a\" id=\"b\">text</div>");
    }

    #[test]
    fn the_corruption_seen_in_real_books_is_repaired() {
        let out = normalize(
            "<body class=\"name tutateksto <body class=\"name tutateksto  <div class=\"tekstarkapo\"> <h1>Hello</h1></body>",
        );
        assert!(out.contains("&lt;body"), "{out}");
        assert!(out.contains("<div class=\"tekstarkapo\">"), "{out}");
        assert!(out.contains("<h1>Hello</h1>"), "{out}");

        let out = normalize(
            "<body class=\"aldono tutateksto <body class=\"aldono tutateksto  <div class=\"tekstarkapo\"> text</div></body>",
        );
        assert!(out.contains("aldono=\"\"") && out.contains("tutateksto=\"\""), "{out}");
    }

    #[test]
    fn edges_of_the_input() {
        for (input, expected) in [
            ("", ""),
            ("plain text no tags", "plain text no tags"),
            ("<", "<"),
            ("</", "</"),
            ("<div hidden", "<div hidden=\"\">"),
            ("<div class=\"hello", "<div class=\"hello\">"),
            ("<img src=\"x\"", "<img src=\"x\" />"),
            ("<div class", "<div class=\"\">"),
            ("<!DOCTYPE html><html><body>x</body></html>", "<!DOCTYPE html><html><body>x</body></html>"),
            ("<?xml version=\"1.0\"?><root/>", "<?xml version=\"1.0\"?><root/>"),
            ("<div class=\"a&amp;b\">text</div>", "<div class=\"a&amp;b\">text</div>"),
            ("<p>text with <br> inline</p>", "<p>text with <br /> inline</p>"),
            ("<div><img src=\"a.jpg\"><p>text</p></div>", "<div><img src=\"a.jpg\" /><p>text</p></div>"),
            // Closing tags: white space before `>` is kept, long names pass through.
            ("</div >", "</div >"),
            ("</blockquote>", "</blockquote>"),
            ("</p", "</p"),
        ] {
            assert_eq!(normalize(input), expected, "{input:?}");
        }
    }

    #[test]
    fn a_long_document_passes_through_whatever_the_read_size() {
        let input = format!("<p>{}<br></p>", "x".repeat(4096));
        let expected = format!("<p>{}<br /></p>", "x".repeat(4096));
        assert_eq!(normalize(&input), expected);

        /// A reader that hands out a few bytes at a time, so tags are cut at every place.
        struct Trickle<'a>(&'a [u8], usize);
        impl Read for Trickle<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let count = self.1.min(self.0.len()).min(buffer.len());
                buffer[..count].copy_from_slice(&self.0[..count]);
                self.0 = &self.0[count..];
                Ok(count)
            }
        }
        let document = "<div class=\"a<b\"id=x hidden><img src='y'><br></br>text</div >";
        let whole = normalize(document);
        for step in 1..8 {
            let mut out = Vec::new();
            Html5Normalizer::new(Trickle(document.as_bytes(), step)).read_to_end(&mut out).unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), whole, "{step} bytes at a time");
        }
        // The caller's buffer may be small too.
        let mut reader = Html5Normalizer::new(document.as_bytes());
        let (mut out, mut one) = (Vec::new(), [0u8; 1]);
        while reader.read(&mut one).unwrap() == 1 {
            out.push(one[0]);
        }
        assert_eq!(String::from_utf8(out).unwrap(), whole);
    }

    #[test]
    fn long_text_is_cut_by_empty_comments() {
        let text = "слово &amp; ".repeat(10_000);
        let out = normalize(&format!("<p>{text}</p>"));
        let pieces: Vec<&str> = out.split("<!---->").collect();
        assert!(pieces.len() > 3, "{} pieces", pieces.len());
        // Every piece is valid UTF-8 text, no reference is cut, and nothing is lost.
        assert!(pieces.iter().all(|piece| piece.len() <= TEXT_RUN_BYTES + 16));
        assert!(pieces.iter().all(|piece| piece.matches('&').count() == piece.matches("&amp;").count()));
        assert_eq!(pieces.concat(), format!("<p>{text}</p>"));
        // A word of one letter repeated is cut too.
        let word = "x".repeat(100_000);
        assert!(normalize(&word).split("<!---->").all(|piece| piece.len() <= TEXT_RUN_BYTES));
        // Short text is untouched.
        assert!(!normalize(&format!("<p>{}</p>", "a ".repeat(1000))).contains("<!--"));
    }

    #[test]
    fn arbitrary_bytes_do_not_grow_without_bound() {
        // A fixed pseudo-random sequence, biased towards markup characters.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let alphabet = b"<>/\"'= \n!?-:_.abAZ09&;\x00\xFF\xD0";
        for _ in 0..1000 {
            let length = (next() % 300) as usize;
            let input: Vec<u8> = (0..length)
                .map(|_| {
                    let value = next();
                    if value % 4 == 0 { (value >> 8) as u8 } else { alphabet[(value >> 8) as usize % alphabet.len()] }
                })
                .collect();
            let out = normalize_bytes(&input);
            // The worst cases: `<` in a quoted value becomes four bytes, a one-letter bare
            // attribute and its space become five.
            assert!(out.len() <= 4 * input.len() + 64, "{} bytes from {}", out.len(), input.len());
        }
    }
}
