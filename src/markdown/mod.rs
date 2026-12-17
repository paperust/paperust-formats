//! Markdown (`.md`, `.markdown`).
//!
//! Headers are centred and bold, list items and block quotes left-aligned, quotes and inline
//! code italic; a code fence and an image are replaced by a marker; link targets are dropped.
//! A blank line ends a paragraph.
//!
//! Port of `MarkdownParser` of the C++ firmware, with deliberate differences. The C++ code reads
//! lines in pieces of 508 bytes and so breaks words and characters of longer lines; this parser
//! reads whole lines. The C++ code joins the last word of a line with the first word of the
//! next line; here a line break separates words. A paragraph of more than 512 words is laid out
//! by complete lines as it is read, without a visible break. When the page limit of a batch is
//! reached in the middle of a line, the C++ code reads the line again in the next batch and can
//! repeat its content; this parser finishes the line and queues its blocks for the next batch.

mod tokenizer;

use std::cell::Cell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;

use paperust_fonts::Style;
use paperust_hyphen::Hyphenator;
use paperust_layout::{
    BlockStyle, ContentParser, LayoutContext, MAX_SECTIONS, MAX_WORDS_PER_BLOCK, Page, PageElement, ParsedText,
    RenderConfig, Section, TextLine, TextMeasure,
};
use paperust_text::{Codepoints, LANGUAGE_SAMPLE_BYTES, normalize_nfc};

use crate::encoding::{Encoding, detect_encoding};
use crate::text::text_hyphenator;
use tokenizer::{Token, tokenize_line};

/// A run of this many bytes without whitespace is cut into separate words.
const MAX_WORD_BYTES: usize = 200;
/// Longest line read in one piece; a longer line continues as the next line.
const MAX_LINE_BYTES: u64 = 64 * 1024;
/// Bytes examined to detect the encoding.
const PEEK_SIZE: usize = 512;
/// `should_abort` is polled once per this many lines.
const LINES_PER_ABORT_CHECK: u32 = 20;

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
fn read_up_to(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..])? {
            0 => break,
            count => filled += count,
        }
    }
    Ok(filled)
}

/// State of one `parse_pages` call.
struct Batch<'a> {
    measure: &'a dyn TextMeasure,
    on_page: &'a mut dyn FnMut(Page),
    should_abort: &'a mut dyn FnMut() -> bool,
    max_pages: u32,
    pages_created: u32,
    /// The page limit is reached; the rest of the batch is skipped.
    stopped: bool,
    block: Option<ParsedText>,
    page: Page,
    next_y: i32,
    word: Vec<u8>,
    bold: bool,
    italic: bool,
    in_code_block: bool,
    /// The block being collected is a header; its text so far.
    header: Option<Section>,
}

/// Resumable parser of one Markdown file.
pub struct MarkdownParser {
    path: PathBuf,
    config: RenderConfig,
    file_size: u64,
    offset: u64,
    has_more: bool,
    rtl: bool,
    encoding: Encoding,
    /// Chosen when the file is first read; the same for every batch.
    hyphenator: Hyphenator,
    // State carried from one batch to the next.
    /// Blocks read but not laid out yet. Only the last block can belong to a paragraph that is
    /// still open.
    pending_blocks: VecDeque<PendingBlock>,
    pending_page: Option<(Page, i32)>,
    /// Pages emitted since the start of the book.
    pages_total: u32,
    /// The headers of the document.
    sections: Vec<Section>,
}

struct PendingBlock {
    block: ParsedText,
    ends_paragraph: bool,
    /// The header this block is, with its title; the page is filled in when it is laid out.
    header: Option<Section>,
}

/// How laying out a block ended.
enum Layout {
    /// Every line is on a page.
    Done,
    /// The page limit stopped the layout; the block holds what is left.
    Stopped(ParsedText),
    /// The complete lines are on pages; the unfinished last line waits for more words.
    Continues(ParsedText),
}

impl MarkdownParser {
    pub fn new(path: impl Into<PathBuf>, config: RenderConfig) -> Self {
        Self {
            path: path.into(),
            config,
            file_size: 0,
            offset: 0,
            has_more: true,
            rtl: false,
            encoding: Encoding::Utf8,
            hyphenator: Hyphenator::new(),
            pending_blocks: VecDeque::new(),
            pending_page: None,
            pages_total: 0,
            sections: Vec::new(),
        }
    }

    fn line_height(&self, batch: &Batch) -> i32 {
        self.config.line_height(batch.measure.line_height())
    }

    fn flush_word(&mut self, batch: &mut Batch) {
        if batch.word.is_empty() {
            return;
        }
        let mut word = std::mem::take(&mut batch.word);
        normalize_nfc(&mut word);
        if let Some(header) = batch.header.as_mut() {
            header.push_title_word(&word);
        }
        if !self.rtl && is_arabic_word(&word) {
            self.rtl = true;
            if let Some(block) = batch.block.as_mut() {
                block.set_rtl(true);
            }
        }
        let style = match (batch.bold, batch.italic) {
            (true, true) => Style::BoldItalic,
            (true, false) => Style::Bold,
            (false, true) => Style::Italic,
            (false, false) => Style::Regular,
        };
        if let Some(block) = batch.block.as_mut() {
            block.add_word(word, style);
        }
    }

    fn add_word(&self, batch: &mut Batch, word: &str, style: Style) {
        if let Some(block) = batch.block.as_mut() {
            block.add_word(word.as_bytes().to_vec(), style);
        }
    }

    fn start_text_block(&mut self, batch: &mut Batch, style: BlockStyle) {
        if let Some(block) = batch.block.as_mut() {
            if block.is_empty() {
                block.set_style(style);
                return;
            }
            self.flush_text_block(batch);
        }
        batch.block = Some(ParsedText::new(style, self.config.indent_level, self.config.hyphenation, self.rtl));
    }

    /// Ends the paragraph: lays out the current block onto pages.
    fn flush_text_block(&mut self, batch: &mut Batch) {
        self.flush_word(batch);
        self.layout_block(batch, true);
    }

    /// Lays out the current block, or queues it for the next batch once the page limit is
    /// reached. With `ends_paragraph` false only the complete lines are laid out.
    fn layout_block(&mut self, batch: &mut Batch, ends_paragraph: bool) {
        if batch.stopped && !ends_paragraph {
            // The paragraph goes on; its words keep collecting in the block.
            return;
        }
        let Some(block) = batch.block.take_if(|block| !block.is_empty()) else { return };
        let header = batch.header.clone();
        if batch.stopped {
            self.pending_blocks.push_back(PendingBlock { block, ends_paragraph, header });
            return;
        }
        match self.run_layout(batch, block, ends_paragraph, header) {
            Layout::Done => {}
            Layout::Stopped(block) if ends_paragraph => {
                // Its first line, if it had one, is already recorded as the chapter start.
                self.pending_blocks.push_back(PendingBlock { block, ends_paragraph, header: None });
            }
            Layout::Stopped(block) | Layout::Continues(block) => batch.block = Some(block),
        }
    }

    fn run_layout(
        &mut self,
        batch: &mut Batch,
        mut block: ParsedText,
        ends_paragraph: bool,
        header: Option<Section>,
    ) -> Layout {
        let line_height = self.line_height(batch);
        let spacing = self.config.paragraph_spacing(line_height);
        let viewport_height = i32::from(self.config.viewport_height);
        // A copy: the context lives while `self` changes.
        let hyphenator = self.hyphenator;
        let context = LayoutContext {
            measure: batch.measure,
            hyphenator: &hyphenator,
            viewport_width: self.config.viewport_width,
        };
        let stopped = Cell::new(false);
        // The page that receives the first line of the block.
        let mut first_line_page = None;
        let pages_total = &mut self.pages_total;
        let (page, next_y, pages_created) = (&mut batch.page, &mut batch.next_y, &mut batch.pages_created);
        let (max_pages, on_page, should_abort) = (batch.max_pages, &mut *batch.on_page, &mut *batch.should_abort);
        let mut add_line = |line: TextLine| {
            if *next_y + line_height > viewport_height {
                on_page(std::mem::take(page));
                *pages_created += 1;
                *pages_total += 1;
                *next_y = 0;
                if max_pages > 0 && *pages_created >= max_pages {
                    stopped.set(true);
                }
            }
            first_line_page.get_or_insert(*pages_total);
            page.elements.push(PageElement::Line { line, x: 0, y: *next_y as i16 });
            *next_y += line_height;
        };
        block.layout_and_extract_lines(
            &context,
            &mut |line| {
                if !stopped.get() {
                    add_line(line);
                }
            },
            ends_paragraph,
            &mut || stopped.get() || should_abort(),
        );
        if let Some(mut header) = header
            && let Some(page) = first_line_page
            && self.sections.len() < MAX_SECTIONS
        {
            header.page = page;
            self.sections.push(header);
        }

        if stopped.get() {
            batch.stopped = true;
            Layout::Stopped(block)
        } else if ends_paragraph {
            batch.next_y += spacing;
            Layout::Done
        } else {
            Layout::Continues(block)
        }
    }

    fn add_text(&mut self, batch: &mut Batch, text: &[u8], split_long_words: bool) {
        for &byte in text {
            if is_whitespace(byte) {
                self.flush_word(batch);
            } else if batch.word.len() < MAX_WORD_BYTES {
                batch.word.push(byte);
            } else if split_long_words {
                self.flush_word(batch);
                batch.word.push(byte);
            }
        }
    }

    fn on_token(&mut self, batch: &mut Batch, token: Token) {
        match token {
            Token::Text(text) => self.add_text(batch, text, true),
            Token::HeaderStart(_) => {
                self.flush_text_block(batch);
                self.start_text_block(batch, BlockStyle::Center);
                batch.bold = true;
                batch.header = Some(Section { page: 0, title: String::new() });
            }
            Token::HeaderEnd => {
                self.flush_text_block(batch);
                batch.bold = false;
                batch.header = None;
            }
            Token::BoldStart | Token::BoldEnd => {
                self.flush_word(batch);
                batch.bold = token == Token::BoldStart;
            }
            Token::ItalicStart | Token::ItalicEnd => {
                self.flush_word(batch);
                batch.italic = token == Token::ItalicStart;
            }
            Token::ListItemStart(number) => {
                self.flush_text_block(batch);
                self.start_text_block(batch, BlockStyle::Left);
                let marker = if number > 0 { format!("{number}.") } else { "\u{2022}".to_string() };
                self.add_word(batch, &marker, Style::Regular);
            }
            Token::CodeInline(code) => {
                self.flush_word(batch);
                let italic = std::mem::replace(&mut batch.italic, true);
                self.add_text(batch, code, false);
                self.flush_word(batch);
                batch.italic = italic;
            }
            Token::CodeBlockStart => {
                self.flush_text_block(batch);
                self.start_text_block(batch, BlockStyle::Left);
                self.add_word(batch, "[Code:", Style::Italic);
                batch.in_code_block = true;
            }
            Token::CodeBlockEnd => {
                self.add_word(batch, "...]", Style::Italic);
                self.flush_text_block(batch);
                batch.in_code_block = false;
            }
            Token::HorizontalRule => {
                self.flush_text_block(batch);
                self.start_text_block(batch, BlockStyle::Center);
                self.add_word(batch, &"\u{2500}".repeat(11), Style::Regular);
                self.flush_text_block(batch);
            }
            Token::BlockquoteStart => {
                self.flush_text_block(batch);
                self.start_text_block(batch, BlockStyle::Left);
                batch.italic = true;
            }
            Token::BlockquoteEnd => {
                self.flush_text_block(batch);
                batch.italic = false;
            }
            Token::ImageAltStart => {
                self.flush_word(batch);
                self.add_word(batch, "[Image]", Style::Italic);
            }
            Token::StrikeStart
            | Token::StrikeEnd
            | Token::LinkTextStart
            | Token::LinkTextEnd
            | Token::LinkUrl(_)
            | Token::ImageAltEnd
            | Token::ImageUrl(_) => {}
        }
    }

    /// Reads the next line without its line break, as UTF-8. Returns `None` at the end of the
    /// file and the number of bytes consumed otherwise.
    fn read_line(&self, reader: &mut BufReader<File>, line: &mut Vec<u8>) -> Option<u64> {
        let mut raw = Vec::new();
        let mut consumed = reader.by_ref().take(MAX_LINE_BYTES).read_until(b'\n', &mut raw).ok()?;
        if consumed == 0 {
            return None;
        }
        // A line cut by the size limit ends at its last space, so that no word is split; the
        // rest is read again as the next line.
        if consumed as u64 == MAX_LINE_BYTES
            && !raw.ends_with(b"\n")
            && let Some(space) = raw.iter().rposition(|byte| is_whitespace(*byte))
        {
            let tail = raw.len() - (space + 1);
            reader.seek_relative(-(tail as i64)).ok()?;
            raw.truncate(space + 1);
            consumed = raw.len();
        }
        line.clear();
        for &byte in raw.iter().filter(|byte| !matches!(**byte, b'\n' | b'\r')) {
            match (self.encoding, byte) {
                (Encoding::Utf8, _) | (_, ..0x80) => line.push(byte),
                (encoding, _) => {
                    if let Some(ch) = encoding.decode_high(byte) {
                        line.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                    }
                }
            }
        }
        Some(consumed as u64)
    }
}

impl ContentParser for MarkdownParser {
    fn parse_pages(
        &mut self,
        measure: &dyn TextMeasure,
        on_page: &mut dyn FnMut(Page),
        max_pages: u32,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> bool {
        let Ok(mut file) = File::open(&self.path) else { return false };
        self.file_size = file.metadata().map_or(0, |meta| meta.len());
        if self.file_size == 0 {
            self.has_more = false;
            return true;
        }
        if self.offset == 0 {
            let mut head = vec![0; PEEK_SIZE];
            let peeked = file.read(&mut head).unwrap_or(0);
            let (encoding, bom_bytes) = detect_encoding(&head[..peeked]);
            self.encoding = encoding;
            self.offset = bom_bytes as u64;
            let mut sample = vec![0; LANGUAGE_SAMPLE_BYTES];
            let sampled =
                file.seek(SeekFrom::Start(self.offset)).and_then(|_| read_up_to(&mut file, &mut sample)).unwrap_or(0);
            self.hyphenator = text_hyphenator(&self.config, encoding, &sample[..sampled]);
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return false;
        }
        let mut reader = BufReader::new(file);

        let (page, next_y) = self.pending_page.take().unwrap_or_default();
        let mut batch = Batch {
            measure,
            on_page,
            should_abort,
            max_pages,
            pages_created: 0,
            stopped: false,
            block: None,
            page,
            next_y,
            word: Vec::new(),
            bold: false,
            italic: false,
            in_code_block: false,
            header: None,
        };

        // Blocks left by the previous batch go first, in order.
        let mut open_paragraph = None;
        while let Some(PendingBlock { block, ends_paragraph, header }) = self.pending_blocks.pop_front() {
            match self.run_layout(&mut batch, block, ends_paragraph, header) {
                Layout::Done => {}
                Layout::Stopped(block) => {
                    self.pending_blocks.push_front(PendingBlock { block, ends_paragraph, header: None });
                    break;
                }
                Layout::Continues(block) => open_paragraph = Some(block),
            }
        }
        let mut previous_blank = open_paragraph.is_none();
        if !batch.stopped {
            batch.block = open_paragraph;
            if batch.block.is_none() {
                self.start_text_block(&mut batch, self.config.paragraph_alignment);
            }
        }

        let mut position = self.offset;
        let mut lines = 0u32;
        let mut line = Vec::new();
        while !batch.stopped {
            lines += 1;
            if lines.is_multiple_of(LINES_PER_ABORT_CHECK) && (batch.should_abort)() {
                batch.stopped = true;
                break;
            }
            let Some(consumed) = self.read_line(&mut reader, &mut line) else { break };
            position += consumed;

            if line.iter().all(|byte| is_whitespace(*byte)) {
                if !previous_blank && !batch.in_code_block {
                    self.flush_text_block(&mut batch);
                    self.start_text_block(&mut batch, self.config.paragraph_alignment);
                }
                previous_blank = true;
                continue;
            }

            // The whole line is processed even if the page limit is reached in the middle of it;
            // blocks finished after that are queued.
            tokenize_line(&line, |token| self.on_token(&mut batch, token));
            // A line break separates words.
            self.flush_word(&mut batch);
            previous_blank = false;

            if batch.block.as_ref().is_some_and(|block| block.len() >= MAX_WORDS_PER_BLOCK) {
                self.layout_block(&mut batch, false);
            }
        }

        if batch.stopped {
            // The paragraph that was open when the limit was reached continues in the next batch.
            if let Some(block) = batch.block.take_if(|block| !block.is_empty()) {
                self.pending_blocks.push_back(PendingBlock { block, ends_paragraph: false, header: None });
            }
            if !batch.page.elements.is_empty() {
                self.pending_page = Some((std::mem::take(&mut batch.page), batch.next_y));
            }
        } else {
            self.flush_text_block(&mut batch);
            // The last flush can reach the limit as well; then the page waits for the next batch.
            if batch.stopped {
                if !batch.page.elements.is_empty() {
                    self.pending_page = Some((std::mem::take(&mut batch.page), batch.next_y));
                }
            } else if !batch.page.elements.is_empty() {
                (batch.on_page)(std::mem::take(&mut batch.page));
                self.pages_total += 1;
            }
        }

        self.offset = position;
        self.has_more = batch.stopped || self.offset < self.file_size;
        true
    }

    fn has_more_content(&self) -> bool {
        self.has_more
    }

    fn progress(&self) -> (u64, u64) {
        (self.offset, self.file_size)
    }

    fn sections(&self) -> &[Section] {
        &self.sections
    }
}
