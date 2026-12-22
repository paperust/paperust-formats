//! A file read as UTF-8 whatever its encoding.

use std::fs::File;
use std::io::{self, BufRead, Read};
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::encoding::{Encoding, detect_encoding};
use crate::zip::{ZipArchive, ZipLimits};

const PEEK_SIZE: usize = 4096;
const CHUNK_SIZE: usize = 2048;

/// The encoding named in an XML declaration at the start of `head`, or else in the `charset`
/// of an HTML `<meta>` tag in it.
fn declared_encoding(head: &[u8]) -> Option<Encoding> {
    xml_declared_encoding(head).or_else(|| meta_charset(head))
}

/// The `charset` of the first `<meta>` tag that has one: `<meta charset="koi8-r">` or
/// `<meta http-equiv="Content-Type" content="text/html; charset=koi8-r">`.
fn meta_charset(head: &[u8]) -> Option<Encoding> {
    let lower = head.to_ascii_lowercase();
    let mut rest = lower.as_slice();
    while let Some(start) = rest.windows(5).position(|window| window == b"<meta") {
        let tag = &rest[start..];
        let tag = &tag[..tag.iter().position(|byte| *byte == b'>').unwrap_or(tag.len())];
        if let Some(at) = tag.windows(8).position(|window| window == b"charset=") {
            let value = &tag[at + 8..];
            let value = value.strip_prefix(b"\"").or_else(|| value.strip_prefix(b"'")).unwrap_or(value);
            let end = value
                .iter()
                .position(|byte| matches!(byte, b'"' | b'\'' | b';' | b' ' | b'/' | b'>'))
                .unwrap_or(value.len());
            return Encoding::from_label(std::str::from_utf8(&value[..end]).ok()?);
        }
        rest = &rest[start + 5..];
    }
    None
}

/// The encoding named in an XML declaration at the start of `head`, if any.
fn xml_declared_encoding(head: &[u8]) -> Option<Encoding> {
    let declaration_end = head.iter().position(|byte| *byte == b'>')?;
    let declaration = &head[..declaration_end];
    if !declaration.starts_with(b"<?xml") {
        return None;
    }
    let key = b"encoding";
    let start = declaration.windows(key.len()).position(|window| window == key)? + key.len();
    let rest = &declaration[start..];
    let quote_at = rest.iter().position(|byte| *byte == b'"' || *byte == b'\'')?;
    let quote = rest[quote_at];
    let value = &rest[quote_at + 1..];
    let end = value.iter().position(|byte| *byte == quote)?;
    Encoding::from_label(std::str::from_utf8(&value[..end]).ok()?)
}

/// Reads text or XML from a file or another byte stream and yields UTF-8.
///
/// Bytes that are valid UTF-8 pass through, without a byte order mark. Otherwise the encoding
/// comes from the XML declaration when it names a supported 8-bit encoding, or from the byte
/// statistics of the first block. If the first block is pure ASCII, the declaration is trusted.
pub struct Utf8Source {
    input: Box<dyn Read + Send>,
    encoding: Encoding,
    size: u64,
    consumed: u64,
    /// Converted bytes not handed out yet.
    pending: Vec<u8>,
    pending_pos: usize,
}

impl Utf8Source {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        Self::new(Box::new(file), size)
    }

    /// Wraps a stream of `size` bytes, for example a file inside an archive.
    pub fn new(mut input: Box<dyn Read + Send>, size: u64) -> io::Result<Self> {
        let mut head = vec![0; PEEK_SIZE];
        let mut filled = 0;
        while filled < head.len() {
            match input.read(&mut head[filled..])? {
                0 => break,
                count => filled += count,
            }
        }
        head.truncate(filled);

        let (detected, bom_bytes) = detect_encoding(&head);
        let declared = declared_encoding(&head).filter(|encoding| *encoding != Encoding::Utf8);
        let encoding = match detected {
            // An ASCII-only head proves nothing: a book may start with a long Latin part. Then
            // the declaration decides.
            Encoding::Utf8 if head.is_ascii() => declared.unwrap_or(Encoding::Utf8),
            Encoding::Utf8 => Encoding::Utf8,
            _ => declared.unwrap_or(detected),
        };
        let mut source = Self { input, encoding, size, consumed: filled as u64, pending: Vec::new(), pending_pos: 0 };
        // The stream cannot be rewound, so the head is converted now.
        source.convert(&head[bom_bytes..]);
        Ok(source)
    }

    fn convert(&mut self, raw: &[u8]) {
        self.pending.clear();
        self.pending_pos = 0;
        if self.encoding == Encoding::Utf8 {
            self.pending.extend_from_slice(raw);
        } else {
            for &byte in raw {
                if byte < 0x80 {
                    self.pending.push(byte);
                } else if let Some(ch) = self.encoding.decode_high(byte) {
                    self.pending.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
            }
        }
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Bytes of the file read so far and its size.
    pub fn progress(&self) -> (u64, u64) {
        (self.consumed, self.size)
    }
}

impl Read for Utf8Source {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pending_pos == self.pending.len() {
            let mut raw = [0u8; CHUNK_SIZE];
            let count = self.input.read(&mut raw)?;
            self.consumed += count as u64;
            self.convert(&raw[..count]);
        }
        let available = &self.pending[self.pending_pos..];
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        self.pending_pos += count;
        Ok(count)
    }
}

/// The error of a source whose picture could not be converted now ([`paperust_doc::Picture::Unavailable`]):
/// the next pull asks for it again.
/// An error that reading the document again would only repeat: a damaged archive entry or
/// markup the XML reader cannot read (an event past its size limit included). Other errors, of
/// the card, are worth another try.
pub(crate) fn is_damage(kind: io::ErrorKind) -> bool {
    matches!(kind, io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::Unsupported)
}

pub(crate) fn unavailable() -> io::Error {
    io::Error::from(io::ErrorKind::Other)
}

/// Opens a book file, or the file `entry` of the zip archive at `path` (within `zip`), as UTF-8
/// text.
pub(crate) fn open_book_source(path: &Path, entry: Option<&str>, zip: ZipLimits) -> io::Result<Utf8Source> {
    let Some(name) = entry else {
        return Utf8Source::open(path);
    };
    let archive = ZipArchive::open_with(path, zip)?;
    let entry = archive.entry(name)?;
    Utf8Source::new(Box::new(archive.read(&entry)?), entry.uncompressed_size)
}

/// Elements open at once that a parser follows. quick-xml keeps the name of every open element
/// (even without end-name checks), so a document that opens a million elements and never closes
/// them would hold tens of megabytes. Real books nest a few dozen levels, but HTML may leave
/// `<p>`, `<dd>` or `<li>` unclosed, so a whole book can pile up on the stack.
const MAX_OPEN_ELEMENTS: usize = 10_000;
/// Bytes of the names of the elements open at once, for the same reason: one name may be as
/// long as an event.
const MAX_OPEN_NAME_BYTES: usize = 64 * 1024;

/// Follows the stack of open element names that the XML reader keeps, to act before it grows past
/// [`MAX_OPEN_ELEMENTS`] or [`MAX_OPEN_NAME_BYTES`]. The reader stores a name for every start
/// event (an expanded empty element included) and drops the last one at every end event, matched
/// or not, as `check_end_names` is off; an [`Event::Empty`] leaves the stack alone.
#[derive(Debug, Default)]
pub(crate) struct OpenElements {
    name_lengths: Vec<usize>,
    name_bytes: usize,
}

impl OpenElements {
    /// Follows one event; false once the open elements pass a limit, and the document must be
    /// treated as damaged.
    pub(crate) fn track(&mut self, event: &Event) -> bool {
        match event {
            Event::Start(element) => {
                let length = element.name().as_ref().len();
                self.name_lengths.push(length);
                self.name_bytes += length;
                self.name_lengths.len() <= MAX_OPEN_ELEMENTS && self.name_bytes <= MAX_OPEN_NAME_BYTES
            }
            Event::End(_) => {
                if let Some(length) = self.name_lengths.pop() {
                    self.name_bytes -= length;
                }
                true
            }
            _ => true,
        }
    }
}

/// A reader of a book document that tolerates the errors real books have. Empty elements are
/// reported as [`Event::Empty`], so that after any start or end event the reader is between
/// markup and [`restart`] can take over.
pub(crate) fn document_reader<R: BufRead>(input: R) -> Reader<R> {
    let mut reader = Reader::from_reader(input);
    let config = reader.config_mut();
    config.expand_empty_elements = false;
    // Real books have mismatched tags; keep reading instead of failing.
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    reader
}

/// Continues a [`document_reader`] with an empty stack of open names. The parsers keep their own
/// nesting and never look at that stack, so this only frees it. Call it right after a start or
/// end event, when the reader stands after the `>` of a tag: a new reader starts reading text.
pub(crate) fn restart<R: BufRead>(reader: Reader<R>) -> Reader<R> {
    document_reader(reader.into_inner())
}

/// Input that fails once a single XML event has taken more than its byte budget, so a damaged or
/// hostile file cannot make the XML reader collect an unbounded event in memory. The parser
/// refills the budget before every event.
pub(crate) struct EventLimit<R> {
    input: R,
    budget: usize,
}

impl<R> EventLimit<R> {
    pub(crate) fn new(input: R, budget: usize) -> Self {
        Self { input, budget }
    }

    /// Gives the next event its full budget.
    pub(crate) fn refill(&mut self, budget: usize) {
        self.budget = budget;
    }

    pub(crate) fn inner(&self) -> &R {
        &self.input
    }

    pub(crate) fn inner_mut(&mut self) -> &mut R {
        &mut self.input
    }
}

impl<R: BufRead> std::io::Read for EventLimit<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let available = self.fill_buf()?;
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        self.consume(count);
        Ok(count)
    }
}

impl<R: BufRead> BufRead for EventLimit<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.budget == 0 {
            return Err(std::io::Error::other("XML event is too large"));
        }
        let available = self.input.fill_buf()?;
        let count = available.len().min(self.budget);
        Ok(&available[..count])
    }

    fn consume(&mut self, amount: usize) {
        self.budget = self.budget.saturating_sub(amount);
        self.input.consume(amount);
    }
}

/// Bytes [`skip_text`] discards at most per call, so that its caller can poll for a stop.
pub(crate) const SKIP_BYTES: u64 = 64 * 1024;

/// Discards input up to the next `<`, without buffering it, or [`SKIP_BYTES`] of it. Returns the
/// bytes discarded and whether the `<` or the end of the input was reached.
pub(crate) fn skip_text(input: &mut impl BufRead) -> std::io::Result<(u64, bool)> {
    let mut skipped = 0;
    while skipped < SKIP_BYTES {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok((skipped, true));
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'<') {
            input.consume(position);
            return Ok((skipped + position as u64, true));
        }
        let length = available.len();
        input.consume(length);
        skipped += length as u64;
    }
    Ok((skipped, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(name: &str, bytes: &[u8]) -> (Encoding, String) {
        let path = std::env::temp_dir().join(format!("paperust-source-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let mut source = Utf8Source::open(&path).unwrap();
        let mut text = String::new();
        source.read_to_string(&mut text).unwrap();
        assert_eq!(source.progress(), (bytes.len() as u64, bytes.len() as u64));
        std::fs::remove_file(&path).unwrap();
        (source.encoding(), text)
    }

    #[test]
    fn utf8_passes_through_without_bom() {
        let (encoding, text) = read_all("utf8", "\u{FEFF}Привет".as_bytes());
        assert_eq!((encoding, text.as_str()), (Encoding::Utf8, "Привет"));
    }

    #[test]
    fn declared_encoding_wins_over_statistics() {
        // "ПРИВЕТ" in KOI8-R: upper case looks like Windows-1251 lower case to the statistics.
        let mut bytes = b"<?xml version=\"1.0\" encoding=\"KOI8-R\"?><a>".to_vec();
        bytes.extend(b"\xF0\xF2\xE9\xF7\xE5\xF4</a>");
        let (encoding, text) = read_all("koi8", &bytes);
        assert_eq!(encoding, Encoding::Koi8R);
        assert!(text.ends_with("<a>ПРИВЕТ</a>"), "{text}");
    }

    #[test]
    fn ascii_head_trusts_the_declaration() {
        let mut bytes = b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><a>".to_vec();
        bytes.extend(std::iter::repeat_n(b'x', 5000));
        bytes.extend(b"\xCF\xF0\xE8\xE2\xE5\xF2</a>");
        let (encoding, text) = read_all("ascii-head", &bytes);
        assert_eq!(encoding, Encoding::Windows1251);
        assert!(text.ends_with("xПривет</a>"), "{}", &text[text.len() - 30..]);
    }

    #[test]
    fn html_meta_charset_is_a_declaration() {
        for meta in [
            "<meta charset=\"koi8-r\">",
            "<META http-equiv=\"Content-Type\" content=\"text/html; charset=KOI8-R\" />",
            "<meta name=\"x\"><meta charset=koi8-r>",
        ] {
            let mut bytes = format!("<html><head>{meta}</head><body>").into_bytes();
            bytes.extend(b"\xF0\xF2\xE9\xF7\xE5\xF4</body></html>");
            let (encoding, text) = read_all("meta", &bytes);
            assert_eq!(encoding, Encoding::Koi8R, "{meta}");
            assert!(text.contains("ПРИВЕТ"), "{text}");
        }
        // The word outside a meta tag is just text.
        assert_eq!(meta_charset(b"<p>charset=koi8-r</p>"), None);
    }

    #[test]
    fn undeclared_text_uses_statistics() {
        let (encoding, text) = read_all("cp1251", b"\xCF\xF0\xE8\xE2\xE5\xF2");
        assert_eq!((encoding, text.as_str()), (Encoding::Windows1251, "Привет"));
    }

    #[test]
    fn long_files_are_converted_across_chunks() {
        let bytes: Vec<u8> = b"\xEF\xF0\xE8\xE2\xE5\xF2 ".iter().copied().cycle().take(7 * 3000).collect();
        let (_, text) = read_all("long", &bytes);
        assert_eq!(text, "привет ".repeat(3000));
    }

    /// Feeds a document to an XML reader configured as the parsers configure it; returns the
    /// number of events read before the end or before `OpenElements` stopped it, and whether it
    /// stopped.
    fn follow(document: &str) -> (usize, bool) {
        let mut reader = quick_xml::Reader::from_str(document);
        let config = reader.config_mut();
        config.expand_empty_elements = true;
        config.check_end_names = false;
        config.allow_unmatched_ends = true;
        let mut open = OpenElements::default();
        let mut events = 0;
        loop {
            match reader.read_event() {
                Ok(Event::Eof) | Err(_) => return (events, false),
                Ok(event) if !open.track(&event) => return (events, true),
                Ok(_) => events += 1,
            }
        }
    }

    #[test]
    fn open_elements_stop_deep_nesting_only() {
        let balanced = "<a><b/>text</a>".repeat(10_000);
        assert!(!follow(&format!("<r>{balanced}</r>")).1, "many closed elements are fine");
        let unmatched = format!("<r>{}</r>", "</x>".repeat(10_000));
        assert!(!follow(&unmatched).1, "unmatched ends do not underflow");
        let mismatched = "<p></q>".repeat(10_000);
        assert!(!follow(&mismatched).1, "a mismatched end still closes the last element");

        let deep = "<div>".repeat(MAX_OPEN_ELEMENTS + 1);
        assert_eq!(follow(&deep), (MAX_OPEN_ELEMENTS, true));
        let within = "<div>".repeat(MAX_OPEN_ELEMENTS);
        assert!(!follow(&within).1);

        let name = "n".repeat(1000);
        let long_names = format!("<{name}>").repeat(MAX_OPEN_NAME_BYTES / 1000 + 1);
        assert_eq!(follow(&long_names), (MAX_OPEN_NAME_BYTES / 1000, true));
    }

    #[test]
    fn a_restarted_reader_reads_on_from_the_same_place() {
        let document = "<a x='1'>one<b/>two &amp; <c>three</c></a><d>four</d>";
        let events = |restart_every: Option<usize>| {
            let mut reader = document_reader(document.as_bytes());
            let mut out = Vec::new();
            let mut buffer = Vec::new();
            loop {
                let event = reader.read_event_into(&mut buffer).unwrap().into_owned();
                if event == Event::Eof {
                    return out;
                }
                let between_tags = matches!(event, Event::Start(_) | Event::End(_) | Event::Empty(_));
                out.push(event);
                if between_tags && restart_every.is_some_and(|every| out.len().is_multiple_of(every)) {
                    reader = restart(reader);
                }
            }
        };
        let plain = events(None);
        assert_eq!(plain.len(), 13);
        for every in 1..4 {
            assert_eq!(events(Some(every)), plain, "restarted every {every} events");
        }
    }
}
