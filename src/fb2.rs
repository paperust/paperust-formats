//! FictionBook 2 (`.fb2`), also inside a zip archive (`.fb2.zip`, `.fbz`).
//!
//! The file is read once, front to back. Every `<section>` starts a new page; titles and
//! subtitles are centred and bold; `<emphasis>` is italic, `<strong>` bold; verses and text
//! authors are left-aligned; binaries (images) are skipped. The book's `<lang>` selects the
//! hyphenation patterns.
//!
//! The element handling is a port of `Fb2Parser` of the C++ firmware. Unlike the C++ firmware,
//! which cuts a book into one file per section first, this parser walks the whole book, so
//! pages are numbered through the book.

use std::cell::Cell;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

use paperust_fonts::Style;
use paperust_hyphen::Hyphenator;
use paperust_layout::{
    BlockStyle, ContentParser, LayoutContext, MAX_SECTIONS, MAX_WORDS_PER_BLOCK, Page, PageElement, ParsedText,
    RenderConfig, Section, TextLine, TextMeasure,
};
use paperust_text::{Codepoints, normalize_nfc};
use quick_xml::Reader;
use quick_xml::events::Event;

use crate::source::Utf8Source;
use crate::zip::ZipArchive;

/// A run of this many bytes without whitespace is cut into separate words.
const MAX_WORD_BYTES: usize = 200;
/// Elements nested deeper than this are ignored.
const MAX_DEPTH: i32 = 100;
/// `should_abort` is polled once per this many XML events.
const EVENTS_PER_ABORT_CHECK: u32 = 256;
const NO_DEPTH: i32 = i32::MAX;
/// Longest language tag kept from the book description.
const MAX_LANGUAGE_BYTES: usize = 32;
/// Largest XML event (a tag or a run of text between tags) the parser accepts. Embedded images
/// are skipped before they reach this check; anything else of this size is not a book.
const MAX_EVENT_BYTES: usize = 128 * 1024;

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

/// Input that fails once a single XML event has taken more than its byte budget, so a damaged or
/// hostile file cannot make the XML reader collect an unbounded event in memory. The parser
/// refills the budget before every event.
struct EventLimit<R> {
    input: R,
    budget: usize,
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

/// Discards input up to the next `<`, without buffering it.
fn skip_text(input: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok(());
        }
        match available.iter().position(|byte| *byte == b'<') {
            Some(position) => {
                input.consume(position);
                return Ok(());
            }
            None => {
                let length = available.len();
                input.consume(length);
            }
        }
    }
}

/// What one `parse_pages` call works with.
struct Batch<'a> {
    measure: &'a dyn TextMeasure,
    on_page: &'a mut dyn FnMut(Page),
    should_abort: &'a mut dyn FnMut() -> bool,
    max_pages: u32,
    pages_created: u32,
    /// The page limit of the batch is reached; the parser stops after the current XML event.
    stop_requested: bool,
}

/// Resumable parser of one FB2 file.
pub struct Fb2Parser {
    path: PathBuf,
    /// Name of the book inside the zip archive at `path`, if the book is in an archive.
    entry: Option<String>,
    config: RenderConfig,
    reader: Option<Reader<EventLimit<BufReader<Utf8Source>>>>,
    file_size: u64,
    consumed: u64,
    has_more: bool,
    hyphenator: Hyphenator,
    /// Text of the `<lang>` element while it is being read.
    language: Option<Vec<u8>>,
    rtl: bool,

    // Position in the document.
    depth: i32,
    skip_until_depth: i32,
    bold_until_depth: i32,
    italic_until_depth: i32,
    in_body: bool,
    in_title: bool,
    in_subtitle: bool,
    body_count: u32,
    first_section: bool,

    // Content being built.
    word: Vec<u8>,
    block: Option<ParsedText>,
    page: Page,
    next_y: i32,
    pending_spacing: i32,
    /// Whether the block interrupted by the page limit was at the end of its paragraph.
    pending_ends_paragraph: bool,
    /// Text of the XML event that the page limit interrupted.
    pending_text: Vec<u8>,
    /// Block size at which the words collected so far are laid out in the middle of a paragraph.
    long_paragraph_mark: usize,
    pages_total: u32,
    /// The sections of the book, in document order.
    sections: Vec<Section>,
    /// The title being read belongs to the last section.
    in_section_title: bool,
}

impl Fb2Parser {
    /// A parser for the FB2 book stored as `entry` in the zip archive at `path`.
    pub fn new_zip_entry(path: impl Into<PathBuf>, entry: impl Into<String>, config: RenderConfig) -> Self {
        Self { entry: Some(entry.into()), ..Self::new(path, config) }
    }

    pub fn new(path: impl Into<PathBuf>, config: RenderConfig) -> Self {
        Self {
            path: path.into(),
            entry: None,
            config,
            reader: None,
            file_size: 0,
            consumed: 0,
            has_more: true,
            hyphenator: Hyphenator::new(),
            language: None,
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
            word: Vec::new(),
            block: None,
            page: Page::default(),
            next_y: 0,
            pending_spacing: 0,
            pending_ends_paragraph: true,
            pending_text: Vec::new(),
            long_paragraph_mark: MAX_WORDS_PER_BLOCK,
            pages_total: 0,
            sections: Vec::new(),
            in_section_title: false,
        }
    }

    /// The hyphenation language taken from the book, once its description has been read.
    pub fn language(&self) -> Option<&'static str> {
        self.hyphenator.language()
    }

    fn line_height(&self, batch: &Batch) -> i32 {
        self.config.line_height(batch.measure.line_height())
    }

    fn font_style(&self) -> Style {
        match (self.bold_until_depth < NO_DEPTH, self.italic_until_depth < NO_DEPTH) {
            (true, true) => Style::BoldItalic,
            (true, false) => Style::Bold,
            (false, true) => Style::Italic,
            (false, false) => Style::Regular,
        }
    }

    /// Moves the collected word into the current block; without a block the word is dropped.
    fn flush_word(&mut self) {
        let Some(block) = self.block.as_mut() else {
            self.word.clear();
            return;
        };
        if self.word.is_empty() {
            return;
        }
        let mut word = std::mem::take(&mut self.word);
        normalize_nfc(&mut word);
        if self.in_section_title
            && let Some(section) = self.sections.last_mut()
        {
            section.push_title_word(&word);
        }
        if !self.rtl && is_arabic_word(&word) {
            self.rtl = true;
            block.set_rtl(true);
        }
        let style = self.font_style();
        if let Some(block) = self.block.as_mut() {
            block.add_word(word, style);
        }
    }

    /// Like [`Fb2Parser::flush_word`], and lays out the block when it has grown to the size
    /// limit. Every path that adds a word inside a paragraph goes through here, so no markup can
    /// make the block grow without bound.
    fn flush_word_bounded(&mut self, batch: &mut Batch) {
        self.flush_word();
        if !batch.stop_requested && self.block.as_ref().is_some_and(|block| block.len() >= self.long_paragraph_mark) {
            self.layout_long_paragraph(batch);
        }
    }

    fn start_text_block(&mut self, style: BlockStyle, batch: &mut Batch) {
        if batch.stop_requested {
            return;
        }
        if let Some(block) = self.block.as_mut() {
            if block.is_empty() {
                block.set_style(style);
                return;
            }
            self.make_pages(batch);
        }
        self.block = Some(ParsedText::new(style, self.config.indent_level, self.config.hyphenation, self.rtl));
        self.long_paragraph_mark = MAX_WORDS_PER_BLOCK;
    }

    fn add_line(
        &mut self,
        line: TextLine,
        line_height: i32,
        batch_pages: &mut u32,
        max_pages: u32,
        on_page: &mut dyn FnMut(Page),
    ) -> bool {
        let mut within_limit = true;
        if self.next_y + line_height > i32::from(self.config.viewport_height) {
            on_page(std::mem::take(&mut self.page));
            *batch_pages += 1;
            self.pages_total += 1;
            self.next_y = 0;
            within_limit = max_pages == 0 || *batch_pages < max_pages;
        }
        self.page.elements.push(PageElement::Line { line, x: 0, y: self.next_y as i16 });
        self.next_y += line_height;
        within_limit
    }

    /// Lays out the current block onto pages and ends the paragraph. When the page limit stops
    /// it, the block keeps the words that are not on a page yet.
    fn make_pages(&mut self, batch: &mut Batch) {
        if self.block.as_ref().is_none_or(ParsedText::is_empty) {
            return;
        }
        self.flush_word();
        self.layout_block(batch, true);
    }

    /// Lays out the complete lines of a paragraph that is still being read, so that a paragraph
    /// of any length needs bounded memory. The words of the unfinished last line stay in the
    /// block, so the result is the same as laying out the whole paragraph at once.
    fn layout_long_paragraph(&mut self, batch: &mut Batch) {
        self.layout_block(batch, false);
    }

    fn layout_block(&mut self, batch: &mut Batch, ends_paragraph: bool) {
        let Some(mut block) = self.block.take() else { return };

        let line_height = self.line_height(batch);
        let spacing = self.config.paragraph_spacing(line_height);
        let context = LayoutContext {
            measure: batch.measure,
            hyphenator: &self.hyphenator.clone(),
            viewport_width: self.config.viewport_width,
        };
        let within_limit = Cell::new(true);
        let (max_pages, mut pages_created) = (batch.max_pages, batch.pages_created);
        let on_page = &mut *batch.on_page;
        let should_abort = &mut *batch.should_abort;
        block.layout_and_extract_lines(
            &context,
            &mut |line| {
                if within_limit.get() && !self.add_line(line, line_height, &mut pages_created, max_pages, on_page) {
                    within_limit.set(false);
                }
            },
            ends_paragraph,
            &mut || !within_limit.get() || should_abort(),
        );
        batch.pages_created = pages_created;

        if !within_limit.get() {
            batch.stop_requested = true;
            self.pending_ends_paragraph = ends_paragraph;
            if ends_paragraph && block.is_empty() {
                self.pending_spacing = spacing;
            }
            self.block = Some(block);
        } else if ends_paragraph {
            self.next_y += spacing;
            self.long_paragraph_mark = MAX_WORDS_PER_BLOCK;
        } else {
            // The unfinished last line waits for the rest of the paragraph. The block must not
            // grow past the layout's window size, or the layout would break the paragraph
            // there; a last line that is itself that long gets room to grow instead.
            let waiting = block.len();
            self.long_paragraph_mark =
                if waiting >= MAX_WORDS_PER_BLOCK { waiting + MAX_WORDS_PER_BLOCK } else { MAX_WORDS_PER_BLOCK };
            self.block = Some(block);
        }
    }

    fn finish_block(&mut self, batch: &mut Batch) {
        self.flush_word();
        self.make_pages(batch);
    }

    fn add_vertical_spacing(&mut self, lines: i32, batch: &Batch) {
        self.next_y += self.line_height(batch) * lines;
    }

    fn on_start(&mut self, name: &[u8], batch: &mut Batch) {
        let name = local_name(name);
        if self.depth >= MAX_DEPTH || self.skip_until_depth < self.depth {
            self.depth += 1;
            return;
        }
        if name == b"binary" {
            self.skip_until_depth = self.depth;
            self.depth += 1;
            return;
        }
        if name == b"body" {
            self.body_count += 1;
            // Only the first body is the book; the others hold notes.
            self.in_body = self.body_count == 1;
            self.depth += 1;
            return;
        }
        if !self.in_body {
            if name == b"lang" && self.body_count == 0 {
                self.language = Some(Vec::new());
            }
            self.depth += 1;
            return;
        }

        match name {
            b"section" => {
                if !self.first_section {
                    self.finish_block(batch);
                    if !self.page.elements.is_empty() {
                        (batch.on_page)(std::mem::take(&mut self.page));
                        batch.pages_created += 1;
                        self.pages_total += 1;
                    }
                    self.next_y = 0;
                }
                self.first_section = false;
                // A section that starts where its parent started (a parent with nothing but
                // sub-sections) is the same chapter.
                let new_page = self.sections.last().is_none_or(|section| section.page != self.pages_total);
                if new_page && self.sections.len() < MAX_SECTIONS {
                    self.sections.push(Section { page: self.pages_total, title: String::new() });
                }
                if batch.max_pages > 0 && batch.pages_created >= batch.max_pages {
                    batch.stop_requested = true;
                }
            }
            b"title" | b"subtitle" => {
                if name == b"title" {
                    self.in_title = true;
                    // The first title after a section start names the section.
                    self.in_section_title = self.sections.last().is_some_and(|section| section.title.is_empty());
                } else {
                    self.in_subtitle = true;
                }
                self.bold_until_depth = self.bold_until_depth.min(self.depth);
                self.finish_block(batch);
                self.start_text_block(BlockStyle::Center, batch);
            }
            b"p" => {
                if self.block.is_none() {
                    let style = if self.in_title || self.in_subtitle {
                        BlockStyle::Center
                    } else {
                        self.config.paragraph_alignment
                    };
                    self.start_text_block(style, batch);
                }
            }
            b"emphasis" | b"code" => {
                self.flush_word_bounded(batch);
                self.italic_until_depth = self.italic_until_depth.min(self.depth);
            }
            b"strong" => {
                self.flush_word_bounded(batch);
                self.bold_until_depth = self.bold_until_depth.min(self.depth);
            }
            b"empty-line" => {
                self.finish_block(batch);
                self.add_vertical_spacing(1, batch);
            }
            _ if PARAGRAPH_TAGS.contains(&name) => {
                if self.block.is_none() {
                    self.start_text_block(BlockStyle::Left, batch);
                }
            }
            _ if BLOCK_TAGS.contains(&name) => {
                self.finish_block(batch);
                self.add_vertical_spacing(1, batch);
            }
            _ => {}
        }
        self.depth += 1;
    }

    fn on_end(&mut self, name: &[u8], batch: &mut Batch) {
        let name = local_name(name);
        if matches!(name, b"emphasis" | b"code" | b"strong") {
            self.flush_word_bounded(batch);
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
            if name == b"lang"
                && let Some(language) = self.language.take()
            {
                self.hyphenator = Hyphenator::for_language(String::from_utf8_lossy(&language).trim());
            }
            return;
        }

        match name {
            b"body" => self.in_body = false,
            b"title" | b"subtitle" => {
                if name == b"title" {
                    // Flush the last word while it still counts as part of the title.
                    self.flush_word();
                    self.in_title = false;
                    self.in_section_title = false;
                } else {
                    self.in_subtitle = false;
                }
                self.finish_block(batch);
                self.add_vertical_spacing(1, batch);
            }
            b"p" => self.finish_block(batch),
            _ if PARAGRAPH_TAGS.contains(&name) => self.finish_block(batch),
            _ if BLOCK_TAGS.contains(&name) => {
                self.finish_block(batch);
                self.add_vertical_spacing(1, batch);
            }
            _ => {}
        }
    }

    fn on_text(&mut self, text: &[u8], batch: &mut Batch) {
        if self.skip_until_depth < self.depth {
            return;
        }
        if !self.in_body {
            if let Some(language) = self.language.as_mut() {
                let room = MAX_LANGUAGE_BYTES.saturating_sub(language.len());
                language.extend_from_slice(&text[..text.len().min(room)]);
            }
            return;
        }
        for (index, &byte) in text.iter().enumerate() {
            let is_space = matches!(byte, b' ' | b'\r' | b'\n' | b'\t');
            if (is_space && !self.word.is_empty()) || self.word.len() >= MAX_WORD_BYTES {
                self.flush_word_bounded(batch);
                if batch.stop_requested {
                    // The rest of this text waits for the next batch.
                    self.pending_text = text[index..].to_vec();
                    return;
                }
            }
            if !is_space {
                self.word.push(byte);
            }
        }
    }

    /// Text of an entity reference such as `&amp;` or `&#1040;`.
    fn on_reference(&mut self, name: &[u8], batch: &mut Batch) {
        let ch = match name {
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
        };
        if let Some(ch) = ch {
            self.on_text(ch.encode_utf8(&mut [0; 4]).as_bytes(), batch);
        }
    }

    fn open_source(&self) -> std::io::Result<Utf8Source> {
        let Some(name) = &self.entry else {
            return Utf8Source::open(&self.path);
        };
        let archive = ZipArchive::open(&self.path)?;
        let entry = archive
            .entries()
            .iter()
            .find(|entry| &entry.name == name)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such file in the archive"))?;
        Utf8Source::new(Box::new(archive.read(entry)?), entry.uncompressed_size)
    }

    fn open(&mut self) -> bool {
        let Ok(source) = self.open_source() else { return false };
        self.file_size = source.progress().1;
        let mut reader = Reader::from_reader(EventLimit { input: BufReader::new(source), budget: MAX_EVENT_BYTES });
        let config = reader.config_mut();
        // An empty element is reported as a start and an end, as a SAX parser does.
        config.expand_empty_elements = true;
        // Real books have mismatched tags; keep reading instead of failing.
        config.check_end_names = false;
        config.allow_unmatched_ends = true;
        self.reader = Some(reader);
        self.page = Page::default();
        self.next_y = 0;
        true
    }

    fn update_progress(&mut self) {
        if let Some(reader) = &self.reader {
            self.consumed = reader.get_ref().input.get_ref().progress().0;
        }
    }
}

impl ContentParser for Fb2Parser {
    fn parse_pages(
        &mut self,
        measure: &dyn TextMeasure,
        on_page: &mut dyn FnMut(Page),
        max_pages: u32,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> bool {
        let mut batch = Batch { measure, on_page, should_abort, max_pages, pages_created: 0, stop_requested: false };

        if self.reader.is_some() {
            // Continue a batch that the page limit stopped: finish the interrupted block first.
            self.next_y += std::mem::take(&mut self.pending_spacing);
            let ends_paragraph = std::mem::replace(&mut self.pending_ends_paragraph, true);
            if ends_paragraph && self.block.as_ref().is_some_and(ParsedText::is_empty) {
                self.block = None;
            } else if self.block.is_some() {
                self.layout_block(&mut batch, ends_paragraph);
                if batch.stop_requested {
                    return true;
                }
            }
            let text = std::mem::take(&mut self.pending_text);
            self.on_text(&text, &mut batch);
            if batch.stop_requested {
                return true;
            }
        } else if !self.open() {
            return false;
        }

        let mut buffer = Vec::new();
        let mut events = 0u32;
        loop {
            events += 1;
            if events.is_multiple_of(EVENTS_PER_ABORT_CHECK) && (batch.should_abort)() {
                self.update_progress();
                self.reader = None;
                self.has_more = true;
                return false;
            }
            buffer.clear();
            let Some(reader) = self.reader.as_mut() else { return false };
            // The content of skipped elements, typically a base64 image of hundreds of
            // kilobytes, is discarded straight from the input instead of being collected.
            if self.skip_until_depth < self.depth && skip_text(&mut reader.get_mut().input).is_err() {
                self.reader = None;
                return false;
            }
            reader.get_mut().budget = MAX_EVENT_BYTES;
            let event = match reader.read_event_into(&mut buffer) {
                Ok(event) => event,
                Err(_) => {
                    self.update_progress();
                    self.reader = None;
                    return false;
                }
            };
            match event {
                Event::Eof => break,
                Event::Start(element) => self.on_start(element.name().as_ref().as_bytes(), &mut batch),
                Event::End(element) => self.on_end(element.name().as_ref().as_bytes(), &mut batch),
                Event::Empty(element) => {
                    self.on_start(element.name().as_ref().as_bytes(), &mut batch);
                    self.on_end(element.name().as_ref().as_bytes(), &mut batch);
                }
                Event::Text(text) => self.on_text(text.as_bytes(), &mut batch),
                Event::CData(text) => self.on_text(text.as_bytes(), &mut batch),
                Event::GeneralRef(reference) => self.on_reference(reference.as_bytes(), &mut batch),
                _ => {}
            }
            if batch.stop_requested {
                self.update_progress();
                self.has_more = true;
                return true;
            }
        }

        // End of the book: lay out what is left and emit the last page.
        self.finish_block(&mut batch);
        if !self.page.elements.is_empty() {
            (batch.on_page)(std::mem::take(&mut self.page));
            self.pages_total += 1;
        }
        self.update_progress();
        self.reader = None;
        self.block = None;
        self.has_more = false;
        true
    }

    fn has_more_content(&self) -> bool {
        self.has_more
    }

    fn progress(&self) -> (u64, u64) {
        (self.consumed, self.file_size)
    }

    fn sections(&self) -> &[Section] {
        &self.sections
    }
}
