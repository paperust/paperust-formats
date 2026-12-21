//! Markdown (`.md`, `.markdown`) as document events.
//!
//! Headers are centred and bold, list items and block quotes left-aligned, quotes and inline
//! code italic; a code fence and an image are replaced by a marker; link targets are dropped.
//! A blank line ends a paragraph; a single line break inside a paragraph separates words and
//! is a [`Event::SoftBreak`], where the paginator lays out a long paragraph by its complete
//! lines ([`LongBlocks::KeepLastLine`](crate::LongBlocks)). A header with words starts
//! a chapter ([`Event::Chapter`]) titled with them.
//!
//! The blocks follow the C++ firmware's parser, whose rules are kept so that the pages stay the
//! same: every line is tokenized on its own, so inline styles end with the line; a header, a
//! quote line, a code fence and a rule end their block, and the words of the lines after them
//! are dropped until a blank line or the next block opens (so the text inside a code fence is
//! shown only after a blank line); a header without words leaves its block open, centred, for the
//! lines that follow. A run of [`MAX_WORD_BYTES`] bytes without white space is cut into separate
//! words (inside inline code the rest is dropped). The encoding (UTF-8 with or without a byte
//! order mark, Windows-1251, KOI8-R, Windows-1252) is guessed from the first 512 bytes and the
//! language of the hyphenation patterns from the first 4 KiB. The first Arabic word turns the
//! rest of the file right-to-left.
//!
//! Port of `MarkdownParser` of the C++ firmware, with deliberate differences. The C++ code reads
//! lines in pieces of 508 bytes and so breaks words and characters of longer lines; this source
//! reads lines of up to [`MAX_LINE_BYTES`], cut at their last white space. The C++ code joins
//! the last word of a line with the first word of the next line; here a line break separates
//! words.
//!
//! [`MarkdownSource`] reads a line at a time and tokenizes it as the events are pulled. When
//! paused it closes the file and frees the line; a line left in the middle is read again at the
//! next pull. A read error leaves the source where it was, so that a later pull goes on; a line
//! that is not the same when read again is an error. Every line of the file makes at least one
//! event, if only a soft break. The positions of its events are offsets in the decoded text: the
//! file transcoded to UTF-8, without its byte order mark and carriage returns. A run is placed
//! at the first byte of its word as the file gives it (before NFC), a marker at the markup that
//! makes it, a block end at the blank line or the markup that ends it. Its progress counts the
//! bytes of the file.

mod tokenizer;

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write as _};
use std::path::PathBuf;

use paperust_doc::{
    Align, Baseline, Block, Direction, Event, EventSource, InlineStyle, Link, Located, NoteId, Progress, Role,
    SourcePos,
};
use paperust_text::{Codepoints, LANGUAGE_SAMPLE_BYTES, normalize_nfc};

use crate::encoding::{Encoding, detect_encoding};
use crate::html::css::CssRules;
use crate::text::sample_language;
use tokenizer::{Span, Token, Tokenizer};

/// A run of this many bytes without whitespace is cut into separate words.
pub const MAX_WORD_BYTES: usize = 200;
/// Longest line read in one piece; a longer line continues as the next line.
pub const MAX_LINE_BYTES: u64 = 64 * 1024;
/// The size of the label of a reference to a footnote, in percent of the text's: that of
/// `sup` in HTML.
const RAISED_SIZE: u16 = 83;
/// Bytes examined to detect the encoding.
const PEEK_SIZE: usize = 512;
/// The size of the read buffer.
const READ_BUFFER_SIZE: usize = 4096;
/// Longest chapter title made of the words of a header, in bytes; the words that do not fit are
/// left out. A layout that keeps titles shorter cuts them again.
pub const MAX_TITLE_BYTES: usize = 120;

// A word is a run of its own; `normalize_nfc` never lengthens it.
const _: () = assert!(MAX_WORD_BYTES <= paperust_doc::MAX_RUN_BYTES);
const _: () = assert!(MAX_TITLE_BYTES <= paperust_doc::MAX_RUN_BYTES);

fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\r' | b'\n' | b'\t')
}

/// True if the first non-ASCII character of the word is Arabic.
fn is_arabic_word(word: &[u8]) -> bool {
    Codepoints::new(word)
        .find(|cp| *cp >= 0x80)
        .is_some_and(|cp| matches!(cp, 0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFE))
}

/// Reads until `buffer` is full or the file ends.
fn read_up_to(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..])? {
            0 => break,
            count => filled += count,
        }
    }
    Ok(filled)
}

/// Words that stand in for markup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    Bullet,
    /// The number of an ordered list item; its text is in `MarkdownSource::number`.
    Number,
    CodeStart,
    CodeEnd,
    Rule,
    Image,
}

impl Marker {
    fn text(self) -> &'static str {
        match self {
            Marker::Bullet => "\u{2022}",
            Marker::Number => "",
            Marker::CodeStart => "[Code:",
            Marker::CodeEnd => "...]",
            Marker::Rule => "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}",
            Marker::Image => "[Image]",
        }
    }
}

/// An event waiting to be pulled.
#[derive(Debug, Clone, Copy)]
enum Ready {
    Language,
    Rtl,
    BlockStart(Block),
    /// The word in `MarkdownSource::run`.
    Word {
        style: InlineStyle,
        glue: bool,
    },
    Marker(Marker, InlineStyle),
    SoftBreak,
    /// The header in `MarkdownSource::title`.
    Chapter,
    BlockEnd,
    /// The label `MarkdownSource::label` of a reference, raised, glued or not.
    Label(InlineStyle, bool),
    /// A reference to the note `MarkdownSource::label`.
    NoteRef,
    /// The definition of the note `MarkdownSource::label`.
    NoteStart,
    NoteEnd,
    /// The link to `MarkdownSource::href`: to a heading of the file, or outside it.
    LinkStart(bool),
    LinkEnd,
    /// The heading whose anchor is `MarkdownSource::href`.
    Target,
}

/// The most events one step makes: a rule closes the block before it (the direction and the
/// last word of that block, the end of a link it ends, its end), opens its own, adds its marker
/// and closes it.
const READY_SIZE: usize = 10;

/// Events made by a step and not pulled yet, with their positions, in a ring that needs no heap.
#[derive(Debug, Clone, Copy)]
struct Queue {
    items: [(Ready, u32); READY_SIZE],
    head: u8,
    len: u8,
}

impl Queue {
    const EMPTY: Self = Self { items: [(Ready::BlockEnd, 0); READY_SIZE], head: 0, len: 0 };

    fn push(&mut self, ready: Ready, at: u64) {
        debug_assert!(usize::from(self.len) < READY_SIZE, "more events for one step than the queue holds");
        self.items[usize::from(self.head + self.len) % READY_SIZE] = (ready, SourcePos::at_offset(0, at).byte);
        self.len = (self.len + 1).min(READY_SIZE as u8);
    }

    fn pop(&mut self) -> Option<(Ready, u32)> {
        if self.len == 0 {
            return None;
        }
        let item = self.items[usize::from(self.head)];
        self.head = (self.head + 1) % READY_SIZE as u8;
        self.len -= 1;
        Some(item)
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// The block that is open, as the C++ parser kept it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    /// None: words are dropped until a block opens.
    None,
    /// A block without words yet; another block replaces it without closing anything visible.
    Empty,
    /// A block with words.
    Words,
}

/// The text of a `Text` or `CodeInline` token being read, byte by byte.
#[derive(Debug, Clone, Copy)]
struct TextCursor {
    span: Span,
    /// Inline code: bytes beyond [`MAX_WORD_BYTES`] of a word are dropped, not cut into another
    /// word, and the italic style before the code comes back at its end.
    code: Option<bool>,
}

/// Why a word ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordEnd {
    /// White space, a line end, a marker or a block.
    Space,
    /// The style changes; the next word continues this one in the text.
    Style,
}

/// The events of one Markdown file.
pub struct MarkdownSource {
    path: PathBuf,
    reader: Option<BufReader<File>>,
    /// The file offset of the next line to read, and the size of the file.
    offset: u64,
    size: u64,
    started: bool,
    ended: bool,
    encoding: Encoding,
    language: Option<&'static str>,
    rtl: bool,
    /// The decoded offset of the next line.
    decoded: u64,
    /// The line being tokenized, decoded, without its line break; empty while paused.
    line: Vec<u8>,
    /// A line is being tokenized: its file offset and decoded offset.
    in_line: bool,
    line_offset: u64,
    line_decoded: u64,
    /// `line` holds the line (false after a pause, until it is read again).
    line_loaded: bool,
    tokenizer: Tokenizer,
    text: Option<TextCursor>,
    previous_blank: bool,
    open: Open,
    bold: bool,
    italic: bool,
    /// The open block is a header; its title so far.
    header: bool,
    title: String,
    /// The word being read, its decoded offset and whether it continues the word before.
    word: Vec<u8>,
    word_start: u64,
    word_glued: bool,
    /// The last word ended at a change of style, and nothing separated it from what follows.
    after_style: bool,
    /// The word lent as a run.
    run: Vec<u8>,
    /// The text of a `Marker::Number` ("255." at most) and its length.
    number: [u8; 4],
    number_len: u8,
    ready: Queue,

    /// Footnotes ([`CssRules::notes`]).
    notes: bool,
    /// The words are raised: the label of a reference.
    raised: bool,
    /// The label of the reference or the definition waiting in the queue.
    label: Vec<u8>,
    /// A definition is being left out, until a blank line.
    in_definition: bool,
    /// The note to read ([`EventSource::select_note`]): the hash of its label; and whether it is
    /// being read.
    select: Option<u64>,
    in_note: bool,

    /// Links and the anchors of the headings ([`CssRules::links`]).
    links: bool,
    /// The anchor or URL of the `LinkStart` or the `Target` waiting.
    href: Vec<u8>,
    /// The anchors of the headings so far, by a 32-bit hash in order, with how many headings had
    /// each, so that a second heading of the same anchor gets `-1` after it (at most
    /// [`MAX_HEADING_ANCHORS`], 8 bytes each; beyond them anchors are not told apart).
    anchors: Vec<(u32, u16)>,
    /// A link is being read: its words are those of its text.
    in_link: bool,
    /// The link ended inside the word being read: its `LinkEnd` follows the word's run.
    link_end_pending: bool,
}

impl MarkdownSource {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            reader: None,
            offset: 0,
            size: 0,
            started: false,
            ended: false,
            encoding: Encoding::Utf8,
            language: None,
            rtl: false,
            decoded: 0,
            line: Vec::new(),
            in_line: false,
            line_offset: 0,
            line_decoded: 0,
            line_loaded: false,
            tokenizer: Tokenizer::new(),
            text: None,
            previous_blank: true,
            open: Open::None,
            bold: false,
            italic: false,
            header: false,
            title: String::new(),
            word: Vec::new(),
            word_start: 0,
            word_glued: false,
            after_style: false,
            run: Vec::new(),
            number: [0; 4],
            number_len: 0,
            ready: Queue::EMPTY,
            notes: CssRules::CURRENT.notes,
            raised: false,
            label: Vec::new(),
            in_definition: false,
            select: None,
            in_note: false,
            links: CssRules::CURRENT.links,
            href: Vec::new(),
            anchors: Vec::new(),
            in_link: false,
            link_end_pending: false,
        }
    }

    /// Reads footnotes by `rules.notes` ([`CssRules::notes`], on unless set). Only before the
    /// first pull.
    pub fn set_css_rules(&mut self, rules: CssRules) {
        self.notes = rules.notes;
        self.links = rules.links;
    }

    /// Opens the file; the first time, guesses the encoding and the language and opens the first
    /// paragraph.
    fn open(&mut self) -> io::Result<()> {
        let mut file = File::open(&self.path)?;
        self.size = file.metadata().map_or(0, |meta| meta.len());
        if !self.started {
            if self.size == 0 {
                (self.started, self.ended) = (true, true);
                return Ok(());
            }
            // A read error leaves the source unstarted: the next pull tries again.
            let mut head = vec![0; PEEK_SIZE];
            let peeked = file.read(&mut head)?;
            let (encoding, bom_bytes) = detect_encoding(&head[..peeked]);
            let mut sample = vec![0; LANGUAGE_SAMPLE_BYTES];
            file.seek(SeekFrom::Start(bom_bytes as u64))?;
            let sampled = read_up_to(&mut file, &mut sample)?;
            self.started = true;
            self.encoding = encoding;
            self.offset = bom_bytes as u64;
            self.language = sample_language(encoding, &sample[..sampled]);
            if self.language.is_some() {
                self.ready.push(Ready::Language, 0);
            }
            self.start_block(Block::PARAGRAPH, 0);
        }
        let at = if self.in_line { self.line_offset } else { self.offset };
        file.seek(SeekFrom::Start(at))?;
        self.reader = Some(BufReader::with_capacity(READ_BUFFER_SIZE, file));
        Ok(())
    }

    /// Reads the next line into `line`, without its line break, as UTF-8. Returns `None` at the
    /// end of the file, and the bytes of the file it took otherwise, and whether it ended with a
    /// line feed. After an error the file is closed, so that the next pull opens it again at the
    /// same place.
    fn read_line(&mut self) -> io::Result<Option<(u64, bool)>> {
        let read = self.read_line_from_file();
        if read.is_err() {
            self.reader = None;
        }
        read
    }

    fn read_line_from_file(&mut self) -> io::Result<Option<(u64, bool)>> {
        let Some(reader) = self.reader.as_mut() else { return Ok(None) };
        let line = &mut self.line;
        line.clear();
        let mut consumed = reader.by_ref().take(MAX_LINE_BYTES).read_until(b'\n', line)?;
        if consumed == 0 {
            return Ok(None);
        }
        let feed = line.ends_with(b"\n");
        // A line cut by the size limit ends at its last space, so that no word is split; the
        // rest is read again as the next line.
        if consumed as u64 == MAX_LINE_BYTES
            && !feed
            && let Some(space) = line.iter().rposition(|byte| is_whitespace(*byte))
        {
            let tail = line.len() - (space + 1);
            reader.seek_relative(-(tail as i64))?;
            line.truncate(space + 1);
            consumed = line.len();
        }
        line.retain(|byte| !matches!(*byte, b'\n' | b'\r'));
        if self.encoding != Encoding::Utf8 && !line.is_ascii() {
            let mut decoded = Vec::with_capacity(line.len() * 2);
            for &byte in line.iter() {
                match self.encoding.decode_high(byte) {
                    _ if byte < 0x80 => decoded.push(byte),
                    Some(ch) => decoded.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes()),
                    None => {}
                }
            }
            *line = decoded;
        }
        Ok(Some((consumed as u64, feed)))
    }

    /// Reads again the line left in the middle at a pause. It must be the same line: the
    /// tokenizer and the text being read keep offsets into it. A file that changed under the
    /// reader is an error, at every pull, rather than other text at those offsets.
    fn reload_line(&mut self) -> io::Result<()> {
        let (bytes, decoded) = (self.offset - self.line_offset, self.decoded - self.line_decoded);
        match self.read_line()? {
            Some((consumed, feed)) if consumed == bytes && self.line.len() as u64 + u64::from(feed) == decoded => {
                self.line_loaded = true;
                Ok(())
            }
            _ => {
                (self.reader, self.line) = (None, Vec::new());
                Err(io::Error::new(io::ErrorKind::InvalidData, "the book changed while it was read"))
            }
        }
    }

    /// One step of reading: a byte of a text token, a token, or a line. Queues the events it
    /// makes.
    fn step(&mut self) -> io::Result<()> {
        if self.reader.is_none() {
            self.open()?;
            if self.ended {
                return Ok(());
            }
        }
        if self.in_line && !self.line_loaded {
            self.reload_line()?;
        }
        if let Some(text) = self.text {
            self.text_step(text);
        } else if self.in_line {
            match self.tokenizer.next(&self.line) {
                Some((token, at)) => self.token(token, self.line_decoded + at as u64),
                None => self.end_line(),
            }
        } else {
            self.next_line()?;
        }
        Ok(())
    }

    /// Reads the next line. A read error leaves the source where it was.
    fn next_line(&mut self) -> io::Result<()> {
        let Some((consumed, feed)) = self.read_line()? else {
            self.end_of_file();
            return Ok(());
        };
        (self.line_offset, self.line_decoded) = (self.offset, self.decoded);
        self.offset += consumed;
        self.decoded += self.line.len() as u64 + u64::from(feed);
        if self.line.iter().all(|byte| is_whitespace(*byte)) {
            self.in_definition = false;
            if self.in_note {
                self.end_note(self.line_decoded);
                return Ok(());
            }
            if self.previous_blank {
                // Nothing else happens here; see `end_line`.
                self.ready.push(Ready::SoftBreak, self.line_decoded + self.line.len() as u64);
            } else {
                self.end_block(self.line_decoded);
                self.start_block(Block::PARAGRAPH, self.line_decoded);
            }
            self.previous_blank = true;
            return Ok(());
        }
        (self.in_line, self.line_loaded, self.tokenizer) = (true, true, Tokenizer::with_notes(self.notes));
        Ok(())
    }

    /// The end of a line that is not blank: it separates words and is a soft break. Outside a
    /// block with words the soft break changes nothing, but every line makes an event, so that
    /// the paginator can poll for an abort while the words of many lines are dropped.
    fn end_line(&mut self) {
        let end = self.line_decoded + self.line.len() as u64;
        self.end_word(WordEnd::Space);
        self.after_style = false;
        self.previous_blank = false;
        self.in_line = false;
        self.ready.push(Ready::SoftBreak, end);
    }

    /// The end of the note being read, and of the events.
    fn end_note(&mut self, at: u64) {
        self.end_word(WordEnd::Space);
        if self.open != Open::None {
            self.ready.push(Ready::BlockEnd, at);
            self.open = Open::None;
        }
        self.ready.push(Ready::NoteEnd, at);
        (self.in_note, self.ended, self.reader) = (false, true, None);
        self.line = Vec::new();
    }

    fn end_of_file(&mut self) {
        if self.in_note {
            self.end_note(self.decoded);
            return;
        }
        self.end_word(WordEnd::Space);
        if self.open != Open::None {
            self.ready.push(Ready::BlockEnd, self.decoded);
            self.open = Open::None;
        }
        self.ended = true;
        self.reader = None;
        self.line = Vec::new();
    }

    /// Reads the bytes of a text token until a word is ready or the token ends.
    fn text_step(&mut self, mut text: TextCursor) {
        while text.span.start < text.span.end && self.ready.is_empty() {
            let index = text.span.start;
            let byte = self.line[index as usize];
            text.span.start += 1;
            let at = self.line_decoded + u64::from(index);
            if is_whitespace(byte) {
                self.end_word(WordEnd::Space);
                self.after_style = false;
            } else if self.word.len() < MAX_WORD_BYTES {
                self.push_byte(byte, at);
            } else if text.code.is_none() {
                self.end_word(WordEnd::Space);
                self.push_byte(byte, at);
            }
        }
        if text.span.start < text.span.end {
            self.text = Some(text);
            return;
        }
        self.text = None;
        if let Some(italic) = text.code {
            self.end_word(WordEnd::Style);
            self.italic = italic;
        }
    }

    fn push_byte(&mut self, byte: u8, at: u64) {
        if self.word.is_empty() {
            self.word_start = at;
            self.word_glued = self.after_style;
        }
        self.word.push(byte);
    }

    fn style(&self) -> InlineStyle {
        let style = InlineStyle::new(self.bold, self.italic);
        if self.raised { InlineStyle { size: RAISED_SIZE, baseline: Baseline::Super, ..style } } else { style }
    }

    /// Ends the word being read: it becomes a run of the open block, or is dropped without one.
    fn end_word(&mut self, end: WordEnd) {
        if self.word.is_empty() {
            return;
        }
        std::mem::swap(&mut self.word, &mut self.run);
        self.word.clear();
        normalize_nfc(&mut self.run);
        if self.header {
            push_title_word(&mut self.title, &self.run);
        }
        if !self.rtl && is_arabic_word(&self.run) {
            self.rtl = true;
            self.ready.push(Ready::Rtl, self.word_start);
        }
        if self.open != Open::None {
            self.ready.push(Ready::Word { style: self.style(), glue: self.word_glued }, self.word_start);
            self.open = Open::Words;
        }
        if std::mem::take(&mut self.link_end_pending) {
            self.ready.push(Ready::LinkEnd, self.word_start);
        }
        self.after_style = end == WordEnd::Style;
    }

    /// A word that stands in for markup, in the open block.
    fn marker(&mut self, marker: Marker, style: InlineStyle, at: u64) {
        self.after_style = false;
        if self.open != Open::None {
            self.ready.push(Ready::Marker(marker, style), at);
            self.open = Open::Words;
        }
    }

    /// Ends the open block if it has words; an empty block stays open.
    fn end_block(&mut self, at: u64) {
        self.end_word(WordEnd::Space);
        self.after_style = false;
        if self.open == Open::Words {
            self.ready.push(Ready::BlockEnd, at);
            self.open = Open::None;
        }
    }

    /// Opens a block; an empty block open before it is closed.
    fn start_block(&mut self, block: Block, at: u64) {
        match self.open {
            Open::Words => self.end_block(at),
            Open::Empty => self.ready.push(Ready::BlockEnd, at),
            Open::None => {}
        }
        self.ready.push(Ready::BlockStart(block), at);
        self.open = Open::Empty;
    }

    fn token(&mut self, token: Token, at: u64) {
        let block = Block::new;
        let definition = matches!(token, Token::FootnoteDef(_));
        if self.in_note && definition {
            // The next definition ends the note being read.
            self.end_note(at);
            return;
        }
        if self.in_definition && !definition {
            // A definition of a note is left out, to the blank line or the next definition.
            return;
        }
        match token {
            Token::FootnoteRef(span) => {
                // The label, raised and glued to the word before it, then the reference.
                self.end_word(WordEnd::Style);
                let label = &self.line[span.start as usize..span.end as usize];
                if std::str::from_utf8(label).is_err() {
                    return;
                }
                self.label.clear();
                self.label.extend_from_slice(label);
                if self.open != Open::None {
                    self.raised = true;
                    self.ready.push(Ready::Label(self.style(), self.after_style), at + 2);
                    self.raised = false;
                    // At the `]`, after the label.
                    self.ready.push(Ready::NoteRef, self.line_decoded + u64::from(span.end));
                    self.open = Open::Words;
                }
                // The word after it is glued unless a space comes first.
                self.after_style = true;
            }
            Token::FootnoteDef(span) => {
                let label = &self.line[span.start as usize..span.end as usize];
                if std::str::from_utf8(label).is_err() {
                    return;
                }
                self.label.clear();
                self.label.extend_from_slice(label);
                self.end_block(at);
                if self.open == Open::Empty {
                    // The note is a block of its own, the text after it too.
                    self.ready.push(Ready::BlockEnd, at);
                    self.open = Open::None;
                }
                self.ready.push(Ready::NoteStart, at);
                match self.select {
                    None => {
                        self.ready.push(Ready::NoteEnd, at);
                        self.in_definition = true;
                        // The text after the definition starts a block of its own.
                        self.open = Open::None;
                    }
                    Some(wanted) if NoteId::hash(&self.label) == wanted => {
                        (self.in_note, self.in_definition) = (true, false);
                        self.start_block(Block::PARAGRAPH, at);
                    }
                    Some(_) => {
                        self.ready.push(Ready::NoteEnd, at);
                        self.in_definition = true;
                        self.open = Open::None;
                    }
                }
            }
            Token::Text(span) => self.text = Some(TextCursor { span, code: None }),
            Token::HeaderStart(level) => {
                self.end_block(at);
                self.start_block(block(Role::Heading(level), Align::Center), at);
                self.bold = true;
                self.header = true;
                self.title.clear();
                if self.links && !self.in_note {
                    let start = at.saturating_sub(self.line_decoded) as usize;
                    self.href = heading_anchor(self.line.get(start..).unwrap_or_default());
                    self.tell_apart();
                    if !self.href.is_empty() {
                        self.ready.push(Ready::Target, at);
                    }
                }
            }
            Token::LinkTextStart(url) if self.links && !self.in_note => {
                if self.link_end_pending {
                    // The word the last link ended in is its own: the word goes on in this link,
                    // glued.
                    self.end_word(WordEnd::Style);
                }
                let url = self.line[url.start as usize..url.end as usize].trim_ascii();
                let internal = url.first() == Some(&b'#');
                self.href = match url {
                    // An empty URL leads nowhere: no link.
                    [] => return,
                    [b'#'] => Vec::new(),
                    [b'#', id @ ..] => match crate::html::decoded_id(id, paperust_doc::MAX_RUN_BYTES) {
                        Some(id) => id,
                        None => return,
                    },
                    url => crate::html::attribute_text(url, paperust_doc::MAX_RUN_BYTES),
                };
                // A word being read before the link goes on in it: the link starts with it.
                let at = if self.word.is_empty() { at } else { at.min(self.word_start) };
                self.ready.push(Ready::LinkStart(internal), at);
                self.in_link = true;
            }
            Token::LinkTextEnd if std::mem::take(&mut self.in_link) => {
                if self.word.is_empty() {
                    self.ready.push(Ready::LinkEnd, at);
                } else {
                    self.link_end_pending = true;
                }
            }
            Token::HeaderEnd => {
                self.end_word(WordEnd::Space);
                if self.open == Open::Words {
                    self.ready.push(Ready::Chapter, at);
                }
                self.end_block(at);
                self.bold = false;
                self.header = false;
            }
            Token::BoldStart | Token::BoldEnd => {
                self.end_word(WordEnd::Style);
                self.bold = token == Token::BoldStart;
            }
            Token::ItalicStart | Token::ItalicEnd => {
                self.end_word(WordEnd::Style);
                self.italic = token == Token::ItalicStart;
            }
            Token::ListItemStart(number) => {
                self.end_block(at);
                self.start_block(block(Role::ListItem, Align::Left), at);
                let marker = if number > 0 {
                    // A u8 and a dot fit in the four bytes ("255.").
                    let mut text = std::io::Cursor::new(&mut self.number[..]);
                    let _ = write!(text, "{number}.");
                    self.number_len = text.position() as u8;
                    Marker::Number
                } else {
                    Marker::Bullet
                };
                self.marker(marker, InlineStyle::REGULAR, at);
            }
            Token::CodeInline(span) => {
                self.end_word(WordEnd::Style);
                let italic = std::mem::replace(&mut self.italic, true);
                self.text = Some(TextCursor { span, code: Some(italic) });
            }
            Token::CodeBlockStart => {
                self.end_block(at);
                self.start_block(block(Role::Paragraph, Align::Left), at);
                self.marker(Marker::CodeStart, InlineStyle::ITALIC, at);
            }
            Token::CodeBlockEnd => {
                self.marker(Marker::CodeEnd, InlineStyle::ITALIC, at);
                self.end_block(at);
            }
            Token::HorizontalRule => {
                self.end_block(at);
                self.start_block(block(Role::Paragraph, Align::Center), at);
                self.marker(Marker::Rule, InlineStyle::REGULAR, at);
                self.end_block(at);
            }
            Token::BlockquoteStart => {
                self.end_block(at);
                self.start_block(block(Role::Quote, Align::Left), at);
                self.italic = true;
            }
            Token::BlockquoteEnd => {
                self.end_block(at);
                self.italic = false;
            }
            Token::ImageAltStart => {
                self.end_word(WordEnd::Space);
                self.marker(Marker::Image, InlineStyle::ITALIC, at);
            }
            Token::StrikeStart
            | Token::StrikeEnd
            | Token::LinkTextStart(_)
            | Token::LinkTextEnd
            | Token::LinkUrl(_)
            | Token::ImageAltEnd
            | Token::ImageUrl(_) => {}
        }
    }

    fn lend(&self, ready: Ready, at: u32) -> Located<'_> {
        let event = match ready {
            Ready::Language => Event::Language(self.language.unwrap_or_default()),
            Ready::Rtl => Event::Direction(Direction::Rtl),
            Ready::BlockStart(block) => Event::BlockStart(block),
            Ready::Word { style, glue } => Event::Run { text: &self.run, style, glue },
            Ready::Marker(Marker::Number, style) => {
                Event::Run { text: &self.number[..usize::from(self.number_len)], style, glue: false }
            }
            Ready::Marker(marker, style) => Event::Run { text: marker.text().as_bytes(), style, glue: false },
            Ready::SoftBreak => Event::SoftBreak,
            Ready::Chapter => Event::Chapter(&self.title),
            Ready::BlockEnd => Event::BlockEnd,
            Ready::Label(style, glue) => Event::Run { text: &self.label, style, glue },
            Ready::NoteRef => Event::NoteRef { spine: 0, id: std::str::from_utf8(&self.label).unwrap_or_default() },
            Ready::NoteStart => Event::NoteStart(std::str::from_utf8(&self.label).unwrap_or_default()),
            Ready::NoteEnd => Event::NoteEnd,
            Ready::LinkStart(internal) => {
                let href = std::str::from_utf8(&self.href).unwrap_or_default();
                Event::LinkStart(if internal { Link::Internal { spine: 0, id: href } } else { Link::External(href) })
            }
            Ready::LinkEnd => Event::LinkEnd,
            Ready::Target => Event::Target(std::str::from_utf8(&self.href).unwrap_or_default()),
        };
        Located { pos: SourcePos::new(0, at), event }
    }
}

/// The headings whose anchors are told apart ([`MarkdownSource::anchors`]).
const MAX_HEADING_ANCHORS: usize = 1024;

impl MarkdownSource {
    /// The anchor of a heading made unique as GitHub makes it: a second heading of the anchor
    /// `a` gets `a-1`, a third `a-2`.
    fn tell_apart(&mut self) {
        if self.href.is_empty() {
            return;
        }
        let key = paperust_doc::NoteId::hash(&self.href) as u32;
        let seen = match self.anchors.binary_search_by_key(&key, |(hash, _)| *hash) {
            Ok(at) => {
                let seen = &mut self.anchors[at].1;
                *seen = seen.saturating_add(1);
                *seen
            }
            Err(at) => {
                if self.anchors.len() < MAX_HEADING_ANCHORS {
                    self.anchors.insert(at, (key, 0));
                }
                0
            }
        };
        if seen > 0 {
            let suffix = format!("-{seen}");
            if self.href.len() + suffix.len() <= paperust_doc::MAX_RUN_BYTES {
                self.href.extend_from_slice(suffix.as_bytes());
            }
        }
    }
}

/// The text of a heading as it shows, from its line (from its `#`s on): without the `#`s
/// around it, the markers of emphasis (`*`, and `_` not inside a word), a link's URL (its text
/// kept), pictures, references to notes and HTML tags; escapes, entities and code kept as text.
fn heading_text(line: &[u8]) -> String {
    let line = String::from_utf8_lossy(line);
    let mut text = line.trim_start_matches('#').trim();
    // Closing `#`s count only after a space.
    let closed = text.trim_end_matches('#');
    if closed.len() < text.len() && (closed.is_empty() || closed.ends_with([' ', '\t'])) {
        text = closed.trim_end();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    // The end of a bracketed run from `from` (at an opening bracket) to its closing one.
    let closing = |from: usize, open: char, close: char| {
        let mut depth = 0;
        (from..chars.len()).find(|&index| {
            match chars[index] {
                c if c == open => depth += 1,
                c if c == close => depth -= 1,
                _ => {}
            }
            depth == 0
        })
    };
    while at < chars.len() {
        let c = chars[at];
        match c {
            '\\' if chars.get(at + 1).is_some_and(char::is_ascii_punctuation) => {
                out.push(chars[at + 1]);
                at += 2;
                continue;
            }
            '`' => {
                let run = chars[at..].iter().take_while(|c| **c == '`').count();
                let end = (at + run..chars.len()).find(|&index| {
                    chars[index..].iter().take_while(|c| **c == '`').count() == run
                        && chars.get(index.wrapping_sub(1)) != Some(&'`')
                });
                if let Some(end) = end {
                    out.extend(&chars[at + run..end]);
                    at = end + run;
                } else {
                    out.extend(&chars[at..at + run]);
                    at += run;
                }
                continue;
            }
            '!' if chars.get(at + 1) == Some(&'[') => {
                // A picture: nothing of it shows as text.
                if let Some(end) = closing(at + 1, '[', ']') {
                    at = end + 1;
                    if chars.get(at) == Some(&'(')
                        && let Some(end) = closing(at, '(', ')')
                    {
                        at = end + 1;
                    }
                    continue;
                }
            }
            '[' if chars.get(at + 1) == Some(&'^') => {
                if let Some(end) = closing(at, '[', ']') {
                    at = end + 1;
                    continue;
                }
            }
            ']' => {
                // The end of a link's text: its URL or label does not show.
                at += 1;
                let open = match chars.get(at) {
                    Some('(') => Some(('(', ')')),
                    Some('[') => Some(('[', ']')),
                    _ => None,
                };
                if let Some((open, close)) = open
                    && let Some(end) = closing(at, open, close)
                {
                    at = end + 1;
                }
                continue;
            }
            '<' => {
                if let Some(end) = (at..chars.len()).find(|&index| chars[index] == '>') {
                    let inner: String = chars[at + 1..end].iter().collect();
                    // An autolink shows its address; a tag shows nothing.
                    if !inner.contains(char::is_whitespace) && (inner.contains(':') || inner.contains('@')) {
                        out.push_str(&inner);
                    }
                    at = end + 1;
                    continue;
                }
            }
            '[' | '*' => {
                at += 1;
                continue;
            }
            '_' => {
                let inside = at > 0
                    && chars[at - 1].is_alphanumeric()
                    && chars.get(at + 1).is_some_and(|next| next.is_alphanumeric());
                if !inside {
                    at += 1;
                    continue;
                }
            }
            _ => {}
        }
        out.push(c);
        at += 1;
    }
    String::from_utf8(crate::html::attribute_text(out.as_bytes(), usize::MAX)).unwrap_or(out)
}

/// The anchor of a heading, as GitHub makes it from the text of the heading as it shows
/// ([`heading_text`]): in lower case, its spaces as hyphens, its letters, digits, hyphens and
/// underscores kept and everything else left out, at most [`paperust_doc::MAX_RUN_BYTES`]
/// bytes. Empty for a heading without such characters. A second heading of the same anchor is
/// told apart by [`MarkdownSource::tell_apart`].
fn heading_anchor(line: &[u8]) -> Vec<u8> {
    let text = heading_text(line);
    let mut anchor = String::new();
    for c in text.trim().chars().flat_map(char::to_lowercase) {
        let kept = match c {
            ' ' => '-',
            c if c.is_alphanumeric() || c == '-' || c == '_' => c,
            _ => continue,
        };
        if anchor.len() + kept.len_utf8() > paperust_doc::MAX_RUN_BYTES {
            break;
        }
        anchor.push(kept);
    }
    anchor.into_bytes()
}

/// Adds a word to a chapter title, separated by a space, if the title stays within
/// [`MAX_TITLE_BYTES`].
fn push_title_word(title: &mut String, word: &[u8]) {
    let word = String::from_utf8_lossy(word);
    let separator = usize::from(!title.is_empty());
    if title.len() + separator + word.len() <= MAX_TITLE_BYTES {
        if separator == 1 {
            title.push(' ');
        }
        title.push_str(&word);
    }
}

impl EventSource for MarkdownSource {
    fn next_event(&mut self) -> io::Result<Option<Located<'_>>> {
        loop {
            if let Some((ready, at)) = self.ready.pop() {
                return Ok(Some(self.lend(ready, at)));
            }
            if self.ended {
                return Ok(None);
            }
            self.step()?;
        }
    }

    /// The note is the paragraph of its definition, `[^label]:` to the next blank line; the file
    /// is read from its start, `at` is not needed. Only with notes on ([`CssRules::notes`]), once,
    /// before the first pull.
    fn select_note(&mut self, note: NoteId, _at: Option<u32>) -> io::Result<()> {
        if !self.notes || self.started || self.select.is_some() || note.spine != 0 {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        self.select = Some(note.id);
        Ok(())
    }

    fn pause(&mut self) {
        self.reader = None;
        self.line = Vec::new();
        self.line_loaded = false;
        if self.word.is_empty() {
            self.word = Vec::new();
        }
        // A word waiting in the queue is lent from `run`.
        if self.ready.is_empty() {
            self.run = Vec::new();
        }
    }

    fn progress(&self) -> Progress {
        Progress { done: self.offset, total: self.size }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The events of a file as text: one item per event, with its position.
    fn events(name: &str, bytes: &[u8], pause_every: usize) -> Vec<String> {
        let dir = scratch(name);
        let path = dir.join("book.md");
        std::fs::write(&path, bytes).unwrap();
        let mut source = MarkdownSource::new(&path);
        let mut out = Vec::new();
        let mut pulls = 0usize;
        let mut last = 0;
        while let Some(located) = source.next_event().unwrap() {
            assert!(located.pos.byte >= last, "positions go forward");
            last = located.pos.byte;
            out.push(show(&located));
            pulls += 1;
            if pulls.is_multiple_of(pause_every) {
                source.pause();
            }
        }
        assert_eq!(source.progress(), Progress { done: bytes.len() as u64, total: bytes.len() as u64 });
        std::fs::remove_dir_all(&dir).unwrap();
        out
    }

    /// An event as text, with its position.
    fn show(located: &Located) -> String {
        let shown = match located.event {
            Event::Language(tag) => format!("lang {tag}"),
            Event::Direction(direction) => format!("{direction:?}"),
            Event::BlockStart(block) => format!("<{:?} {:?}>", block.role, block.align),
            Event::Run { text, style, glue } => {
                let marks = match (style.bold, style.italic) {
                    (true, true) => "***",
                    (true, false) => "**",
                    (false, true) => "*",
                    (false, false) => "",
                };
                format!("{}{marks}{}{marks}", if glue { "+" } else { "" }, String::from_utf8_lossy(text))
            }
            Event::BlockEnd => "</>".to_string(),
            Event::SoftBreak => "/".to_string(),
            Event::Chapter(title) => format!("chapter {title}"),
            other => format!("{other:?}"),
        };
        format!("{}:{shown}", located.pos.byte)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paperust-markdown-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Pulls events until one shows as `until`, or to the end.
    fn pull_until(source: &mut MarkdownSource, until: &str) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(located) = source.next_event().unwrap() {
            out.push(show(&located));
            if out.last().is_some_and(|shown| shown.ends_with(until)) {
                break;
            }
        }
        out
    }

    #[test]
    fn a_line_that_changed_before_it_is_read_again_is_an_error() {
        let dir = scratch("changed");
        let path = dir.join("book.md");
        std::fs::write(
            &path,
            "alpha beta gamma delta
second line
",
        )
        .unwrap();
        let mut source = MarkdownSource::new(&path);
        pull_until(&mut source, ":alpha");
        // Paused in the middle of the first line, which is then cut short.
        source.pause();
        std::fs::write(
            &path, "alpha
",
        )
        .unwrap();
        for _ in 0..2 {
            let Err(error) = source.next_event() else { panic!("an error, at every pull") };
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        // The same with a file that ends before the line.
        std::fs::write(&path, "").unwrap();
        assert!(source.next_event().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_read_error_leaves_the_source_where_it_was() {
        let text = "# Title

alpha beta gamma
second line

third
";
        let expected = events("unbroken", text.as_bytes(), usize::MAX);
        let dir = scratch("unreadable");
        let path = dir.join("book.md");
        let unreadable = |path: &std::path::Path| {
            std::fs::remove_file(path).unwrap();
            // A folder opens, but cannot be read.
            std::fs::create_dir(path).unwrap();
        };
        let readable = |path: &std::path::Path| {
            std::fs::remove_dir(path).unwrap();
            std::fs::write(path, text).unwrap();
        };
        std::fs::write(&path, text).unwrap();
        let mut source = MarkdownSource::new(&path);
        let mut got = Vec::new();
        // Before the first byte is read, in the middle of a line and between lines.
        for until in ["", ":beta", ":second"] {
            if !until.is_empty() {
                got.extend(pull_until(&mut source, until));
            }
            source.pause();
            unreadable(&path);
            assert!(source.next_event().is_err());
            assert!(source.next_event().is_err());
            readable(&path);
        }
        got.extend(pull_until(&mut source, "\u{0}"));
        assert_eq!(got, expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const NOTED: &str =
        "Text[^1] and more[^n].\nNo note [^ x] or [^].\n\n[^1]: The note,\nlong.\n\nAfter.\n\n[^n]: Two\n";

    /// A reference is its label, raised, glued, then a `NoteRef`; a definition is left out to
    /// the blank line after it, where it was marked by `NoteStart` and `NoteEnd`.
    #[test]
    fn footnotes_are_references_and_definitions_are_left_out() {
        let expected = [
            "0:lang en",
            "0:<Paragraph Default>",
            "0:Text",
            "6:+1",
            "7:NoteRef { spine: 0, id: \"1\" }",
            "9:and",
            "13:more",
            "19:+n",
            "20:NoteRef { spine: 0, id: \"n\" }",
            "21:+.",
            "22:/",
            "23:No",
            "26:note",
            "31:[^",
            "34:x]",
            "37:or",
            "40:[^].",
            "44:/",
            "45:</>",
            "45:<Paragraph Default>",
            "46:</>",
            "46:NoteStart(\"1\")",
            "46:NoteEnd",
            "61:/",
            "67:/",
            "68:<Paragraph Default>",
            "69:After.",
            "75:/",
            "76:</>",
            "76:<Paragraph Default>",
            "77:</>",
            "77:NoteStart(\"n\")",
            "77:NoteEnd",
            "86:/",
        ];
        for pause_every in [1, 2, 1000] {
            assert_eq!(events("notes", NOTED.as_bytes(), pause_every), expected, "paused every {pause_every}");
        }
    }

    /// Off, the events of version 3; a note selected is the paragraph of its definition.
    #[test]
    fn footnotes_off_and_a_note_selected() {
        let dir = scratch("notes-select");
        let path = dir.join("book.md");
        std::fs::write(&path, NOTED).unwrap();
        let mut off = MarkdownSource::new(&path);
        off.set_css_rules(CssRules::VERSION_3);
        assert_eq!(off.select_note(NoteId::new(0, "1"), None).unwrap_err().kind(), io::ErrorKind::Unsupported);
        let words = pull_until(&mut off, "/");
        assert_eq!(words, ["0:lang en", "0:<Paragraph Default>", "0:Text[^1]", "9:and", "13:more[^n].", "22:/"]);
        let read = |label: &str| {
            let mut source = MarkdownSource::new(&path);
            source.select_note(NoteId::new(0, label), Some(3)).unwrap();
            let mut out = Vec::new();
            while let Some(located) = source.next_event().unwrap() {
                out.push(show(&located));
            }
            out
        };
        let note = read("1");
        let start = note.iter().position(|event| event.contains("NoteStart")).unwrap();
        assert_eq!(
            note[start..],
            [
                "46:NoteStart(\"1\")",
                "46:<Paragraph Default>",
                "52:The",
                "56:note,",
                "61:/",
                "62:long.",
                "67:/",
                "68:</>",
                "68:NoteEnd"
            ]
        );
        assert_eq!(read("n").last().map(String::as_str), Some("87:NoteEnd"));
        assert!(!read("missing").iter().any(|event| event.contains("NoteStart(\"missing")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Definitions on consecutive lines are notes each: one ends where the next starts, read
    /// alone too.
    #[test]
    fn consecutive_definitions_are_notes_each() {
        const DEFINED: &str = "A[^1] b[^2].\n\n[^1]: One.\n[^2]: Two.\n\nAfter.\n";
        let flow = events("consecutive", DEFINED.as_bytes(), 1000);
        let marks: Vec<&str> =
            flow.iter().map(String::as_str).filter(|event| event.contains("Note") || event.contains("After")).collect();
        assert_eq!(
            marks,
            [
                "4:NoteRef { spine: 0, id: \"1\" }",
                "10:NoteRef { spine: 0, id: \"2\" }",
                "14:NoteStart(\"1\")",
                "14:NoteEnd",
                "25:NoteStart(\"2\")",
                "25:NoteEnd",
                "37:After."
            ]
        );
        assert!(!flow.iter().any(|event| event.contains("One") || event.contains("Two")), "{flow:?}");
        let dir = scratch("consecutive-select");
        let path = dir.join("book.md");
        std::fs::write(&path, DEFINED).unwrap();
        let read = |label: &str| {
            let mut source = MarkdownSource::new(&path);
            source.select_note(NoteId::new(0, label), None).unwrap();
            // The note's own words: those after its start.
            let (mut words, mut started) = (Vec::new(), false);
            while let Some(located) = source.next_event().unwrap() {
                match located.event {
                    Event::NoteStart(_) => started = true,
                    Event::Run { text, .. } if started => words.push(String::from_utf8_lossy(text).into_owned()),
                    _ => {}
                }
            }
            words.join(" ")
        };
        assert_eq!(read("1"), "One.");
        assert_eq!(read("2"), "Two.");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Links: to the anchor of a heading (escaped) and out of the file; a word a link ends in is
    /// the link's, and a word cut by two links goes on glued into the second. Every heading is a
    /// target by the anchor GitHub gives it.
    #[test]
    fn links_and_heading_anchors() {
        let text = "## \u{c9}t\u{e9}, 2.0 & *more* ##\n\nSee [the top](#\u{e9}t\u{e9}-20--more), [a](#x)[b](b.md) \
                    [web](https://x.org/a_(b)).\n\n# !?\n";
        let expected = [
            "0:lang en",
            "0:<Paragraph Default>",
            "0:</>",
            "0:<Heading(2) Center>",
            "0:Target(\"\u{e9}t\u{e9}-20--more\")",
            "3:**\u{c9}t\u{e9},**",
            "10:**2.0**",
            "14:**&**",
            "17:***more***",
            "23:**##**",
            "25:chapter \u{c9}t\u{e9}, 2.0 & more ##",
            "25:</>",
            "25:/",
            "26:<Paragraph Default>",
            "27:See",
            "31:LinkStart(Internal { spine: 0, id: \"\u{e9}t\u{e9}-20--more\" })",
            "32:the",
            "36:top,",
            "36:LinkEnd",
            "59:LinkStart(Internal { spine: 0, id: \"x\" })",
            "60:a",
            "60:LinkEnd",
            "66:LinkStart(External(\"b.md\"))",
            "67:+b",
            "67:LinkEnd",
            "76:LinkStart(External(\"https://x.org/a_(b\"))",
            // The URL ends at the first parenthesis; the word goes on to the space.
            "77:web).",
            "77:LinkEnd",
            "103:/",
            "104:</>",
            "104:<Paragraph Default>",
            "105:</>",
            // A heading of no letters or digits has no anchor.
            "105:<Heading(1) Center>",
            "107:**!?**",
            "109:chapter !?",
            "109:</>",
            "109:/",
        ];
        for pause_every in [1, 3, 1000] {
            assert_eq!(events("links", text.as_bytes(), pause_every), expected, "paused every {pause_every}");
        }
        let dir = scratch("links-off");
        let path = dir.join("book.md");
        std::fs::write(&path, text).unwrap();
        let mut off = MarkdownSource::new(&path);
        off.set_css_rules(CssRules::VERSION_4);
        while let Some(located) = off.next_event().unwrap() {
            assert!(!matches!(located.event, Event::LinkStart(_) | Event::LinkEnd | Event::Target(_)));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The anchor of a heading is made from its text as it shows, as GitHub makes it: no markers
    /// of emphasis, a link's text without its URL, no pictures or note references, code and
    /// escapes kept; a heading of the same anchor again gets `-1`, `-2`.
    #[test]
    fn heading_anchors_are_those_github_gives() {
        for (line, anchor) in [
            ("# Some _emphasis_ and **bold** #", "some-emphasis-and-bold"),
            ("## snake_case name", "snake_case-name"),
            ("# A [link](http://x.org/y_(z)) and [ref][r] here", "a-link-and-ref-here"),
            ("# Code `a_b()` ![pic](p.png) note[^1]", "code-a_b--note"),
            ("# Esc \\_x\\_ &amp; &eacute;t\u{e9}", "esc-_x_--\u{e9}t\u{e9}"),
            ("# <span>Tag</span> <http://x.org>", "tag-httpxorg"),
            ("# C# #", "c"),
            ("# C#", "c"),
        ] {
            assert_eq!(String::from_utf8(heading_anchor(line.as_bytes())).unwrap(), anchor, "{line:?}");
        }
        let text = "# A\n\n# A *x*\n\n# A\n\n# A x\n\nTo [the third](#a-1) and [nothing]().\n";
        let events = events("anchors", text.as_bytes(), 1000);
        let shown: Vec<&str> = events
            .iter()
            .map(String::as_str)
            .filter(|event| event.contains("Target") || event.contains("Link"))
            .collect();
        assert_eq!(
            shown,
            [
                "0:Target(\"a\")",
                "5:Target(\"a-x\")",
                "14:Target(\"a-1\")",
                "19:Target(\"a-x-1\")",
                "29:LinkStart(Internal { spine: 0, id: \"a-1\" })",
                "34:LinkEnd",
            ]
        );
    }

    #[test]
    fn blocks_words_and_positions() {
        let text = "# Lorem *ipsum*\n\n- one\ntwo **b**old\n\n> quote\n";
        let expected = [
            "0:lang en",
            "0:<Paragraph Default>",
            "0:</>",
            "0:<Heading(1) Center>",
            "0:Target(\"lorem-ipsum\")",
            "2:**Lorem**",
            "9:***ipsum***",
            "15:chapter Lorem ipsum",
            "15:</>",
            // A soft break at every line end, even outside a block with words.
            "15:/",
            "16:<Paragraph Default>",
            "17:</>",
            "17:<ListItem Left>",
            "17:•",
            "19:one",
            "22:/",
            "23:two",
            "29:**b**",
            "32:+old",
            "35:/",
            "36:</>",
            "36:<Paragraph Default>",
            "37:</>",
            "37:<Quote Left>",
            "39:*quote*",
            "44:</>",
            "44:/",
        ];
        assert_eq!(events("blocks", text.as_bytes(), usize::MAX), expected);
        // Pausing after every event changes nothing.
        assert_eq!(events("paused", text.as_bytes(), 1), expected);
    }

    #[test]
    fn words_after_a_closed_block_are_dropped_until_a_blank_line() {
        let text = "```\ncode\n```\n\nafter\n";
        let events = events("fence", text.as_bytes(), 2);
        let runs: Vec<_> =
            events.iter().filter_map(|event| event.split_once(':').map(|(_, shown)| shown)).skip(1).collect();
        assert_eq!(
            runs,
            [
                "<Paragraph Default>",
                "</>",
                "<Paragraph Left>",
                "*[Code:*",
                "*...]*",
                "</>",
                // The dropped line and the closing fence's line end.
                "/",
                "/",
                "<Paragraph Left>",
                "*[Code:*",
                "*...]*",
                "</>",
                "/",
                "<Paragraph Default>",
                "after",
                "/",
                "</>"
            ]
        );
    }

    #[test]
    fn long_words_are_cut_and_positions_count_decoded_bytes() {
        // Windows-1251 "Лорем": two bytes a letter once decoded; a CRLF line end counts one.
        let mut text = b"\xCB\xEE\xF0\xE5\xEC\r\n".to_vec();
        text.extend(std::iter::repeat_n(b'x', 450));
        let events = events("cut", &text, usize::MAX);
        let words: Vec<_> = events.iter().filter(|event| event.contains("xx") || event.contains("Лорем")).collect();
        assert_eq!(words.len(), 4);
        assert_eq!(*words[0], "0:Лорем");
        assert_eq!(*words[1], format!("11:{}", "x".repeat(200)));
        assert_eq!(*words[2], format!("211:{}", "x".repeat(200)));
        assert_eq!(*words[3], format!("411:{}", "x".repeat(50)));
    }

    #[test]
    fn an_arabic_word_turns_the_text_even_when_dropped() {
        let events = events("arabic", "> a\nبب\n\nb".as_bytes(), usize::MAX);
        let turn = events.iter().position(|event| event.ends_with("Rtl")).unwrap();
        assert_eq!(events[turn], "4:Rtl");
        assert!(!events.iter().any(|event| event.ends_with(":بب")), "the line after a quote is dropped");
    }
}
