//! FictionBook 2 (`.fb2`), also inside a zip archive (`.fb2.zip`, `.fbz`), as document events.
//!
//! The file is read once, front to back. Every `<section>` but the first of the body starts a
//! new page ([`Event::PageBreak`], unless the page is still empty) and a chapter ([`Event::ChapterStart`]), which the first
//! `<title>` after it names ([`Event::TitleStart`]); a section that starts where its parent
//! started is the same chapter. Titles and subtitles are centred and bold; `<emphasis>` and
//! `<code>` are italic, `<strong>` bold; verses and text authors are left-aligned. An
//! `<empty-line/>`, and the end of a title or subtitle, and the start and end of a poem, a stanza,
//! a cite, an epigraph or an annotation add an empty line ([`Event::EmptyLine`]). The book's
//! `<lang>` is the [`Event::Language`] of its text. Only the first `<body>` is read; the others
//! hold notes. Elements nested deeper than [`MAX_DEPTH`] are skipped. A word is a run of its own,
//! cut after [`MAX_WORD_BYTES`] bytes, inside a character if one is there, as the filler before the
//! events cut it (the layout decodes leniently); the first Arabic word turns the rest of the book
//! right-to-left. The paginator lays the events out with
//! [`LongBlocks::MovingMark`](crate::LongBlocks) for long paragraphs.
//!
//! Pictures (`<image l:href="#id">`) are skipped unless [`Fb2Source::with_images`] gives an
//! [`ImageSink`]: then their `<binary>` is decoded ([`crate::fb2_binary`]) when the sink needs
//! it, and the picture becomes an [`Event::Image`] between blocks; one that cannot be shown is a
//! `[Image]` or `[Image: alt]` placeholder ([`Event::Marker`]) in a centred block of its own. The
//! paragraph a picture interrupts goes on in a new block after it.
//!
//! The element handling is a port of `Fb2Parser` of the C++ firmware, and its quirks are kept so
//! that the pages stay those of the filler before the events: words outside a block are
//! dropped; an empty block stays open and takes the words that come, in its style, also those
//! outside a `<p>`; a word right before `</title>`, without white space, loses the bold of the
//! title; a word right before a `<title>` is a word of that title. Unlike the C++ firmware, which
//! cuts a book into one file per section first, this source reads the whole book, so pages are
//! numbered through the book.
//!
//! The positions of the events are offsets in the decoded text: the file (or the entry of the
//! archive) transcoded to UTF-8 without its byte order mark, as the XML reader reads it. A run is
//! placed at the first byte of its word (a reference such as `&amp;` at its `&`, a word of a CDATA
//! section at its own bytes), other events at the markup that makes them; a word that markup
//! splits is placed no earlier than the events that markup made, so positions never go back. Its progress counts the bytes of the file.
//!
//! [`Fb2Source`] keeps the file open between batches, as the filler before it did: an archive
//! entry cannot be sought in, so reopening it would inflate the book from its start every
//! batch. A pause frees the buffer of the markup, keeping only the rest of a text that a batch
//! stopped in. A read error, or markup that cannot be read, leaves the source where it was: the
//! next pull opens the book again and skips to the end of the last markup read (an error in the
//! markup then comes again). `should_abort` ([`EventSource::next_event_or_abort`]) is polled once
//! per [`EVENTS_PER_ABORT_CHECK`] elements and texts, once per 64 KiB of a skipped element, and
//! before, during and after a picture is converted; a stop there is an error of kind
//! `Interrupted`, after which the next pull goes on.

use std::io::{self, BufRead, BufReader};
use std::path::PathBuf;

use paperust_doc::{
    Align, Block, Cell, Direction, Event, EventSource, Image, ImageHandle, ImageSink, InlineStyle, Link, Located,
    MAX_RUN_BYTES, NoteId, Picture, PictureBytes, Progress, Role, SourcePos,
};
use paperust_text::{Codepoints, normalize_nfc};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event as Xml};

use crate::encoding::Encoding;
use crate::fb2_binary::{BinaryIndex, BinaryReader};
use crate::html::Failure;
use crate::html::css::CssRules;
use crate::source::{
    EventLimit, OpenElements, Utf8Source, document_reader, open_book_source, restart, skip_text, unavailable,
};
use crate::zip::ZipLimits;

/// A run of this many bytes without whitespace is cut into separate words.
pub const MAX_WORD_BYTES: usize = 200;
/// Elements nested deeper than this are ignored.
pub const MAX_DEPTH: i32 = 100;
/// `should_abort` is polled once per this many elements and texts read.
pub const EVENTS_PER_ABORT_CHECK: u32 = 256;
const NO_DEPTH: i32 = i32::MAX;
/// Longest language tag kept from the book description.
const MAX_LANGUAGE_BYTES: usize = 32;
/// Largest XML event (a tag or a run of text between tags) the source accepts. Embedded images
/// are skipped before they reach this check; anything else of this size is not a book.
const MAX_EVENT_BYTES: usize = 128 * 1024;
/// Longest `alt` text of a picture shown in its placeholder.
const MAX_ALT_BYTES: usize = 200;
/// Longest id of a note, of a section or of the target of a link to a note; a longer one names
/// no note.
const MAX_NOTE_ID_BYTES: usize = 128;

// A word, and a placeholder of `[Image: ` and an alt text and `]`, are a run of their own;
// `normalize_nfc` never lengthens a word.
const _: () = assert!(MAX_WORD_BYTES <= paperust_doc::MAX_RUN_BYTES);
const _: () = assert!(MAX_ALT_BYTES + 9 <= paperust_doc::MAX_RUN_BYTES);

/// Elements that hold one left-aligned line or paragraph.
const PARAGRAPH_TAGS: [&[u8]; 2] = [b"v", b"text-author"];
/// Elements set off from the text by an empty line before and after.
const BLOCK_TAGS: [&[u8]; 5] = [b"poem", b"stanza", b"cite", b"epigraph", b"annotation"];

fn local_name(name: &[u8]) -> &[u8] {
    name.rsplit(|byte| *byte == b':').next().unwrap_or(name)
}

/// True if the first non-ASCII character of the word is Arabic.
fn is_arabic_word(word: &[u8]) -> bool {
    Codepoints::new(word)
        .find(|cp| *cp >= 0x80)
        .is_some_and(|cp| matches!(cp, 0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFE))
}

/// The error of the XML reader as an I/O error: a read error keeps its kind, broken markup is
/// `InvalidData`. Errors carry no messages, so the firmware carries none of their text.
fn xml_error(error: quick_xml::Error) -> io::Error {
    match error {
        quick_xml::Error::Io(error) => io::Error::from(error.kind()),
        _ => io::Error::from(io::ErrorKind::InvalidData),
    }
}

fn interrupted() -> io::Error {
    io::Error::from(io::ErrorKind::Interrupted)
}

/// An event waiting to be pulled.
#[derive(Debug, Clone, Copy)]
enum Ready {
    /// The tag in `Fb2Source::language`.
    Language,
    Rtl,
    BlockStart(Block),
    BlockEnd,
    /// The word in `Fb2Source::word`, glued to the one before.
    Word(InlineStyle, bool),
    /// The placeholder in `Fb2Source::buffer`.
    Marker,
    /// A picture of this size, its handle in `Fb2Source::image`.
    Image(u16, u16),
    EmptyLine,
    LineBreak,
    ChapterStart,
    TitleStart,
    TitleEnd,
    PageBreak,
    /// A reference to the note `Fb2Source::link_target`.
    NoteRef,
    /// The body of the note `Fb2Source::note_id`.
    NoteStart,
    NoteEnd,
    /// The link to `Fb2Source::href`: to an id of the book, or outside it.
    LinkStart(bool),
    LinkEnd,
    /// The element with the id `Fb2Source::target_id`.
    Target,
    TableStart,
    RowStart,
    CellStart(Cell),
    CellEnd,
    RowEnd,
    TableEnd,
}

/// The most events one step makes: a picture in a paragraph ends the word (its direction, its
/// run, the end of a link it ends) and the block, opens the placeholder's block, adds the
/// placeholder, ends it, and opens the block the paragraph goes on in: eight. A `<title>` makes
/// eight with its target.
const READY_SIZE: usize = 12;

/// Events made by a step and not pulled yet, with their positions, in a ring that needs no heap.
#[derive(Debug, Clone, Copy)]
struct Queue {
    items: [Ready; READY_SIZE],
    positions: [u32; READY_SIZE],
    head: u8,
    len: u8,
}

impl Queue {
    const EMPTY: Self = Self { items: [Ready::BlockEnd; READY_SIZE], positions: [0; READY_SIZE], head: 0, len: 0 };

    fn push(&mut self, ready: Ready, at: u64) {
        debug_assert!(usize::from(self.len) < READY_SIZE, "more events for one step than the queue holds");
        let index = (usize::from(self.head) + usize::from(self.len)) % READY_SIZE;
        (self.items[index], self.positions[index]) = (ready, SourcePos::at_offset(0, at).byte);
        self.len = (self.len + 1).min(READY_SIZE as u8);
    }

    fn pop(&mut self) -> Option<(Ready, u32)> {
        if self.len == 0 {
            return None;
        }
        let index = usize::from(self.head);
        self.head = ((index + 1) % READY_SIZE) as u8;
        self.len -= 1;
        Some((self.items[index], self.positions[index]))
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn has_word(&self) -> bool {
        (0..usize::from(self.len))
            .any(|index| matches!(self.items[(usize::from(self.head) + index) % READY_SIZE], Ready::Word(..)))
    }
}

/// The block that is open: its style, and whether a word went into it.
#[derive(Debug, Clone, Copy)]
struct Open {
    block: Block,
    words: bool,
}

/// A text being read word by word: `Fb2Source::text[start..end]`. Its byte `i` is at `at + i` of
/// the decoded text, or, for the character of a reference, all of it at `at`.
#[derive(Debug, Clone, Copy)]
struct TextCursor {
    // A text is at most `MAX_EVENT_BYTES` long.
    start: u32,
    end: u32,
    at: u64,
    reference: bool,
}

/// A picture of the body met, waiting for the next step, or for the next pull after a request to
/// stop came before or after its conversion. The sink keeps what it converted, so a picture
/// converted again is quickly done.
#[derive(Debug)]
struct PendingPicture {
    href: Option<Vec<u8>>,
    alt: Vec<u8>,
    at: u64,
    /// It was an empty element (`<image/>`): its end follows the picture.
    then_end: bool,
}

type XmlReader = Reader<EventLimit<BufReader<Utf8Source>>>;

/// The events of one FB2 book.
pub struct Fb2Source {
    path: PathBuf,
    /// Name of the book inside the zip archive at `path`, if the book is in an archive.
    entry: Option<String>,
    /// The limits of that archive ([`ZipLimits::DEFAULT`] unless [`crate::open`] sets them).
    pub(crate) zip: ZipLimits,
    reader: Option<XmlReader>,
    open_elements: OpenElements,
    started: bool,
    ended: bool,
    encoding: Encoding,
    /// The decoded offset at which the reader started, and the end of the last markup read.
    base: u64,
    done: u64,
    /// Bytes of the file read and its size, as of the last pull.
    consumed: u64,
    size: u64,
    /// Elements and texts read, for the polls of `should_abort`.
    xml_events: u32,
    /// The markup being read; while `text` is set, the text being read; while a `Marker` event
    /// waits, its placeholder.
    buffer: Vec<u8>,
    text: Option<TextCursor>,

    // Position in the document, as the filler before the events kept it.
    /// The bytes of the `<lang>` element while it is read (`in_language`), then the tag of the
    /// `Language` event, in UTF-8.
    language: Vec<u8>,
    in_language: bool,
    rtl: bool,
    depth: i32,
    skip_until_depth: i32,
    bold_until_depth: i32,
    italic_until_depth: i32,
    in_body: bool,
    in_title: bool,
    in_subtitle: bool,
    body_count: u32,
    first_section: bool,
    open: Option<Open>,

    /// The word being read, its position and whether it continues the word before. Once it is
    /// complete (`word_lent`), it is lent as the run of the step.
    word: Vec<u8>,
    word_lent: bool,
    word_start: u64,
    word_glued: bool,
    /// The last word ended at a change of style, and nothing separated it from what follows.
    after_style: bool,
    /// The handle of the picture of an `Image` event.
    image: ImageHandle,
    ready: Queue,

    /// Pictures: their sink, the binaries of the book once a picture needed them, and the
    /// picture that a request to stop held back.
    images: Option<Box<dyn ImageSink>>,
    binaries: Option<BinaryIndex>,
    /// The index could not be made (the card failed); it is not tried again by this source.
    binaries_failed: bool,
    binary_reader: BinaryReader,
    picture: Option<Box<PendingPicture>>,

    /// Notes ([`CssRules::notes`]): links of `type="note"` are references, and the sections
    /// with ids of the bodies after the first are notes.
    notes: bool,
    /// The depth of the link to a note being read, and whether a word of it was lent.
    link: Option<i32>,
    link_words: bool,
    /// The id the link points at, then that of the `NoteRef` waiting.
    link_target: Vec<u8>,
    /// The id of the `NoteStart` waiting.
    note_id: Vec<u8>,
    /// The note to read ([`EventSource::select_note`]): the hash of its id.
    select: Option<u64>,
    /// The depth of the section of that note while it is read.
    note_depth: i32,

    /// Links and targets ([`CssRules::links`]).
    links: bool,
    /// The depth of the `<a>` of the link being read.
    href_depth: Option<i32>,
    /// The id the link leads to, or its URL, of the `LinkStart` waiting.
    href: Vec<u8>,
    /// The link ended inside the word being read: its `LinkEnd` follows the word's run.
    link_end_pending: bool,
    /// The id of the `Target` waiting.
    target_id: Vec<u8>,

    /// Tables ([`CssRules::tables`]): the depth of the `<table>` being read, of its row and of
    /// its cell, or [`NO_DEPTH`]; whether its events started (at its first row or cell).
    tables: bool,
    table_depth: i32,
    row_depth: i32,
    cell_depth: i32,
    table_started: bool,
    /// A paragraph of the cell ended: its next word starts a line.
    line_pending: bool,
}

impl Fb2Source {
    /// The events of the FB2 book at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            entry: None,
            zip: ZipLimits::DEFAULT,
            reader: None,
            open_elements: OpenElements::default(),
            started: false,
            ended: false,
            encoding: Encoding::Utf8,
            base: 0,
            done: 0,
            consumed: 0,
            size: 0,
            xml_events: 0,
            buffer: Vec::new(),
            text: None,
            language: Vec::new(),
            in_language: false,
            rtl: false,
            depth: 0,
            skip_until_depth: NO_DEPTH,
            bold_until_depth: NO_DEPTH,
            italic_until_depth: NO_DEPTH,
            in_body: false,
            in_title: false,
            in_subtitle: false,
            body_count: 0,
            first_section: true,
            open: None,
            word: Vec::new(),
            word_lent: false,
            word_start: 0,
            word_glued: false,
            after_style: false,
            image: ImageHandle(0),
            ready: Queue::EMPTY,
            images: None,
            binaries: None,
            binaries_failed: false,
            binary_reader: BinaryReader::default(),
            picture: None,
            notes: CssRules::CURRENT.notes,
            link: None,
            link_words: false,
            link_target: Vec::new(),
            note_id: Vec::new(),
            select: None,
            note_depth: NO_DEPTH,
            links: CssRules::CURRENT.links,
            href_depth: None,
            href: Vec::new(),
            link_end_pending: false,
            target_id: Vec::new(),
            tables: CssRules::CURRENT.tables,
            table_depth: NO_DEPTH,
            row_depth: NO_DEPTH,
            cell_depth: NO_DEPTH,
            table_started: false,
            line_pending: false,
        }
    }

    /// The events of the FB2 book stored as `entry` in the zip archive at `path`.
    pub fn new_zip_entry(path: impl Into<PathBuf>, entry: impl Into<String>) -> Self {
        Self { entry: Some(entry.into()), ..Self::new(path) }
    }

    /// Hands the pictures of the book to `sink`; without one they are skipped.
    pub fn with_images(mut self, sink: Box<dyn ImageSink>) -> Self {
        self.images = Some(sink);
        self
    }

    /// Reads notes by `rules.notes` ([`CssRules::notes`], on unless set). Only before the first
    /// pull.
    pub fn set_css_rules(&mut self, rules: CssRules) {
        self.notes = rules.notes;
        self.links = rules.links;
        self.tables = rules.tables;
    }

    /// Whether a word that the element `name` cuts is glued: one of style, and with notes a
    /// link (to a note) and what may be around one.
    fn glues(&self, name: &[u8]) -> bool {
        is_style(name) || (self.notes && matches!(local_name(name), b"a" | b"sup" | b"sub"))
    }

    /// The note is being read ([`EventSource::select_note`]).
    fn in_note(&self) -> bool {
        self.note_depth != NO_DEPTH
    }

    /// The tag of the book's `<lang>` as the book gives it, trimmed, once its description has
    /// been read; it is the [`Event::Language`] of the text. The paginator picks the hyphenation
    /// patterns by it.
    pub fn language(&self) -> Option<&str> {
        Some(self.tag()).filter(|tag| !tag.is_empty())
    }

    /// The tag of the book's `<lang>`, once it is read.
    fn tag(&self) -> &str {
        // Valid UTF-8 once the element ends; the text of an element still open is no tag.
        if self.in_language { "" } else { std::str::from_utf8(&self.language).unwrap_or_default() }
    }

    fn style(&self) -> InlineStyle {
        InlineStyle::new(self.bold_until_depth < NO_DEPTH, self.italic_until_depth < NO_DEPTH)
    }

    /// Opens the book; after an error, again, and skips to the end of the last markup read.
    fn open(&mut self) -> io::Result<()> {
        let source = open_book_source(&self.path, self.entry.as_deref(), self.zip)?;
        let (encoding, size) = (source.encoding(), source.progress().1);
        let mut input = BufReader::new(source);
        if self.started {
            let mut left = self.done;
            while left > 0 {
                let available = input.fill_buf()?.len();
                if available == 0 {
                    // The book got shorter since it was read.
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                let skip = usize::try_from(left).map_or(available, |left| left.min(available));
                input.consume(skip);
                left -= skip as u64;
            }
        }
        (self.encoding, self.size, self.consumed) = (encoding, size, input.get_ref().progress().0);
        self.reader = Some(document_reader(EventLimit::new(input, MAX_EVENT_BYTES)));
        self.open_elements = OpenElements::default();
        self.base = self.done;
        self.started = true;
        Ok(())
    }

    fn position(&self) -> u64 {
        self.base + self.reader.as_ref().map_or(0, Reader::buffer_position)
    }

    fn update_progress(&mut self) {
        if let Some(reader) = &self.reader {
            self.consumed = reader.get_ref().inner().get_ref().progress().0;
        }
    }

    /// One step of reading: a word of a text, a picture, or an element. Queues the events it
    /// makes. After an error the reader is dropped, so that the next pull opens the book again.
    fn step(&mut self, should_abort: &mut dyn FnMut() -> bool) -> io::Result<()> {
        // The events of the last step are pulled: the next word starts.
        if std::mem::take(&mut self.word_lent) {
            self.word.clear();
        }
        if self.picture.is_some() {
            return self.picture_step(should_abort);
        }
        if self.text.is_some() {
            self.text_step();
            return Ok(());
        }
        if self.reader.is_none() {
            self.open()?;
        }
        self.xml_events = self.xml_events.wrapping_add(1);
        if self.xml_events.is_multiple_of(EVENTS_PER_ABORT_CHECK) && should_abort() {
            return Err(interrupted());
        }
        let read = self.read_markup(should_abort);
        self.update_progress();
        // After a stop the reader is where it was; after an error it is not to be trusted.
        if read.as_ref().is_err_and(|error| error.kind() != io::ErrorKind::Interrupted) {
            self.reader = None;
        }
        read
    }

    fn read_markup(&mut self, should_abort: &mut dyn FnMut() -> bool) -> io::Result<()> {
        let Some(reader) = self.reader.as_mut() else { return Ok(()) };
        // The content of skipped elements, typically a base64 image of hundreds of kilobytes, is
        // discarded straight from the input instead of being collected.
        if self.skip_until_depth < self.depth {
            loop {
                let (skipped, found) = skip_text(reader.get_mut().inner_mut())?;
                self.base += skipped;
                if found {
                    break;
                }
                // Megabytes of a skipped element are stopped as often as markup is.
                if should_abort() {
                    return Err(interrupted());
                }
            }
        }
        reader.get_mut().refill(MAX_EVENT_BYTES);
        let at = self.base + reader.buffer_position();
        let mut buffer = std::mem::take(&mut self.buffer);
        buffer.clear();
        // A text, as the address and length of its bytes in the buffer and its position, or the
        // character of a reference.
        let (mut text, mut reference) = (None, None);
        let read = reader.read_event_into(&mut buffer).map_err(xml_error).map(|event| {
            self.done = self.base + self.reader.as_ref().map_or(0, Reader::buffer_position);
            if !self.open_elements.track(&event) {
                // Frees the reader's stack of open names; see `restart`.
                if let Some(reader) = self.reader.take() {
                    self.base = self.done;
                    self.reader = Some(restart(reader));
                }
                self.open_elements = OpenElements::default();
            }
            let range = |bytes: &[u8]| (bytes.as_ptr() as usize, bytes.len());
            match event {
                Xml::Eof => self.end_of_book(),
                Xml::Start(element) => {
                    self.after_style &= self.glues(element.name().as_ref().as_bytes());
                    self.on_start(&element, at, false);
                }
                Xml::End(element) => {
                    self.after_style &= self.glues(element.name().as_ref().as_bytes());
                    self.on_end(element.name().as_ref().as_bytes(), at);
                }
                Xml::Empty(element) => {
                    self.after_style &= self.glues(element.name().as_ref().as_bytes());
                    // The end of a picture comes after its events.
                    if !self.on_start(&element, at, true) {
                        self.on_end(element.name().as_ref().as_bytes(), at);
                    }
                }
                Xml::Text(content) => text = Some((range(content.as_bytes()), at)),
                // The buffer holds the whole section, from its `<`.
                Xml::CData(content) => text = Some((range(content.as_bytes()), at)),
                Xml::GeneralRef(name) => reference = reference_char(name.as_bytes()),
                _ => {}
            }
        });
        self.buffer = buffer;
        // The text is a slice of the buffer: `read_event_into` appends the event to it.
        let text = text.and_then(|((address, len), at)| {
            let start = address.checked_sub(self.buffer.as_ptr() as usize)?;
            (start + len <= self.buffer.len()).then_some((start, start + len, at))
        });
        if let Some((start, end, at)) = text {
            self.on_text(start, end, at, false);
        }
        if let Some(ch) = reference {
            self.buffer.clear();
            self.buffer.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            self.on_text(0, self.buffer.len(), at, true);
        }
        read
    }

    fn end_of_book(&mut self) {
        let at = self.position();
        self.finish_block(at);
        self.end_table(at);
        // An empty block that is still open ends with the book.
        if self.open.take().is_some() {
            self.push(Ready::BlockEnd, at);
        }
        self.ended = true;
        self.update_progress();
        self.reader = None;
    }

    /// A word is being collected (and not lent as the run of this step).
    fn has_word(&self) -> bool {
        !self.word_lent && !self.word.is_empty()
    }

    /// Queues an event other than a word. A word being read comes after it, so it is placed at
    /// the event's position if it began before: positions never go back.
    fn push(&mut self, ready: Ready, at: u64) {
        if self.table_started && matches!(ready, Ready::EmptyLine) {
            // A table has no empty lines: its rows are set apart by their rules.
            return;
        }
        if self.has_word() {
            self.word_start = self.word_start.max(at);
        }
        self.ready.push(ready, at);
    }

    /// Moves the collected word into the open block: the word is lent as a run from where it was
    /// collected, and the next step starts the next word. Without a block the word is dropped.
    fn flush_word(&mut self) {
        if !self.has_word() {
            return;
        }
        let Some(open) = self.open.as_mut() else {
            self.word.clear();
            if std::mem::take(&mut self.link_end_pending) {
                self.ready.push(Ready::LinkEnd, self.word_start);
            }
            return;
        };
        open.words = true;
        debug_assert!(!self.ready.has_word(), "two words in one step");
        if std::mem::take(&mut self.line_pending) {
            self.ready.push(Ready::LineBreak, self.word_start);
        }
        self.word_lent = true;
        normalize_nfc(&mut self.word);
        if !self.rtl && is_arabic_word(&self.word) {
            self.rtl = true;
            self.ready.push(Ready::Rtl, self.word_start);
        }
        let style = self.style();
        self.ready.push(Ready::Word(style, self.word_glued), self.word_start);
        if std::mem::take(&mut self.link_end_pending) {
            self.ready.push(Ready::LinkEnd, self.word_start);
        }
        self.link_words |= self.link.is_some();
    }

    /// The end of the link being read, if any: after the word being read, which the link does
    /// not cut, or now.
    fn end_href(&mut self, at: u64) {
        if std::mem::take(&mut self.link_end_pending) {
            self.push(Ready::LinkEnd, at);
        }
        if self.href_depth.take().is_none() {
            return;
        }
        if self.has_word() {
            self.link_end_pending = true;
        } else {
            self.push(Ready::LinkEnd, at);
        }
    }

    /// Ends the word at a change of style; a word after it, without white space between, is glued.
    fn flush_word_at_style(&mut self) {
        let had_word = self.has_word();
        self.flush_word();
        if had_word && self.open.is_some() {
            self.after_style = true;
        }
    }

    /// Opens a block of `block`'s style: an empty block open now takes the style instead.
    fn start_text_block(&mut self, block: Block, at: u64) {
        if self.table_started {
            // No block opens in a table: in a cell a paragraph is a new line of the cell.
            self.make_pages(at);
            return;
        }
        match self.open {
            Some(open) if !open.words => {
                if open.block != block {
                    self.push(Ready::BlockEnd, at);
                    self.push(Ready::BlockStart(block), at);
                }
                self.open = Some(Open { block, words: false });
                return;
            }
            Some(_) => self.make_pages(at),
            None => {}
        }
        self.push(Ready::BlockStart(block), at);
        self.open = Some(Open { block, words: false });
    }

    /// Ends the open block if it has words; an empty block stays open.
    fn make_pages(&mut self, at: u64) {
        if self.table_started {
            self.flush_word();
        }
        if self.open.is_none_or(|open| !open.words) {
            return;
        }
        self.flush_word();
        if self.table_started {
            // The next words of a cell go on in a line of their own.
            if let Some(open) = self.open.as_mut() {
                open.words = false;
            }
            self.line_pending = self.cell_depth != NO_DEPTH;
            return;
        }
        self.push(Ready::BlockEnd, at);
        self.open = None;
    }

    fn finish_block(&mut self, at: u64) {
        self.flush_word();
        self.make_pages(at);
    }

    /// The paragraph style of a `<p>`: centred in a title or subtitle.
    fn paragraph_block(&self) -> Block {
        if self.in_title && self.in_note() {
            // The number a note is titled with, at the size of the text.
            Block::new(Role::Heading(3), Align::Center)
        } else if self.in_title {
            Block::new(Role::Heading(1), Align::Center)
        } else if self.in_subtitle {
            Block::new(Role::Heading(2), Align::Center)
        } else {
            Block::PARAGRAPH
        }
    }

    /// An element starts. Returns true if it is a picture that waits for the next step, and the
    /// end of an `empty` element comes after it.
    fn on_start(&mut self, element: &BytesStart, at: u64, empty: bool) -> bool {
        let name = element.name();
        let name = local_name(name.as_ref().as_bytes());
        if self.depth >= MAX_DEPTH || self.skip_until_depth < self.depth {
            self.depth += 1;
            return false;
        }
        if name == b"binary" {
            self.skip_until_depth = self.depth;
            self.depth += 1;
            return false;
        }
        if name == b"body" {
            self.body_count += 1;
            // Only the first body is the book; the others hold notes.
            self.in_body = self.body_count == 1;
            if self.in_body && self.select.is_some() {
                // A note is looked for in the notes, which come after the book.
                (self.in_body, self.skip_until_depth) = (false, self.depth);
            }
            self.depth += 1;
            return false;
        }
        if !self.in_body {
            if name == b"lang" && self.body_count == 0 {
                self.language.clear();
                self.in_language = true;
            }
            if !(name == b"section" && self.body_count > 1 && self.notes && self.note_section(element, at)) {
                self.depth += 1;
                return false;
            }
        }

        let mut picture = false;
        match name {
            b"section" => {
                if !self.first_section {
                    self.finish_block(at);
                    self.push(Ready::ChapterStart, at);
                    self.push(Ready::PageBreak, at);
                } else {
                    self.push(Ready::ChapterStart, at);
                }
                self.first_section = false;
                if let Some(images) = self.images.as_mut() {
                    images.start_part();
                }
            }
            b"title" | b"subtitle" => {
                if name == b"title" {
                    self.in_title = true;
                    // The first title after a section start names the section; a word that
                    // comes right before the title, without white space, is a word of it.
                    let word = self.has_word() && self.open.is_some();
                    self.push(Ready::TitleStart, if word { self.word_start } else { at });
                } else {
                    self.in_subtitle = true;
                }
                self.bold_until_depth = self.bold_until_depth.min(self.depth);
                self.finish_block(at);
                let role = match name {
                    _ if self.in_note() => Role::Heading(3),
                    b"title" => Role::Heading(1),
                    _ => Role::Heading(2),
                };
                self.start_text_block(Block::new(role, Align::Center), at);
            }
            b"p" => {
                if self.open.is_none() {
                    self.start_text_block(self.paragraph_block(), at);
                }
            }
            b"emphasis" | b"code" => {
                self.flush_word_at_style();
                self.italic_until_depth = self.italic_until_depth.min(self.depth);
            }
            b"strong" => {
                self.flush_word_at_style();
                self.bold_until_depth = self.bold_until_depth.min(self.depth);
            }
            b"image" => picture = self.on_image(element, at, empty),
            b"a" if !empty => {
                if let Some(target) = note_link(element).filter(|_| self.notes && self.link.is_none()) {
                    // The reference is a word of its own, glued to the word it follows.
                    self.flush_word_at_style();
                    (self.link, self.link_words, self.link_target) = (Some(self.depth), false, target);
                } else if let Some((internal, href)) = plain_link(element).filter(|_| self.links && !self.in_note()) {
                    if self.link_end_pending {
                        // The word the last link ended in is its own: the word goes on in this
                        // link, glued.
                        self.flush_word_at_style();
                    }
                    // Links do not nest: one open ends.
                    self.end_href(at);
                    self.link_end_pending = false;
                    (self.href_depth, self.href) = (Some(self.depth), href);
                    self.push(Ready::LinkStart(internal), at);
                }
            }
            b"empty-line" => {
                self.finish_block(at);
                self.push(Ready::EmptyLine, at);
            }
            b"table" | b"tr" | b"td" | b"th" if self.tables => self.start_table_part(name, element, at),
            _ if PARAGRAPH_TAGS.contains(&name) => {
                if self.open.is_none() {
                    self.start_text_block(Block::new(Role::Paragraph, Align::Left), at);
                }
            }
            _ if BLOCK_TAGS.contains(&name) => {
                self.finish_block(at);
                self.push(Ready::EmptyLine, at);
            }
            _ => {}
        }
        if self.links
            && !self.in_note()
            && let Some(id) = element_id(element)
        {
            self.target_id = id;
            self.push(Ready::Target, at);
        }
        self.depth += 1;
        picture
    }

    /// An element of a table ([`CssRules::tables`]) starts: the table, a row, a cell (`th` a
    /// header, bold). A table inside a cell is read as lines and words of the cell: its rows
    /// start lines.
    fn start_table_part(&mut self, name: &[u8], element: &BytesStart, at: u64) {
        let depth = self.depth;
        let nested = self.table_depth != NO_DEPTH && self.table_depth < depth && name == b"table";
        if nested || (self.table_depth != NO_DEPTH && self.cell_depth < depth) {
            if name == b"tr" {
                self.make_pages(at);
            } else {
                self.flush_word();
            }
            return;
        }
        if name == b"table" {
            self.finish_block(at);
            self.table_depth = depth;
            return;
        }
        if self.table_depth == NO_DEPTH {
            return;
        }
        self.flush_word();
        if !self.table_started {
            // The empty block before the table ends: the table is no block.
            if self.open.take().is_some() {
                self.push(Ready::BlockEnd, at);
            }
            self.push(Ready::TableStart, at);
            self.table_started = true;
        }
        if name == b"tr" {
            self.end_table_row(at);
            self.push(Ready::RowStart, at);
            self.row_depth = depth;
            return;
        }
        self.end_table_cell(at);
        if self.row_depth == NO_DEPTH {
            // A cell outside a row opens one of no element.
            self.push(Ready::RowStart, at);
            self.row_depth = -1;
        }
        let (mut colspan, mut rowspan) = (0, 0);
        for attribute in element.attributes().with_checks(false).flatten() {
            match local_name(attribute.key.as_ref().as_bytes()) {
                b"colspan" => colspan = crate::html::span_value(attribute.value.as_bytes(), crate::html::MAX_COLSPAN),
                b"rowspan" => rowspan = crate::html::span_value(attribute.value.as_bytes(), crate::html::MAX_ROWSPAN),
                _ => {}
            }
        }
        let header = name == b"th";
        self.push(Ready::CellStart(Cell { header, ..Cell::DATA }.spanning(colspan, rowspan)), at);
        if header {
            self.bold_until_depth = self.bold_until_depth.min(depth);
        }
        self.cell_depth = depth;
        self.open = Some(Open { block: Block::PARAGRAPH, words: false });
        self.after_style = false;
    }

    /// The cell open ends.
    fn end_table_cell(&mut self, at: u64) {
        if self.cell_depth == NO_DEPTH {
            return;
        }
        self.flush_word();
        self.push(Ready::CellEnd, at);
        (self.cell_depth, self.open, self.after_style, self.line_pending) = (NO_DEPTH, None, false, false);
    }

    /// The row open ends, with its cell.
    fn end_table_row(&mut self, at: u64) {
        self.end_table_cell(at);
        if self.row_depth != NO_DEPTH {
            self.push(Ready::RowEnd, at);
            self.row_depth = NO_DEPTH;
        }
    }

    /// The table ends, with its row and cell.
    fn end_table(&mut self, at: u64) {
        if self.table_depth == NO_DEPTH {
            return;
        }
        self.end_table_row(at);
        if self.table_started {
            self.push(Ready::TableEnd, at);
        }
        (self.table_depth, self.table_started) = (NO_DEPTH, false);
    }

    /// A section of a body after the first, whose id makes it a note: in the flow, a
    /// `NoteStart` and its `NoteEnd` mark where it is; the note selected is read, its section
    /// as the book's, between the two. Returns true if the section is read.
    fn note_section(&mut self, element: &BytesStart, at: u64) -> bool {
        let Some(id) = element_id(element) else { return false };
        match self.select {
            None => {
                self.note_id = id;
                self.push(Ready::NoteStart, at);
                self.push(Ready::NoteEnd, at);
                false
            }
            Some(selected) if !self.in_note() && NoteId::hash(&id) == selected => {
                self.note_id = id;
                self.push(Ready::NoteStart, at);
                (self.note_depth, self.in_body, self.first_section) = (self.depth, true, true);
                true
            }
            _ => false,
        }
    }

    fn on_end(&mut self, name: &[u8], at: u64) {
        let name = local_name(name);
        if matches!(name, b"emphasis" | b"code" | b"strong") {
            self.flush_word_at_style();
        }
        if self.table_started && matches!(name, b"th" | b"td" | b"tr" | b"table") {
            // The last word of a header cell, while it is still bold.
            self.flush_word();
        }
        self.depth -= 1;
        if self.depth <= self.bold_until_depth {
            self.bold_until_depth = NO_DEPTH;
        }
        if self.depth <= self.italic_until_depth {
            self.italic_until_depth = NO_DEPTH;
        }
        if self.skip_until_depth == self.depth {
            self.skip_until_depth = NO_DEPTH;
            return;
        }
        if !self.in_body {
            if name == b"lang" && std::mem::take(&mut self.in_language) {
                self.language = String::from_utf8_lossy(&self.language).trim().as_bytes().to_vec();
                self.push(Ready::Language, at);
            }
            return;
        }

        if name == b"a" && self.href_depth == Some(self.depth) {
            self.end_href(at);
            return;
        }
        if name == b"a" && self.link == Some(self.depth) {
            // The word that ends the reference, then the reference; the word after it is glued.
            self.flush_word_at_style();
            self.link = None;
            if std::mem::take(&mut self.link_words) {
                self.push(Ready::NoteRef, at);
            }
            return;
        }
        if name == b"section" && self.note_depth == self.depth {
            // The note is read: the stream ends with it.
            self.finish_block(at);
            if self.open.take().is_some() {
                self.push(Ready::BlockEnd, at);
            }
            self.push(Ready::NoteEnd, at);
            (self.note_depth, self.in_body, self.ended, self.reader) = (NO_DEPTH, false, true, None);
            return;
        }
        if self.table_depth != NO_DEPTH {
            if self.cell_depth == self.depth {
                self.end_table_cell(at);
            } else if self.row_depth == self.depth {
                self.end_table_row(at);
            } else if self.table_depth == self.depth {
                self.end_table(at);
            }
        }
        match name {
            b"body" => {
                // A link open at the end of the book ends with it, and so does a table.
                self.end_href(at);
                self.end_table(at);
                self.in_body = false;
            }
            b"title" | b"subtitle" => {
                if name == b"title" {
                    // The last word, while it still counts as part of the title.
                    self.flush_word();
                    self.in_title = false;
                    self.push(Ready::TitleEnd, at);
                } else {
                    self.in_subtitle = false;
                }
                self.finish_block(at);
                // In the sheet of a note read alone, its text follows its title closely.
                if !self.in_note() {
                    self.push(Ready::EmptyLine, at);
                }
            }
            b"p" => self.finish_block(at),
            _ if PARAGRAPH_TAGS.contains(&name) => self.finish_block(at),
            _ if BLOCK_TAGS.contains(&name) => {
                self.finish_block(at);
                self.push(Ready::EmptyLine, at);
            }
            _ => {}
        }
    }

    /// A text of the markup: `buffer[start..end]`, at `at` (see [`TextCursor`]).
    fn on_text(&mut self, start: usize, end: usize, at: u64, reference: bool) {
        if self.skip_until_depth < self.depth {
            return;
        }
        if !self.in_body {
            if self.in_language {
                let text = &self.buffer[start..end];
                let room = MAX_LANGUAGE_BYTES.saturating_sub(self.language.len());
                self.language.extend_from_slice(&text[..text.len().min(room)]);
            }
            return;
        }
        self.text = Some(TextCursor { start: start as u32, end: end as u32, at, reference });
    }

    /// Reads the bytes of the text until a word is ready or the text ends.
    fn text_step(&mut self) {
        let Some(mut text) = self.text else { return };
        while text.start < text.end && self.ready.is_empty() {
            let index = text.start as usize;
            let byte = self.buffer[index];
            let is_space = matches!(byte, b' ' | b'\r' | b'\n' | b'\t');
            if self.has_word() && (is_space || self.word.len() >= MAX_WORD_BYTES) {
                self.flush_word();
                if !self.ready.is_empty() {
                    // The word is lent; this byte waits for the next step.
                    break;
                }
            }
            text.start += 1;
            if is_space {
                self.after_style = false;
            } else {
                if self.word.is_empty() {
                    self.word_start = if text.reference { text.at } else { text.at + index as u64 };
                    self.word_glued = self.after_style;
                }
                self.word.push(byte);
            }
        }
        self.text = (text.start < text.end).then_some(text);
    }

    /// A picture in the body: shown, or a placeholder, between the blocks. The paragraph it
    /// interrupts goes on in a new block after it. Returns true if the picture waits for the
    /// next step ([`Fb2Source::picture_step`]); without an image sink it is skipped.
    fn on_image(&mut self, element: &BytesStart, at: u64, then_end: bool) -> bool {
        // A picture in a table is left out, as without pictures: a table holds no picture.
        if self.images.is_none() || self.table_started {
            return false;
        }
        let mut href = None;
        let mut alt = Vec::new();
        for attribute in element.attributes().with_checks(false).flatten() {
            let key = attribute.key.as_ref();
            match local_name(key.as_bytes()) {
                b"href" => href = Some(crate::html::attribute_text(attribute.value.as_bytes(), MAX_ALT_BYTES + 1)),
                b"alt" => alt = crate::html::attribute_text(attribute.value.as_bytes(), MAX_ALT_BYTES),
                _ => {}
            }
        }
        self.picture = Some(Box::new(PendingPicture { href, alt, at, then_end }));
        true
    }

    /// Converts the waiting picture and makes its events. A request to stop before, during or after
    /// the conversion keeps it waiting: the sink may take a stop for a failure, and a caller that
    /// says stop once is not asked again.
    fn picture_step(&mut self, should_abort: &mut dyn FnMut() -> bool) -> io::Result<()> {
        let Some(picture) = self.picture.as_ref() else { return Ok(()) };
        // Conversion can take seconds: a request to stop is honoured before and after.
        if should_abort() {
            return Err(interrupted());
        }
        let mut stopped = false;
        let mut watched = || {
            stopped = stopped || should_abort();
            stopped
        };
        let outcome = match picture.href.as_deref().and_then(|href| href.strip_prefix(b"#")) {
            Some(id) if !id.is_empty() && id.len() <= MAX_ALT_BYTES => {
                let id = String::from_utf8_lossy(id).into_owned();
                let key = format!("#{id}");
                let mut bytes = Binary {
                    path: &self.path,
                    entry: self.entry.as_deref(),
                    zip: self.zip,
                    encoding: self.encoding,
                    binaries: &mut self.binaries,
                    failed: &mut self.binaries_failed,
                    reader: &mut self.binary_reader,
                    id: &id,
                };
                match self.images.as_mut() {
                    Some(images) => images.picture(key.as_bytes(), &mut bytes, &mut watched),
                    None => Picture::Missing,
                }
            }
            // Only pictures of the book itself are shown.
            _ => Picture::Missing,
        };
        // A conversion that a stop cut short may have failed for it.
        if watched() {
            return Err(interrupted());
        }
        // A failure that may pass leaves the picture for the next pull.
        if outcome == Picture::Unavailable {
            return Err(unavailable());
        }
        let Some(picture) = self.picture.take() else { return Ok(()) };
        let (at, then_end) = (picture.at, picture.then_end);
        self.place_picture(*picture, outcome);
        if then_end {
            self.on_end(b"image", at);
        }
        Ok(())
    }

    fn place_picture(&mut self, picture: PendingPicture, outcome: Picture) {
        let at = picture.at;
        let shown = match outcome {
            Picture::Shown(image) => Some(image),
            Picture::Missing | Picture::Unavailable => None,
            Picture::TooSmall => return,
        };
        // The text before the picture is laid out first.
        self.flush_word();
        let resume = self.open.take();
        if resume.is_some() {
            // A block with words is laid out with its spacing; an empty one goes without trace.
            self.push(Ready::BlockEnd, at);
        }
        match shown {
            Some(Image { handle, width, height }) => {
                self.image = handle;
                self.push(Ready::Image(width, height), at);
            }
            None => {
                // The markup of the picture is read: the buffer lends its placeholder.
                self.buffer.clear();
                self.buffer.extend_from_slice(b"[Image");
                if !picture.alt.is_empty() {
                    self.buffer.extend_from_slice(b": ");
                    self.buffer.extend_from_slice(&picture.alt);
                }
                self.buffer.push(b']');
                self.push(Ready::BlockStart(Block::new(Role::Paragraph, Align::Center)), at);
                self.push(Ready::Marker, at);
                self.push(Ready::BlockEnd, at);
            }
        }
        if let Some(open) = resume {
            self.push(Ready::BlockStart(open.block), at);
            self.open = Some(Open { block: open.block, words: false });
        }
    }

    fn lend(&self, ready: Ready, at: u32) -> Located<'_> {
        let event = match ready {
            Ready::Language => Event::Language(self.tag()),
            Ready::Rtl => Event::Direction(Direction::Rtl),
            Ready::BlockStart(block) => Event::BlockStart(block),
            Ready::BlockEnd => Event::BlockEnd,
            Ready::Word(style, glue) => Event::Run { text: &self.word, style, glue },
            Ready::Marker => Event::Marker { text: &self.buffer, style: InlineStyle::ITALIC },
            Ready::Image(width, height) => Event::Image(Image { handle: self.image, width, height }),
            Ready::EmptyLine => Event::EmptyLine,
            Ready::LineBreak => Event::LineBreak,
            Ready::TableStart => Event::TableStart,
            Ready::RowStart => Event::RowStart,
            Ready::CellStart(cell) => Event::CellStart(cell),
            Ready::CellEnd => Event::CellEnd,
            Ready::RowEnd => Event::RowEnd,
            Ready::TableEnd => Event::TableEnd,
            Ready::ChapterStart => Event::ChapterStart,
            Ready::TitleStart => Event::TitleStart,
            Ready::TitleEnd => Event::TitleEnd,
            Ready::PageBreak => Event::PageBreak,
            Ready::NoteRef => {
                Event::NoteRef { spine: 0, id: std::str::from_utf8(&self.link_target).unwrap_or_default() }
            }
            Ready::NoteStart => Event::NoteStart(std::str::from_utf8(&self.note_id).unwrap_or_default()),
            Ready::NoteEnd => Event::NoteEnd,
            Ready::LinkStart(internal) => {
                let href = std::str::from_utf8(&self.href).unwrap_or_default();
                Event::LinkStart(if internal { Link::Internal { spine: 0, id: href } } else { Link::External(href) })
            }
            Ready::LinkEnd => Event::LinkEnd,
            Ready::Target => Event::Target(std::str::from_utf8(&self.target_id).unwrap_or_default()),
        };
        Located { pos: SourcePos::new(0, at), event }
    }
}

/// True for the elements that change the style of the words: a word they cut is glued.
fn is_style(name: &[u8]) -> bool {
    matches!(local_name(name), b"emphasis" | b"code" | b"strong")
}

/// The id of the note an `<a>` links to, if it is a link to a note: of `type="note"`, its
/// `href` (of any namespace) a fragment of an id within [`MAX_NOTE_ID_BYTES`].
fn note_link(element: &BytesStart) -> Option<Vec<u8>> {
    let (mut note, mut target) = (false, None);
    for attribute in element.attributes().with_checks(false).flatten() {
        let value = attribute.value.as_bytes();
        match local_name(attribute.key.as_ref().as_bytes()) {
            b"type" => note = value == b"note",
            b"href" => target = value.strip_prefix(b"#").and_then(|id| crate::html::decoded_id(id, MAX_NOTE_ID_BYTES)),
            _ => {}
        }
    }
    target.filter(|_| note)
}

/// Where a link that is not to a note leads ([`CssRules::links`]): to the element of an id of the
/// book (`l:href="#id"`, any prefix of the xlink namespace), true with the id; or outside it,
/// false with its URL, cut to [`MAX_RUN_BYTES`]. An empty `href` is no link, nor is a fragment
/// longer than an id.
fn plain_link(element: &BytesStart) -> Option<(bool, Vec<u8>)> {
    let mut href = None;
    for attribute in element.attributes().with_checks(false).flatten() {
        let value = attribute.value.as_bytes();
        match local_name(attribute.key.as_ref().as_bytes()) {
            b"type" if value == b"note" => return None,
            b"href" => href = Some(value.trim_ascii().to_vec()),
            _ => {}
        }
    }
    let href = href?;
    match href.strip_prefix(b"#") {
        Some([]) => Some((true, Vec::new())),
        Some(id) => crate::html::decoded_id(id, MAX_NOTE_ID_BYTES).map(|id| (true, id)),
        None if href.is_empty() => None,
        None => Some((false, crate::html::attribute_text(&href, MAX_RUN_BYTES))),
    }
}

/// The id of an element, if it has one within [`MAX_NOTE_ID_BYTES`].
fn element_id(element: &BytesStart) -> Option<Vec<u8>> {
    let id = element
        .attributes()
        .with_checks(false)
        .flatten()
        .find(|attribute| attribute.key.as_ref().as_bytes() == b"id")?;
    crate::html::decoded_id(id.value.as_bytes(), MAX_NOTE_ID_BYTES)
}

/// The bytes of a `<binary>` of the book, decoded only when the image sink asks for them.
struct Binary<'a> {
    path: &'a std::path::Path,
    entry: Option<&'a str>,
    zip: ZipLimits,
    encoding: Encoding,
    binaries: &'a mut Option<BinaryIndex>,
    failed: &'a mut bool,
    reader: &'a mut BinaryReader,
    id: &'a str,
}

impl PictureBytes for Binary<'_> {
    fn write_to(
        &mut self,
        out: &mut dyn FnMut(&[u8]) -> io::Result<()>,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> io::Result<()> {
        if self.binaries.is_none() {
            // The index could not be built: a card that failed, not a broken picture.
            if *self.failed {
                return Err(io::Error::from(io::ErrorKind::Other));
            }
            match BinaryIndex::build(self.path, self.entry, self.zip, self.encoding, should_abort) {
                Ok(index) => *self.binaries = Some(index),
                Err(error) => {
                    // A stop is not a failure: the next layout builds the index.
                    let kind = match error.kind() {
                        io::ErrorKind::Interrupted => io::ErrorKind::Interrupted,
                        _ => io::ErrorKind::Other,
                    };
                    *self.failed = kind == io::ErrorKind::Other;
                    return Err(io::Error::from(kind));
                }
            }
        }
        let offset = self.binaries.as_ref().and_then(|index| index.offset(self.id));
        // No such picture in the book.
        let Some(offset) = offset else { return Err(io::Error::from(io::ErrorKind::InvalidData)) };
        self.reader.extract(self.path, self.entry, self.zip, offset, out, should_abort).map_err(|failure| match failure
        {
            Failure::Permanent => io::Error::from(io::ErrorKind::InvalidData),
            Failure::Transient => io::Error::from(io::ErrorKind::Other),
        })
    }
}

impl EventSource for Fb2Source {
    fn next_event(&mut self) -> io::Result<Option<Located<'_>>> {
        self.next_event_or_abort(&mut || false)
    }

    /// The note is a section with its id in a body after the first; the first body is skipped
    /// without being read as text. With `at`, the reading starts there, as after an error: the
    /// decoded text before it is skipped as it is decoded, and the book's language is not read.
    /// Only with notes on ([`CssRules::notes`]), once, before the first pull.
    fn select_note(&mut self, note: NoteId, at: Option<u32>) -> io::Result<()> {
        if !self.notes || self.started || self.select.is_some() || !self.ready.is_empty() {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        self.select = Some(note.id);
        if let Some(at) = at {
            (self.started, self.done, self.body_count) = (true, u64::from(at), 2);
        }
        Ok(())
    }

    fn next_event_or_abort(&mut self, should_abort: &mut dyn FnMut() -> bool) -> io::Result<Option<Located<'_>>> {
        loop {
            if let Some((ready, at)) = self.ready.pop() {
                return Ok(Some(self.lend(ready, at)));
            }
            if self.ended {
                return Ok(None);
            }
            self.step(should_abort)?;
        }
    }

    fn pause(&mut self) {
        match self.text {
            // The rest of a text a batch stopped in waits, as small as it is.
            Some(text) if !text.reference && text.start > 0 => {
                self.buffer.drain(..text.start as usize);
                self.buffer.shrink_to_fit();
                self.text = Some(TextCursor {
                    start: 0,
                    end: text.end - text.start,
                    at: text.at + u64::from(text.start),
                    ..text
                });
            }
            // A placeholder waiting in the queue is lent from the buffer.
            None if self.ready.is_empty() => self.buffer = Vec::new(),
            Some(_) | None => self.buffer.shrink_to_fit(),
        }
        // A word waiting in the queue is lent from where it was collected.
        if self.word_lent && self.ready.is_empty() {
            (self.word, self.word_lent) = (Vec::new(), false);
        } else if self.word.is_empty() {
            self.word = Vec::new();
        }
    }

    fn progress(&self) -> Progress {
        Progress { done: self.consumed, total: self.size }
    }
}

/// The character of an entity or character reference (`amp`, `#160`, `#xA0`): the predefined
/// XML entities and `nbsp`.
pub(crate) fn reference_char(name: &[u8]) -> Option<char> {
    match name {
        b"lt" => Some('<'),
        b"gt" => Some('>'),
        b"amp" => Some('&'),
        b"apos" => Some('\''),
        b"quot" => Some('"'),
        b"nbsp" => Some('\u{A0}'),
        _ => name.strip_prefix(b"#").and_then(|number| {
            let number = std::str::from_utf8(number).ok()?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paperust-fb2-source-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
            Event::Marker { text, .. } => format!("marker {}", String::from_utf8_lossy(text)),
            Event::Image(image) => format!("image {:x} {}x{}", image.handle.0, image.width, image.height),
            Event::BlockEnd => "</>".to_string(),
            other => format!("{other:?}"),
        };
        format!("{}:{shown}", located.pos.byte)
    }

    /// The events of `source` to its end, pausing after every `pause_every` of them, with the
    /// checks every pull must pass.
    fn drain(source: &mut Fb2Source, pause_every: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut last = 0;
        while let Some(located) = source.next_event().unwrap() {
            assert!(located.pos.byte >= last, "positions go forward: {} after {last}", show(&located));
            last = located.pos.byte;
            if let Event::Run { text, .. } | Event::Marker { text, .. } = located.event {
                assert!(text.len() <= paperust_doc::MAX_RUN_BYTES);
            }
            out.push(show(&located));
            if out.len().is_multiple_of(pause_every) {
                source.pause();
            }
        }
        out
    }

    fn write(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("book.fb2");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn events(name: &str, bytes: &[u8], pause_every: usize) -> Vec<String> {
        let dir = scratch(name);
        let mut source = Fb2Source::new(write(&dir, bytes));
        let out = drain(&mut source, pause_every);
        assert_eq!(source.progress(), Progress { done: bytes.len() as u64, total: bytes.len() as u64 });
        std::fs::remove_dir_all(&dir).unwrap();
        out
    }

    /// Pulls events until one ends with `until`.
    fn pull_until(source: &mut Fb2Source, until: &str) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(located) = source.next_event().unwrap() {
            out.push(show(&located));
            if out.last().is_some_and(|shown| shown.ends_with(until)) {
                break;
            }
        }
        out
    }

    const LINKED: &str = "<FictionBook xmlns:l=\"http://www.w3.org/1999/xlink\"><body><section id=\"s1\"><p>To \
        <a l:href=\"#s2\">the next</a>, <a l:href=\"#p%C3%A9\">p</a><a l:href=\"http://x.org\">web</a> \
        <a l:href=\"\">none</a></p></section><section id=\"s2\"><title><p>Two</p></title><p id=\"p\u{e9}\">Here \
        <a xlink:href=\"#s1\" xmlns:xlink=\"http://www.w3.org/1999/xlink\">back</a></p></section></body>\
        <body name=\"notes\"><section id=\"n1\"><p id=\"in\">note</p></section></body></FictionBook>";

    /// The events of a table: rows of cells, a `th` a bold header with its spans, a paragraph
    /// of a cell a line of it, a table inside a cell its lines; off, its text as before.
    #[test]
    fn tables_are_rows_of_cells() {
        let book = "<FictionBook><body><section><p>Before</p><table><tr><th colspan=\"2\">Head</th></tr>\
            <tr><td rowspan=\"2\">a <emphasis>b</emphasis></td><td><p>one</p><p>two</p></td></tr>\
            <tr><td><table><tr><td>in</td></tr><tr><td>ner</td></tr></table></td></tr></table>\
            <empty-line/><p>After</p></section></body></FictionBook>";
        let dir = scratch("tables");
        let path = write(&dir, book.as_bytes());
        let read = |rules: CssRules| {
            let mut source = Fb2Source::new(&path);
            source.set_css_rules(rules);
            let shown = drain(&mut source, 3);
            shown.into_iter().map(|shown| shown.split_once(':').unwrap().1.to_string()).collect::<Vec<_>>()
        };
        let cell = |header: bool, colspan: u16, rowspan: u16| {
            format!("{:?}", Event::CellStart(Cell { header, ..Cell::DATA }.spanning(colspan, rowspan)))
        };
        let expected = [
            "ChapterStart".to_string(),
            "<Paragraph Default>".into(),
            "Before".into(),
            "</>".into(),
            "TableStart".into(),
            "RowStart".into(),
            cell(true, 2, 1),
            "**Head**".into(),
            "CellEnd".into(),
            "RowEnd".into(),
            "RowStart".into(),
            cell(false, 1, 2),
            "a".into(),
            "*b*".into(),
            "CellEnd".into(),
            cell(false, 1, 1),
            "one".into(),
            "LineBreak".into(),
            "two".into(),
            "CellEnd".into(),
            "RowEnd".into(),
            "RowStart".into(),
            cell(false, 1, 1),
            "in".into(),
            "LineBreak".into(),
            "ner".into(),
            "CellEnd".into(),
            "RowEnd".into(),
            "TableEnd".into(),
            "EmptyLine".into(),
            "<Paragraph Default>".into(),
            "After".into(),
            "</>".into(),
        ];
        assert_eq!(read(CssRules::VERSION_6), expected);
        let old = read(CssRules::VERSION_5);
        assert!(!old.iter().any(|shown| shown.contains("Table") || shown.contains("Cell")), "{old:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Links of no `type="note"`: to an id of the book (escaped), out of it; an empty one is none.
    /// Every element of the book's body with an id is a target, none of a notes body.
    #[test]
    fn links_and_their_targets() {
        let expected = [
            "58:ChapterStart",
            "58:Target(\"s1\")",
            "75:<Paragraph Default>",
            "78:To",
            "81:LinkStart(Internal { spine: 0, id: \"s2\" })",
            "97:the",
            "101:next,",
            "101:LinkEnd",
            "111:LinkStart(Internal { spine: 0, id: \"p\u{e9}\" })",
            "132:p",
            "132:LinkEnd",
            "137:LinkStart(External(\"http://x.org\"))",
            "162:+web",
            "162:LinkEnd",
            "183:none",
            "191:</>",
            "205:ChapterStart",
            "205:PageBreak",
            "205:Target(\"s2\")",
            "222:TitleStart",
            "222:<Heading(1) Center>",
            "232:**Two**",
            "235:</>",
            "239:TitleEnd",
            "239:EmptyLine",
            "247:<Paragraph Default>",
            "247:Target(\"p\u{e9}\")",
            "259:Here",
            "264:LinkStart(Internal { spine: 0, id: \"s1\" })",
            "327:back",
            "327:LinkEnd",
            "335:</>",
            "375:NoteStart(\"n1\")",
            "375:NoteEnd",
        ];
        for pause_every in [1, 3, 1000] {
            assert_eq!(events("linked", LINKED.as_bytes(), pause_every), expected, "paused every {pause_every}");
        }
        let dir = scratch("linked-off");
        let mut source = Fb2Source::new(write(&dir, LINKED.as_bytes()));
        source.set_css_rules(CssRules::VERSION_4);
        let off = drain(&mut source, 1000);
        assert!(off.iter().all(|event| !event.contains("Link") && !event.contains("Target")), "{off:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const NOTED: &str = "<FictionBook xmlns:l=\"http://www.w3.org/1999/xlink\"><body><section><p>word<a \
        l:href=\"#n1\" type=\"note\">[1]</a>, <a l:href=\"#n2\" type=\"note\"><sup>2</sup></a> more \
        <a l:href=\"#c1\">link</a><a l:href=\"#n3\" type=\"note\"/>end<a l:href=\"#n4\" type=\"note\"></a></p>\
        </section></body><body name=\"notes\"><title><p>Notes</p></title><section id=\"n1\"><title><p>1</p>\
        </title><p>First <emphasis>note</emphasis>.</p></section><section id=\"n2\"><p>Second</p><section \
        id=\"n2a\"><p>inner</p></section></section></body></FictionBook>";

    /// With notes on, a link of `type="note"` is a word of its own, glued, followed by its
    /// reference; a link of no words refers to nothing. The sections with ids of the notes
    /// body are notes, marked where they are.
    #[test]
    fn links_to_notes_are_references_and_note_sections_are_marked() {
        let expected = [
            "58:ChapterStart",
            "67:<Paragraph Default>",
            "70:word",
            "102:+[1]",
            "105:NoteRef { spine: 0, id: \"n1\" }",
            "109:+,",
            "144:2",
            "151:NoteRef { spine: 0, id: \"n2\" }",
            "156:more",
            // A link that is not to a note: its words, the end after the word it ends in.
            "161:LinkStart(Internal { spine: 0, id: \"c1\" })",
            "177:linkend",
            "177:LinkEnd",
            "249:</>",
            "316:NoteStart(\"n1\")",
            "316:NoteEnd",
            "405:NoteStart(\"n2\")",
            "405:NoteEnd",
            "435:NoteStart(\"n2a\")",
            "435:NoteEnd",
        ];
        for pause_every in [1, 3, 1000] {
            assert_eq!(events("noted", NOTED.as_bytes(), pause_every), expected, "paused every {pause_every}");
        }
        // Off, the events of version 3: the notes are text, the bodies unread.
        let dir = scratch("noted-off");
        let mut source = Fb2Source::new(write(&dir, NOTED.as_bytes()));
        source.set_css_rules(CssRules::VERSION_3);
        let off = drain(&mut source, 1000);
        assert_eq!(off[2..5], ["70:word[1],", "144:2", "156:more"]);
        assert!(off.iter().all(|event| !event.contains("Note")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A note selected is read alone, with or without the position of its section; the first
    /// body is skipped.
    #[test]
    fn a_selected_note_is_read_alone() {
        let dir = scratch("select");
        let path = write(&dir, NOTED.as_bytes());
        let read = |id: &str, at: Option<u32>| {
            let mut source = Fb2Source::new(&path);
            source.select_note(NoteId::new(0, id), at).unwrap();
            assert_eq!(source.select_note(NoteId::new(0, id), at).unwrap_err().kind(), io::ErrorKind::Unsupported);
            drain(&mut source, 2)
        };
        // The section of the note opens a chapter, which the events of one note leave out.
        let first = [
            "316:NoteStart(\"n1\")",
            "316:ChapterStart",
            "333:TitleStart",
            "333:<Heading(3) Center>",
            "343:**1**",
            "344:</>",
            "348:TitleEnd",
            "356:<Paragraph Default>",
            "359:First",
            "375:*note*",
            "390:+.",
            "391:</>",
            "395:NoteEnd",
        ];
        assert_eq!(read("n1", None), first);
        assert_eq!(read("n1", Some(316)), first);
        let second = read("n2", Some(405));
        assert_eq!(second.first().map(String::as_str), Some("405:NoteStart(\"n2\")"));
        assert!(second.iter().any(|event| event.ends_with("inner")), "{second:?}");
        assert_eq!(second.last().map(String::as_str), Some("475:NoteEnd"));
        assert!(read("missing", None).is_empty());
        let mut off = Fb2Source::new(&path);
        off.set_css_rules(CssRules::VERSION_3);
        assert_eq!(off.select_note(NoteId::new(0, "n1"), None).unwrap_err().kind(), io::ErrorKind::Unsupported);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const BOOK: &str = "<FictionBook><description><lang> en </lang></description><body>\
        <section><title><p>One <emphasis>two</emphasis></p></title><p>a&amp;b <![CDATA[c d]]>e</p>\
        <empty-line/><poem><v>verse</v></poem></section><section><section><p>x<strong>y</strong></p>\
        <image l:href=\"#pic\"/></section></section></body><body><p>note</p></body></FictionBook>";

    #[test]
    fn events_and_positions() {
        let expected = [
            "36:lang en",
            "63:ChapterStart",
            "72:TitleStart",
            "72:<Heading(1) Center>",
            "82:**One**",
            "96:***two***",
            "110:</>",
            "114:TitleEnd",
            "114:EmptyLine",
            "122:<Paragraph Default>",
            // A reference is placed at its `&`, the text of a CDATA section at its first byte;
            // a word goes on after the section.
            "125:a&b",
            "142:c",
            "144:de",
            "149:</>",
            "153:EmptyLine",
            "166:EmptyLine",
            "172:<Paragraph Left>",
            "175:verse",
            "180:</>",
            "184:EmptyLine",
            // A section that starts a section is the same chapter: the paginator joins them.
            "201:ChapterStart",
            "201:PageBreak",
            "210:ChapterStart",
            "210:PageBreak",
            "219:<Paragraph Default>",
            // A word cut by a change of style goes on glued.
            "222:x",
            "231:+**y**",
            "241:</>",
        ];
        let events = events("events", BOOK.as_bytes(), usize::MAX);
        assert_eq!(events, expected);
        // Pausing after every event changes nothing.
        assert_eq!(super::tests::events("paused", BOOK.as_bytes(), 1), expected);
    }

    #[test]
    fn words_are_cut_and_positions_count_decoded_bytes() {
        // Windows-1251 "Лорем": two bytes a letter once decoded.
        let mut book =
            b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook><body><p>\xCB\xEE\xF0\xE5\xEC ".to_vec();
        book.extend(std::iter::repeat_n(b'x', 450));
        book.extend_from_slice(b"</p></body></FictionBook>");
        let events = events("cut", &book, 3);
        let words: Vec<_> = events.iter().filter(|event| event.contains("xx") || event.contains("Лорем")).collect();
        let start = 67;
        assert_eq!(*words[0], format!("{start}:Лорем"));
        assert_eq!(*words[1], format!("{}:{}", start + 11, "x".repeat(200)));
        assert_eq!(*words[2], format!("{}:{}", start + 211, "x".repeat(200)));
        assert_eq!(*words[3], format!("{}:{}", start + 411, "x".repeat(50)));
    }

    /// A folder at the book's path: it opens, but cannot be read.
    fn unreadable(path: &Path) {
        std::fs::remove_file(path).unwrap();
        std::fs::create_dir(path).unwrap();
    }

    #[test]
    fn a_read_error_leaves_the_source_where_it_was() {
        let expected = events("unbroken", BOOK.as_bytes(), usize::MAX);
        let dir = scratch("unreadable");
        let path = write(&dir, BOOK.as_bytes());
        let mut source = Fb2Source::new(&path);
        let mut got = Vec::new();
        // Before the first byte is read, in the middle of a text and after markup.
        for until in ["", "114:EmptyLine", "a&b", "180:</>", "+**y**"] {
            if !until.is_empty() {
                got.extend(pull_until(&mut source, until));
            }
            source.pause();
            unreadable(&path);
            // The open book reads on: an error comes only once the book is opened again.
            source.reader = None;
            for _ in 0..2 {
                let next = source.next_event().map(|event| event.map(|located| show(&located)));
                assert!(next.is_err(), "{until}: {next:?}");
            }
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, BOOK).unwrap();
        }
        got.extend(drain(&mut source, usize::MAX));
        assert_eq!(got, expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_book_that_got_shorter_is_an_error_at_every_pull() {
        let dir = scratch("shorter");
        let path = write(&dir, BOOK.as_bytes());
        let mut source = Fb2Source::new(&path);
        pull_until(&mut source, "180:</>");
        source.pause();
        std::fs::write(&path, &BOOK[..100]).unwrap();
        source.reader = None;
        for _ in 0..2 {
            let next = source.next_event().map(|event| event.map(|located| show(&located)));
            let Err(error) = next else { panic!("an error, at every pull: {next:?}") };
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_markup_fails_again_where_it_is() {
        let book = "<FictionBook><body><p>one two</p><p a=\"b>x</p></body></FictionBook>";
        let dir = scratch("broken");
        let mut source = Fb2Source::new(write(&dir, book.as_bytes()));
        assert_eq!(pull_until(&mut source, "two").last().map(String::as_str), Some("26:two"));
        assert_eq!(pull_until(&mut source, "</>").last().map(String::as_str), Some("29:</>"));
        for _ in 0..3 {
            assert!(source.next_event().is_err());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_long_binary_is_skipped_in_pieces_that_can_be_stopped() {
        // Four megabytes of one binary between two paragraphs.
        let book = format!(
            "<FictionBook><body><p>first</p><binary id=\"x\">{}</binary><p>last</p></body></FictionBook>",
            "QUJD".repeat(1 << 20)
        );
        let dir = scratch("long-binary");
        let path = write(&dir, book.as_bytes());
        let expected = drain(&mut Fb2Source::new(&path), usize::MAX);
        let mut source = Fb2Source::new(&path);
        let mut got = pull_until(&mut source, ":first");
        let (mut polls, mut stops) = (0u32, 0);
        loop {
            // Every poll in the binary stops the pull once; the next pull goes on.
            let result = source.next_event_or_abort(&mut || {
                polls += 1;
                true
            });
            match result {
                Ok(Some(located)) => got.push(show(&located)),
                Ok(None) => break,
                Err(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
                    stops += 1;
                    assert!(stops < 1_000, "the binary is never left");
                }
            }
        }
        // One poll per piece of the binary but the last, which ends at its end tag.
        assert!(stops >= (4 << 20) / crate::source::SKIP_BYTES as usize - 1, "{stops} stops, {polls} polls");
        assert_eq!(got, expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn skipped_markup_is_stopped_as_often_as_it_is_read() {
        // Thousands of elements outside the body, and binaries: nothing to show for a long time.
        let book = format!(
            "<FictionBook><description>{}</description><body><p>last</p></body>{}</FictionBook>",
            "<a>b</a>".repeat(5_000),
            "<binary id=\"x\">QUJD</binary>".repeat(1_000)
        );
        let dir = scratch("skipped");
        let mut source = Fb2Source::new(write(&dir, book.as_bytes()));
        let mut polls = 0u32;
        let mut stops = 0;
        let mut got = Vec::new();
        loop {
            // Every fourth poll stops the pull; the next pull goes on.
            let result = source.next_event_or_abort(&mut || {
                polls += 1;
                polls.is_multiple_of(4)
            });
            match result {
                Ok(Some(located)) => got.push(show(&located)),
                Ok(None) => break,
                Err(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
                    stops += 1;
                }
            }
        }
        // A binary is its start and its end: its text is skipped without an event.
        let markup = 5_000 * 3 + 1_000 * 2;
        assert!(polls as usize >= markup / EVENTS_PER_ABORT_CHECK as usize, "{polls} polls");
        assert!(stops > 0);
        assert!(got.iter().any(|event| event.ends_with(":last")), "{got:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Bytes for the sink: everything the picture had, or the error it gave.
    struct Sink {
        log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl ImageSink for Sink {
        fn picture(
            &mut self,
            key: &[u8],
            bytes: &mut dyn PictureBytes,
            should_abort: &mut dyn FnMut() -> bool,
        ) -> Picture {
            let mut data = Vec::new();
            let result = bytes.write_to(
                &mut |piece| {
                    data.extend_from_slice(piece);
                    Ok(())
                },
                should_abort,
            );
            let key = String::from_utf8_lossy(key).into_owned();
            self.log.lock().unwrap().push(format!(
                "{key} {:?} {}",
                result.as_ref().map_err(io::Error::kind),
                data.len()
            ));
            match (key.as_str(), result) {
                ("#tiny", Ok(())) => Picture::TooSmall,
                (_, Ok(())) => Picture::Shown(Image { handle: ImageHandle(data.len() as u64), width: 10, height: 20 }),
                (_, Err(_)) => Picture::Missing,
            }
        }

        fn start_part(&mut self) {
            self.log.lock().unwrap().push("part".into());
        }
    }

    /// A sink whose first `failures` conversions fail for a reason that may pass.
    struct Flaky {
        failures: u32,
        inner: Sink,
    }

    impl ImageSink for Flaky {
        fn picture(
            &mut self,
            key: &[u8],
            bytes: &mut dyn PictureBytes,
            should_abort: &mut dyn FnMut() -> bool,
        ) -> Picture {
            if self.failures > 0 {
                self.failures -= 1;
                return Picture::Unavailable;
            }
            self.inner.picture(key, bytes, should_abort)
        }
    }

    #[test]
    fn a_picture_that_fails_for_now_is_an_error_and_asked_for_again() {
        let book = r##"<FictionBook><body><section><p>a <image l:href="#pic" alt="pic"/>b</p></section></body>
            <binary id="pic">QUJDREVG</binary></FictionBook>"##;
        let dir = scratch("flaky");
        let path = write(&dir, book.as_bytes());
        let sink = |failures| {
            Box::new(Flaky { failures, inner: Sink { log: std::sync::Arc::default() } }) as Box<dyn ImageSink>
        };
        let expected = drain(&mut Fb2Source::new(&path).with_images(sink(0)), usize::MAX);
        assert!(expected.iter().any(|event| event.contains("image")), "{expected:?}");
        let mut source = Fb2Source::new(&path).with_images(sink(2));
        let mut got = Vec::new();
        let mut errors = 0;
        loop {
            match source.next_event() {
                Ok(Some(located)) => got.push(show(&located)),
                Ok(None) => break,
                Err(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::Other);
                    errors += 1;
                }
            }
        }
        // No placeholder: the same events once the picture converts.
        assert_eq!((errors, got), (2, expected));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pictures_go_to_the_sink_between_blocks() {
        let book = "<FictionBook><body><section><p>before <image l:href=\"#pic\"/>after</p>\
            <image l:href=\"#tiny\"/><image l:href=\"#gone\" alt=\"lost one\"/><image l:href=\"http://x\"/>\
            <p><image l:href=\"#bad\"></image></p></section></body>\
            <binary id=\"pic\">QUJDREVG</binary><binary id=\"tiny\">QUJD</binary><binary id=\"bad\">#</binary>\
            </FictionBook>";
        let dir = scratch("pictures");
        let log = std::sync::Arc::default();
        let mut source = Fb2Source::new(write(&dir, book.as_bytes()))
            .with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) }));
        let events = drain(&mut source, 1);
        assert_eq!(
            events,
            [
                "19:ChapterStart",
                "28:<Paragraph Default>",
                "31:before",
                "38:</>",
                "38:image 6 10x20",
                "38:<Paragraph Default>",
                "60:after",
                "65:</>",
                // A picture too small to show leaves nothing; others that cannot be shown leave
                // their placeholder.
                "92:<Paragraph Center>",
                "92:marker [Image: lost one]",
                "92:</>",
                "130:<Paragraph Center>",
                "130:marker [Image]",
                "130:</>",
                "156:<Paragraph Default>",
                "159:</>",
                "159:<Paragraph Center>",
                "159:marker [Image]",
                "159:</>",
                // The paragraph goes on after the picture, empty to the end of the book.
                "159:<Paragraph Default>",
                &format!("{}:</>", book.len()),
            ]
        );
        assert_eq!(
            *log.lock().unwrap(),
            ["part", "#pic Ok(()) 6", "#tiny Ok(()) 3", "#gone Err(InvalidData) 0", "#bad Err(InvalidData) 0"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stop_around_a_picture_keeps_it_for_the_next_pull() {
        let book = "<FictionBook><body><p>a <image l:href=\"#pic\"/>b</p></body>\
            <binary id=\"pic\">QUJDREVG</binary></FictionBook>";
        let dir = scratch("stopped");
        let path = write(&dir, book.as_bytes());
        let log = std::sync::Arc::default();
        let expected = drain(
            &mut Fb2Source::new(&path).with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) })),
            usize::MAX,
        );
        // Stopped before the conversion and during it, then let go.
        for stop_at in [1, 2] {
            log.lock().unwrap().clear();
            let mut source = Fb2Source::new(&path).with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) }));
            let mut got = pull_until(&mut source, ":a");
            let mut polls = 0;
            // Asked to stop once only: the source must remember it, also when the sink took the
            // stop for a failure.
            let stop = source.next_event_or_abort(&mut || {
                polls += 1;
                polls == stop_at
            });
            let stop = stop.map(|event| event.map(|located| show(&located)));
            assert_eq!(
                stop.as_ref().err().map(io::Error::kind),
                Some(io::ErrorKind::Interrupted),
                "{stop:?} after {got:?}, {expected:?}"
            );
            source.pause();
            got.extend(drain(&mut source, usize::MAX));
            assert_eq!(got, expected);
            // Converted again after a stop that came after the conversion began.
            assert_eq!(log.lock().unwrap().len(), stop_at, "{:?}", log.lock().unwrap());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_arabic_word_turns_the_rest_of_the_book() {
        let events = events("arabic", "<FictionBook><body><p>a بب</p><p>b</p></body></FictionBook>".as_bytes(), 1);
        assert_eq!(events.iter().filter(|event| event.ends_with("Rtl")).count(), 1);
        let turn = events.iter().position(|event| event.ends_with("Rtl")).unwrap();
        assert_eq!(events[turn + 1], "24:بب");
    }
}
