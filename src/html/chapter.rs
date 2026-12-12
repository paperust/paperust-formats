//! One HTML or XHTML document laid out into pages: a chapter of an EPUB book, or a whole
//! `.html` file.
//!
//! Port of `ChapterHtmlSlimParser` of the C++ firmware. What it keeps from the C++ parser:
//!
//! - `p`, `div`, `li`, `blockquote`, `pre`, `br` and a few more start a new block; the block is
//!   laid out when the next one starts, so text after `</p>` joins the paragraph before it;
//! - headings are bold and centred; `b`, `strong` are bold; `i`, `em`, `code`, `tt`, `kbd`,
//!   `samp` are italic;
//! - list items get `•` or `1.` in front;
//! - `head`, tables, hidden elements, page-break markers and hidden anchors are left out; a
//!   table becomes `[Table omitted]`;
//! - images of an EPUB document, when [`HtmlChapterParser::with_images`] gives them a folder,
//!   are converted for the panel ([`super::images`]) and placed between the blocks, centred; one
//!   taller than half the page gets a page of its own, centred vertically. Images smaller than
//!   20 pixels and of unknown types are left out; one that cannot be read shows as `[Image]` or
//!   `[Image: alt text]`, as do all images without a folder (a single HTML file);
//! - `pre` keeps line breaks and spaces;
//! - the five XML entities, numeric references and the HTML entities of `htmlEntities.cpp`;
//! - CSS from the book's style sheets and `style` attributes ([`super::css`]): alignment, bold
//!   and italic, direction, `display: none`, and margins and paddings, which indent blocks and
//!   space them vertically. Horizontal insets add up through nested blocks, at most two line
//!   heights per block; vertical ones are at most four line heights.
//!
//! Where it differs on purpose:
//!
//! - a paragraph longer than the layout window is laid out by complete lines (as the FB2 parser
//!   does), where the C++ parser cuts it at 750 words wherever the read buffer ends, so pages do
//!   not depend on read or batch sizes;
//! - elements nested deeper than 100 levels are read as plain text, where the C++ parser stops
//!   reading the chapter; a markup error ends the chapter with the text read so far, where the
//!   C++ parser also drops the page being filled.

use std::cell::Cell;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::Arc;

use paperust_fonts::Style;
use paperust_hyphen::Hyphenator;
use paperust_layout::{
    BlockStyle, ContentParser, LayoutContext, MAX_SECTIONS, MAX_WORDS_PER_BLOCK, Page, PageElement, ParsedText,
    RenderConfig, Section, TextLine, TextMeasure,
};
use paperust_text::normalize_nfc;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::css::{CssStyle, Emphasis, StyleSheet, TextAlign};
use super::images::{CachedImage, ImageCache, Outcome, is_supported_image};
use super::{Html5Normalizer, lookup_entity};
use crate::source::{EventLimit, OpenElements, Utf8Source, document_reader, open_book_source, restart, skip_text};

/// A run of this many bytes without whitespace is cut into separate words.
const MAX_WORD_BYTES: usize = 200;
/// Elements nested deeper than this are read as plain text.
const MAX_DEPTH: usize = 100;
/// `should_abort` is polled once per this many XML events.
const EVENTS_PER_ABORT_CHECK: u32 = 256;
const NO_DEPTH: i32 = i32::MAX;
/// Largest XML event (a tag or a run of text between tags) the parser accepts.
const MAX_EVENT_BYTES: usize = 128 * 1024;
/// Longest alternative text of an image kept for its placeholder.
const MAX_ALT_BYTES: usize = 160;
/// Longest element id looked at.
const MAX_ID_BYTES: usize = 256;
/// Most ids waiting at once for their first content, as in the C++ parser; beyond, the waiting
/// ids take the page where they were seen.
const MAX_PENDING_ANCHORS: usize = 32;
/// Longest `class` and `style` attribute looked at.
const MAX_CLASS_BYTES: usize = 1024;
const MAX_STYLE_BYTES: usize = 4096;
/// Largest horizontal inset of one block, and largest vertical one, in line heights.
const MAX_HORIZONTAL_INSET_EM: f32 = 2.0;
const MAX_VERTICAL_INSET_EM: f32 = 4.0;
/// Most spaces of `pre` text kept in front of a word; more than a line's worth only makes a
/// longer run of no-break spaces.
const MAX_PRE_SPACES: usize = MAX_WORD_BYTES / 2;

const HEADER_TAGS: [&[u8]; 6] = [b"h1", b"h2", b"h3", b"h4", b"h5", b"h6"];
const BLOCK_TAGS: [&[u8]; 9] =
    [b"p", b"li", b"div", b"br", b"blockquote", b"question", b"answer", b"quotation", b"pre"];
const BOLD_TAGS: [&[u8]; 2] = [b"b", b"strong"];
/// Monospace tags are italic: there is no monospace font.
const ITALIC_TAGS: [&[u8]; 6] = [b"i", b"em", b"code", b"tt", b"kbd", b"samp"];

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\r' | b'\n' | b'\t')
}

/// The text of an entity or character reference (`amp`, `#1040`, `nbsp`), if it is known.
pub(crate) fn reference_text(name: &[u8]) -> Option<String> {
    let simple = match name {
        b"lt" => Some('<'),
        b"gt" => Some('>'),
        b"amp" => Some('&'),
        b"apos" => Some('\''),
        b"quot" => Some('"'),
        _ => None,
    };
    if let Some(ch) = simple {
        return Some(ch.to_string());
    }
    if let Some(number) = name.strip_prefix(b"#") {
        let number = std::str::from_utf8(number).ok()?;
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).map(String::from);
    }
    lookup_entity(std::str::from_utf8(name).ok()?).map(str::to_string)
}

/// An attribute value with its references expanded, cut to `limit` bytes.
pub(crate) fn attribute_text(raw: &[u8], limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some(&byte) = rest.first() {
        if out.len() >= limit {
            break;
        }
        if byte == b'&'
            && let Some(end) = rest.iter().take(34).position(|byte| *byte == b';')
            && let Some(text) = reference_text(&rest[1..end])
        {
            out.extend_from_slice(text.as_bytes());
            rest = &rest[end + 1..];
            continue;
        }
        out.push(byte);
        rest = &rest[1..];
    }
    // Cut at the start of a character that the limit would split.
    let mut cut = out.len().min(limit);
    let continues = |cut: usize, out: &[u8]| {
        out.get(cut).or(if cut == out.len() { rest.first() } else { None }).is_some_and(|byte| byte & 0xC0 == 0x80)
    };
    while cut > 0 && continues(cut, &out) {
        cut -= 1;
    }
    out.truncate(cut);
    out
}

#[cfg(test)]
mod attribute_tests {
    use super::attribute_text;

    #[test]
    fn attribute_text_keeps_whole_characters() {
        assert_eq!(attribute_text("Палитра".as_bytes(), 100), "Палитра".as_bytes());
        assert_eq!(attribute_text("abт&amp;".as_bytes(), 100), "abт&".as_bytes());
        assert_eq!(attribute_text("abcтz".as_bytes(), 4), b"abc");
        assert_eq!(attribute_text("abтz".as_bytes(), 4), "abт".as_bytes());
        assert_eq!(attribute_text("aт&amp;".as_bytes(), 3), "aт".as_bytes());
        assert_eq!(attribute_text("ab&#1090;".as_bytes(), 3), b"ab");
    }
}

/// The attributes the parser looks at.
#[derive(Default)]
struct Attributes {
    hidden: bool,
    src: Vec<u8>,
    alt: Vec<u8>,
    dir: Vec<u8>,
    page_break: bool,
    aria_hidden: bool,
    id: Vec<u8>,
    class: String,
    style: String,
}

fn read_attributes(element: &BytesStart) -> Attributes {
    let mut found = Attributes::default();
    for attribute in element.attributes().with_checks(false).flatten() {
        let value: &[u8] = attribute.value.as_bytes();
        match attribute.key.as_ref().as_bytes() {
            b"hidden" => found.hidden = true,
            b"src" => found.src = value.to_vec(),
            b"alt" => found.alt = attribute_text(value, MAX_ALT_BYTES),
            b"dir" => found.dir = value.to_vec(),
            b"role" if value == b"doc-pagebreak" => found.page_break = true,
            b"epub:type" if value == b"pagebreak" => found.page_break = true,
            b"aria-hidden" if value == b"true" => found.aria_hidden = true,
            b"id" if value.len() <= MAX_ID_BYTES => found.id = value.to_vec(),
            b"class" => found.class = String::from_utf8_lossy(&value[..value.len().min(MAX_CLASS_BYTES)]).into_owned(),
            b"style" => found.style = String::from_utf8_lossy(&attribute_text(value, MAX_STYLE_BYTES)).into_owned(),
            _ => {}
        }
    }
    found
}

/// The title of a heading, on its way into the table of contents.
enum Title {
    None,
    /// The heading's block has no line on a page yet. `pending` while the block itself waits to
    /// be created after a batch boundary.
    Waiting {
        section: Section,
        pending: bool,
    },
    /// The heading starts a section of the list; more title words may follow.
    Placed(usize),
}

/// Alignment and insets of a block, in pixels: `BlockStyle` of the C++ firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BoxStyle {
    alignment: BlockStyle,
    /// The alignment is the element's own, not inherited.
    alignment_defined: bool,
    margin_top: i16,
    margin_bottom: i16,
    margin_left: i16,
    margin_right: i16,
    padding_top: i16,
    padding_bottom: i16,
    padding_left: i16,
    padding_right: i16,
}

impl Default for BoxStyle {
    fn default() -> Self {
        Self {
            alignment: BlockStyle::Justified,
            alignment_defined: false,
            margin_top: 0,
            margin_bottom: 0,
            margin_left: 0,
            margin_right: 0,
            padding_top: 0,
            padding_bottom: 0,
            padding_left: 0,
            padding_right: 0,
        }
    }
}

impl BoxStyle {
    /// The block style of an element's CSS. Without `text-align` the block takes the reader's
    /// paragraph alignment, which the block around it may override.
    fn from_css(css: &CssStyle, em_size: f32, paragraph_alignment: BlockStyle, viewport_width: f32) -> Self {
        let horizontal = (em_size * MAX_HORIZONTAL_INSET_EM) as i16;
        let vertical = (em_size * MAX_VERTICAL_INSET_EM) as i16;
        let px = |length: Option<super::css::CssLength>, limit: i16| {
            length.map_or(0, |length| length.to_pixels_i16(em_size, viewport_width)).clamp(0, limit.max(0))
        };
        Self {
            alignment: match css.text_align {
                Some(TextAlign::Left) => BlockStyle::Left,
                Some(TextAlign::Right) => BlockStyle::Right,
                Some(TextAlign::Center) => BlockStyle::Center,
                Some(TextAlign::Justify) => BlockStyle::Justified,
                None => paragraph_alignment,
            },
            alignment_defined: css.text_align.is_some(),
            margin_top: px(css.margin_top, vertical),
            margin_bottom: px(css.margin_bottom, vertical),
            margin_left: px(css.margin_left, horizontal),
            margin_right: px(css.margin_right, horizontal),
            padding_top: px(css.padding_top, vertical),
            padding_bottom: px(css.padding_bottom, vertical),
            padding_left: px(css.padding_left, horizontal),
            padding_right: px(css.padding_right, horizontal),
        }
    }

    fn left_inset(&self) -> i32 {
        i32::from(self.margin_left) + i32::from(self.padding_left)
    }

    fn horizontal_inset(&self) -> i32 {
        self.left_inset() + i32::from(self.margin_right) + i32::from(self.padding_right)
    }

    fn top_inset(&self) -> i32 {
        i32::from(self.margin_top) + i32::from(self.padding_top)
    }

    fn bottom_inset(&self) -> i32 {
        i32::from(self.margin_bottom) + i32::from(self.padding_bottom)
    }

    fn without_bottom(self) -> Self {
        Self { margin_bottom: 0, padding_bottom: 0, ..self }
    }

    fn without_vertical(self) -> Self {
        Self { margin_top: 0, padding_top: 0, margin_bottom: 0, padding_bottom: 0, ..self }
    }

    /// Adds the bottom space of a block that ends to this block's.
    fn add_bottom(self, source: &Self) -> Self {
        Self {
            margin_bottom: self.margin_bottom.max(source.margin_bottom),
            padding_bottom: self.padding_bottom.saturating_add(source.padding_bottom),
            ..self
        }
    }

    /// A child block inside this one. `horizontal`: insets add up and an undefined alignment is
    /// inherited; otherwise the vertical margins collapse and paddings add up.
    fn combined(&self, child: &Self, horizontal: bool) -> Self {
        let mut result = *child;
        if horizontal {
            result.margin_left = child.margin_left.saturating_add(self.margin_left);
            result.margin_right = child.margin_right.saturating_add(self.margin_right);
            result.padding_left = child.padding_left.saturating_add(self.padding_left);
            result.padding_right = child.padding_right.saturating_add(self.padding_right);
            if !child.alignment_defined && self.alignment_defined {
                result.alignment = self.alignment;
                result.alignment_defined = true;
            }
        } else {
            result.margin_top = child.margin_top.max(self.margin_top);
            result.margin_bottom = child.margin_bottom.max(self.margin_bottom);
            result.padding_top = child.padding_top.saturating_add(self.padding_top);
            result.padding_bottom = child.padding_bottom.saturating_add(self.padding_bottom);
        }
        result
    }
}

/// An id that waits for the page of its first content.
struct PendingAnchor {
    /// Index into the wanted ids.
    wanted: usize,
    /// Source index of the first word after the id, once that word is in a block.
    source: Option<u32>,
    /// The page where the id was seen, used when too many ids wait.
    fallback_page: u32,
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
    /// `should_abort` stopped an image conversion; the batch ends as if stopped from outside.
    aborted: bool,
}

type HtmlReader = Reader<EventLimit<BufReader<Html5Normalizer<Utf8Source>>>>;

/// Resumable parser of one HTML document.
pub struct HtmlChapterParser {
    path: PathBuf,
    /// Name of the document inside the zip archive at `path`, if it is in an archive.
    entry: Option<String>,
    config: RenderConfig,
    hyphenator: Hyphenator,
    /// Headings become the sections of the document.
    header_sections: bool,
    reader: Option<HtmlReader>,
    open_elements: OpenElements,
    file_size: u64,
    consumed: u64,
    has_more: bool,

    // Position in the document.
    depth: i32,
    skip_until_depth: i32,
    preformatted_until_depth: i32,
    rtl_until_depth: i32,
    /// Direction of the next block.
    pending_rtl: bool,
    /// Bold and italic of the elements open at each depth; slot zero is the document.
    bold_at: [bool; MAX_DEPTH + 2],
    italic_at: [bool; MAX_DEPTH + 2],
    /// Spaces of `pre` text waiting to be put in front of the next word.
    pre_spaces: usize,
    /// Styles of the open blocks with the depth of their element; the first entry is the
    /// document's. Entries end with their depth, whatever the closing tag says, so mismatched
    /// tags cannot make the list grow.
    box_stack: Vec<(i32, BoxStyle)>,
    /// Style of the block being collected, and of the block waiting for the next batch.
    current_box: BoxStyle,
    pending_box: BoxStyle,
    /// Horizontal position of the lines being laid out.
    line_x: i16,
    style_sheet: Option<Arc<StyleSheet>>,
    /// Open lists: their depth, whether they are numbered, and the last number.
    lists: Vec<(i32, bool, u32)>,
    /// Depth of the heading being read.
    header_depth: i32,
    title: Title,

    // Content being built.
    word: Vec<u8>,
    word_bold: bool,
    word_italic: bool,
    block: Option<ParsedText>,
    /// The next block ends a line, not a paragraph: no paragraph spacing after the current one.
    skip_paragraph_spacing: bool,
    /// A block that the page limit kept from starting, with what goes first in it.
    pending_block: Option<BlockStyle>,
    pending_list_marker: Option<Vec<u8>>,
    pending_placeholder: Option<Vec<u8>>,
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
    sections: Vec<Section>,
    /// Element ids whose pages are wanted (targets of the table of contents), and their pages.
    wanted_anchors: Vec<String>,
    anchor_pages: Vec<Option<u32>>,
    pending_anchors: Vec<PendingAnchor>,
    /// Where the pictures of the document are converted; none shows placeholders.
    images: Option<ImageCache>,
    /// A picture that the page limit kept from its page.
    pending_image: Option<CachedImage>,
}

impl HtmlChapterParser {
    /// A parser for the document at `path`, or the file `entry` of the zip archive at `path`.
    pub fn new(path: impl Into<PathBuf>, entry: Option<String>, config: RenderConfig, hyphenator: Hyphenator) -> Self {
        let root = BoxStyle { alignment: config.paragraph_alignment, alignment_defined: true, ..BoxStyle::default() };
        let mut box_stack = Vec::with_capacity(8);
        box_stack.push((-1, root));
        Self {
            path: path.into(),
            entry,
            config,
            hyphenator,
            header_sections: false,
            reader: None,
            open_elements: OpenElements::default(),
            file_size: 0,
            consumed: 0,
            has_more: true,
            depth: 0,
            skip_until_depth: NO_DEPTH,
            preformatted_until_depth: NO_DEPTH,
            rtl_until_depth: NO_DEPTH,
            pending_rtl: false,
            bold_at: [false; MAX_DEPTH + 2],
            italic_at: [false; MAX_DEPTH + 2],
            pre_spaces: 0,
            box_stack,
            current_box: BoxStyle::default(),
            pending_box: BoxStyle::default(),
            line_x: 0,
            style_sheet: None,
            lists: Vec::new(),
            header_depth: NO_DEPTH,
            title: Title::None,
            word: Vec::new(),
            word_bold: false,
            word_italic: false,
            block: None,
            skip_paragraph_spacing: false,
            pending_block: None,
            pending_list_marker: None,
            pending_placeholder: None,
            page: Page::default(),
            next_y: 0,
            pending_spacing: 0,
            pending_ends_paragraph: true,
            pending_text: Vec::new(),
            long_paragraph_mark: MAX_WORDS_PER_BLOCK,
            pages_total: 0,
            sections: Vec::new(),
            wanted_anchors: Vec::new(),
            anchor_pages: Vec::new(),
            pending_anchors: Vec::new(),
            images: None,
            pending_image: None,
        }
    }

    /// Shows the pictures of a document in an archive, converting them into the folder `dir`.
    pub fn with_images(mut self, dir: PathBuf) -> Self {
        self.images = Some(ImageCache::new(dir));
        self
    }

    /// Styles the document with the rules of a style sheet; `style` attributes apply in any case.
    pub fn with_style_sheet(mut self, sheet: Option<Arc<StyleSheet>>) -> Self {
        self.style_sheet = sheet;
        self
    }

    /// Asks for the pages of these element ids, as [`Self::anchor_page`] gives them. An id
    /// takes the page of the first content that follows it, as in the C++ parser.
    pub fn with_anchors(mut self, ids: Vec<String>) -> Self {
        self.anchor_pages = vec![None; ids.len()];
        self.wanted_anchors = ids;
        self
    }

    /// The page, counted from the start of the document, of the id at `index` in the list given
    /// to [`Self::with_anchors`]; known once its content is on a page or the document is read.
    pub fn anchor_page(&self, index: usize) -> Option<u32> {
        self.anchor_pages.get(index).copied().flatten()
    }

    /// Notes an element id; its page is that of the next content placed.
    fn defer_anchor(&mut self, id: &[u8]) {
        if id.is_empty() {
            return;
        }
        let Some(wanted) = self.wanted_anchors.iter().position(|known| known.as_bytes() == id) else { return };
        if self.anchor_pages[wanted].is_some() || self.pending_anchors.iter().any(|pending| pending.wanted == wanted) {
            return;
        }
        if self.pending_anchors.len() >= MAX_PENDING_ANCHORS {
            for pending in std::mem::take(&mut self.pending_anchors) {
                self.anchor_pages[pending.wanted] = Some(pending.fallback_page);
            }
        }
        self.pending_anchors.push(PendingAnchor { wanted, source: None, fallback_page: self.pages_total });
    }

    /// The word about to join the block is the first content of every id still waiting for one.
    fn note_anchor_word(&mut self) {
        if self.pending_anchors.is_empty() {
            return;
        }
        let Some(source) = self.block.as_ref().map(ParsedText::source_word_count) else { return };
        for pending in &mut self.pending_anchors {
            pending.source.get_or_insert(source);
        }
    }

    /// A placed line gives its page to the ids whose first word is in it.
    fn bind_anchors_in_line(&mut self, line: &TextLine) {
        let page = self.pages_total;
        let anchor_pages = &mut self.anchor_pages;
        self.pending_anchors.retain(|pending| match pending.source {
            Some(source) if (line.source_first..=line.source_last).contains(&source) => {
                anchor_pages[pending.wanted] = Some(page);
                false
            }
            _ => true,
        });
    }

    /// Makes every heading a section, with the heading's text as its title. For a document
    /// that is a whole book; an EPUB book takes its sections from its table of contents.
    pub fn with_header_sections(mut self) -> Self {
        self.header_sections = true;
        self
    }

    fn slot(depth: i32) -> usize {
        (depth.max(0) as usize).min(MAX_DEPTH + 1)
    }

    fn bold(&self) -> bool {
        self.bold_at[Self::slot(self.depth)]
    }

    fn italic(&self) -> bool {
        self.italic_at[Self::slot(self.depth)]
    }

    fn line_height(&self, batch: &Batch) -> i32 {
        self.config.line_height(batch.measure.line_height())
    }

    fn new_block(&self, style: BlockStyle) -> ParsedText {
        ParsedText::new(style, self.config.indent_level, self.config.hyphenation, self.pending_rtl)
    }

    /// Moves the collected word into the current block.
    fn flush_word(&mut self) {
        if self.word.is_empty() {
            return;
        }
        let mut word = std::mem::take(&mut self.word);
        if self.block.is_none() {
            return;
        }
        normalize_nfc(&mut word);
        if self.header_depth != NO_DEPTH {
            match &mut self.title {
                Title::Waiting { section, .. } => section.push_title_word(&word),
                Title::Placed(index) => {
                    if let Some(section) = self.sections.get_mut(*index) {
                        section.push_title_word(&word);
                    }
                }
                Title::None => {}
            }
        }
        let style = match (self.word_bold, self.word_italic) {
            (true, true) => Style::BoldItalic,
            (true, false) => Style::Bold,
            (false, true) => Style::Italic,
            (false, false) => Style::Regular,
        };
        self.note_anchor_word();
        if let Some(block) = self.block.as_mut() {
            block.add_word(word, style);
        }
    }

    /// Like [`Self::flush_word`], and lays out the complete lines of the block when it has grown
    /// to the size limit, so no markup can make a block grow without bound.
    fn flush_word_bounded(&mut self, batch: &mut Batch) {
        self.flush_word();
        if !batch.stop_requested && self.block.as_ref().is_some_and(|block| block.len() >= self.long_paragraph_mark) {
            self.layout_block(batch, false);
        }
    }

    /// Adds a word that does not come from the text (a list marker, a placeholder).
    fn add_whole_word(&mut self, word: Vec<u8>, style: Style) {
        self.note_anchor_word();
        if let Some(block) = self.block.as_mut() {
            block.add_word(word, style);
        }
    }

    /// Ends the current block and starts one with `style`. The current block is laid out, unless
    /// it is empty: then it is reused. When the page limit stops the layout, the new block waits
    /// in `pending_block` for the next batch.
    fn start_new_block(&mut self, style: BlockStyle, batch: &mut Batch) {
        self.flush_word();
        if let Some(block) = self.block.as_mut() {
            if block.is_empty() {
                block.set_style(style);
                block.set_rtl(self.pending_rtl);
                self.drop_unplaced_title();
                return;
            }
            if !batch.stop_requested {
                self.layout_block(batch, true);
            }
            if batch.stop_requested {
                self.pending_block = Some(style);
                self.pending_box = BoxStyle::default();
                return;
            }
            self.drop_unplaced_title();
        }
        self.block = Some(self.new_block(style));
        self.long_paragraph_mark = MAX_WORDS_PER_BLOCK;
    }

    /// A heading whose block ended without a line on a page has no section.
    fn drop_unplaced_title(&mut self) {
        if matches!(self.title, Title::Waiting { pending: false, .. }) {
            self.title = Title::None;
        }
    }

    /// Gives the block just started its style, or the block that waits for the next batch.
    fn apply_box(&mut self, accumulated: BoxStyle, collapse_vertical: bool) {
        let mut style = accumulated.without_bottom();
        if collapse_vertical {
            style = self.current_box.combined(&style, false);
        }
        if self.pending_block.is_some() {
            self.pending_box = style;
        } else {
            self.current_box = style;
        }
    }

    /// After a line break inside a block (`br`, a new line of `pre`), the next line keeps the
    /// block's indent; its vertical space was spent.
    fn continue_insets(&mut self) {
        let Some((_, open)) = self.box_stack.last() else { return };
        let style = open.without_vertical();
        if self.pending_block.is_some() {
            self.pending_box = style;
        } else {
            self.current_box = style;
        }
    }

    /// Creates the block that the page limit kept from starting.
    fn start_pending_block(&mut self) {
        let Some(style) = self.pending_block.take() else { return };
        self.current_box = self.pending_box;
        self.block = Some(self.new_block(style));
        self.long_paragraph_mark = MAX_WORDS_PER_BLOCK;
        if let Title::Waiting { pending, .. } = &mut self.title {
            *pending = false;
        }
        if let Some(marker) = self.pending_list_marker.take() {
            self.add_whole_word(marker, Style::Regular);
        }
        if let Some(placeholder) = self.pending_placeholder.take() {
            self.add_whole_word(placeholder, Style::Italic);
        }
    }

    /// Puts a word that does not come from the text into the block, or keeps it for the block
    /// that waits for the next batch.
    fn add_or_keep(&mut self, word: Vec<u8>, style: Style, list_marker: bool) {
        if self.pending_block.is_none() {
            self.add_whole_word(word, style);
        } else if list_marker {
            self.pending_list_marker = Some(word);
        } else {
            self.pending_placeholder = Some(word);
        }
    }

    /// Adds a line to the page; returns false once the batch has its pages.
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
        self.bind_anchors_in_line(&line);
        self.page.elements.push(PageElement::Line { line, x: self.line_x, y: self.next_y as i16 });
        self.next_y += line_height;
        if let Title::Waiting { pending: false, .. } = self.title {
            let Title::Waiting { mut section, .. } = std::mem::replace(&mut self.title, Title::None) else {
                unreachable!()
            };
            if self.sections.len() < MAX_SECTIONS {
                section.page = self.pages_total;
                self.sections.push(section);
                self.title = Title::Placed(self.sections.len() - 1);
            }
        }
        within_limit
    }

    /// Emits the page being filled and starts the next one; returns false once the batch has
    /// its pages, and then requests the stop.
    fn complete_page(&mut self, batch: &mut Batch) -> bool {
        (batch.on_page)(std::mem::take(&mut self.page));
        self.pages_total += 1;
        batch.pages_created += 1;
        self.next_y = 0;
        let within_limit = batch.max_pages == 0 || batch.pages_created < batch.max_pages;
        if !within_limit {
            batch.stop_requested = true;
        }
        within_limit
    }

    /// Places a picture: `addImageToPage` of the C++ parser. A picture taller than half the page
    /// takes a page of its own; one that does not fit below the text goes to the next page.
    fn add_image(&mut self, image: CachedImage, batch: &mut Batch) {
        if batch.stop_requested {
            // The text before the picture filled the batch; the picture waits for the next one.
            self.pending_image = Some(image);
            return;
        }
        let height = i32::from(image.height);
        let line_height = self.line_height(batch);
        let viewport_height = i32::from(self.config.viewport_height);
        let tall = height > viewport_height / 2;
        // Converted pictures are never taller than the page, so one new page is always enough.
        if ((tall && self.next_y > 0) || self.next_y + height > viewport_height) && !self.complete_page(batch) {
            self.pending_image = Some(image);
            return;
        }
        // Centred; a picture wider than the page (it never is after conversion) starts at the edge.
        let x = ((i32::from(self.config.viewport_width) - i32::from(image.width)) / 2).max(0);
        let mut y = self.next_y;
        if tall && self.next_y == 0 && height < viewport_height {
            y = (viewport_height - height) / 2;
        }
        self.page.elements.push(PageElement::Image {
            path: image.path,
            x: x as i16,
            y: y as i16,
            width: image.width,
            height: image.height,
        });
        self.next_y = y + height + line_height;
        // Ids waiting for content without a word take the picture's page.
        let page = self.pages_total;
        let anchor_pages = &mut self.anchor_pages;
        self.pending_anchors.retain(|pending| {
            if pending.source.is_none() {
                anchor_pages[pending.wanted] = Some(page);
            }
            pending.source.is_some()
        });
        if tall {
            // The text goes on below a tall picture on the next page.
            self.complete_page(batch);
        }
    }

    /// Lays out the current block. `ends_paragraph` lays out all of it and adds the paragraph
    /// spacing; otherwise only complete lines, and the words of the last line wait for more.
    /// When the page limit stops the layout, the block keeps the words not on a page yet.
    fn layout_block(&mut self, batch: &mut Batch, ends_paragraph: bool) {
        let Some(mut block) = self.block.take() else { return };
        if block.is_empty() {
            self.block = Some(block);
            return;
        }
        let line_height = self.line_height(batch);
        let spacing = if self.skip_paragraph_spacing { 0 } else { self.config.paragraph_spacing(line_height) };
        // The space above the block, once.
        self.next_y += self.current_box.top_inset();
        self.current_box.margin_top = 0;
        self.current_box.padding_top = 0;
        let viewport_width = i32::from(self.config.viewport_width);
        let inset = self.current_box.horizontal_inset();
        let width = if inset < viewport_width { viewport_width - inset } else { viewport_width };
        self.line_x = self.current_box.left_inset() as i16;
        let hyphenator = self.hyphenator;
        let context = LayoutContext { measure: batch.measure, hyphenator: &hyphenator, viewport_width: width as u16 };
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

        let block_done = ends_paragraph && (within_limit.get() || block.is_empty());
        if block_done {
            // The space below the block; the next block starts without insets.
            self.next_y += self.current_box.bottom_inset();
            self.current_box = BoxStyle::default();
        }
        if !within_limit.get() {
            batch.stop_requested = true;
            self.pending_ends_paragraph = ends_paragraph;
            if ends_paragraph && block.is_empty() {
                self.pending_spacing = spacing;
                self.skip_paragraph_spacing = false;
            }
        } else if ends_paragraph {
            self.next_y += spacing;
            self.skip_paragraph_spacing = false;
            self.long_paragraph_mark = MAX_WORDS_PER_BLOCK;
        } else {
            // The unfinished last line waits for the rest of the paragraph. The block must not
            // grow past the layout's window size, or the layout would break the paragraph there.
            let waiting = block.len();
            self.long_paragraph_mark =
                if waiting >= MAX_WORDS_PER_BLOCK { waiting + MAX_WORDS_PER_BLOCK } else { MAX_WORDS_PER_BLOCK };
        }
        self.block = Some(block);
    }

    fn on_start(&mut self, element: &BytesStart, batch: &mut Batch) {
        let depth = self.depth;
        // Too deep: the element is read as plain text.
        if depth >= MAX_DEPTH as i32 {
            self.depth += 1;
            return;
        }
        self.bold_at[Self::slot(depth + 1)] = self.bold_at[Self::slot(depth)];
        self.italic_at[Self::slot(depth + 1)] = self.italic_at[Self::slot(depth)];
        if self.skip_until_depth < depth {
            self.depth += 1;
            return;
        }
        let name = element.name();
        let name = name.as_ref().as_bytes();
        let attributes = read_attributes(element);

        let skip = attributes.hidden
            || name == b"head"
            || attributes.page_break
            || (name == b"a" && attributes.aria_hidden)
            || (name == b"img" && !attributes.src.is_empty() && !is_supported_image(&attributes.src));
        if name == b"img" && !skip {
            if !attributes.src.is_empty()
                && let (Some(images), Some(entry)) = (self.images.as_mut(), self.entry.as_deref())
            {
                // Conversion can take seconds: a request to stop is honoured before and after.
                if (batch.should_abort)() {
                    batch.aborted = true;
                    self.defer_anchor(&attributes.id);
                    self.depth += 1;
                    return;
                }
                let size = (self.config.viewport_width, self.config.viewport_height);
                let outcome = images.image(&self.path, entry, &attributes.src, size, batch.should_abort);
                if (batch.should_abort)() {
                    batch.aborted = true;
                    self.defer_anchor(&attributes.id);
                    self.depth += 1;
                    return;
                }
                match outcome {
                    Outcome::Shown(image) => {
                        // The text before the picture is laid out first; the id names the picture.
                        self.flush_word();
                        self.defer_anchor(&attributes.id);
                        if self.block.as_ref().is_some_and(|block| !block.is_empty()) {
                            self.layout_block(batch, true);
                        }
                        self.add_image(image, batch);
                        self.depth += 1;
                        return;
                    }
                    Outcome::Tiny => {
                        // A picture left out gives its id to the next visible word.
                        self.defer_anchor(&attributes.id);
                        self.depth += 1;
                        return;
                    }
                    Outcome::Missing => {}
                }
            }
            // A picture that cannot be shown is a placeholder in a block of its own.
            self.start_new_block(BlockStyle::Center, batch);
            self.defer_anchor(&attributes.id);
            let mut placeholder = b"[Image".to_vec();
            if !attributes.alt.is_empty() {
                placeholder.extend_from_slice(b": ");
                placeholder.extend_from_slice(&attributes.alt);
            }
            placeholder.push(b']');
            self.add_or_keep(placeholder, Style::Italic, false);
            self.depth += 1;
            return;
        }
        if name == b"table" && !attributes.hidden {
            self.flush_word();
            self.defer_anchor(&attributes.id);
            self.start_new_block(BlockStyle::Center, batch);
            self.add_or_keep(b"[Table omitted]".to_vec(), Style::Italic, false);
            self.skip_until_depth = depth;
            self.depth += 1;
            return;
        }
        if skip {
            if name == b"img" {
                // An image that is left out gives its id to the next visible word.
                self.defer_anchor(&attributes.id);
            } else {
                self.skip_until_depth = depth;
            }
            self.depth += 1;
            return;
        }

        // The tag's rule and its classes' rules, then the `style` attribute, then `dir`.
        let tag = String::from_utf8_lossy(name);
        let mut css =
            self.style_sheet.as_ref().map(|sheet| sheet.style_of(&tag, &attributes.class)).unwrap_or_default();
        if !attributes.style.is_empty() {
            css.apply_over(&CssStyle::parse_inline(&attributes.style));
        }
        if attributes.dir.eq_ignore_ascii_case(b"rtl") {
            css.rtl = Some(true);
        } else if attributes.dir.eq_ignore_ascii_case(b"ltr") {
            css.rtl = Some(false);
        }
        if css.display_none == Some(true) {
            self.skip_until_depth = depth;
            self.depth += 1;
            return;
        }

        // Emphasis: the parent's, then the tag's, then what the CSS says.
        let is_header = HEADER_TAGS.contains(&name);
        let (parent_bold, parent_italic) = (self.bold_at[Self::slot(depth)], self.italic_at[Self::slot(depth)]);
        let resolve = |tag_default: bool, parent: bool, css: Option<Emphasis>| match css {
            Some(Emphasis::On) => true,
            Some(Emphasis::Off) => false,
            Some(Emphasis::Inherit) => parent,
            None => parent || tag_default,
        };
        self.bold_at[Self::slot(depth + 1)] = resolve(BOLD_TAGS.contains(&name) || is_header, parent_bold, css.bold);
        self.italic_at[Self::slot(depth + 1)] = resolve(ITALIC_TAGS.contains(&name), parent_italic, css.italic);

        if let Some(rtl) = css.rtl {
            self.pending_rtl = rtl;
            self.rtl_until_depth = self.rtl_until_depth.min(depth);
        }

        // An empty block before this one collapses its vertical margins with this one's.
        let collapse_vertical = self.word.is_empty() && self.block.as_ref().is_some_and(ParsedText::is_empty);
        let em_size = batch.measure.line_height() as f32;
        let viewport_width = f32::from(self.config.viewport_width);
        let own_box = BoxStyle::from_css(&css, em_size, self.config.paragraph_alignment, viewport_width);
        let parent_box = self.box_stack.last().map_or_else(BoxStyle::default, |(_, style)| *style);

        if is_header {
            let mut header_box = own_box;
            header_box.alignment_defined = true;
            if css.text_align.is_none() {
                header_box.alignment = BlockStyle::Center;
            }
            let accumulated = parent_box.combined(&header_box, true);
            self.box_stack.push((depth, accumulated));
            self.start_new_block(accumulated.alignment, batch);
            self.apply_box(accumulated, collapse_vertical);
            if self.header_sections && self.header_depth == NO_DEPTH {
                self.header_depth = depth;
                if let Title::Waiting { section, .. } = std::mem::replace(&mut self.title, Title::None)
                    && self.sections.len() < MAX_SECTIONS
                {
                    // The heading before has lines still waiting for a page; it starts here
                    // or very near.
                    self.sections.push(Section { page: self.pages_total, ..section });
                }
                let section = Section { page: 0, title: String::new() };
                self.title = Title::Waiting { section, pending: self.pending_block.is_some() };
            }
        } else if name == b"br" {
            self.flush_word();
            let had_content = self.block.as_ref().is_some_and(|block| !block.is_empty());
            let style = self.block.as_ref().map_or(self.config.paragraph_alignment, ParsedText::style);
            if had_content {
                self.skip_paragraph_spacing = true;
            }
            self.start_new_block(style, batch);
            if had_content {
                self.continue_insets();
            }
        } else if name == b"pre" {
            self.preformatted_until_depth = self.preformatted_until_depth.min(depth);
            self.pre_spaces = 0;
            let pre_box = BoxStyle { alignment: BlockStyle::Left, alignment_defined: true, ..own_box };
            let accumulated = parent_box.combined(&pre_box, true);
            self.box_stack.push((depth, accumulated));
            self.start_new_block(BlockStyle::Left, batch);
            self.apply_box(accumulated, collapse_vertical);
        } else if BLOCK_TAGS.contains(&name) {
            let accumulated = parent_box.combined(&own_box, true);
            self.box_stack.push((depth, accumulated));
            self.start_new_block(accumulated.alignment, batch);
            self.apply_box(accumulated, collapse_vertical);
            if name == b"li"
                && let Some((_, ordered, counter)) = self.lists.last_mut()
            {
                *counter += 1;
                let marker = if *ordered { format!("{counter}.").into_bytes() } else { "\u{2022}".as_bytes().to_vec() };
                self.add_or_keep(marker, Style::Regular, true);
            }
        } else if name == b"ul" || name == b"ol" {
            self.lists.push((depth, name == b"ol", 0));
        }
        // The id takes the page of the element's first content, which can come after a page break.
        self.defer_anchor(&attributes.id);
        self.depth += 1;
    }

    fn on_end(&mut self, name: &[u8], batch: &mut Batch) {
        // A closing tag with nothing open is ignored: depth never goes below the document.
        if self.depth == 0 {
            return;
        }
        if self.depth > MAX_DEPTH as i32 {
            self.depth -= 1;
            return;
        }
        let is_header = HEADER_TAGS.contains(&name);
        let header_or_block = is_header || BLOCK_TAGS.contains(&name);
        // A skipped element never opened a style, so ending it does not end the word around it.
        let closing_skipped = self.skip_until_depth < self.depth;
        if !closing_skipped && !self.word.is_empty() && (header_or_block || self.depth == 1) {
            self.flush_word_bounded(batch);
        }
        self.depth -= 1;
        if self.skip_until_depth <= self.depth {
            if self.skip_until_depth == self.depth {
                self.skip_until_depth = NO_DEPTH;
            }
            return;
        }
        if header_or_block && let Some(block) = self.block.as_mut().filter(|block| block.is_empty()) {
            block.set_style(self.config.paragraph_alignment);
        }
        if self.preformatted_until_depth == self.depth {
            self.preformatted_until_depth = NO_DEPTH;
            self.pre_spaces = 0;
        }
        if self.rtl_until_depth == self.depth {
            self.rtl_until_depth = NO_DEPTH;
            self.pending_rtl = false;
        }
        while self.box_stack.len() > 1 && self.box_stack.last().is_some_and(|(depth, _)| *depth >= self.depth) {
            if let Some((_, ended)) = self.box_stack.pop() {
                // The space below a block that ends comes after the text collected so far.
                self.current_box = self.current_box.add_bottom(&ended);
            }
        }
        while self.lists.last().is_some_and(|(depth, ..)| *depth >= self.depth) {
            self.lists.pop();
        }
        if self.header_depth == self.depth {
            // Flush the last word while it still counts as part of the title.
            self.flush_word();
            self.header_depth = NO_DEPTH;
        }
    }

    fn on_text(&mut self, text: &[u8], batch: &mut Batch) {
        if self.skip_until_depth < self.depth {
            return;
        }
        let preformatted = self.depth > self.preformatted_until_depth;
        let mut index = 0;
        while index < text.len() {
            let byte = text[index];
            if preformatted {
                match byte {
                    b'\r' => {
                        index += 1;
                        continue;
                    }
                    b'\n' => {
                        self.flush_word();
                        self.pre_spaces = 0;
                        let had_content = self.block.as_ref().is_some_and(|block| !block.is_empty());
                        if had_content {
                            self.skip_paragraph_spacing = true;
                        }
                        self.start_new_block(BlockStyle::Left, batch);
                        if had_content {
                            self.continue_insets();
                        }
                        index += 1;
                        if batch.stop_requested {
                            self.pending_text = text[index..].to_vec();
                            return;
                        }
                        continue;
                    }
                    b' ' | b'\t' => {
                        let expansion = if byte == b'\t' { 4 } else { 1 };
                        if self.word.is_empty() {
                            self.pre_spaces = (self.pre_spaces + expansion).min(MAX_PRE_SPACES);
                        } else {
                            // One breakable space separates the words; the rest are kept as
                            // no-break spaces in front of the next word.
                            self.flush_word_bounded(batch);
                            self.pre_spaces = expansion - 1;
                        }
                        index += 1;
                        if batch.stop_requested {
                            self.pending_text = text[index..].to_vec();
                            return;
                        }
                        continue;
                    }
                    _ => {
                        if self.pre_spaces > 0 {
                            self.word_bold = self.bold();
                            self.word_italic = self.italic();
                        }
                        while self.pre_spaces > 0 {
                            if self.word.len() > MAX_WORD_BYTES - 2 {
                                self.flush_word();
                            }
                            self.word.extend_from_slice("\u{A0}".as_bytes());
                            self.pre_spaces -= 1;
                        }
                    }
                }
            } else if is_space(byte) {
                if !self.word.is_empty() {
                    self.flush_word_bounded(batch);
                    if batch.stop_requested {
                        self.pending_text = text[index + 1..].to_vec();
                        return;
                    }
                }
                index += 1;
                continue;
            }

            // A byte order mark inside the text (seen before dashes) is dropped.
            if text[index..].starts_with(&[0xEF, 0xBB, 0xBF]) {
                index += 3;
                continue;
            }
            // A change of emphasis ends the word; an empty element does not.
            if !self.word.is_empty() && (self.bold() != self.word_bold || self.italic() != self.word_italic) {
                self.flush_word();
            }
            if self.word.len() >= MAX_WORD_BYTES {
                // Cut at the last character boundary; the started character goes to the next part.
                let mut cut = self.word.len();
                while cut > 0 && self.word[cut - 1] & 0xC0 == 0x80 {
                    cut -= 1;
                }
                if cut > 0 && self.word[cut - 1] >= 0xC0 {
                    cut -= 1;
                }
                let overflow = if cut > 0 { self.word.split_off(cut) } else { Vec::new() };
                self.flush_word();
                self.word = overflow;
            }
            self.word.push(byte);
            self.word_bold = self.bold();
            self.word_italic = self.italic();
            index += 1;
        }
        // Text without spaces still must not make a block grow without bound.
        if !batch.stop_requested && self.block.as_ref().is_some_and(|block| block.len() >= self.long_paragraph_mark) {
            self.layout_block(batch, false);
        }
    }

    fn on_reference(&mut self, name: &[u8], batch: &mut Batch) {
        // Unknown references are dropped, as the C++ parser drops them.
        if let Some(text) = reference_text(name) {
            self.on_text(text.as_bytes(), batch);
        }
    }

    fn open(&mut self) -> bool {
        let Ok(source) = open_book_source(&self.path, self.entry.as_deref()) else { return false };
        self.file_size = source.progress().1;
        let input = BufReader::new(Html5Normalizer::new(source));
        self.reader = Some(document_reader(EventLimit::new(input, MAX_EVENT_BYTES)));
        self.open_elements = OpenElements::default();
        // The document starts in a block of its own.
        self.block = Some(self.new_block(self.config.paragraph_alignment));
        true
    }

    /// Frees the reader's stack of open names; see [`restart`].
    fn restart_reader(&mut self) {
        self.reader = self.reader.take().map(restart);
        self.open_elements = OpenElements::default();
    }

    fn update_progress(&mut self) {
        if let Some(reader) = &self.reader {
            self.consumed = reader.get_ref().inner().get_ref().get_ref().progress().0;
        }
    }

    /// The end of the document, or the end of what could be read: lays out the rest and emits
    /// the last page. The C++ parser emits the last page even when it is empty, so an empty
    /// chapter takes a page; this keeps chapter starts where the C++ firmware has them.
    fn finish(&mut self, batch: &mut Batch) -> bool {
        self.flush_word();
        if !batch.stop_requested {
            self.layout_block(batch, true);
        }
        if batch.stop_requested {
            // The last block did not fit in this batch; the next one finishes it.
            self.has_more = true;
            return true;
        }
        if matches!(self.title, Title::Waiting { .. }) {
            self.title = Title::None;
        }
        // Ids without content after them are on the last page.
        for pending in std::mem::take(&mut self.pending_anchors) {
            self.anchor_pages[pending.wanted] = Some(self.pages_total);
        }
        (batch.on_page)(std::mem::take(&mut self.page));
        self.pages_total += 1;
        self.update_progress();
        self.reader = None;
        self.block = None;
        self.has_more = false;
        true
    }
}

impl ContentParser for HtmlChapterParser {
    fn parse_pages(
        &mut self,
        measure: &dyn TextMeasure,
        on_page: &mut dyn FnMut(Page),
        max_pages: u32,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> bool {
        let mut batch = Batch {
            measure,
            on_page,
            should_abort,
            max_pages,
            pages_created: 0,
            stop_requested: false,
            aborted: false,
        };

        if self.reader.is_some() {
            // Continue a batch that the page limit stopped: finish the interrupted block first.
            self.next_y += std::mem::take(&mut self.pending_spacing);
            let ends_paragraph = std::mem::replace(&mut self.pending_ends_paragraph, true);
            self.layout_block(&mut batch, ends_paragraph);
            if batch.stop_requested {
                return true;
            }
            if let Some(image) = self.pending_image.take() {
                self.add_image(image, &mut batch);
                if batch.stop_requested {
                    return true;
                }
            }
            self.start_pending_block();
            let text = std::mem::take(&mut self.pending_text);
            self.on_text(&text, &mut batch);
            if batch.stop_requested {
                return true;
            }
            if self.reader.as_ref().is_some_and(|_| !self.has_more) {
                return self.finish(&mut batch);
            }
        } else if !self.open() {
            return false;
        }

        let mut buffer = Vec::new();
        let mut events = 0u32;
        loop {
            events += 1;
            if batch.aborted || (events.is_multiple_of(EVENTS_PER_ABORT_CHECK) && (batch.should_abort)()) {
                // Stopped from outside: the document is read again from the start next time.
                self.update_progress();
                self.reader = None;
                self.has_more = true;
                return false;
            }
            buffer.clear();
            let Some(reader) = self.reader.as_mut() else { return false };
            if self.skip_until_depth < self.depth && skip_text(reader.get_mut().inner_mut()).is_err() {
                break;
            }
            reader.get_mut().refill(MAX_EVENT_BYTES);
            let event = match reader.read_event_into(&mut buffer) {
                Ok(event) => event,
                // A markup error ends the document with what was read.
                Err(_) => break,
            };
            if !self.open_elements.track(&event) {
                self.restart_reader();
            }
            match event {
                Event::Eof => break,
                Event::Start(element) => self.on_start(&element, &mut batch),
                Event::End(element) => self.on_end(element.name().as_ref().as_bytes(), &mut batch),
                Event::Empty(element) => {
                    self.on_start(&element, &mut batch);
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
        // `has_more` false with a reader left means only the last block waits.
        self.has_more = false;
        self.finish(&mut batch)
    }

    fn has_more_content(&self) -> bool {
        self.has_more || self.reader.is_some()
    }

    fn progress(&self) -> (u64, u64) {
        (self.consumed, self.file_size)
    }

    fn sections(&self) -> &[Section] {
        &self.sections
    }
}
