//! HTML documents as document events: a `.html` file, or the documents of an EPUB book's spine.
//!
//! The element handling is a port of `ChapterHtmlSlimParser` of the C++ firmware, as the filler
//! before the events had it, and its quirks are kept so that the pages stay those of that filler:
//!
//! - `p`, `div`, `li`, `blockquote`, `pre`, `br` and a few more start a new block; a block ends
//!   only when the next one starts, so text after `</p>` joins the paragraph before it. A block
//!   that has no words yet takes the style of the next instead ([`Rules::html_blocks`]);
//! - headings are bold and centred; `b`, `strong` are bold; `i`, `em`, `code`, `tt`, `kbd`,
//!   `samp` are italic; list items get `•` or `1.` in front ([`Event::Marker`]);
//! - `head`, hidden elements, page-break markers and hidden anchors are left out; a table is
//!   its rows of cells ([`CssRules::tables`]: a block or a `br` inside a cell a line of it, a
//!   picture its placeholder, a table inside a cell its lines and words, a `caption` before the
//!   rows a centred block), or, with that rule off, `[Table omitted]`;
//! - pictures of an EPUB document, with an [`ImageSink`], become [`Event::Image`]: the paragraph
//!   before the picture is laid out to its end and goes on after it. Pictures smaller than 20
//!   pixels and of unknown types are left out; one that cannot be read shows as `[Image]` or
//!   `[Image: alt text]`, as do all pictures without a sink (a single HTML file);
//! - `pre` keeps line breaks ([`Event::LineBreak`]) and spaces (no-break spaces);
//! - the five XML entities, numeric references and the HTML entities of `htmlEntities.cpp`;
//! - CSS from the book's style sheets and `style` attributes ([`super::css`]): alignment, bold
//!   and italic, direction, `display: none`, and margins and paddings, which become the insets
//!   of the blocks ([`Insets`]) and the space below them ([`Event::SpaceBelow`]), in pixels of
//!   the size of 1em that [`HtmlSource::set_em`] gives. Horizontal insets add up through nested
//!   blocks, at most two line heights per block; vertical ones are at most four line heights.
//!   Parser version 2 added, each a switch of [`CssRules`]: `display: block` and `inline`, which
//!   make an element a block or keep it in the line of the block around it (`br` and `pre` stay
//!   themselves); `text-indent`, inherited, as [`Block::indent`] (at most two line heights; a
//!   hanging indent is none; the line after a line break has none); the page breaks before and
//!   after a block as [`Block::break_before`] (after one, the block that follows starts the
//!   page); `white-space`, inherited: `pre`, `pre-wrap` and `break-spaces` keep spaces and line
//!   breaks as `pre` does, but in a block of the element's own kind, `pre-line` keeps the line
//!   breaks and `nowrap` joins words with no-break spaces. Parser version 3 added, each a switch
//!   of [`CssRules`] too: `font-size`, inherited, as [`Block::size`] (in percent of the body
//!   text, of a block whose text is not of the body size, or of a heading that sets its own) and
//!   [`InlineStyle::size`] (in percent of the block's), with `small`, `sub`, `sup` smaller and
//!   `big` larger by default and `sup` and `sub` raised and lowered ([`InlineStyle::baseline`]);
//!   `line-height`, inherited, as [`Block::line_height`]; `font-variant: small-caps` as
//!   [`InlineStyle::small_caps`]; and `glue`: a change of style inside a word ends the run, and
//!   the rest of the word goes on in a run with `glue`;
//! - a paragraph longer than the layout window is laid out by complete lines where the filler
//!   checked its size ([`LongBlocks::MarkAtSoftBreak`]): after a word that white space ends and
//!   at the end of each text of the markup, where the source emits [`Event::SoftBreak`];
//! - with [`HtmlSource::with_header_sections`], a heading is a chapter ([`Event::Chapter`] at its
//!   first word, named by its words between [`Event::TitleStart`] and [`Event::TitleEnd`]); a
//!   heading whose block ends without a word has none;
//! - elements nested deeper than 100 levels are read as plain text; broken markup ends the
//!   document with the text read so far.
//!
//! Every document starts in a block of its own and ends with [`Event::BlockEnd`], and with an
//! [`Event::PageBreak`] if documents follow in the spine. The paginator's HTML rules make both the
//! end of a part: its last page is emitted even when empty, as the C++ firmware does, so an empty
//! chapter takes a page. A document missing from the archive, or that cannot be read at all, has
//! no events.
//!
//! The position of an event is an offset in the document as the XML reader reads it: the file
//! or archive entry transcoded to UTF-8 (without the byte order mark) and made acceptable to XML
//! by [`super::Html5Normalizer`]; `spine` is the document's index in the spine of an EPUB book, 0
//! for an HTML file. A run is placed at the first byte of its word (the character of a reference
//! at its `&`), other events at their markup, or at the first byte of a word that markup splits,
//! if they come within it, so positions never go back. [`Event::Anchor`] is emitted
//! for the ids that the book's table of contents points at.
//!
//! The document is kept open between batches, as an archive entry cannot be sought in; a pause
//! frees the buffer of the markup, keeping only the rest of a text that a batch stopped in. A read
//! error leaves the source where it was: the next pull opens the document again and skips to the
//! end of the last markup read. A document that cannot be read at all (a damaged entry) is left
//! out of an EPUB book, as before; for an HTML file it is an error. A document that got shorter
//! ends where it was read. `should_abort` is polled once
//! per [`EVENTS_PER_ABORT_CHECK`] elements and texts, after each long text of a skipped element, and
//! before, during and after a picture is converted; a stop there is an error of kind
//! `Interrupted`, after which the next pull goes on.
//!
//! [`Rules::html_blocks`]: crate::Rules::html_blocks
//! [`LongBlocks::MarkAtSoftBreak`]: crate::LongBlocks::MarkAtSoftBreak

use std::borrow::Cow;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paperust_doc::{
    Align, Baseline, Block, Cell, Direction, Event, EventSource, Image, ImageSink, InlineStyle, Insets, Link, Located,
    MAX_RUN_BYTES, NoteId, Picture, PictureBytes, Progress, Role, SourcePos,
};
use paperust_text::normalize_nfc;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event as Xml};

use super::Html5Normalizer;
use super::css::{
    self, Ancestor, CssLength, CssRules, CssStyle, CssUnit, Display, Element, Emphasis, LineHeight, StyleSheet,
    TextAlign, WhiteSpace,
};
use super::images::{MAX_IMAGE_FILE_BYTES, is_supported_image};
use super::{attribute_text, percent_decoded, reference_text};
use crate::epub::{EpubBook, find_entry, folder_of, resolve};
use crate::source::{
    EventLimit, OpenElements, Utf8Source, document_reader, is_damage, open_book_source, restart, skip_text, unavailable,
};
use crate::zip::{ZipArchive, ZipLimits};

/// The largest document of an EPUB that is read. Blanks and markup make no event, so a small
/// archive could keep the caller waiting for the first one: a reader unpacks and parses less than
/// 1 MB a second. Documents of real books are far smaller.
const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;
/// A run of this many bytes without whitespace is cut into separate words.
const MAX_WORD_BYTES: usize = 200;
/// Elements nested deeper than this are read as plain text.
const MAX_DEPTH: i32 = 100;
/// `should_abort` is polled once per this many XML events.
pub const EVENTS_PER_ABORT_CHECK: u32 = 256;
const NO_DEPTH: i32 = i32::MAX;
/// Largest XML event (a tag or a run of text between tags) the parser accepts.
const MAX_EVENT_BYTES: usize = 128 * 1024;
/// Longest alternative text of an image kept for its placeholder.
const MAX_ALT_BYTES: usize = 160;
/// Longest element id looked at.
const MAX_ID_BYTES: usize = 256;
/// Longest `href` of a link looked at for a note.
const MAX_HREF_BYTES: usize = 1024;
/// Longest text of a link that is a mark of a note by its text (`12`, `[3]`, `*`).
const MAX_NOTE_MARK_BYTES: usize = 12;
/// Longest picture path kept: the package of a book limits its paths to 1 KiB, so no longer one
/// names an entry.
const MAX_SRC_BYTES: usize = 1024;
/// Most ids of one document that the table of contents points at which the source follows, so
/// that an [`Event::Anchor`] index fits in its queue.
const MAX_WANTED_IDS: usize = u16::MAX as usize;
/// Most columns and rows a cell of a table spans, as its `colspan` and `rowspan` say.
pub(crate) const MAX_COLSPAN: u16 = 64;
pub(crate) const MAX_ROWSPAN: u16 = 1000;
/// Longest `class` and `style` attribute looked at.
const MAX_CLASS_BYTES: usize = 1024;
const MAX_STYLE_BYTES: usize = 4096;
/// Largest horizontal inset of one block, and largest vertical one, in line heights.
const MAX_HORIZONTAL_INSET_EM: f32 = 2.0;
const MAX_VERTICAL_INSET_EM: f32 = 4.0;
/// Most spaces of `pre` text kept in front of a word; more than a line's worth only makes a
/// longer run of no-break spaces.
const MAX_PRE_SPACES: usize = MAX_WORD_BYTES / 2;
/// Skipped text of at least this size is followed by a poll of `should_abort`.
const SKIP_POLL_BYTES: u64 = 4096;
/// Bytes copied at once from a picture of the archive, between polls of `should_abort`.
const COPY_CHUNK: usize = 4096;

// A word (and the at most three bytes that a cut moves on), and a placeholder of `[Image: `, an
// alt text and `]`, are one run; `normalize_nfc` never lengthens a word.
const _: () = assert!(MAX_WORD_BYTES + 3 <= paperust_doc::MAX_RUN_BYTES);
const _: () = assert!(MAX_ALT_BYTES + 9 <= paperust_doc::MAX_RUN_BYTES);

const HEADER_TAGS: [&[u8]; 6] = [b"h1", b"h2", b"h3", b"h4", b"h5", b"h6"];
const BLOCK_TAGS: [&[u8]; 9] =
    [b"p", b"li", b"div", b"br", b"blockquote", b"question", b"answer", b"quotation", b"pre"];
const BOLD_TAGS: [&[u8]; 2] = [b"b", b"strong"];
/// The elements of a table that make its rows and cells ([`CssRules::tables`]).
const TABLE_TAGS: [&[u8]; 7] = [b"table", b"thead", b"tbody", b"tfoot", b"tr", b"td", b"th"];
/// Monospace tags are italic: there is no monospace font.
const ITALIC_TAGS: [&[u8]; 6] = [b"i", b"em", b"code", b"tt", b"kbd", b"samp"];

/// Elements that start a block by their tag.
/// The smallest and the largest font size of the text, in percent of the body text.
const SIZE_RANGE: (u16, u16) = (50, 300);

/// A `font-size` in percent of the body text, of an element whose parent's is `parent`: `em`
/// and `%` relative to the parent, `rem` to the size of `html` (`root`), `px` against 16 to the
/// body text and `pt` against 12, as CSS has 16 pixels to its medium size; within
/// [`SIZE_RANGE`].
fn font_size_percent(size: CssLength, parent: f32, root: f32) -> f32 {
    let percent = match size.unit {
        CssUnit::Em => size.value * parent,
        CssUnit::Percent => size.value * parent / 100.0,
        CssUnit::Rem => size.value * root,
        CssUnit::Pixels => size.value * 100.0 / 16.0,
        CssUnit::Points => size.value * 100.0 / 12.0,
    };
    let (low, high) = SIZE_RANGE;
    percent.clamp(f32::from(low), f32::from(high))
}

/// A line height that the blocks inherit.
#[derive(Debug, Clone, Copy, PartialEq)]
enum InheritedLineHeight {
    /// The font's own.
    Normal,
    /// In percent of the font size of the block: a number, inherited as it is.
    Factor(u16),
    /// In percent of the font size of the body text: a length, computed where it was set.
    Length(u16),
}

/// A `line-height` given as a length (`em`, `%`, pixels) at an element of `size` (in percent of
/// the body text), in percent of the font size of the body text, which has 16 pixels; at most
/// twelve times it.
fn line_height_length(line_height: CssLength, size: u16) -> u16 {
    let percent = match line_height.unit {
        CssUnit::Em | CssUnit::Rem => line_height.value * f32::from(size),
        CssUnit::Percent => line_height.value * f32::from(size) / 100.0,
        CssUnit::Pixels => line_height.value * 100.0 / 16.0,
        CssUnit::Points => line_height.value * 100.0 / 12.0,
    };
    percent.round().clamp(0.0, 1200.0) as u16
}

fn is_block_tag(name: &[u8]) -> bool {
    HEADER_TAGS.contains(&name) || BLOCK_TAGS.contains(&name)
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\r' | b'\n' | b'\t')
}

fn interrupted() -> io::Error {
    io::Error::from(io::ErrorKind::Interrupted)
}

/// How a document opened.
enum Opened {
    Read,
    /// It cannot be read for good: gone from the archive, damaged, or shorter than it was read.
    /// Errors of the card or of the archive itself are errors, tried again at the next pull.
    Lost,
}

/// The error of the XML reader as an I/O error: a read error keeps its kind, broken markup is
/// `InvalidData`.
fn xml_error(error: quick_xml::Error) -> io::Error {
    match error {
        quick_xml::Error::Io(error) => io::Error::from(error.kind()),
        _ => io::Error::from(io::ErrorKind::InvalidData),
    }
}

/// The attributes the parser looks at; `class`, `id` and `style` borrow from the element.
#[derive(Default)]
struct Attributes<'a> {
    hidden: bool,
    /// At most [`MAX_SRC_BYTES`]; whether the whole is of a type the reader converts, and whether
    /// it was longer.
    src: Vec<u8>,
    src_supported: bool,
    src_overlong: bool,
    alt: Vec<u8>,
    /// `dir`: right-to-left (`rtl`) or not (`ltr`).
    rtl: Option<bool>,
    page_break: bool,
    aria_hidden: bool,
    /// Empty if longer than [`MAX_ID_BYTES`].
    id: &'a [u8],
    /// `name`, the id of an `<a>` of older books; empty if longer than [`MAX_ID_BYTES`].
    name: &'a [u8],
    /// Empty if longer than [`MAX_HREF_BYTES`].
    href: &'a [u8],
    /// `epub:type` or `role`: a reference to a note, the body of a note.
    noteref: bool,
    note_body: bool,
    /// At most [`MAX_CLASS_BYTES`].
    class: &'a [u8],
    /// With its references expanded, at most [`MAX_STYLE_BYTES`].
    style: Cow<'a, [u8]>,
    /// The columns and rows a cell of a table spans; 0 when not given.
    colspan: u16,
    rowspan: u16,
}

/// A value cut to `limit` bytes, at the start of a character that the limit would split.
fn cut_value(value: &[u8], limit: usize) -> &[u8] {
    let mut cut = value.len().min(limit);
    while cut > 0 && cut < value.len() && value[cut] & 0xC0 == 0x80 {
        cut -= 1;
    }
    &value[..cut]
}

/// The number of a `colspan` or `rowspan`, its leading digits, at most `limit`; 0 for none.
pub(crate) fn span_value(value: &[u8], limit: u16) -> u16 {
    let digits = value.trim_ascii_start().iter().take_while(|byte| byte.is_ascii_digit());
    digits.fold(0u16, |number, digit| number.saturating_mul(10).saturating_add(u16::from(digit - b'0'))).min(limit)
}

fn read_attributes<'a>(element: &'a BytesStart) -> Attributes<'a> {
    let mut found = Attributes::default();
    for attribute in element.attributes().with_checks(false).flatten() {
        // The reader lends every value from the markup; it copies none it does not unescape.
        let Cow::Borrowed(value) = attribute.value else { continue };
        let value = value.as_bytes();
        match attribute.key.as_ref().as_bytes() {
            b"hidden" => found.hidden = true,
            b"src" => {
                found.src_supported = is_supported_image(value);
                found.src_overlong = value.len() > MAX_SRC_BYTES;
                found.src = value[..value.len().min(MAX_SRC_BYTES)].to_vec();
            }
            b"alt" => found.alt = attribute_text(value, MAX_ALT_BYTES),
            b"dir" if value.eq_ignore_ascii_case(b"rtl") => found.rtl = Some(true),
            b"dir" if value.eq_ignore_ascii_case(b"ltr") => found.rtl = Some(false),
            b"dir" => found.rtl = None,
            b"role" if value == b"doc-pagebreak" => found.page_break = true,
            b"epub:type" if value == b"pagebreak" => found.page_break = true,
            b"epub:type" | b"role" => {
                for token in value.split(u8::is_ascii_whitespace) {
                    match token.strip_prefix(b"doc-").unwrap_or(token) {
                        b"noteref" => found.noteref = true,
                        // End notes and rear notes stay where the book has them, a chapter of
                        // notes; only footnotes, which interrupt the text, leave the flow.
                        b"footnote" => found.note_body = true,
                        _ => {}
                    }
                }
            }
            b"href" if value.len() <= MAX_HREF_BYTES => found.href = value,
            b"aria-hidden" if value == b"true" => found.aria_hidden = true,
            b"id" if value.len() <= MAX_ID_BYTES => found.id = value,
            b"name" if value.len() <= MAX_ID_BYTES => found.name = value,
            b"class" => found.class = &value[..value.len().min(MAX_CLASS_BYTES)],
            b"style" if value.contains(&b'&') => found.style = Cow::Owned(attribute_text(value, MAX_STYLE_BYTES)),
            b"style" => found.style = Cow::Borrowed(cut_value(value, MAX_STYLE_BYTES)),
            b"colspan" => found.colspan = span_value(value, MAX_COLSPAN),
            b"rowspan" => found.rowspan = span_value(value, MAX_ROWSPAN),
            _ => {}
        }
    }
    found
}

/// Alignment and insets of a block, in pixels: `BlockStyle` of the C++ firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BoxStyle {
    alignment: Align,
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
            alignment: Align::Justify,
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
    fn from_css(css: &CssStyle, em_size: f32, viewport_width: f32) -> Self {
        let horizontal = (em_size * MAX_HORIZONTAL_INSET_EM) as i16;
        let vertical = (em_size * MAX_VERTICAL_INSET_EM) as i16;
        let px = |length: Option<CssLength>, limit: i16| {
            length.map_or(0, |length| length.to_pixels_i16(em_size, viewport_width)).clamp(0, limit.max(0))
        };
        Self {
            alignment: match css.text_align {
                Some(TextAlign::Left) => Align::Left,
                Some(TextAlign::Right) => Align::Right,
                Some(TextAlign::Center) => Align::Center,
                Some(TextAlign::Justify) => Align::Justify,
                None => Align::Default,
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

    fn bottom_inset(&self) -> u16 {
        // Both are clamped to zero or more.
        (i32::from(self.margin_bottom) + i32::from(self.padding_bottom)) as u16
    }

    /// The insets of a block with this style, as the paginator takes them.
    fn insets(&self) -> Insets {
        let sum = |a: i16, b: i16| (i32::from(a) + i32::from(b)) as u16;
        Insets {
            top: sum(self.margin_top, self.padding_top),
            bottom: self.bottom_inset(),
            left: sum(self.margin_left, self.padding_left),
            right: sum(self.margin_right, self.padding_right),
        }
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

/// The chapter of a heading ([`HtmlSource::with_header_sections`]), as the filler before the
/// events kept its title. A heading's chapter is announced with the first word that joins the
/// block after the heading starts (its first line is the chapter's page); a block that starts
/// before such a word drops it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Title {
    None,
    /// No word yet; `naming` while the heading is open, so that its words name the chapter.
    Waiting {
        naming: bool,
    },
    /// Announced; `naming` while the words name it ([`Event::TitleEnd`] ends that).
    Announced {
        naming: bool,
    },
}

/// An event waiting to be pulled.
#[derive(Debug, Clone, Copy)]
enum Ready {
    /// The tag in the EPUB book's package.
    Language,
    Direction(Direction),
    /// The block in `Queue::block`.
    BlockStart,
    BlockEnd,
    /// The word in `HtmlSource::run`.
    /// A run of the word in `run`, in a style, with `glue` or not.
    Run(InlineStyle, bool),
    SoftBreak,
    LineBreak,
    SpaceBelow(u16),
    /// The word in `HtmlSource::marker`.
    Marker(InlineStyle),
    /// The picture in `Queue::image`.
    Image,
    /// The id `HtmlSource::wanted[index]`.
    Anchor(u16),
    Chapter,
    TitleStart,
    TitleEnd,
    PageBreak,
    /// A reference to the note `HtmlSource::link_target` of the document.
    NoteRef(u16),
    /// The body of the note `HtmlSource::note_id`.
    NoteStart,
    NoteEnd,
    /// The link to `HtmlSource::href`: in the document `Some(spine)`, or outside the book.
    LinkStart(Option<u16>),
    LinkEnd,
    /// The element with the id `HtmlSource::target_id`.
    Target,
    TableStart,
    RowStart,
    /// The cell `HtmlSource::cell`.
    CellStart,
    CellEnd,
    RowEnd,
    TableEnd,
}

/// The most events one step makes: a picture's placeholder after the first word of a heading
/// ends the word (its chapter, its title, its run, the end of a link it ends), opens the
/// placeholder's block with its direction, and adds its anchor, its target and its
/// placeholder: nine; an `<a>` adds the end of a link before and its own start; a cell of a
/// table ends the cell and the row before it and starts the table, a row and itself.
const READY_SIZE: usize = 16;

/// Events made by a step and not pulled yet, with their positions, in arrays that need no heap.
/// A step comes only once the events of the one before are pulled, and makes at most one block
/// and one picture, which wait beside the queue.
#[derive(Debug, Clone, Copy)]
struct Queue {
    items: [Ready; READY_SIZE],
    positions: [u32; READY_SIZE],
    next: u8,
    len: u8,
    block: Block,
    image: Image,
}

impl Queue {
    const EMPTY: Self = Self {
        items: [Ready::BlockEnd; READY_SIZE],
        positions: [0; READY_SIZE],
        next: 0,
        len: 0,
        block: Block::PARAGRAPH,
        image: Image { handle: paperust_doc::ImageHandle(0), width: 0, height: 0 },
    };

    fn push(&mut self, ready: Ready, at: u64) {
        debug_assert!(usize::from(self.len) < READY_SIZE, "more events for one step than the queue holds");
        let index = usize::from(self.len).min(READY_SIZE - 1);
        (self.items[index], self.positions[index]) = (ready, SourcePos::at_offset(0, at).byte);
        self.len = (self.len + 1).min(READY_SIZE as u8);
    }

    /// A block start is queued and not taken yet.
    fn has_block(&self) -> bool {
        self.items[usize::from(self.next)..usize::from(self.len)].iter().any(|ready| matches!(ready, Ready::BlockStart))
    }

    fn push_block(&mut self, block: Block, at: u64) {
        debug_assert!(
            !self.items[usize::from(self.next)..usize::from(self.len)]
                .iter()
                .any(|ready| matches!(ready, Ready::BlockStart))
        );
        self.block = block;
        self.push(Ready::BlockStart, at);
    }

    fn push_image(&mut self, image: Image, at: u64) {
        self.image = image;
        self.push(Ready::Image, at);
    }

    fn pop(&mut self) -> Option<(Ready, u32)> {
        if self.next >= self.len {
            (self.next, self.len) = (0, 0);
            return None;
        }
        let index = usize::from(self.next);
        self.next += 1;
        Some((self.items[index], self.positions[index]))
    }

    fn is_empty(&self) -> bool {
        self.next >= self.len
    }

    /// The `BlockStart` waiting, to give it the insets that its element sets right after.
    fn waiting_block(&mut self) -> Option<&mut Block> {
        let waiting = &self.items[usize::from(self.next)..usize::from(self.len)];
        waiting.iter().any(|ready| matches!(ready, Ready::BlockStart)).then_some(&mut self.block)
    }

    /// The `Run` waiting, if any.
    fn has_run(&self) -> bool {
        self.items[usize::from(self.next)..usize::from(self.len)].iter().any(|ready| matches!(ready, Ready::Run(..)))
    }
}

/// A text being read byte by byte: `HtmlSource::buffer[start..end]`. Its byte `i` is at `at + i`
/// of the document, or, for the character of a reference, all of it at `at`.
#[derive(Debug, Clone, Copy)]
struct TextCursor {
    // A text is at most `MAX_EVENT_BYTES` long.
    start: u32,
    end: u32,
    at: u64,
    reference: bool,
}

/// A picture met, waiting for the next step, or for the next pull after a request to stop came
/// before or after its conversion. The sink keeps what it converted, so a picture converted again
/// is quickly done.
struct PendingPicture {
    /// Its first [`MAX_SRC_BYTES`]; `overlong` if there was more, which no entry is named by.
    src: Vec<u8>,
    overlong: bool,
    alt: Vec<u8>,
    id: Vec<u8>,
    at: u64,
}

/// Where the source is in the book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The EPUB package is not read yet.
    Package,
    /// Between documents: the next one opens.
    Next,
    /// In the document `HtmlSource::spine`.
    Document,
    /// The end of the book.
    Done,
}

type HtmlReader = Reader<EventLimit<BufReader<Html5Normalizer<Utf8Source>>>>;

/// The events of an HTML file or of the documents of an EPUB book.
pub struct HtmlSource {
    path: PathBuf,
    /// Name of the HTML file inside the zip archive at `path`, if it is in an archive.
    entry: Option<String>,
    /// The package of an EPUB book, once read; `None` for an HTML file.
    epub: Option<Box<EpubBook>>,
    is_epub: bool,
    /// The package cannot be read: an error at every pull.
    broken: bool,
    phase: Phase,
    /// Index in the spine of the document being read, or of the next one between documents.
    spine: u16,
    /// The document the book starts at ([`EventSource::seek_part`]).
    first_spine: u16,
    /// Headings are chapters.
    header_sections: bool,
    /// The size of 1em and the width of the page, in pixels, for CSS lengths.
    em: f32,
    page_width: f32,
    images: Option<Box<dyn ImageSink>>,
    /// The archive of the EPUB book: opened once to read its package and kept for its documents
    /// and pictures until the book ends. It is dropped after a lookup that failed as a card
    /// fails and when its file changed, and opened again at the next use.
    archive: Option<ZipArchive>,
    /// The limits of the archive of an EPUB book, or of an HTML file in one
    /// ([`ZipLimits::DEFAULT`] unless [`crate::open`] sets them).
    pub(crate) zip: ZipLimits,
    /// The paginator's direction, as the events left it.
    direction: Direction,

    // The document being read.
    reader: Option<HtmlReader>,
    open_elements: OpenElements,
    /// The document was opened once: after an error it is opened again and read up to `done`.
    started: bool,
    /// The offset at which the reader started, and the end of the last markup read.
    base: u64,
    done: u64,
    /// Bytes of the document read and its size, and the bytes of the documents before it.
    consumed: u64,
    size: u64,
    consumed_before: u64,
    xml_events: u32,
    /// The markup being read; while `text` is set, the text being read.
    buffer: Vec<u8>,
    text: Option<TextCursor>,
    /// The ids of the document that the table of contents points at.
    wanted: Vec<String>,
    style_sheet: Option<Arc<StyleSheet>>,
    picture: Option<Box<PendingPicture>>,
    /// The end of an element that is empty (`<br/>`) comes in the step after its start; whether
    /// its tag is that of a block.
    empty_end: Option<bool>,
    /// The end tag of a table read with elements still open in it: how many of them are left to
    /// end, one a step, before the table, and whether its tag names a block.
    table_end: Option<(i32, bool)>,
    /// The parts of the style sheet support in use ([`HtmlSource::set_css_rules`]).
    css_rules: CssRules,
    /// The open elements as selectors with an ancestor see them, while the style sheet has such
    /// selectors: entry `d` is the element at depth `d`.
    ancestors: Vec<Ancestor>,

    // Position in the document, as the filler before the events kept it.
    depth: i32,
    skip_until_depth: i32,
    preformatted_until_depth: i32,
    rtl_until_depth: i32,
    /// Direction of the next block: that of `dir` or `direction` of the outermost element open
    /// that has one, else the text's own.
    pending_direction: Direction,
    /// Bold and italic of the elements open at each depth, one bit per depth; bit zero is the
    /// document.
    bold_at: u128,
    italic_at: u128,
    /// `white-space` of the text at each depth, one bit per depth for `pre` (and `pre-wrap`),
    /// `pre-line` and `nowrap`.
    pre_at: u128,
    pre_line_at: u128,
    nowrap_at: u128,
    /// The element that starts at each depth is a block or not by its `display` rather than by
    /// its tag, and whether it is; and it asked for a page after it (`break-after`). One bit per
    /// depth.
    displayed_at: u128,
    block_at: u128,
    break_after_at: u128,
    /// The next block starts a page (`break-before`, or a `break-after` before it).
    break_pending: bool,
    /// The first-line indents that the blocks inherit (`text-indent`): the depth of the element
    /// that set one, and its pixels.
    indents: Vec<(i32, u16)>,
    /// The font sizes the text inherits (`font-size`): the depth of the element that set one,
    /// and the size in percent of the body text.
    sizes: Vec<(i32, u16)>,
    /// The line heights the blocks inherit (`line-height`): the depth of the element that set
    /// one, and the line height (a factor, or a length computed where it was set). Those of
    /// `html` and `body` are left out: the reader's line spacing is the body text's.
    line_heights: Vec<(i32, InheritedLineHeight)>,
    /// The font size of `html` in percent of the reader's, which `rem` is of. The sizes of
    /// `html` and `body` are not the body text's: that is the reader's size, 100.
    root_size: f32,
    /// Small capitals of the elements open at each depth, one bit per depth (`font-variant`).
    small_caps_at: u128,
    /// Raised (`sup`) and lowered (`sub`) text, one bit per depth.
    sup_at: u128,
    sub_at: u128,
    /// The size of the open block in percent of the body text, which the sizes of its runs are
    /// relative to, and the size and line height its `BlockStart` got, which the lines after a
    /// line break keep.
    block_size: u16,
    block_sizes: (Option<u16>, Option<u16>),
    /// Spaces of `pre` text waiting to be put in front of the next word.
    pre_spaces: u8,
    /// Styles of the open blocks with the depth of their element; the first entry is the
    /// document's. Entries end with their depth, whatever the closing tag says, so mismatched
    /// tags cannot make the list grow.
    box_stack: Vec<(i32, BoxStyle)>,
    /// Style of the open block, as its insets stand.
    current_box: BoxStyle,
    /// Open lists: their depth, whether they are numbered, and the last number.
    lists: Vec<(i32, bool, u32)>,
    /// Depth of the heading being read.
    header_depth: i32,
    title: Title,

    /// The word being collected, its style and its position.
    word: Vec<u8>,
    /// A space of `white-space: nowrap` text follows the word: a no-break space joins it to
    /// the next, unless the word ends first.
    nowrap_space: bool,
    word_bold: bool,
    word_italic: bool,
    /// The size of the word in percent of the body text, its small capitals and its baseline.
    word_size: u16,
    word_small_caps: bool,
    word_baseline: Baseline,
    /// The word goes on the word before it, which a change of style ended
    /// ([`CssRules::glue`]).
    word_glued: bool,
    word_start: u64,
    /// The open block has words not laid out to its end, and its alignment.
    block_words: bool,
    block_align: Align,
    /// The role of the open block, for a line break of `white-space` that goes on in it.
    block_role: Role,
    /// The word of a `Run` and the text of a `Marker` waiting in the queue.
    run: Vec<u8>,
    marker: Vec<u8>,
    ready: Queue,

    /// The link being read that may refer to a note ([`CssRules::notes`]).
    link: Option<NoteLink>,
    /// The id of the note of that link, then of the `NoteRef` waiting in the queue.
    link_target: Vec<u8>,
    /// The id of the `NoteStart` waiting in the queue.
    note_id: Vec<u8>,
    /// The next word goes on the one before it unless a space comes first: a link to a note
    /// ended the word.
    glue_next: bool,
    /// The note to read ([`EventSource::select_note`]): the hash of its id.
    select: Option<u64>,
    /// The depth at whose end the note being read ends, and whether it was read.
    note_until_depth: i32,
    note_read: bool,

    /// The depth of the `a` element of the link being read ([`CssRules::links`]), or
    /// [`NO_DEPTH`].
    href_depth: i32,
    /// The id the link leads to in its document, or the URL of a link outside the book, of the
    /// `LinkStart` waiting in the queue.
    href: Vec<u8>,
    /// The link ended inside the word being collected: its `LinkEnd` follows the word's run.
    link_end_pending: bool,
    /// The id of the `Target` waiting in the queue.
    target_id: Vec<u8>,

    /// The table being read ([`CssRules::tables`]): the depth of its element, of the row open
    /// (an open row of no element of its own, for a cell outside a row, at [`NO_DEPTH`] with
    /// `row_open`), of the cell open and of the `thead` open, or [`NO_DEPTH`].
    table_depth: i32,
    row_depth: i32,
    row_open: bool,
    cell_depth: i32,
    head_depth: i32,
    /// The events of the table started: its first row or cell came. Before it, a `caption` is a
    /// block of its own.
    table_started: bool,
    /// The depth of a table inside a cell, whose rows and cells are lines and words of the cell.
    inner_table_depth: i32,
    /// The cell of the `CellStart` waiting in the queue.
    cell: Cell,
}

/// A link that may refer to a note: one with a fragment, inside the book.
#[derive(Debug, Clone, Copy)]
struct NoteLink {
    /// The depth of the `a` element, and where it starts: a word that started before is not
    /// one of its words.
    depth: i32,
    start: u64,
    /// The document of the target.
    spine: u16,
    /// A `noteref` by its `epub:type` or `role`.
    noteref: bool,
    /// Words of it so far, all of them marks of notes (`12`, `[3]`, `*`), all raised.
    words: bool,
    marks: bool,
    raised: bool,
}

impl HtmlSource {
    fn new(path: PathBuf, entry: Option<String>, is_epub: bool) -> Self {
        Self {
            path,
            entry,
            epub: None,
            is_epub,
            broken: false,
            phase: if is_epub { Phase::Package } else { Phase::Next },
            spine: 0,
            first_spine: 0,
            header_sections: false,
            em: 0.0,
            page_width: 0.0,
            images: None,
            archive: None,
            zip: ZipLimits::DEFAULT,
            direction: Direction::Auto,
            reader: None,
            open_elements: OpenElements::default(),
            started: false,
            base: 0,
            done: 0,
            consumed: 0,
            size: 0,
            consumed_before: 0,
            xml_events: 0,
            buffer: Vec::new(),
            text: None,
            wanted: Vec::new(),
            link: None,
            link_target: Vec::new(),
            note_id: Vec::new(),
            glue_next: false,
            select: None,
            note_until_depth: NO_DEPTH,
            note_read: false,
            href_depth: NO_DEPTH,
            href: Vec::new(),
            link_end_pending: false,
            target_id: Vec::new(),
            table_depth: NO_DEPTH,
            row_depth: NO_DEPTH,
            row_open: false,
            cell_depth: NO_DEPTH,
            head_depth: NO_DEPTH,
            table_started: false,
            inner_table_depth: NO_DEPTH,
            cell: Cell::DATA,
            style_sheet: None,
            picture: None,
            empty_end: None,
            table_end: None,
            css_rules: CssRules::CURRENT,
            ancestors: Vec::new(),
            depth: 0,
            skip_until_depth: NO_DEPTH,
            preformatted_until_depth: NO_DEPTH,
            rtl_until_depth: NO_DEPTH,
            pending_direction: Direction::Auto,
            bold_at: 0,
            italic_at: 0,
            pre_at: 0,
            pre_line_at: 0,
            nowrap_at: 0,
            displayed_at: 0,
            block_at: 0,
            break_after_at: 0,
            break_pending: false,
            indents: Vec::new(),
            sizes: Vec::new(),
            line_heights: Vec::new(),
            root_size: 100.0,
            small_caps_at: 0,
            sup_at: 0,
            sub_at: 0,
            block_size: 100,
            block_sizes: (None, None),
            pre_spaces: 0,
            box_stack: Vec::new(),
            current_box: BoxStyle::default(),
            lists: Vec::new(),
            header_depth: NO_DEPTH,
            title: Title::None,
            word: Vec::new(),
            nowrap_space: false,
            word_bold: false,
            word_italic: false,
            word_size: 100,
            word_small_caps: false,
            word_baseline: Baseline::Normal,
            word_glued: false,
            word_start: 0,
            block_words: false,
            block_align: Align::Default,
            block_role: Role::Paragraph,
            run: Vec::new(),
            marker: Vec::new(),
            ready: Queue::EMPTY,
        }
    }

    /// The events of the HTML file at `path`, or of the file `entry` of the zip archive at `path`.
    pub fn html(path: impl Into<PathBuf>, entry: Option<String>) -> Self {
        Self::new(path.into(), entry, false)
    }

    /// The events of the documents of the EPUB book at `path`, one after the other.
    pub fn epub(path: impl Into<PathBuf>) -> Self {
        Self::new(path.into(), None, true)
    }

    /// Hands the pictures of an EPUB book to `sink`; without one they are placeholders.
    pub fn with_images(mut self, sink: Box<dyn ImageSink>) -> Self {
        self.images = Some(sink);
        self
    }

    /// Makes every heading a chapter, named by the heading's words. For a document that is a
    /// whole book; an EPUB book takes its chapters from its table of contents.
    pub fn with_header_sections(mut self) -> Self {
        self.header_sections = true;
        self
    }

    /// The size of 1em (the line height of the font) and the width of the page, in pixels, which
    /// CSS lengths are resolved with. It should not change within a book.
    pub fn set_em(&mut self, em: u16, page_width: u16) {
        (self.em, self.page_width) = (f32::from(em), f32::from(page_width));
    }

    /// Reads style sheets by `rules` ([`CssRules::CURRENT`] unless set). Only before the first
    /// pull.
    pub fn set_css_rules(&mut self, rules: CssRules) {
        self.css_rules = rules;
    }

    /// The source reads an EPUB book.
    pub fn is_epub(&self) -> bool {
        self.is_epub
    }

    /// The EPUB book, once its package is read.
    pub fn book(&self) -> Option<&EpubBook> {
        self.epub.as_deref()
    }

    /// The EPUB package cannot be read: the book has no events, and every pull fails.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    fn slot(depth: i32) -> u32 {
        depth.clamp(0, MAX_DEPTH + 1) as u32
    }

    fn bit(bits: u128, depth: i32) -> bool {
        bits & (1 << Self::slot(depth)) != 0
    }

    fn set_bit(bits: &mut u128, depth: i32, on: bool) {
        let mask = 1 << Self::slot(depth);
        if on { *bits |= mask } else { *bits &= !mask }
    }

    fn bold(&self) -> bool {
        Self::bit(self.bold_at, self.depth)
    }

    fn italic(&self) -> bool {
        Self::bit(self.italic_at, self.depth)
    }

    /// The font size of the text, in percent of the body text.
    fn size(&self) -> u16 {
        self.sizes.last().map_or(100, |(_, size)| *size)
    }

    fn small_caps(&self) -> bool {
        Self::bit(self.small_caps_at, self.depth)
    }

    /// Whether the text has the style of the word being collected: a change ends the word.
    fn word_style_holds(&self) -> bool {
        self.bold() == self.word_bold
            && self.italic() == self.word_italic
            && self.size() == self.word_size
            && self.small_caps() == self.word_small_caps
            && self.baseline() == self.word_baseline
    }

    /// The word being collected takes the style of the text.
    fn take_word_style(&mut self) {
        (self.word_bold, self.word_italic) = (self.bold(), self.italic());
        (self.word_size, self.word_small_caps) = (self.size(), self.small_caps());
        self.word_baseline = self.baseline();
    }

    /// Raised in `sup`, lowered in `sub`.
    fn baseline(&self) -> Baseline {
        if Self::bit(self.sup_at, self.depth) {
            Baseline::Super
        } else if Self::bit(self.sub_at, self.depth) {
            Baseline::Sub
        } else {
            Baseline::Normal
        }
    }

    /// The size and line height of a block of `role` that starts at this depth: the size the
    /// style sheets give the text, unless it is the body text's (a heading's own size, even the
    /// body text's, but none it inherits, so that the layout gives it the size of its level),
    /// and the line height they give, unless `normal`.
    fn block_sizes(&self, role: Role) -> (Option<u16>, Option<u16>) {
        let size = match (self.sizes.last(), role) {
            (Some((depth, size)), Role::Heading(_)) => (*depth == self.depth).then_some(*size),
            (Some((_, size)), _) => (*size != 100).then_some(*size),
            (None, _) => None,
        };
        let line_height = self.line_heights.last().and_then(|(_, line_height)| match *line_height {
            InheritedLineHeight::Normal => None,
            InheritedLineHeight::Factor(percent) => Some(percent),
            InheritedLineHeight::Length(length) => {
                Some((u32::from(length) * 100 / u32::from(self.size().max(1))).min(400) as u16)
            }
        });
        (size, line_height.filter(|height| *height > 0))
    }

    /// Queues the start of a block, placed as [`Self::push`] places events.
    fn push_block(&mut self, block: Block, at: u64) {
        let at = if self.word.is_empty() { at } else { at.min(self.word_start) };
        self.ready.push_block(block, at);
    }

    /// Queues a picture, placed as [`Self::push`] places events.
    fn push_image(&mut self, image: Image, at: u64) {
        let at = if self.word.is_empty() { at } else { at.min(self.word_start) };
        self.ready.push_image(image, at);
    }

    /// Queues an event other than a word. A word being collected comes after it, so the event is
    /// placed at the word's first byte: positions never go back.
    fn push(&mut self, ready: Ready, at: u64) {
        let at = if self.word.is_empty() { at } else { at.min(self.word_start) };
        self.ready.push(ready, at);
    }

    /// The first word or placeholder after a heading started announces its chapter.
    fn announce_title(&mut self, at: u64) {
        if let Title::Waiting { naming } = self.title {
            self.ready.push(Ready::Chapter, at);
            if naming {
                self.ready.push(Ready::TitleStart, at);
            }
            self.title = Title::Announced { naming };
        }
    }

    /// Moves the collected word into the open block: it waits in `run` for its event.
    fn flush_word(&mut self) {
        self.nowrap_space = false;
        if self.word.is_empty() {
            return;
        }
        debug_assert!(!self.ready.has_run(), "two words in one step");
        // The word becomes the run, and the run's buffer the next word's.
        std::mem::swap(&mut self.run, &mut self.word);
        self.word.clear();
        normalize_nfc(&mut self.run);
        let at = self.word_start;
        self.announce_title(at);
        let style = self.word_style();
        let glue = std::mem::take(&mut self.word_glued);
        self.ready.push(Ready::Run(style, glue), at);
        if std::mem::take(&mut self.link_end_pending) {
            self.ready.push(Ready::LinkEnd, at);
        }
        self.block_words = true;
        if let Some(link) = self.link.as_mut().filter(|link| at >= link.start) {
            link.words = true;
            link.marks &= is_note_mark(&self.run);
            link.raised &= self.word_baseline == Baseline::Super;
        }
    }

    /// The style of the word being collected, its size relative to its block's.
    fn word_style(&self) -> InlineStyle {
        let size = (u32::from(self.word_size) * 100 / u32::from(self.block_size.max(1))).clamp(10, 1000) as u16;
        InlineStyle {
            size,
            small_caps: self.word_small_caps,
            baseline: self.word_baseline,
            ..InlineStyle::new(self.word_bold, self.word_italic)
        }
    }

    /// Like [`Self::flush_word`], and lets the paginator lay out the complete lines of the block
    /// when it has grown to its mark, so no markup can make a block grow without bound.
    fn flush_word_bounded(&mut self, at: u64) {
        self.flush_word();
        self.push(Ready::SoftBreak, at);
    }

    /// Adds a word that does not come from the text (a list marker, a placeholder).
    fn add_whole_word(&mut self, word: &[u8], style: InlineStyle, at: u64) {
        self.marker.clear();
        self.marker.extend_from_slice(word);
        self.announce_title(at);
        self.push(Ready::Marker(style), at);
        self.block_words = true;
    }

    /// Ends the open block and starts one aligned by `align`: the paginator lays out the open
    /// block if it has words, and otherwise gives it the new style. `line_break`: the open block
    /// ends a line, not a paragraph (`<br>`, a new line of `pre`), so no paragraph spacing
    /// follows it. The insets of the new block are those of the open one, until the element
    /// sets its own ([`Self::set_box`]).
    fn start_new_block(&mut self, align: Align, role: Role, line_break: bool, at: u64) {
        self.flush_word();
        self.glue_next = false;
        if self.table_started {
            // No block opens in a table: in a cell a block is a new line of the cell.
            if self.block_words && self.cell_depth != NO_DEPTH {
                self.push(Ready::LineBreak, at);
            }
            (self.block_words, self.break_pending) = (false, false);
            return;
        }
        if self.block_words {
            if line_break {
                self.push(Ready::LineBreak, at);
            }
            // The block is laid out to its end: the next has no insets of its own yet.
            self.current_box = BoxStyle::default();
            self.block_words = false;
        } else if matches!(self.title, Title::Waiting { .. }) {
            // A heading whose block ended without a word has no chapter.
            self.title = Title::None;
        }
        (self.block_align, self.block_role) = (align, role);
        // The lines after a line break are of the block they go on.
        if !line_break {
            self.block_sizes = self.block_sizes(role);
            self.block_size = self.size();
        }
        let (size, line_height) = self.block_sizes;
        let block = Block::new(role, align)
            .with_insets(self.current_box.insets())
            .with_indent(self.block_indent(line_break))
            .with_break_before(std::mem::take(&mut self.break_pending))
            .with_size(size)
            .with_line_height(line_height);
        self.push_block(block, at);
        self.set_direction(at);
    }

    /// The first-line indent of a block, if a style sheet set one: none for a line that goes on
    /// after a line break (`continued`), which is not a first line.
    fn block_indent(&self, continued: bool) -> Option<u16> {
        let (_, pixels) = self.indents.last()?;
        Some(if continued { 0 } else { *pixels })
    }

    /// The direction of the block just started.
    fn set_direction(&mut self, at: u64) {
        if self.direction != self.pending_direction {
            self.direction = self.pending_direction;
            self.push(Ready::Direction(self.direction), at);
        }
    }

    /// Gives the block just started the style of its element; an empty block before it
    /// (`collapse_vertical`) collapses its vertical margins with this one's.
    fn apply_box(&mut self, accumulated: BoxStyle, collapse_vertical: bool) {
        let mut style = accumulated.without_bottom();
        if collapse_vertical {
            style = self.current_box.combined(&style, false);
        }
        self.set_box(style);
    }

    /// The insets of the open block, given to its `BlockStart` waiting in the queue.
    fn set_box(&mut self, style: BoxStyle) {
        self.current_box = style;
        let insets = style.insets();
        if let Some(block) = self.ready.waiting_block() {
            block.insets = insets;
        }
    }

    /// After a line break inside a block (`br`, a new line of `pre`), the next line keeps the
    /// block's indent; its vertical space was spent.
    fn continue_insets(&mut self) {
        let Some((_, open)) = self.box_stack.last() else { return };
        self.set_box(open.without_vertical());
    }

    /// Notes an element id: a target of links ([`CssRules::links`]), and an anchor if the table
    /// of contents points at it.
    fn mark_id(&mut self, id: &[u8], at: u64) {
        self.defer_anchor(id, at);
        if self.css_rules.links
            && self.select.is_none()
            && let Some(id) = note_id(id)
        {
            self.target_id = id;
            self.push(Ready::Target, at);
        }
    }

    /// Notes an element id that the table of contents points at.
    fn defer_anchor(&mut self, id: &[u8], at: u64) {
        if id.is_empty() {
            return;
        }
        if let Some(index) = self.wanted.iter().position(|wanted| wanted.as_bytes() == id) {
            self.push(Ready::Anchor(index as u16), at);
        }
    }

    fn on_start(&mut self, element: &BytesStart, at: u64) {
        let depth = self.depth;
        // Too deep: the element is read as plain text.
        if depth >= MAX_DEPTH {
            self.depth += 1;
            return;
        }
        // What the text inside inherits, and what the element at this depth has not said yet.
        for bits in [
            &mut self.bold_at,
            &mut self.italic_at,
            &mut self.pre_at,
            &mut self.pre_line_at,
            &mut self.nowrap_at,
            &mut self.small_caps_at,
            &mut self.sup_at,
            &mut self.sub_at,
        ] {
            let inherited = Self::bit(*bits, depth);
            Self::set_bit(bits, depth + 1, inherited);
        }
        Self::set_bit(&mut self.displayed_at, depth, false);
        Self::set_bit(&mut self.break_after_at, depth, false);
        if self.skip_until_depth < depth {
            self.depth += 1;
            return;
        }
        let name = element.name();
        let name = name.as_ref().as_bytes();
        let attributes = read_attributes(element);
        let rules = self.css_rules;
        let selected = Element::new(rules, name, attributes.id, attributes.class);
        let ancestors = (depth as usize).min(self.ancestors.len());
        let mut css = css::style_of(
            self.style_sheet.as_deref(),
            rules,
            &selected,
            &self.ancestors[..ancestors],
            &attributes.style,
        );
        if self.style_sheet.as_ref().is_some_and(|sheet| sheet.has_ancestors()) {
            // Every element the text inside of which is read takes its place, so that an entry
            // below the depth is always an open element.
            self.ancestors.resize(depth as usize, Ancestor::NONE);
            self.ancestors.push(Ancestor::from(&selected));
        }

        let skip = attributes.hidden
            || name == b"head"
            || attributes.page_break
            || (name == b"a" && attributes.aria_hidden)
            || (name == b"img" && !attributes.src.is_empty() && !attributes.src_supported);
        if name == b"img" && !skip {
            if !attributes.src.is_empty() && self.images.is_some() && self.is_epub && !self.table_started {
                // Converted in a step of its own, which a request to stop can interrupt.
                let Attributes { src, src_overlong, alt, id, .. } = attributes;
                let id = id.to_vec();
                self.picture = Some(Box::new(PendingPicture { src, overlong: src_overlong, alt, id, at }));
            } else {
                self.placeholder(&attributes.alt, attributes.id, at);
            }
            self.depth += 1;
            return;
        }
        if name == b"table" && !attributes.hidden && !rules.tables {
            self.flush_word();
            self.mark_id(attributes.id, at);
            self.start_new_block(Align::Center, Role::Paragraph, false, at);
            self.add_whole_word(b"[Table omitted]", InlineStyle::ITALIC, at);
            self.skip_until_depth = depth;
            self.depth += 1;
            return;
        }
        if skip {
            if name == b"img" {
                // An image that is left out gives its id to the next visible word.
                self.mark_id(attributes.id, at);
            } else {
                self.skip_until_depth = depth;
            }
            self.depth += 1;
            return;
        }

        // The style sheets' rules and the `style` attribute, then `dir`.
        if attributes.rtl.is_some() {
            css.rtl = attributes.rtl;
        }
        if css.display == Some(Display::Hidden) {
            self.skip_until_depth = depth;
            self.depth += 1;
            return;
        }
        if rules.notes && attributes.note_body && self.select.is_none() {
            // The body of a note is left out of the flow; where it was is marked for an index,
            // and an id that the table of contents points at goes to what comes next.
            self.skip_until_depth = depth;
            self.defer_anchor(attributes.id, at);
            if let Some(id) = note_id(attributes.id) {
                self.note_id = id;
                self.push(Ready::NoteStart, at);
                self.push(Ready::NoteEnd, at);
            }
            self.depth += 1;
            return;
        }
        // An `<a name>` of older books is an id too.
        let own_id = if attributes.id.is_empty() && name == b"a" { attributes.name } else { attributes.id };
        let selected_note = self.select.and_then(|wanted| {
            if self.note_read || self.note_until_depth != NO_DEPTH {
                return None;
            }
            note_id(own_id).filter(|id| NoteId::hash(id) == wanted)
        });
        let selected_note = match selected_note {
            Some(id) => {
                self.flush_word();
                self.note_id = id;
                self.push(Ready::NoteStart, at);
                true
            }
            None => false,
        };

        // Emphasis: the parent's, then the tag's, then what the CSS says.
        let is_header = HEADER_TAGS.contains(&name);
        let (parent_bold, parent_italic) = (Self::bit(self.bold_at, depth), Self::bit(self.italic_at, depth));
        let resolve = |tag_default: bool, parent: bool, css: Option<Emphasis>| match css {
            Some(Emphasis::On) => true,
            Some(Emphasis::Off) => false,
            Some(Emphasis::Inherit) => parent,
            None => parent || tag_default,
        };
        let header_cell = rules.tables && name == b"th";
        let bold = resolve(BOLD_TAGS.contains(&name) || is_header || header_cell, parent_bold, css.bold);
        let italic = resolve(ITALIC_TAGS.contains(&name), parent_italic, css.italic);
        Self::set_bit(&mut self.bold_at, depth + 1, bold);
        Self::set_bit(&mut self.italic_at, depth + 1, italic);
        if let Some(white_space) = css.white_space {
            Self::set_bit(&mut self.pre_at, depth + 1, white_space == WhiteSpace::Pre);
            Self::set_bit(&mut self.pre_line_at, depth + 1, white_space == WhiteSpace::PreLine);
            Self::set_bit(&mut self.nowrap_at, depth + 1, white_space == WhiteSpace::NoWrap);
        }

        if let Some(rtl) = css.rtl {
            self.pending_direction = if rtl { Direction::Rtl } else { Direction::Ltr };
            self.rtl_until_depth = self.rtl_until_depth.min(depth);
        }
        if let Some(indent) = css.text_indent {
            // At most as wide as a horizontal inset; a hanging indent is none.
            let limit = (self.em * MAX_HORIZONTAL_INSET_EM) as i16;
            let pixels = indent.to_pixels_i16(self.em, self.page_width).clamp(0, limit.max(0));
            self.indents.push((depth, pixels as u16));
        }
        // The size of `small`, `sub`, `sup` and `big`, unless the style sheets give one.
        let tag_size = match name {
            b"small" | b"sub" | b"sup" => Some(CssLength { value: css::SMALLER, unit: CssUnit::Em }),
            b"big" => Some(CssLength { value: 1.2, unit: CssUnit::Em }),
            _ => None,
        };
        // The sizes of `html` and `body` leave the body text at the reader's size; that of
        // `html` is what `rem` is of.
        let root = name == b"html" || name == b"body";
        if let Some(size) = css.font_size.or(tag_size.filter(|_| rules.font_size)) {
            if name == b"html" {
                // Unrounded: `rem` of it.
                self.root_size = font_size_percent(size, 100.0, 100.0);
            } else if !root {
                let size = font_size_percent(size, f32::from(self.size()), self.root_size).round() as u16;
                self.sizes.push((depth, size));
            }
        }
        // The line heights of `html` and `body` give way to the reader's line spacing.
        if let Some(line_height) = css.line_height.filter(|_| !root) {
            let line_height = match line_height {
                LineHeight::Normal => InheritedLineHeight::Normal,
                LineHeight::Factor(factor) => {
                    InheritedLineHeight::Factor((factor * 100.0).round().clamp(0.0, 400.0) as u16)
                }
                LineHeight::Length(length) => InheritedLineHeight::Length(line_height_length(length, self.size())),
            };
            self.line_heights.push((depth, line_height));
        }
        if rules.font_size && (name == b"sup" || name == b"sub") {
            Self::set_bit(&mut self.sup_at, depth + 1, name == b"sup");
            Self::set_bit(&mut self.sub_at, depth + 1, name == b"sub");
        }
        if let Some(small_caps) = css.small_caps {
            Self::set_bit(&mut self.small_caps_at, depth + 1, small_caps);
        }

        // A block or not: the tag says, unless `display` does; `br` and `pre` are themselves.
        // The parts of a table are none: the table has rows and cells.
        let table_part = rules.tables && TABLE_TAGS.contains(&name);
        let caption = rules.tables
            && name == b"caption"
            && self.table_depth != NO_DEPTH
            && !self.table_started
            && self.inner_table_depth == NO_DEPTH;
        let tag_block = is_block_tag(name) || caption;
        let block = match css.display {
            _ if table_part => false,
            _ if caption => true,
            _ if name == b"br" || name == b"pre" => true,
            Some(Display::Block) => true,
            Some(Display::Inline) => false,
            _ => tag_block,
        };
        Self::set_bit(&mut self.displayed_at, depth, block != tag_block);
        Self::set_bit(&mut self.block_at, depth, block);
        if selected_note {
            if block || !is_phrasing(name) {
                // A block, or an element around blocks (an `aside`, a `section`), is the note.
                self.note_until_depth = depth;
            } else {
                // An element of the text (often the number of the note) starts the note, which
                // runs to the end of the block around it, in a block of its own.
                self.note_until_depth = self.box_stack.last().map_or(0, |(depth, _)| (*depth).max(0));
                self.start_new_block(self.block_align, self.block_role, false, at);
            }
        }
        if block && name != b"br" {
            self.break_pending |= css.break_before == Some(true);
            Self::set_bit(&mut self.break_after_at, depth, css.break_after == Some(true));
        }

        // An empty block before this one collapses its vertical margins with this one's.
        let collapse_vertical = self.word.is_empty() && !self.block_words;
        let own_box = BoxStyle::from_css(&css, self.em, self.page_width);
        let parent_box = self.box_stack.last().map_or_else(BoxStyle::default, |(_, style)| *style);

        if is_header && block {
            let mut header_box = own_box;
            header_box.alignment_defined = true;
            if css.text_align.is_none() {
                header_box.alignment = Align::Center;
            }
            let accumulated = parent_box.combined(&header_box, true);
            self.box_stack.push((depth, accumulated));
            let level = name.get(1).map_or(1, |digit| digit - b'0');
            self.start_new_block(accumulated.alignment, Role::Heading(level), false, at);
            self.apply_box(accumulated, collapse_vertical);
            if self.header_sections && self.header_depth == NO_DEPTH && !self.table_started {
                self.header_depth = depth;
                self.title = Title::Waiting { naming: true };
            }
        } else if name == b"br" {
            self.flush_word();
            let had_content = self.block_words;
            self.start_new_block(self.block_align, Role::Paragraph, had_content, at);
            if had_content {
                self.continue_insets();
            }
        } else if name == b"pre" {
            self.preformatted_until_depth = self.preformatted_until_depth.min(depth);
            self.pre_spaces = 0;
            let pre_box = BoxStyle { alignment: Align::Left, alignment_defined: true, ..own_box };
            let accumulated = parent_box.combined(&pre_box, true);
            self.box_stack.push((depth, accumulated));
            self.start_new_block(Align::Left, Role::Preformatted, false, at);
            self.apply_box(accumulated, collapse_vertical);
        } else if block {
            let accumulated = parent_box.combined(&own_box, true);
            self.box_stack.push((depth, accumulated));
            let role = match name {
                b"li" => Role::ListItem,
                b"blockquote" | b"quotation" => Role::Quote,
                _ => Role::Paragraph,
            };
            // A caption is centred unless its style says otherwise.
            let align = if caption && !own_box.alignment_defined { Align::Center } else { accumulated.alignment };
            self.start_new_block(align, role, false, at);
            self.apply_box(accumulated, collapse_vertical);
            if name == b"li"
                && let Some((_, ordered, counter)) = self.lists.last_mut()
            {
                *counter += 1;
                let marker = if *ordered { format!("{counter}.").into_bytes() } else { "\u{2022}".as_bytes().to_vec() };
                self.add_whole_word(&marker, InlineStyle::REGULAR, at);
            }
        }
        if name == b"ul" || name == b"ol" {
            self.lists.push((depth, name == b"ol", 0));
        }
        if table_part {
            self.start_table_part(name, &attributes, depth, at);
        }
        // The id takes the page of the element's first content, which can come after a page break.
        self.defer_anchor(attributes.id, at);
        if rules.links
            && self.select.is_none()
            && let Some(id) = note_id(own_id)
        {
            self.target_id = id;
            self.push(Ready::Target, at);
        }
        if name == b"a" && rules.notes && self.link.is_none() && !attributes.href.is_empty() {
            self.start_link(&attributes, at);
        }
        if name == b"a" && rules.links && self.select.is_none() && !attributes.noteref && !attributes.href.is_empty() {
            self.start_href(attributes.href, at);
        }
        self.depth += 1;
    }

    /// An element of a table ([`TABLE_TAGS`]) at `depth` starts: the table, a row, a cell. A
    /// table inside a cell is read as lines and words of that cell: its rows start new lines.
    fn start_table_part(&mut self, name: &[u8], attributes: &Attributes, depth: i32, at: u64) {
        let inner = self.inner_table_depth != NO_DEPTH;
        match name {
            b"table" if self.table_depth == NO_DEPTH => {
                self.flush_word();
                (self.table_depth, self.table_started, self.head_depth) = (depth, false, NO_DEPTH);
            }
            b"table" if !inner => {
                self.inner_table_depth = depth;
                self.start_new_block(self.block_align, self.block_role, true, at);
            }
            b"tr" if inner => self.start_new_block(self.block_align, self.block_role, true, at),
            b"td" | b"th" if inner => self.flush_word(),
            _ if inner || self.table_depth == NO_DEPTH => {}
            b"thead" => self.head_depth = depth,
            b"tr" => {
                self.flush_word();
                self.start_table_events(at);
                self.end_table_row(at);
                self.push(Ready::RowStart, at);
                (self.row_depth, self.row_open) = (depth, true);
            }
            b"td" | b"th" => {
                self.flush_word();
                self.start_table_events(at);
                self.end_table_cell(at);
                if !self.row_open {
                    self.push(Ready::RowStart, at);
                    (self.row_depth, self.row_open) = (NO_DEPTH, true);
                }
                let header = name == b"th" || self.head_depth != NO_DEPTH;
                self.cell = Cell { header, ..Cell::DATA }.spanning(attributes.colspan, attributes.rowspan);
                self.push(Ready::CellStart, at);
                self.cell_depth = depth;
                (self.block_words, self.glue_next, self.word_glued) = (false, false, false);
            }
            _ => {}
        }
    }

    /// The first row or cell of the table: its events start, and the block before it ends.
    fn start_table_events(&mut self, at: u64) {
        if self.table_started {
            return;
        }
        self.flush_word();
        if matches!(self.title, Title::Waiting { .. }) {
            // A heading whose block ended without a word has no chapter.
            self.title = Title::None;
        }
        self.push(Ready::TableStart, at);
        self.table_started = true;
        self.block_words = false;
        self.current_box = BoxStyle::default();
    }

    /// The cell open ends.
    fn end_table_cell(&mut self, at: u64) {
        if self.cell_depth == NO_DEPTH {
            return;
        }
        self.flush_word();
        self.push(Ready::CellEnd, at);
        (self.cell_depth, self.block_words, self.glue_next) = (NO_DEPTH, false, false);
    }

    /// The row open ends, with its cell.
    fn end_table_row(&mut self, at: u64) {
        self.end_table_cell(at);
        if self.row_open {
            self.push(Ready::RowEnd, at);
            (self.row_depth, self.row_open) = (NO_DEPTH, false);
        }
    }

    /// The table ends, with its row and cell; the text after it starts a block of its own.
    fn end_table(&mut self, at: u64) {
        if self.table_depth == NO_DEPTH {
            return;
        }
        self.end_table_row(at);
        if self.table_started {
            self.push(Ready::TableEnd, at);
        }
        (self.table_depth, self.head_depth, self.inner_table_depth) = (NO_DEPTH, NO_DEPTH, NO_DEPTH);
        (self.table_started, self.block_words) = (false, false);
        self.current_box = BoxStyle::default();
    }

    /// A link ([`CssRules::links`]): within the book to the element of an id in a document of the
    /// spine or to the start of the document, else outside it (a URL, a file the book does not
    /// hold). A link open ends first: links do not nest.
    fn start_href(&mut self, href: &[u8], at: u64) {
        let href = href.trim_ascii();
        let target = if has_scheme(href) {
            None
        } else {
            let (path, fragment) = match href.iter().position(|byte| *byte == b'#') {
                Some(hash) => (&href[..hash], Some(&href[hash + 1..])),
                None => (href, None),
            };
            let id = match fragment {
                None | Some([]) => Some(Vec::new()),
                Some(fragment) => note_id(fragment),
            };
            // A query (`a.xhtml?x=1`) names no other file.
            let path = path.iter().position(|byte| *byte == b'?').map_or(path, |query| &path[..query]);
            let spine = match path {
                [] => Some(self.spine),
                path => {
                    let path = percent_decoded(attribute_text(path, MAX_HREF_BYTES));
                    let book = self.epub.as_deref();
                    std::str::from_utf8(&path).ok().and_then(|path| book?.spine_of(self.spine, path))
                }
            };
            // An id too long for an id is no link.
            let Some(id) = id else { return };
            spine.map(|spine| (spine, id))
        };
        if self.link_end_pending {
            // The word the last link ended in is its own: the word goes on in this link, glued.
            self.flush_word();
            self.glue_next = true;
        }
        self.end_href(at);
        self.link_end_pending = false;
        let spine = match target {
            Some((spine, id)) => {
                self.href = id;
                Some(spine)
            }
            None => {
                self.href = attribute_text(href, MAX_RUN_BYTES);
                None
            }
        };
        self.href_depth = self.depth;
        self.push(Ready::LinkStart(spine), at);
    }

    /// The end of the link being read, if any: after the word being collected, which the link
    /// does not cut, or now.
    fn end_href(&mut self, at: u64) {
        if std::mem::take(&mut self.link_end_pending) {
            self.push(Ready::LinkEnd, at);
        }
        if self.href_depth == NO_DEPTH {
            return;
        }
        self.href_depth = NO_DEPTH;
        if self.word.is_empty() {
            self.push(Ready::LinkEnd, at);
        } else {
            self.link_end_pending = true;
        }
    }

    /// A link that may refer to a note: one to an id of the book. A `noteref` ends the word
    /// before it, and its words go on glued.
    fn start_link(&mut self, attributes: &Attributes, at: u64) {
        let href = attributes.href;
        let Some(hash) = href.iter().position(|byte| *byte == b'#') else { return };
        let Some(id) = note_id(&href[hash + 1..]) else { return };
        let spine = match &href[..hash] {
            [] => self.spine,
            path => {
                let Some(book) = self.epub.as_deref() else { return };
                let path = percent_decoded(path.to_vec());
                let Ok(path) = std::str::from_utf8(&path) else { return };
                let Some(spine) = book.spine_of(self.spine, path) else { return };
                spine
            }
        };
        if attributes.noteref && !self.word.is_empty() {
            self.flush_word();
            self.glue_next = true;
        }
        self.link_target = id;
        self.link = Some(NoteLink {
            depth: self.depth,
            start: at,
            spine,
            noteref: attributes.noteref,
            words: false,
            marks: true,
            raised: true,
        });
    }

    /// The end of a link that may refer to a note: if it is a `noteref`, or its words are marks
    /// of notes, raised, its last word ends and the reference follows it; the word after it goes
    /// on glued. Any other link leaves the words as they are.
    fn end_link(&mut self, at: u64) {
        let Some(link) = self.link else { return };
        let pending = !self.word.is_empty() && self.word_start >= link.start;
        let marks = link.marks
            && link.raised
            && (!pending || (is_note_mark(&self.word) && self.word_baseline == Baseline::Super));
        if (link.words || pending) && (link.noteref || marks) {
            self.flush_word();
            self.push(Ready::NoteRef(link.spine), at);
            self.glue_next = true;
        }
        self.link = None;
    }

    /// A picture that cannot be shown: a placeholder in a block of its own.
    fn placeholder(&mut self, alt: &[u8], id: &[u8], at: u64) {
        self.start_new_block(Align::Center, Role::Paragraph, false, at);
        self.mark_id(id, at);
        let mut placeholder = b"[Image".to_vec();
        if !alt.is_empty() {
            placeholder.extend_from_slice(b": ");
            placeholder.extend_from_slice(alt);
        }
        placeholder.push(b']');
        self.add_whole_word(&placeholder, InlineStyle::ITALIC, at);
    }

    /// The end of the element at the depth before; `block_tag` if the closing tag names a block
    /// (which broken markup may close for an inline element), as the tag of an element that is
    /// a block or not by its own tag counts.
    fn on_end(&mut self, block_tag: bool, at: u64) {
        // A closing tag with nothing open is ignored: depth never goes below the document.
        if self.depth == 0 {
            return;
        }
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return;
        }
        let element = self.depth - 1;
        let block = if Self::bit(self.displayed_at, element) { Self::bit(self.block_at, element) } else { block_tag };
        // A skipped element never opened a style, so ending it does not end the word around it.
        let closing_skipped = self.skip_until_depth < self.depth;
        if !closing_skipped && !self.word.is_empty() && (block || self.depth == 1) {
            self.flush_word_bounded(at);
        }
        self.depth -= 1;
        if self.skip_until_depth <= self.depth {
            if self.skip_until_depth == self.depth {
                self.skip_until_depth = NO_DEPTH;
            }
            return;
        }
        if self.link.is_some_and(|link| link.depth >= self.depth) {
            self.end_link(at);
        }
        if self.href_depth >= self.depth && self.href_depth != NO_DEPTH {
            self.end_href(at);
        }
        if self.note_until_depth == self.depth {
            self.end_note(at);
        }
        if self.table_depth != NO_DEPTH {
            if self.inner_table_depth == self.depth {
                self.inner_table_depth = NO_DEPTH;
                self.start_new_block(self.block_align, self.block_role, true, at);
            } else if self.cell_depth == self.depth {
                self.end_table_cell(at);
            } else if self.row_depth == self.depth {
                self.end_table_row(at);
            } else if self.head_depth == self.depth {
                self.head_depth = NO_DEPTH;
            } else if self.table_depth == self.depth {
                self.end_table(at);
            }
        }
        let break_after = Self::bit(self.break_after_at, self.depth);
        // The indent of the element ends with it, also for the empty block below, and so do its
        // size and line height.
        while self.indents.last().is_some_and(|(depth, _)| *depth >= self.depth) {
            self.indents.pop();
        }
        while self.sizes.last().is_some_and(|(depth, _)| *depth >= self.depth) {
            self.sizes.pop();
        }
        while self.line_heights.last().is_some_and(|(depth, _)| *depth >= self.depth) {
            self.line_heights.pop();
        }
        // (Not after a block this end started: the end of a table inside a heading before the
        // rows of the table around it.)
        if block
            && !break_after
            && !self.block_words
            && self.block_align != Align::Default
            && !self.table_started
            && !self.ready.has_block()
        {
            // An empty block takes the reader's alignment again; its insets stay.
            (self.block_align, self.block_role) = (Align::Default, Role::Paragraph);
            let block = Block::new(Role::Paragraph, Align::Default)
                .with_insets(self.current_box.insets())
                .with_indent(self.block_indent(false));
            self.push_block(block, at);
        }
        if self.preformatted_until_depth == self.depth {
            self.preformatted_until_depth = NO_DEPTH;
            self.pre_spaces = 0;
        }
        if self.rtl_until_depth == self.depth {
            self.rtl_until_depth = NO_DEPTH;
            self.pending_direction = Direction::Auto;
        }
        let bottom = self.current_box.bottom_inset();
        while self.box_stack.len() > 1 && self.box_stack.last().is_some_and(|(depth, _)| *depth >= self.depth) {
            if let Some((_, ended)) = self.box_stack.pop() {
                // The space below a block that ends comes after the text collected so far.
                self.current_box = self.current_box.add_bottom(&ended);
            }
        }
        if self.current_box.bottom_inset() != bottom && !self.table_started {
            self.push(Ready::SpaceBelow(self.current_box.bottom_inset()), at);
        }
        while self.lists.last().is_some_and(|(depth, ..)| *depth >= self.depth) {
            self.lists.pop();
        }
        if self.header_depth == self.depth {
            // The last word, while it still counts as part of the title.
            self.flush_word();
            self.header_depth = NO_DEPTH;
            match self.title {
                Title::Waiting { .. } => self.title = Title::Waiting { naming: false },
                Title::Announced { naming: true } => {
                    self.push(Ready::TitleEnd, at);
                    self.title = Title::Announced { naming: false };
                }
                Title::None | Title::Announced { naming: false } => {}
            }
        }
        if break_after {
            // What follows starts a page, in a block of the reader's style until an element
            // gives it its own.
            self.break_pending = true;
            self.start_new_block(Align::Default, Role::Paragraph, false, at);
        }
    }

    /// A text of the markup: `buffer[start..end]`, at `at` (see [`TextCursor`]).
    fn on_text(&mut self, start: usize, end: usize, at: u64, reference: bool) {
        if self.skip_until_depth < self.depth {
            return;
        }
        self.text = Some(TextCursor { start: start as u32, end: end as u32, at, reference });
    }

    /// Reads the bytes of the text until an event is ready or the text ends. At its end the
    /// paginator may lay out the complete lines of a long block.
    fn text_step(&mut self) {
        let Some(mut text) = self.text else { return };
        let pre_tag = self.depth > self.preformatted_until_depth;
        let preformatted = pre_tag || Self::bit(self.pre_at, self.depth);
        // `white-space: pre-line` keeps line breaks; `nowrap` joins words.
        let keep_lines = !preformatted && Self::bit(self.pre_line_at, self.depth);
        let nowrap = !preformatted && Self::bit(self.nowrap_at, self.depth);
        while text.start < text.end && self.ready.is_empty() {
            let index = text.start as usize;
            let byte = self.buffer[index];
            let at = if text.reference { text.at } else { text.at + index as u64 };
            text.start += 1;
            if preformatted {
                match byte {
                    b'\r' => continue,
                    b'\n' => {
                        self.pre_spaces = 0;
                        self.new_line(pre_tag, at);
                        continue;
                    }
                    b' ' | b'\t' => {
                        let expansion = if byte == b'\t' { 4 } else { 1 };
                        if self.word.is_empty() {
                            self.pre_spaces = (usize::from(self.pre_spaces) + expansion).min(MAX_PRE_SPACES) as u8;
                        } else {
                            // One breakable space separates the words; the rest are kept as
                            // no-break spaces in front of the next word.
                            self.flush_word_bounded(at);
                            self.pre_spaces = (expansion - 1) as u8;
                        }
                        continue;
                    }
                    _ => {
                        if self.pre_spaces > 0 {
                            self.take_word_style();
                        }
                        while self.pre_spaces > 0 {
                            if self.word.len() > MAX_WORD_BYTES - 2 {
                                self.flush_word();
                            }
                            if self.word.is_empty() {
                                self.word_start = at;
                            }
                            self.word.extend_from_slice("\u{A0}".as_bytes());
                            self.pre_spaces -= 1;
                        }
                    }
                }
            } else if is_space(byte) {
                self.glue_next = false;
                if keep_lines && byte == b'\n' {
                    self.new_line(false, at);
                } else if nowrap && !self.word.is_empty() {
                    self.nowrap_space = true;
                } else if !self.word.is_empty() {
                    self.flush_word_bounded(at);
                }
                continue;
            }

            // A byte order mark inside the text (seen before dashes) is dropped.
            if self.buffer[index..text.end as usize].starts_with(&[0xEF, 0xBB, 0xBF]) {
                text.start += 2;
                continue;
            }
            // A change of emphasis ends the word; an empty element does not. The no-break space
            // of `nowrap` before it stays, at the end of the word it ends.
            if !self.word.is_empty() && !self.word_style_holds() {
                let spaced = std::mem::take(&mut self.nowrap_space);
                if spaced {
                    self.word.extend_from_slice("\u{A0}".as_bytes());
                }
                self.flush_word();
                // Cut by markup only, the word goes on glued.
                self.word_glued = !spaced && self.css_rules.glue;
            }
            if std::mem::take(&mut self.nowrap_space) {
                self.word.extend_from_slice("\u{A0}".as_bytes());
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
                if cut > 0 {
                    let overflow_at = (self.word_start + cut as u64).min(at);
                    let overflow = self.word.split_off(cut);
                    self.flush_word();
                    self.word.extend_from_slice(&overflow);
                    self.word_start = overflow_at;
                } else {
                    self.flush_word();
                }
            }
            if self.word.is_empty() {
                self.word_start = at;
                if std::mem::take(&mut self.glue_next) {
                    self.word_glued = self.css_rules.glue;
                }
            }
            self.word.push(byte);
            self.take_word_style();
        }
        if text.start < text.end {
            self.text = Some(text);
        } else {
            // Text without spaces still must not make a block grow without bound.
            self.text = None;
            let end = if text.reference { text.at } else { text.at + u64::from(text.end) };
            self.push(Ready::SoftBreak, end);
        }
    }

    /// A line break that the text keeps (`<pre>`, `white-space`): the block goes on in a fresh
    /// one of the same kind, a `pre` block left aligned.
    fn new_line(&mut self, pre_tag: bool, at: u64) {
        self.flush_word();
        let had_content = self.block_words;
        let (align, role) =
            if pre_tag { (Align::Left, Role::Preformatted) } else { (self.block_align, self.block_role) };
        self.start_new_block(align, role, had_content, at);
        if had_content {
            self.continue_insets();
            // A line that `white-space` keeps is no first line; `<pre>` indents each as before.
            if let Some(block) = self.ready.waiting_block().filter(|_| !pre_tag) {
                block.indent = Some(0);
            }
        }
    }

    /// Opens the document `entry`; after an error, again, and skips to the end of the last
    /// markup read.
    fn open(&mut self, entry: Option<&str>) -> io::Result<Opened> {
        let source = if self.is_epub {
            match self.open_epub_entry(entry)? {
                Some(source) => source,
                None => return Ok(Opened::Lost),
            }
        } else {
            match open_book_source(&self.path, entry, self.zip) {
                Ok(source) => source,
                Err(error) if is_damage(error.kind()) => return Ok(Opened::Lost),
                Err(error) => return Err(error),
            }
        };
        let size = source.progress().1;
        let mut input = BufReader::new(Html5Normalizer::new(source));
        if self.started {
            let mut left = self.done;
            while left > 0 {
                let available = match input.fill_buf() {
                    Ok(buffer) => buffer.len(),
                    Err(error) if is_damage(error.kind()) => return Ok(Opened::Lost),
                    Err(error) => return Err(error),
                };
                if available == 0 {
                    // The document got shorter since it was read.
                    return Ok(Opened::Lost);
                }
                let skip = usize::try_from(left).map_or(available, |left| left.min(available));
                input.consume(skip);
                left -= skip as u64;
            }
        }
        (self.size, self.consumed) = (size, input.get_ref().get_ref().progress().0);
        self.reader = Some(document_reader(EventLimit::new(input, MAX_EVENT_BYTES)));
        self.open_elements = OpenElements::default();
        self.base = self.done;
        self.started = true;
        Ok(Opened::Read)
    }

    /// The document `entry` of the EPUB archive as text, or `None` if the archive does not have
    /// it or it is damaged.
    fn open_epub_entry(&mut self, entry: Option<&str>) -> io::Result<Option<Utf8Source>> {
        let Some(name) = entry else { return Ok(None) };
        let archive = current_archive(&mut self.archive, &self.path, self.zip)?;
        let opened = match archive.find(name) {
            // As a damaged one: the document is lost.
            Ok(Some(found)) if found.uncompressed_size > MAX_DOCUMENT_BYTES => return Ok(None),
            Ok(Some(found)) => {
                archive.read(&found).and_then(|input| Utf8Source::new(Box::new(input), found.uncompressed_size))
            }
            Ok(None) => return Ok(None),
            Err(error) => {
                // The directory read well when the archive was opened: a lookup that fails now,
                // even as damage, is the card's or a changed file's, and the archive is opened
                // again at the next try.
                self.archive = None;
                return Err(if is_damage(error.kind()) { unavailable() } else { error });
            }
        };
        match opened {
            Ok(source) => Ok(Some(source)),
            // A damaged entry stays damaged: the document is lost.
            Err(error) if is_damage(error.kind()) => Ok(None),
            Err(error) => {
                // The card failed: the archive is opened again next time.
                self.archive = None;
                Err(error)
            }
        }
    }

    fn update_progress(&mut self) {
        if let Some(reader) = &self.reader {
            self.consumed = reader.get_ref().inner().get_ref().get_ref().progress().0;
        }
    }

    /// The name of the document `spine` in the archive, if it is there; for an HTML file, its
    /// entry.
    fn document_entry(&self, spine: u16) -> Option<Option<String>> {
        match self.epub.as_deref() {
            Some(book) => book.entries.get(usize::from(spine)).cloned().flatten().map(Some),
            None => (spine == 0).then(|| self.entry.clone()),
        }
    }

    /// Starts the document `spine`: a fresh state, and the block it starts in.
    fn start_document(&mut self, spine: u16) {
        let book = self.epub.as_deref();
        self.wanted = book.map_or_else(Vec::new, |book| book.anchor_ids(spine));
        self.wanted.truncate(MAX_WANTED_IDS);
        self.style_sheet = book.and_then(|book| book.style_sheet.clone());
        let root = BoxStyle { alignment: Align::Default, alignment_defined: true, ..BoxStyle::default() };
        self.box_stack = Vec::with_capacity(8);
        self.box_stack.push((-1, root));
        (self.depth, self.skip_until_depth) = (0, NO_DEPTH);
        (self.preformatted_until_depth, self.rtl_until_depth) = (NO_DEPTH, NO_DEPTH);
        (self.pending_direction, self.bold_at, self.italic_at, self.pre_spaces) = (Direction::Auto, 0, 0, 0);
        (self.pre_at, self.pre_line_at, self.nowrap_at) = (0, 0, 0);
        (self.displayed_at, self.block_at, self.break_after_at) = (0, 0, 0);
        (self.break_pending, self.nowrap_space) = (false, false);
        self.indents = Vec::new();
        (self.sizes, self.line_heights, self.small_caps_at) = (Vec::new(), Vec::new(), 0);
        (self.root_size, self.sup_at, self.sub_at, self.word_glued) = (100.0, 0, 0, false);
        (self.block_size, self.block_sizes) = (100, (None, None));
        self.ancestors.clear();
        self.current_box = BoxStyle::default();
        self.lists = Vec::new();
        (self.header_depth, self.title) = (NO_DEPTH, Title::None);
        (self.word_bold, self.word_italic, self.word_size, self.word_small_caps) = (false, false, 100, false);
        self.word_baseline = Baseline::Normal;
        self.word.clear();
        (self.block_words, self.block_align, self.block_role) = (false, Align::Default, Role::Paragraph);
        (self.link, self.glue_next) = (None, false);
        (self.href_depth, self.link_end_pending) = (NO_DEPTH, false);
        (self.table_depth, self.row_depth, self.cell_depth, self.head_depth) = (NO_DEPTH, NO_DEPTH, NO_DEPTH, NO_DEPTH);
        (self.row_open, self.table_started, self.inner_table_depth) = (false, false, NO_DEPTH);
        self.table_end = None;
        self.spine = spine;
        if let Some(images) = self.images.as_mut() {
            images.start_part();
        }
        self.phase = Phase::Document;
        // The document starts in a block of its own.
        self.push_block(Block::PARAGRAPH, 0);
        self.set_direction(0);
    }

    /// The end of the note being read: its last block, then the end of the book.
    fn end_note(&mut self, at: u64) {
        self.flush_word();
        self.end_table(at);
        self.push(Ready::BlockEnd, at);
        self.push(Ready::NoteEnd, at);
        (self.note_until_depth, self.note_read) = (NO_DEPTH, true);
        self.reader = None;
        self.text = None;
        self.finish();
    }

    /// The end of the document, or of what could be read of it: its last block and its last
    /// page.
    fn end_document(&mut self) {
        let at = self.base + self.reader.as_ref().map_or(0, Reader::buffer_position);
        let at = at.max(self.done);
        if self.note_until_depth != NO_DEPTH {
            self.end_note(at);
            return;
        }
        if self.select.is_some() {
            // The note is not in its document: there is nothing to read.
            self.reader = None;
            self.text = None;
            self.finish();
            return;
        }
        self.flush_word();
        // A link open at the end of its document ends with it, and so does a table.
        self.end_href(at);
        self.end_table(at);
        if let Title::Announced { naming: true } = self.title {
            self.push(Ready::TitleEnd, at);
        }
        self.title = Title::None;
        self.push(Ready::BlockEnd, at);
        // The next document starts on a new page; the last one ends with the book.
        let count = self.epub.as_deref().map_or(1, |book| book.entries.len());
        if usize::from(self.spine) + 1 < count {
            self.push(Ready::PageBreak, at);
        }
        self.update_progress();
        self.reader = None;
        self.text = None;
        self.close_document();
    }

    /// Ends the book: what was kept for reading is given back.
    fn finish(&mut self) {
        self.phase = Phase::Done;
        self.archive = None;
        self.buffer = Vec::new();
        self.ancestors = Vec::new();
        self.indents = Vec::new();
        (self.sizes, self.line_heights) = (Vec::new(), Vec::new());
        self.wanted = Vec::new();
        self.style_sheet = None;
    }

    /// Moves on to the next document.
    fn close_document(&mut self) {
        let Some(book) = self.epub.as_deref() else {
            self.finish();
            return;
        };
        self.consumed_before += book.size(self.spine);
        self.consumed = 0;
        self.box_stack = Vec::new();
        self.lists = Vec::new();
        self.indents = Vec::new();
        (self.sizes, self.line_heights) = (Vec::new(), Vec::new());
        self.open_elements = OpenElements::default();
        self.wanted = Vec::new();
        self.style_sheet = None;
        self.spine = self.spine.saturating_add(1);
        self.phase = Phase::Next;
    }

    /// One step of reading: a word of a text, a picture, an element, or a document that starts
    /// or ends. Queues the events it makes.
    fn step(&mut self, should_abort: &mut dyn FnMut() -> bool) -> io::Result<()> {
        if self.picture.is_some() {
            return self.picture_step(should_abort);
        }
        if let Some((open, block_tag)) = self.table_end.take() {
            let at = self.base + self.reader.as_ref().map_or(0, Reader::buffer_position);
            if open > 0 {
                self.table_end = Some((open - 1, block_tag));
            }
            self.on_end(open > 0 || block_tag, at);
            return Ok(());
        }
        if let Some(block_tag) = self.empty_end.take() {
            let at = self.base + self.reader.as_ref().map_or(0, Reader::buffer_position);
            self.on_end(block_tag, at);
            return Ok(());
        }
        if self.text.is_some() {
            self.text_step();
            return Ok(());
        }
        match self.phase {
            Phase::Done => Ok(()),
            Phase::Package => {
                let opened = ZipArchive::open_with(&self.path, self.zip)
                    .and_then(|archive| Ok((EpubBook::open(&archive, self.css_rules, should_abort)?, archive)));
                match opened {
                    Ok((book, archive)) => {
                        self.archive = Some(archive);
                        // The documents before the first one read count as read.
                        self.spine = self.first_spine;
                        self.consumed_before = (0..self.first_spine).map(|spine| book.size(spine)).sum();
                        self.epub = Some(Box::new(book));
                        self.phase = Phase::Next;
                        self.ready.push(Ready::Language, 0);
                        Ok(())
                    }
                    Err(error) => {
                        // A book that is not an EPUB book stays one.
                        self.broken |= is_damage(error.kind());
                        Err(error)
                    }
                }
            }
            Phase::Next => {
                let count = self.epub.as_deref().map_or(1, |book| book.entries.len());
                while usize::from(self.spine) < count {
                    // A document missing from the archive has no pages.
                    if let Some(entry) = self.document_entry(self.spine) {
                        self.started = false;
                        self.done = 0;
                        match self.open(entry.as_deref())? {
                            Opened::Read => {
                                self.start_document(self.spine);
                                return Ok(());
                            }
                            // A document that cannot be read has no pages either.
                            Opened::Lost if self.is_epub => self.close_document(),
                            Opened::Lost => return Err(io::Error::from(io::ErrorKind::InvalidData)),
                        }
                    } else {
                        self.spine = self.spine.saturating_add(1);
                    }
                    if usize::from(self.spine) >= u16::MAX as usize {
                        break;
                    }
                }
                self.finish();
                Ok(())
            }
            Phase::Document => {
                if self.reader.is_none() {
                    let entry = self.document_entry(self.spine).flatten();
                    if let Opened::Lost = self.open(entry.as_deref())? {
                        // The document changed for the worse: it ends where it was read.
                        self.end_document();
                        return Ok(());
                    }
                }
                self.xml_events = self.xml_events.wrapping_add(1);
                if self.xml_events.is_multiple_of(EVENTS_PER_ABORT_CHECK) && should_abort() {
                    return Err(interrupted());
                }
                let read = self.read_markup(should_abort);
                self.update_progress();
                match read {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
                    // Broken markup ends the document with what was read.
                    Err(error) if is_damage(error.kind()) => {
                        self.end_document();
                        Ok(())
                    }
                    Err(error) => {
                        // The reader is not to be trusted after an error: the next pull opens
                        // the document again.
                        self.reader = None;
                        Err(error)
                    }
                }
            }
        }
    }

    fn read_markup(&mut self, should_abort: &mut dyn FnMut() -> bool) -> io::Result<()> {
        let Some(reader) = self.reader.as_mut() else { return Ok(()) };
        // The content of skipped elements is discarded straight from the input, polling for a stop
        // after each long piece: the normalizer cuts long texts into pieces of 32 KiB.
        if self.skip_until_depth < self.depth {
            loop {
                let (skipped, found) = skip_text(reader.get_mut().inner_mut())?;
                self.base += skipped;
                if (skipped >= SKIP_POLL_BYTES || !found) && should_abort() {
                    return Err(interrupted());
                }
                if found {
                    break;
                }
            }
        }
        reader.get_mut().refill(MAX_EVENT_BYTES);
        let at = self.base + reader.buffer_position();
        let mut buffer = std::mem::take(&mut self.buffer);
        buffer.clear();
        let (mut text, mut reference) = (None, None);
        let mut eof = false;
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
                Xml::Eof => eof = true,
                Xml::Start(element) => self.on_start(&element, at),
                Xml::End(element) => {
                    let name = element.name();
                    let name = name.as_ref().as_bytes();
                    let table =
                        if self.inner_table_depth != NO_DEPTH { self.inner_table_depth } else { self.table_depth };
                    if name.eq_ignore_ascii_case(b"table") && table != NO_DEPTH && self.depth > table + 1 {
                        // The end of a table ends what is still open in it (cells, rows,
                        // paragraphs left unclosed), one element a step, then the table.
                        self.table_end = Some((self.depth - table - 2, is_block_tag(name)));
                        self.on_end(true, at);
                    } else {
                        self.on_end(is_block_tag(name), at);
                    }
                }
                Xml::Empty(element) => {
                    self.on_start(&element, at);
                    // The end comes in the next step, after a picture if there is one.
                    self.empty_end = Some(is_block_tag(element.name().as_ref().as_bytes()));
                }
                Xml::Text(content) => text = Some((range(content.as_bytes()), at)),
                Xml::CData(content) => text = Some((range(content.as_bytes()), at)),
                Xml::GeneralRef(name) => reference = reference_text(name.as_bytes()),
                _ => {}
            }
        });
        self.buffer = buffer;
        read?;
        if eof {
            self.end_document();
            return Ok(());
        }
        // The text is a slice of the buffer: `read_event_into` appends the event to it.
        let text = text.and_then(|((address, len), at)| {
            let start = address.checked_sub(self.buffer.as_ptr() as usize)?;
            (start + len <= self.buffer.len()).then_some((start, start + len, at))
        });
        if let Some((start, end, at)) = text {
            self.on_text(start, end, at, false);
        }
        if let Some(expanded) = reference {
            self.buffer.clear();
            self.buffer.extend_from_slice(expanded.as_bytes());
            self.on_text(0, self.buffer.len(), at, true);
        }
        Ok(())
    }

    /// Converts the waiting picture and makes its events. A request to stop before, during or after
    /// the conversion keeps it waiting.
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
        let src = &picture.src;
        // Embedded `data:` images would have to be decoded from the markup; they are skipped.
        let outcome = if src.len() >= 5 && src[..5].eq_ignore_ascii_case(b"data:") {
            Picture::Missing
        } else {
            let document = self.document_entry(self.spine).flatten().unwrap_or_default();
            let resolved = resolve(folder_of(&document), &String::from_utf8_lossy(src));
            // An archive that cannot be opened is the card's failure, not the picture's.
            let archive = current_archive(&mut self.archive, &self.path, self.zip)?;
            let mut bytes = EntryBytes { archive, name: &resolved, overlong: picture.overlong };
            match self.images.as_mut() {
                Some(images) => images.picture(resolved.as_bytes(), &mut bytes, &mut watched),
                None => Picture::Missing,
            }
        };
        // A conversion that a stop cut short may have failed for it.
        if watched() {
            return Err(interrupted());
        }
        // A failure that may pass leaves the picture for the next pull, which opens the archive
        // again in case the card failed.
        if outcome == Picture::Unavailable {
            self.archive = None;
            return Err(unavailable());
        }
        let Some(picture) = self.picture.take() else { return Ok(()) };
        let at = picture.at;
        match outcome {
            Picture::Shown(image) => {
                // The text before the picture is laid out first; the id names the picture.
                self.flush_word();
                self.mark_id(&picture.id, at);
                self.push_image(image, at);
                if self.block_words {
                    self.block_words = false;
                    self.current_box = BoxStyle::default();
                }
            }
            // A picture left out gives its id to the next visible word.
            Picture::TooSmall => self.mark_id(&picture.id, at),
            Picture::Missing | Picture::Unavailable => self.placeholder(&picture.alt, &picture.id, at),
        }
        Ok(())
    }

    fn lend(&self, ready: Ready, at: u32) -> Located<'_> {
        let event = match ready {
            Ready::Language => Event::Language(self.epub.as_deref().map_or("", |book| book.package.language.as_str())),
            Ready::Direction(direction) => Event::Direction(direction),
            Ready::BlockStart => Event::BlockStart(self.ready.block),
            Ready::BlockEnd => Event::BlockEnd,
            Ready::Run(style, glue) => Event::Run { text: &self.run, style, glue },
            Ready::SoftBreak => Event::SoftBreak,
            Ready::LineBreak => Event::LineBreak,
            Ready::SpaceBelow(bottom) => Event::SpaceBelow(bottom),
            Ready::Marker(style) => Event::Marker { text: &self.marker, style },
            Ready::Image => Event::Image(self.ready.image),
            Ready::Anchor(index) => Event::Anchor(self.wanted.get(usize::from(index)).map_or("", String::as_str)),
            Ready::Chapter => Event::Chapter(""),
            Ready::TitleStart => Event::TitleStart,
            Ready::TitleEnd => Event::TitleEnd,
            Ready::PageBreak => Event::PageBreak,
            Ready::NoteRef(spine) => {
                Event::NoteRef { spine, id: std::str::from_utf8(&self.link_target).unwrap_or_default() }
            }
            Ready::NoteStart => Event::NoteStart(std::str::from_utf8(&self.note_id).unwrap_or_default()),
            Ready::NoteEnd => Event::NoteEnd,
            Ready::LinkStart(spine) => {
                let href = std::str::from_utf8(&self.href).unwrap_or_default();
                Event::LinkStart(match spine {
                    Some(spine) => Link::Internal { spine, id: href },
                    None => Link::External(href),
                })
            }
            Ready::LinkEnd => Event::LinkEnd,
            Ready::Target => Event::Target(std::str::from_utf8(&self.target_id).unwrap_or_default()),
            Ready::TableStart => Event::TableStart,
            Ready::RowStart => Event::RowStart,
            Ready::CellStart => Event::CellStart(self.cell),
            Ready::CellEnd => Event::CellEnd,
            Ready::RowEnd => Event::RowEnd,
            Ready::TableEnd => Event::TableEnd,
        };
        // The book's language comes before its first document.
        let spine = if matches!(ready, Ready::Language) { 0 } else { self.spine_of_events() };
        Located { pos: SourcePos::new(spine, at), event }
    }

    /// The spine of the events in the queue: the document being read, or the one that just
    /// ended.
    fn spine_of_events(&self) -> u16 {
        match self.phase {
            Phase::Document => self.spine,
            // A note read ends the book in its document.
            _ if self.note_read => self.spine,
            _ => self.spine.saturating_sub(1),
        }
    }
}

/// Whether a link names a scheme (`https:`, `mailto:`): a place outside the book.
fn has_scheme(href: &[u8]) -> bool {
    let Some(colon) = href.iter().position(|byte| matches!(byte, b':' | b'/' | b'?' | b'#')) else { return false };
    href[colon] == b':'
        && href[0].is_ascii_alphabetic()
        && href[..colon].iter().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

/// The id of a note, if `id` can be one: text of at most [`MAX_ID_BYTES`], not empty.
fn note_id(id: &[u8]) -> Option<Vec<u8>> {
    crate::html::decoded_id(id, MAX_ID_BYTES)
}

/// True for the elements of the text that an id of a note can be on: the number in front of
/// the note (`<a id="n1">1</a>`, a `span`, a `sup`), not the element around it.
fn is_phrasing(name: &[u8]) -> bool {
    matches!(
        name,
        b"a" | b"span"
            | b"sup"
            | b"sub"
            | b"b"
            | b"i"
            | b"em"
            | b"strong"
            | b"small"
            | b"cite"
            | b"code"
            | b"u"
            | b"br"
    )
}

/// True for a word that marks a note by itself: digits, or marks such as `*` and `†`, in
/// brackets or not (`12`, `[3]`, `(*)`).
fn is_note_mark(word: &[u8]) -> bool {
    if word.len() > MAX_NOTE_MARK_BYTES {
        return false;
    }
    let Ok(word) = std::str::from_utf8(word) else { return false };
    let inner = word.trim_matches(|c| matches!(c, '[' | ']' | '(' | ')' | '{' | '}'));
    !inner.is_empty()
        && (inner.bytes().all(|byte| byte.is_ascii_digit())
            || inner.chars().all(|c| matches!(c, '*' | '\u{2020}' | '\u{2021}' | '\u{00A7}' | '\u{00B6}' | '#')))
}

/// The archive at `path` that `kept` holds, opened again if it was dropped or its file changed
/// since.
fn current_archive<'a>(kept: &'a mut Option<ZipArchive>, path: &Path, zip: ZipLimits) -> io::Result<&'a ZipArchive> {
    if kept.as_ref().is_some_and(|archive| !archive.is_current()) {
        *kept = None;
    }
    match *kept {
        Some(ref archive) => Ok(archive),
        None => Ok(kept.insert(ZipArchive::open_with(path, zip)?)),
    }
}

/// The bytes of a picture of an EPUB book: an entry of its archive, read only when the image
/// sink needs them.
struct EntryBytes<'a> {
    archive: &'a ZipArchive,
    name: &'a str,
    /// The picture's path was longer than any entry's: it is broken.
    overlong: bool,
}

impl PictureBytes for EntryBytes<'_> {
    fn write_to(
        &mut self,
        out: &mut dyn FnMut(&[u8]) -> io::Result<()>,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> io::Result<()> {
        let broken = || io::Error::from(io::ErrorKind::InvalidData);
        if self.overlong {
            return Err(broken());
        }
        // An unknown compression method or a damaged entry will not read any better next time.
        let failure = |error: io::Error| if is_damage(error.kind()) { broken() } else { io::Error::from(error.kind()) };
        // A lookup that fails is not the picture's fault (as for a document): the picture is
        // tried again, with the archive opened again.
        let lookup = |error: io::Error| if is_damage(error.kind()) { unavailable() } else { error };
        let Some(entry) = find_entry(self.archive, self.name).map_err(lookup)? else { return Err(broken()) };
        if entry.uncompressed_size > MAX_IMAGE_FILE_BYTES {
            return Err(broken());
        }
        let mut input = self.archive.read(&entry).map_err(failure)?;
        let mut buffer = vec![0; COPY_CHUNK];
        loop {
            if should_abort() {
                return Err(interrupted());
            }
            let count = input.read(&mut buffer).map_err(failure)?;
            if count == 0 {
                return Ok(());
            }
            out(&buffer[..count])?;
        }
    }
}

impl crate::BookEvents for HtmlSource {
    fn set_em(&mut self, em: u16, page_width: u16) {
        HtmlSource::set_em(self, em, page_width);
    }

    fn set_css_rules(&mut self, rules: CssRules) {
        HtmlSource::set_css_rules(self, rules);
    }

    fn chapters(&self) -> crate::Chapters<'_> {
        if self.is_epub { crate::Chapters::Toc(self.book()) } else { crate::Chapters::Events }
    }

    fn is_broken(&self) -> bool {
        self.broken
    }
}

impl EventSource for HtmlSource {
    fn next_event(&mut self) -> io::Result<Option<Located<'_>>> {
        self.next_event_or_abort(&mut || false)
    }

    fn next_event_or_abort(&mut self, should_abort: &mut dyn FnMut() -> bool) -> io::Result<Option<Located<'_>>> {
        if self.broken {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        loop {
            if let Some((ready, at)) = self.ready.pop() {
                return Ok(Some(self.lend(ready, at)));
            }
            if self.phase == Phase::Done {
                // The last word is pulled: its buffers are given back.
                (self.word, self.run, self.marker) = (Vec::new(), Vec::new(), Vec::new());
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
            None => self.buffer = Vec::new(),
            Some(_) => self.buffer.shrink_to_fit(),
        }
        if self.ready.is_empty() {
            (self.run, self.marker) = (Vec::new(), Vec::new());
        }
        if self.word.is_empty() {
            self.word = Vec::new();
        }
    }

    fn progress(&self) -> Progress {
        let total = self.epub.as_deref().map_or(self.size, EpubBook::total_size);
        Progress { done: self.consumed_before + self.consumed, total }
    }

    /// An EPUB book starts at any document: each starts afresh, in a block of its own, with the
    /// direction left to right, and the book's language comes first as always. An HTML file is
    /// one document. Only before the first pull.
    /// The note is the element of the document `note.spine` with the id, whatever its kind; an
    /// element of the text (`a`, `span`, `sup`: a number in front of the text of the note) starts
    /// a note that runs to the end of the block around it. `at` is not needed: the document is read from its
    /// start. Only with notes on ([`CssRules::notes`]), once, before the first pull.
    fn select_note(&mut self, note: NoteId, _at: Option<u32>) -> io::Result<()> {
        let started =
            if self.is_epub { self.phase != Phase::Package } else { self.phase != Phase::Next || self.started };
        if !self.css_rules.notes || self.select.is_some() || started || !self.ready.is_empty() {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        self.seek_part(note.spine)?;
        self.select = Some(note.id);
        Ok(())
    }

    fn seek_part(&mut self, spine: u16) -> io::Result<()> {
        if spine == 0 {
            return Ok(());
        }
        if !self.is_epub || self.phase != Phase::Package || !self.ready.is_empty() {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        self.first_spine = spine;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use paperust_doc::ImageHandle;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paperust-html-source-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An event as text, with its position.
    fn show(located: &Located) -> String {
        let shown = match located.event {
            Event::Language(tag) => format!("lang {tag}"),
            Event::Direction(direction) => format!("{direction:?}"),
            Event::BlockStart(block) => {
                let insets = block.insets;
                let insets = if insets == Insets::ZERO {
                    String::new()
                } else {
                    format!(" {} {} {} {}", insets.top, insets.right, insets.bottom, insets.left)
                };
                let indent = block.indent.map_or(String::new(), |indent| format!(" indent {indent}"));
                let page = if block.break_before { " page" } else { "" };
                let size = block.size.map_or(String::new(), |size| format!(" size {size}"));
                let line_height = block.line_height.map_or(String::new(), |height| format!(" lh {height}"));
                format!("<{:?} {:?}{insets}{indent}{page}{size}{line_height}>", block.role, block.align)
            }
            Event::Run { text, style, glue } => {
                let marks = match (style.bold, style.italic) {
                    (true, true) => "***",
                    (true, false) => "**",
                    (false, true) => "*",
                    (false, false) => "",
                };
                let size = if style.size == 100 { String::new() } else { format!("@{}", style.size) };
                let caps = match (style.small_caps, style.baseline) {
                    (true, _) => "^",
                    (false, Baseline::Super) => "/sup",
                    (false, Baseline::Sub) => "/sub",
                    (false, Baseline::Normal) => "",
                };
                let text = String::from_utf8_lossy(text);
                format!("{}{marks}{text}{marks}{size}{caps}", if glue { "+" } else { "" })
            }
            Event::Marker { text, .. } => format!("marker {}", String::from_utf8_lossy(text)),
            Event::Image(image) => format!("image {:x} {}x{}", image.handle.0, image.width, image.height),
            Event::BlockEnd => "</>".to_string(),
            Event::SoftBreak => "~".to_string(),
            other => format!("{other:?}"),
        };
        if located.pos.spine == 0 {
            format!("{}:{shown}", located.pos.byte)
        } else {
            format!("{}.{}:{shown}", located.pos.spine, located.pos.byte)
        }
    }

    /// The events of `source` to its end, pausing after every `pause_every` of them, with the
    /// checks every pull must pass: positions go forward, runs fit.
    fn drain(source: &mut HtmlSource, pause_every: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut last = SourcePos::new(0, 0);
        while let Some(located) = source.next_event().unwrap() {
            assert!(located.pos >= last, "{:?} after {last:?}", located.pos);
            last = located.pos;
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

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn html_source(path: &Path) -> HtmlSource {
        let mut source = HtmlSource::html(path, None).with_header_sections();
        source.set_em(20, 400);
        source
    }

    fn events(name: &str, html: &str, pause_every: usize) -> Vec<String> {
        let dir = scratch(name);
        let mut source = html_source(&write(&dir, "doc.html", html.as_bytes()));
        let out = drain(&mut source, pause_every);
        assert_eq!(source.progress(), Progress { done: html.len() as u64, total: html.len() as u64 });
        std::fs::remove_dir_all(&dir).unwrap();
        out
    }

    /// Pulls events until one ends with `until`.
    fn pull_until(source: &mut HtmlSource, until: &str) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(located) = source.next_event().unwrap() {
            out.push(show(&located));
            if out.last().is_some_and(|shown| shown.ends_with(until)) {
                break;
            }
        }
        out
    }

    const DOC: &str = "<html><head><title>t</title></head><body><h1>One <i>two</i></h1>\
        <p style=\"margin-left:1em\">a&amp;b <b>c</b>d</p>text<br/>after\
        <ul><li>x</li></ul><pre>p  q\nr</pre><table><tr><td>t</td></tr></table>\
        <img src=\"x.png\" alt=\"alt\"/><p dir=\"rtl\">r</p><p>l</p></body></html>";

    #[test]
    fn events_and_positions() {
        let expected = [
            // The document starts in a block; the heading is a chapter, named by its words.
            "0:<Paragraph Default>",
            "41:<Heading(1) Center>",
            "45:Chapter(\"\")",
            "45:TitleStart",
            "45:**One**",
            // Soft breaks after a word that white space ends and at the end of each text, where
            // the paginator may lay out a long block; a word goes on across markup.
            "48:~",
            "49:~",
            "52:~",
            "52:***two***",
            "59:~",
            "59:TitleEnd",
            // Insets of CSS, in pixels of the em given.
            "64:<Paragraph Default 0 0 0 20>",
            // A reference is placed at its word.
            "91:~",
            "91:~",
            "91:a&b",
            "98:~",
            "99:~",
            "102:~",
            "102:**c**",
            "107:~",
            "107:+d",
            "108:~",
            // Text after a paragraph joins it; a line break goes on in a block of the same style.
            "112:~",
            "112:text",
            "116:LineBreak",
            "116:<Paragraph Default>",
            "121:~",
            "121:after",
            "130:<ListItem Default>",
            "130:marker •",
            "134:~",
            "134:x",
            "135:~",
            // Spaces of `pre` are kept as no-break spaces, its new lines are line breaks.
            "145:<Preformatted Left>",
            "150:p",
            "151:~",
            "153:\u{a0}q",
            "154:LineBreak",
            "154:<Preformatted Left>",
            "155:~",
            "155:r",
            "156:~",
            // A table is its rows of cells; it ends the block before it.
            "169:TableStart",
            "169:RowStart",
            "173:CellStart(Cell { colspan: 1, rowspan: 1, header: false })",
            "177:~",
            "177:t",
            "178:CellEnd",
            "183:RowEnd",
            "188:TableEnd",
            // Without an image sink a picture is its placeholder.
            "196:<Paragraph Center>",
            "196:marker [Image: alt]",
            // The direction of a block comes right after its start.
            "224:<Paragraph Default>",
            "224:Rtl",
            "237:~",
            "237:r",
            "238:~",
            "242:<Paragraph Default>",
            "242:Auto",
            "245:~",
            "245:l",
            "246:~",
            // One document: no page break after it.
            "264:</>",
        ];
        assert_eq!(events("events", DOC, usize::MAX), expected);
        // Pausing after every event changes nothing.
        assert_eq!(events("paused", DOC, 1), expected);
    }

    #[test]
    fn long_words_are_cut_at_character_boundaries() {
        let doc = format!("<p>{}x {}</p>", "ж".repeat(150), "y".repeat(450));
        let events = events("cut", &doc, 3);
        let words: Vec<&String> =
            events.iter().filter(|event| !event.ends_with('~') && !event.ends_with('>')).collect();
        // A word is cut once it has 200 bytes; a cut moves the last whole character of more than
        // one byte to the next part too, as the filler before the events did.
        assert_eq!(*words[0], format!("3:{}", "ж".repeat(99)));
        assert_eq!(*words[1], format!("201:{}x", "ж".repeat(51)));
        assert_eq!(*words[2], format!("305:{}", "y".repeat(200)));
        assert_eq!(*words[3], format!("505:{}", "y".repeat(200)));
        assert_eq!(*words[4], format!("705:{}", "y".repeat(50)));
    }

    /// A folder at the document's path: it opens, but cannot be read.
    fn unreadable(path: &Path) {
        std::fs::remove_file(path).unwrap();
        std::fs::create_dir(path).unwrap();
    }

    #[test]
    fn a_read_error_leaves_the_source_where_it_was() {
        let expected = events("unbroken", DOC, usize::MAX);
        let dir = scratch("unreadable");
        let path = write(&dir, "doc.html", DOC.as_bytes());
        let mut source = html_source(&path);
        let mut got = Vec::new();
        // Before the first byte is read, in the middle of a text, after markup and in `pre`.
        for until in ["", "59:TitleEnd", "91:a&b", "130:marker •", "153:\u{a0}q"] {
            if !until.is_empty() {
                got.extend(pull_until(&mut source, until));
            }
            source.pause();
            unreadable(&path);
            // The open document reads on: an error comes only once it is opened again, after the
            // events that wait.
            source.reader = None;
            let mut errors = 0;
            while errors < 2 {
                match source.next_event() {
                    Ok(Some(located)) => got.push(show(&located)),
                    Ok(None) => panic!("{until}: the end"),
                    Err(_) => errors += 1,
                }
            }
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, DOC).unwrap();
        }
        got.extend(drain(&mut source, usize::MAX));
        assert_eq!(got, expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_document_that_got_shorter_ends_where_it_was_read() {
        let dir = scratch("shorter");
        let path = write(&dir, "doc.html", DOC.as_bytes());
        let mut source = html_source(&path);
        let mut got = pull_until(&mut source, "130:marker •");
        source.pause();
        std::fs::write(&path, &DOC[..100]).unwrap();
        source.reader = None;
        got.extend(drain(&mut source, usize::MAX));
        assert_eq!(got.last().map(String::as_str), Some("134:</>"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_markup_ends_the_document() {
        let got = events("broken", "<p>one two</p><p a=\"b>x</p>", usize::MAX);
        assert_eq!(
            got,
            [
                "0:<Paragraph Default>",
                "0:<Paragraph Default>",
                "3:one",
                "6:~",
                "7:~",
                "7:two",
                "10:~",
                "14:<Paragraph Default>",
                "32:</>"
            ]
        );
    }

    #[test]
    fn skipped_markup_is_stopped_as_often_as_it_is_read() {
        // Thousands of elements in the head, and four megabytes of hidden text.
        let doc = format!(
            "<html><head>{}</head><body><p hidden=\"\">{}</p><p>last</p></body></html>",
            "<a>b</a>".repeat(5_000),
            "QUJD".repeat(1 << 20)
        );
        let dir = scratch("skipped");
        let path = write(&dir, "doc.html", doc.as_bytes());
        let expected = drain(&mut html_source(&path), usize::MAX);
        let mut source = html_source(&path);
        let (mut polls, mut stops) = (0u32, 0);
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
        // The hidden text is skipped in pieces of 32 KiB, each followed by a poll.
        assert!(polls >= (4 << 20) / (32 << 10), "{polls} polls");
        assert!(stops > 0);
        assert_eq!(got, expected);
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
                ("OPS/tiny.png", Ok(())) => Picture::TooSmall,
                (_, Ok(())) => Picture::Shown(Image { handle: ImageHandle(data.len() as u64), width: 10, height: 20 }),
                (_, Err(_)) => Picture::Missing,
            }
        }

        fn start_part(&mut self) {
            self.log.lock().unwrap().push("part".into());
        }
    }

    /// An EPUB book of the documents `OPS/<name>.xhtml` and the pictures `OPS/pic.png` (six bytes)
    /// and `OPS/tiny.png`, with a table of contents of `toc`. Documents named `gone` are in the
    /// spine only.
    fn epub(dir: &Path, docs: &[(&str, &str)], toc: &[&str]) -> PathBuf {
        let manifest: String = docs
            .iter()
            .map(|(name, _)| {
                format!("<item id=\"{name}\" href=\"{name}.xhtml\" media-type=\"application/xhtml+xml\"/>")
            })
            .collect();
        let spine: String = docs.iter().map(|(name, _)| format!("<itemref idref=\"{name}\"/>")).collect();
        let opf = format!(
            "<package><metadata><dc:language>de</dc:language></metadata><manifest>{manifest}\
             <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\
             </manifest><spine>{spine}</spine></package>"
        );
        let nav: String = toc.iter().map(|href| format!("<li><a href=\"{href}\">t</a></li>")).collect();
        let nav = format!("<html><body><nav epub:type=\"toc\"><ol>{nav}</ol></nav></body></html>");
        let container = r#"<container><rootfiles><rootfile full-path="OPS/content.opf"/></rootfiles></container>"#;
        let mut entries: Vec<(String, Vec<u8>)> = vec![
            ("META-INF/container.xml".into(), container.into()),
            ("OPS/content.opf".into(), opf.into()),
            ("OPS/nav.xhtml".into(), nav.into()),
            ("OPS/pic.png".into(), b"ABCDEF".to_vec()),
            ("OPS/tiny.png".into(), b"ABC".to_vec()),
        ];
        for (name, text) in docs.iter().filter(|(name, _)| *name != "gone") {
            entries.push((format!("OPS/{name}.xhtml"), text.as_bytes().to_vec()));
        }
        let entries: Vec<(&str, &[u8], bool)> =
            entries.iter().map(|(name, data)| (name.as_str(), data.as_slice(), true)).collect();
        write(dir, "book.epub", &crate::zip::tests::build_zip(&entries))
    }

    /// The events of one document of an EPUB book with the style sheet `css`, read by `rules`,
    /// without soft breaks.
    fn styled(name: &str, css: &str, body: &str, rules: CssRules) -> Vec<String> {
        let dir = scratch(name);
        let opf = "<package><manifest><item id=\"d\" href=\"d.xhtml\" media-type=\"application/xhtml+xml\"/>\
                   <item id=\"s\" href=\"s.css\" media-type=\"text/css\"/></manifest><spine><itemref idref=\"d\"/>\
                   </spine></package>";
        let container = r#"<container><rootfiles><rootfile full-path="OPS/content.opf"/></rootfiles></container>"#;
        let doc = format!("<html><head><title>t</title></head><body>{body}</body></html>");
        let entries: [(&str, &[u8], bool); 4] = [
            ("META-INF/container.xml", container.as_bytes(), true),
            ("OPS/content.opf", opf.as_bytes(), true),
            ("OPS/s.css", css.as_bytes(), true),
            ("OPS/d.xhtml", doc.as_bytes(), true),
        ];
        let path = write(&dir, "book.epub", &crate::zip::tests::build_zip(&entries));
        let mut source = HtmlSource::epub(&path);
        source.set_em(20, 400);
        source.set_css_rules(rules);
        let out = drain(&mut source, 5).into_iter().filter(|shown| !shown.ends_with(":~")).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        out
    }

    /// The events without their positions, the language and the start and end of the document.
    fn bare(events: &[String]) -> Vec<&str> {
        let shown = events.iter().map(|event| event.split_once(':').map_or(event.as_str(), |(_, shown)| shown));
        shown.filter(|shown| !shown.starts_with("lang") && !matches!(*shown, "</>" | "<Paragraph Default>")).collect()
    }

    /// The events of a table, shown short: `<T>`, `<R>`, `<C>` (`<H>` a header, with its spans),
    /// and their ends.
    fn tabled(name: &str, body: &str, rules: CssRules) -> Vec<String> {
        let events = styled(name, "", body, rules);
        bare(&events)
            .into_iter()
            .map(|shown| match shown {
                "TableStart" => "<T>".to_string(),
                "TableEnd" => "</T>".to_string(),
                "RowStart" => "<R>".to_string(),
                "RowEnd" => "</R>".to_string(),
                "CellEnd" => "</C>".to_string(),
                "LineBreak" => "|".to_string(),
                cell if cell.starts_with("CellStart") => {
                    let header = cell.contains("header: true");
                    let span = |key: &str| {
                        let at = cell.find(key).unwrap() + key.len();
                        cell[at..].split(|c: char| !c.is_ascii_digit()).next().unwrap().to_string()
                    };
                    let (colspan, rowspan) = (span("colspan: "), span("rowspan: "));
                    let spans = if (colspan.as_str(), rowspan.as_str()) == ("1", "1") {
                        String::new()
                    } else {
                        format!(" {colspan}x{rowspan}")
                    };
                    format!("<{}{spans}>", if header { "H" } else { "C" })
                }
                other => other.to_string(),
            })
            .filter(|shown| shown != "~")
            .collect()
    }

    #[test]
    fn tables_are_rows_of_cells() {
        let body = "<p>before</p><table id=\"t\"><caption>The <b>caption</b></caption>\
                    <thead><tr><th>Name</th><th colspan=\"2\">Size</th></tr></thead>\
                    <tbody><tr><td rowspan=\"2\">a</td><td><p>one</p><p>two<br/>three</p></td><td>x</td></tr>\
                    <tr><td>b <img src=\"p.png\" alt=\"pic\"/></td>\
                    <td><table><tr><td>in</td><td>ner</td></tr><tr><td>rows</td></tr></table>end</td></tr></tbody>\
                    </table>after";
        let rules = CssRules::VERSION_6;
        assert_eq!(
            tabled("tables-1", body, rules),
            [
                "before",
                "Target(\"t\")",
                "<Paragraph Center>",
                "The",
                "**caption**",
                "<T>",
                "<R>",
                "<H>",
                "**Name**",
                "</C>",
                "<H 2x1>",
                "**Size**",
                "</C>",
                "</R>",
                "<R>",
                "<C 1x2>",
                "a",
                "</C>",
                "<C>",
                "one",
                "|",
                "two",
                "|",
                "three",
                "</C>",
                "<C>",
                "x",
                "</C>",
                "</R>",
                "<R>",
                "<C>",
                "b",
                "|",
                "marker [Image: pic]",
                "</C>",
                "<C>",
                "in",
                "ner",
                "|",
                "rows",
                "|",
                "end",
                "</C>",
                "</R>",
                "</T>",
                "after",
            ]
        );
        // Off, the events of version 5.
        let old = tabled("tables-2", body, CssRules::VERSION_5);
        assert!(old.contains(&"marker [Table omitted]".to_string()), "{old:?}");
        assert!(!old.iter().any(|shown| shown.starts_with('<') && shown.len() <= 4 && shown != "</>"));
    }

    #[test]
    fn notes_links_and_headings_in_cells() {
        let body = "<table><tr><td><h2>Head</h2><a href=\"#n1\" epub:type=\"noteref\">1</a></td>\
                    <td><a href=\"#x\">go</a> on</td></tr><tr>stray<td>c</td></tr></table>\
                    <aside epub:type=\"footnote\" id=\"n1\">note</aside><p id=\"x\">x</p>";
        let shown = tabled("tables-3", body, CssRules::VERSION_6);
        assert_eq!(
            shown,
            [
                "<T>",
                "<R>",
                "<C>",
                "**Head**",
                "1",
                "NoteRef { spine: 0, id: \"n1\" }",
                "</C>",
                "<C>",
                "LinkStart(Internal { spine: 0, id: \"x\" })",
                "go",
                "LinkEnd",
                "on",
                "</C>",
                "</R>",
                "<R>",
                "stray",
                "<C>",
                "c",
                "</C>",
                "</R>",
                "</T>",
                "NoteStart(\"n1\")",
                "NoteEnd",
                "Target(\"x\")",
                "x",
            ]
        );
    }

    #[test]
    fn the_end_of_a_table_inside_a_heading_starts_one_block() {
        // Found by fuzzing: the end of the heading ends the inner table, which starts a block,
        // and the heading's end started another in the same step.
        let shown = tabled("tables-8", "<table><h1><table></h1>", CssRules::VERSION_6);
        assert_eq!(shown, ["<Heading(1) Center>", "<Heading(1) Center>", "<Heading(1) Center>"]);
    }

    #[test]
    fn the_end_of_a_table_ends_what_is_open_in_it() {
        let shown = tabled("tables-6", "<table><tr><td><p>a<td>b</table><p>after</p>", CssRules::VERSION_6);
        assert_eq!(shown, ["<T>", "<R>", "<C>", "a", "</C>", "<C>", "b", "</C>", "</R>", "</T>", "after"]);
        // An inner table ended so goes back to the cell of the outer one.
        let body = "<table><tr><td>x<table><tr><td>in</table>y</td><td>z</td></tr></table>";
        let shown = tabled("tables-7", body, CssRules::VERSION_6);
        assert_eq!(shown, ["<T>", "<R>", "<C>", "x", "|", "in", "|", "y", "</C>", "<C>", "z", "</C>", "</R>", "</T>"]);
    }

    #[test]
    fn a_table_cut_short_ends_with_its_document() {
        let shown = tabled("tables-4", "<table><tr><td>a</td><td>b", CssRules::VERSION_6);
        assert_eq!(shown, ["<T>", "<R>", "<C>", "a", "</C>", "<C>", "b", "</C>", "</R>", "</T>"]);
        // A table without rows has no events; spans are numbers, at least one.
        let shown = tabled(
            "tables-5",
            "<table><caption>c</caption></table><table><tr><td colspan=\"x\" rowspan=\"99999\">d</td></tr></table>",
            CssRules::VERSION_6,
        );
        assert_eq!(shown, ["<Paragraph Center>", "c", "<T>", "<R>", "<C 1x1000>", "d", "</C>", "</R>", "</T>"]);
    }

    #[test]
    fn style_sheets_select_by_specificity_ancestors_and_ids() {
        let css = "div.poem p { text-align: center } ol > li { font-style: italic } #x.a { text-align: right }
                   p.a { text-align: left } .a { text-align: justify } P { font-weight: bold }
                   p.z { text-align: right !important }";
        let body = "<div class=\"poem\"><blockquote><p>in</p></blockquote></div><p>out</p><ol><li>i</li>\
                    <li><p>p</p></li></ol><p class=\"a\" id=\"x\">id</p><p class=\"a\">class</p>\
                    <p class=\"z\" style=\"text-align: left\">z</p>";
        let events = styled("cascade", css, body, CssRules::CURRENT);
        assert_eq!(
            bare(&events),
            [
                "<Quote Default>",
                "<Paragraph Center>",
                "**in**",
                "**out**",
                "<ListItem Default>",
                "marker 1.",
                "*i*",
                "<ListItem Default>",
                "marker 2.",
                // A grandchild of the list is not a child, but inherits the italic of its item.
                "***p***",
                "<Paragraph Right>",
                "Target(\"x\")",
                "**id**",
                "<Paragraph Left>",
                "**class**",
                "<Paragraph Right>",
                "**z**",
            ]
        );
        // Version 1 knew a tag, a class or both, as written, and no `!important`.
        let events = styled("cascade-1", css, body, CssRules::NONE);
        let shown = bare(&events);
        assert_eq!(shown[1], "in", "no descendants: {shown:?}");
        assert!(shown.contains(&"in") && shown.contains(&"i"), "no child combinator, tags as written");
        assert_eq!(shown[shown.len() - 2], "<Paragraph Left>", "the style attribute last");
    }

    #[test]
    fn text_indent_page_breaks_white_space_and_display() {
        let css = "body { text-indent: 2em } h2 { page-break-before: always } .end { break-after: page }
                   .flat { text-indent: -1em } .poem { white-space: pre-line } .keep { white-space: pre-wrap }
                   .nb { white-space: nowrap } span.block { display: block } p.inline { display: inline }
                   .gone { display: none } pre { white-space: normal }";
        let body = "<h2>Head</h2><p>a<br/>b</p><div class=\"end\"><p class=\"flat\">c</p></div>tail\
                    <p class=\"poem\">\n x  y\n z</p><div class=\"keep\">k  l\nm</div>\
                    <p>n <span class=\"nb\">o p  q</span> r</p><p>s <span class=\"block\">t</span></p>\
                    <p class=\"inline\">u</p> v<p class=\"gone\">w</p><pre>pre  kept\nline</pre>";
        let events = styled("properties", css, body, CssRules::CURRENT);
        assert_eq!(
            bare(&events),
            [
                // A heading that starts a page; text-indent is inherited, capped at two line heights.
                "<Heading(2) Center indent 40 page>",
                "**Head**",
                "<Paragraph Default indent 40>",
                "a",
                // The line after `<br>` is no first line.
                "LineBreak",
                "<Paragraph Default indent 0>",
                "b",
                "<Paragraph Default indent 40>",
                // A hanging indent is none.
                "<Paragraph Default indent 0>",
                "c",
                // What follows a block that breaks after it starts a page.
                "<Paragraph Default indent 40 page>",
                "tail",
                // `pre-line`: line breaks kept, spaces collapsed, no indent after the first line.
                "<Paragraph Default indent 40>",
                "<Paragraph Default indent 40>",
                "x",
                "y",
                "LineBreak",
                "<Paragraph Default indent 0>",
                "z",
                // `pre-wrap` keeps spaces as no-break spaces, as `<pre>` does.
                "<Paragraph Default indent 40>",
                "k",
                "\u{a0}l",
                "LineBreak",
                "<Paragraph Default indent 0>",
                "m",
                "<Paragraph Default indent 40>",
                "n",
                // `nowrap` joins words with no-break spaces.
                "o\u{a0}p\u{a0}q",
                "r",
                "<Paragraph Default indent 40>",
                "s",
                "<Paragraph Default indent 40>",
                "t",
                // An inline paragraph starts no block; a hidden one shows nothing.
                "u",
                "v",
                // `<pre>` stays itself; its second line is no first line either.
                "<Preformatted Left indent 40>",
                "pre",
                "\u{a0}kept",
                "LineBreak",
                "<Preformatted Left indent 0>",
                "line",
            ]
        );
        // Version 1 read none of these.
        let events = styled("properties-1", css, body, CssRules::NONE);
        let shown = bare(&events);
        assert!(shown.iter().all(|shown| !shown.contains("indent") && !shown.contains("page")), "{shown:?}");
        assert!(shown.contains(&"o") && !shown.contains(&"w"), "no nowrap; `display: none` hid already");
    }

    #[test]
    fn font_sizes_line_heights_and_small_capitals() {
        let css = "div.airy { line-height: 1.5 } .big { font-size: 1.5em } h1 { font-size: 1em } \
                   h3.own { font-size: 2em } .px { font-size: 12px } .k { font-size: x-large } \
                   .huge { font-size: 900% } .caps { font-variant: small-caps } .tight { line-height: normal } \
                   .rem { font-size: 0.75rem } .pt { line-height: 24px } .drop { font-size: 2em }";
        let body = "<div class=\"airy\"><p>plain <small>small</small> <big>big</big> te<sup>2</sup> H<sub>2</sub>O</p>\
                    <div class=\"big\"><p>large <span class=\"rem\">rem</span></p><h2>sub</h2></div>\
                    <h1>one</h1><h2>two <span class=\"big\">x</span></h2><h3 class=\"own\">three</h3></div>\
                    <p class=\"px\">px <span class=\"k\">k</span></p><p class=\"huge\">huge</p>\
                    <p class=\"tight\"><span class=\"caps\">Small Caps</span> and</p><p class=\"pt\">pt<br/>next</p>\
                    <p><span class=\"drop\">T</span>he <span class=\"caps\">Mc</span>Coy, <b>bold</b>er</p>";
        let all = CssRules::VERSION_3;
        let events = styled("sizes", css, body, all);
        assert_eq!(
            bare(&events),
            [
                // The `div` and the `p` in it.
                "<Paragraph Default lh 150>",
                "<Paragraph Default lh 150>",
                "plain",
                // `small`, `sub` and `sup` smaller and `big` larger by default; `sup` raised and
                // `sub` lowered; a part of a word cut by markup goes on with `glue` (`+`).
                "small@83",
                "big@120",
                "te",
                "+2@83/sup",
                "H",
                "+2@83/sub",
                "+O",
                // 1.5em of the body text (the `div`, restyled by the `p`), and 0.75rem in it: half
                // its size. The line height, a number, goes on as a factor.
                "<Paragraph Default size 150 lh 150>",
                "<Paragraph Default size 150 lh 150>",
                "large",
                "rem@50",
                // A heading takes the size of its level unless it has one of its own, even the
                // body text's; a run in it is relative to what it inherits.
                "<Heading(2) Center lh 150>",
                "**sub**",
                "<Heading(1) Center size 100 lh 150>",
                "**one**",
                "<Heading(2) Center lh 150>",
                "**two**",
                "**x**@150",
                "<Heading(3) Center size 200 lh 150>",
                "**three**",
                // 12px is 75 % of 16px; x-large is absolute; 900 % is three times at most.
                "<Paragraph Default size 75>",
                "px",
                "k@200",
                "<Paragraph Default size 300>",
                "huge",
                // Small capitals; `normal` is the font's line height (a block of the reader's
                // style, which `bare` leaves out).
                "Small^",
                "Caps^",
                "and",
                // 24px is 150 % of 16px; the line after a line break is of the same block.
                "<Paragraph Default lh 150>",
                "pt",
                "LineBreak",
                "<Paragraph Default lh 150>",
                "next",
                // A large first letter, small capitals for part of a word and a bold part go on
                // the rest of their words.
                "T@200",
                "+he",
                "Mc^",
                "+Coy,",
                "**bold**",
                "+er",
            ]
        );
        // Each part alone; none of them in version 2.
        let only = |rules: CssRules| bare(&styled("sizes-alone", css, body, rules)).join(" ");
        let sizes = only(CssRules { font_size: true, ..CssRules::VERSION_2 });
        assert!(sizes.contains("size 150") && !sizes.contains("lh") && !sizes.contains('^'), "{sizes}");
        assert!(sizes.contains("2@83/sup") && !sizes.contains('+'), "{sizes}");
        let heights = only(CssRules { line_height: true, ..CssRules::VERSION_2 });
        assert!(heights.contains("lh 150") && !heights.contains("size") && !heights.contains('@'), "{heights}");
        let caps = only(CssRules { small_caps: true, ..CssRules::VERSION_2 });
        assert!(caps.contains("Small^") && !caps.contains("size") && !caps.contains("lh"), "{caps}");
        let glue = only(CssRules { glue: true, ..CssRules::VERSION_2 });
        // Without the sizes, the first letter is no change of style: one word.
        assert!(glue.contains("The") && glue.contains("+er") && !glue.contains('@'), "{glue}");
        let none = only(CssRules::VERSION_2);
        assert!(!none.contains("size") && !none.contains("lh") && !none.contains('^') && !none.contains('@'), "{none}");
        assert!(!none.contains('+'), "{none}");
    }

    /// The sizes and line heights of `html` and `body` leave the body text at the reader's size
    /// and its lines at the reader's spacing; `rem` is of the size of `html`. A line height
    /// given as a length goes on as the length it computes to, a number as a factor.
    #[test]
    fn the_root_sizes_and_inherited_line_heights() {
        let sized = |css: &str, body: &str| -> Vec<String> {
            bare(&styled("root", css, body, CssRules::VERSION_3)).into_iter().map(str::to_string).collect()
        };
        let text = "<p>text <span class=\"s\">small</span></p>";
        let css = "body { font-size: 0.9em; line-height: 2 } .s { font-size: 0.8em }";
        assert_eq!(sized(css, text), ["text", "small@80"]);
        let css = "html { font-size: 62.5%; line-height: 30px } p { font-size: 1.6rem } .s { font-size: 1.2rem }";
        assert_eq!(sized(css, text), ["text", "small@75"]);
        let css =
            "div { line-height: 24px } .b { font-size: 2em } div.f { line-height: 1.5 } div.p { line-height: 150% }";
        let body = "<div><p>a</p><p class=\"b\">b</p></div><div class=\"f\"><p class=\"b\">c</p></div>\
                    <div class=\"p\"><p class=\"b\">d</p></div>";
        assert_eq!(
            sized(css, body),
            [
                // 24px: 150 % of the body text, half of that of text twice as large (each `div`
                // a block, then its `p`).
                "<Paragraph Default lh 150>",
                "<Paragraph Default lh 150>",
                "a",
                "<Paragraph Default size 200 lh 75>",
                "b",
                // A factor stays a factor; a percentage is the length it computes to.
                "<Paragraph Default lh 150>",
                "<Paragraph Default size 200 lh 150>",
                "c",
                "<Paragraph Default lh 150>",
                "<Paragraph Default size 200 lh 75>",
                "d",
            ]
        );
    }

    #[test]
    fn css_edge_cases() {
        let css = ".nb { white-space: nowrap } .c { text-align: center; text-indent: 3em } .sub { display: block }
                   .end { break-after: page }";
        let body = "<p class=\"nb\">a b <b>c</b> d</p><div class=\"c\"></div>tail\
                    <h1>Title <span class=\"sub\">sub</span> end</h1><p>x</p><div class=\"end\">last</div>";
        let edges = styled("edges", css, body, CssRules::CURRENT);
        let shown: Vec<&str> =
            edges.iter().map(|event| event.split_once(':').map_or(event.as_str(), |(_, shown)| shown)).collect();
        assert_eq!(
            shown,
            [
                "lang ",
                "<Paragraph Default>",
                "<Paragraph Default>",
                // `nowrap` keeps its no-break spaces where the emphasis changes.
                "a\u{a0}b\u{a0}",
                "**c\u{a0}**",
                "d",
                // An empty block takes the reader's alignment again, and the indent around it.
                "<Paragraph Center indent 40>",
                "<Paragraph Default>",
                "tail",
                // A block inside a heading is a block of its own, of the heading's alignment
                // (in an EPUB book the table of contents names the chapters).
                "<Heading(1) Center>",
                "**Title**",
                "<Paragraph Center>",
                "**sub**",
                "**end**",
                "<Paragraph Default>",
                "x",
                // A break after the last element of a document: a block that starts a page, left
                // empty; the paginator leaves out the page it would add.
                "<Paragraph Default>",
                "last",
                "<Paragraph Default page>",
                "</>",
            ]
        );
        let heading = "<html><body><h1>Title <span style=\"display: block\">sub</span> end</h1><p>x</p></body></html>";
        let events: Vec<String> =
            events("heading", heading, usize::MAX).into_iter().filter(|e| !e.ends_with(":~")).collect();
        // In a whole HTML file the heading still names one chapter by all its words, also those
        // of the block inside it, until the heading ends.
        assert_eq!(
            events,
            [
                "0:<Paragraph Default>",
                "12:<Heading(1) Center>",
                "16:Chapter(\"\")",
                "16:TitleStart",
                "16:**Title**",
                "22:<Paragraph Center>",
                "51:**sub**",
                "62:**end**",
                "65:TitleEnd",
                "70:<Paragraph Default>",
                "73:x",
                "92:</>",
            ]
        );
    }

    #[test]
    fn a_book_starts_at_any_of_its_documents() {
        let dir = scratch("seek");
        let rtl = "<p dir=\"rtl\">مرحبا بالعالم</p>";
        let path = epub(
            &dir,
            &[
                ("a", "<p>one <b>two</b></p><ul><li>three</li>"),
                ("b", rtl),
                ("gone", ""),
                ("c", "<h1 id=\"y\">four</h1><pre>five  six</pre>"),
                ("d", rtl),
            ],
            &["a.xhtml", "c.xhtml#y"],
        );
        let mut source = HtmlSource::epub(&path);
        let whole = drain(&mut source, 1000);
        let total = source.progress();
        for spine in 0..7u16 {
            let mut source = HtmlSource::epub(&path);
            source.seek_part(spine).unwrap();
            let events = drain(&mut source, 3);
            // The language, then the events of the whole book from the first document on, but
            // for the direction a right-to-left document left.
            let first = |shown: &String| {
                let spine_of = shown.split_once('.').filter(|(head, _)| !head.contains(':')).map(|(head, _)| head);
                spine_of.and_then(|head| head.parse::<u16>().ok()).unwrap_or(0) >= spine && !shown.ends_with("lang de")
            };
            let mut expected = vec!["0:lang de".to_string()];
            let from = whole.iter().position(first).unwrap_or(whole.len());
            expected.extend(whole[from..].iter().cloned());
            // A document starts with its block and the direction back to the text's own.
            if let Some(auto) = expected.iter().take(4).position(|shown| shown.ends_with(":Auto")) {
                expected.remove(auto);
            }
            if spine == 0 {
                assert_eq!(events, whole);
            } else {
                assert_eq!(events, expected, "from document {spine}");
            }
            assert_eq!(source.progress(), total, "every document counts as read");
        }
        let mut source = HtmlSource::epub(&path);
        assert!(source.next_event().unwrap().is_some());
        assert_eq!(source.seek_part(1).unwrap_err().kind(), io::ErrorKind::Unsupported, "only before a pull");
        let mut html = html_source(&write(&dir, "doc.html", b"<p>one</p>"));
        assert!(html.seek_part(0).is_ok());
        assert_eq!(html.seek_part(1).unwrap_err().kind(), io::ErrorKind::Unsupported, "an HTML file is one");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The events of `source` without soft breaks, block starts and the language.
    fn notable(events: Vec<String>) -> Vec<String> {
        events
            .into_iter()
            .filter(|event| !event.ends_with('~') && !event.contains(":<") && !event.contains("lang "))
            .collect()
    }

    const NOTED_TEXT: &str = "<p>one<a epub:type=\"noteref\" href=\"n.xhtml#e1\">[1]</a>, two<sup><a \
        href=\"#f2\">2</a></sup> three<a href=\"#f3\"><sup>*</sup></a>. <a href=\"#f2\">4</a> \
        <sup><a href=\"#f2\">see</a></sup> <a href=\"#f2\"><sup>5</sup>x</a> \
        <a href=\"http://x.org/#f2\"><sup>6</sup></a><a href=\"#f2\"><sup></sup></a></p>\
        <aside epub:type=\"footnote\" id=\"f2\"><p>Two.</p></aside><aside epub:type=\"footnote\"><p>no id</p></aside>\
        <div role=\"doc-footnote\" id=\"f3\"><p>Three.</p></div>";
    const NOTED_NOTES: &str = "<h1>Notes</h1><ol><li id=\"e1\"><p>End <b>one</b>.</p></li>\
        <li><p><a id=\"e2\" href=\"t.xhtml#r2\">2.</a> End two.</p><p>Not two.</p></li></ol>\
        <aside epub:type=\"rearnote\" id=\"e3\"><p>Rear.</p><p>Three.</p></aside><p>After.</p>";

    const LINKED_A: &str = "<h1 id=\"top\">Start</h1><p>See <a href=\"#end\">the end</a>, \
        <a href=\"b.xhtml#c%C3%A9\">chap<i>ter</i></a>s and <a href=\"b.xhtml\">b</a><a href=\"#top\">top</a>. \
        <a href=\"https://example.org/?a=1&amp;b=2\">web</a> <a href=\"mailto:x@y.z\">mail</a> \
        <a href=\"missing.xhtml#z\">gone</a> <a href=\"#\">here</a></p><p><a name=\"end\"/>The end.</p>";
    const LINKED_B: &str = "<p id=\"c\u{e9}\">Chapter <span id=\"x\">b</span>.</p>";

    /// Links: within a document, to an id of another document (escaped) and to its start, out of
    /// the book (a URL, a file it does not hold); a word a link ends in is the link's, and a word
    /// cut by two links goes on glued into the second. Every id is a target, `<a name>` too.
    #[test]
    fn links_and_their_targets() {
        let dir = scratch("links");
        let path = epub(&dir, &[("a", LINKED_A), ("b", LINKED_B)], &["a.xhtml"]);
        for pause_every in [1, 3, 1000] {
            let mut source = HtmlSource::epub(&path);
            let events = notable(drain(&mut source, pause_every));
            assert_eq!(
                events,
                [
                    "0:Target(\"top\")",
                    "13:**Start**",
                    "26:See",
                    "30:LinkStart(Internal { spine: 0, id: \"end\" })",
                    "45:the",
                    "49:end,",
                    "49:LinkEnd",
                    "58:LinkStart(Internal { spine: 1, id: \"c\u{e9}\" })",
                    "84:chap",
                    // A word that a style ends before the link ends is not cut by it.
                    "91:+*ter*",
                    "91:LinkEnd",
                    "102:+s",
                    "104:and",
                    "108:LinkStart(Internal { spine: 1, id: \"\" })",
                    "126:b",
                    "126:LinkEnd",
                    "131:LinkStart(Internal { spine: 0, id: \"top\" })",
                    // A word cut by two links is the second's, glued.
                    "146:+top.",
                    "146:LinkEnd",
                    "155:LinkStart(External(\"https://example.org/?a=1&b=2\"))",
                    "198:web",
                    "198:LinkEnd",
                    "206:LinkStart(External(\"mailto:x@y.z\"))",
                    "229:mail",
                    "229:LinkEnd",
                    "238:LinkStart(External(\"missing.xhtml#z\"))",
                    "264:gone",
                    "264:LinkEnd",
                    "273:LinkStart(Internal { spine: 0, id: \"\" })",
                    "285:here",
                    "285:LinkEnd",
                    // An `<a name>` is a target, and no link without its `href`.
                    "300:Target(\"end\")",
                    "315:The",
                    "319:end.",
                    "327:PageBreak",
                    "1.0:Target(\"c\u{e9}\")",
                    "1.12:Chapter",
                    "1.20:Target(\"x\")",
                    "1.33:b.",
                ],
                "paused every {pause_every}"
            );
        }
        // Version 4 has neither links nor targets.
        let mut old = HtmlSource::epub(&path);
        old.set_css_rules(CssRules::VERSION_4);
        let old = drain(&mut old, 1000);
        assert!(old.iter().all(|event| !event.contains("Link") && !event.contains("Target")), "{old:?}");
        // A query names no other file: the link leads into the document before it.
        let path = epub(
            &dir,
            &[("a", "<p><a href=\"b.xhtml?v=2#x\">q</a> <a href=\"?v=1\">r</a></p>"), ("b", LINKED_B)],
            &["a.xhtml"],
        );
        let links: Vec<String> = notable(drain(&mut HtmlSource::epub(&path), 1000))
            .into_iter()
            .filter(|event| event.contains("LinkStart"))
            .collect();
        assert_eq!(
            links,
            ["3:LinkStart(Internal { spine: 1, id: \"x\" })", "33:LinkStart(Internal { spine: 0, id: \"\" })"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// References to notes: a `noteref` to another document, a raised number or mark linking
    /// within the book; not a link that is not raised, not a word, or out of the book. The
    /// bodies of notes are left out and marked; other text holds.
    #[test]
    fn references_to_notes_and_their_bodies() {
        let dir = scratch("notes");
        let path = epub(&dir, &[("t", NOTED_TEXT), ("n", NOTED_NOTES)], &["t.xhtml"]);
        let mut source = HtmlSource::epub(&path);
        let events = notable(drain(&mut source, 3));
        let text: Vec<&str> =
            events.iter().map(String::as_str).take_while(|event| !event.ends_with("PageBreak")).collect();
        assert_eq!(
            text,
            [
                "3:one",
                "47:+[1]",
                "50:NoteRef { spine: 1, id: \"e1\" }",
                "54:+,",
                // A link that is a reference to a note: the reference ends it.
                "56:LinkStart(Internal { spine: 0, id: \"f2\" })",
                "56:two",
                "78:+2@83/sup",
                "79:NoteRef { spine: 0, id: \"f2\" }",
                "79:LinkEnd",
                "90:LinkStart(Internal { spine: 0, id: \"f3\" })",
                "90:three",
                "114:+*@83/sup",
                "121:NoteRef { spine: 0, id: \"f3\" }",
                "121:LinkEnd",
                "125:+.",
                // Not raised, not a mark, not all marks, out of the book, no word: links.
                "127:LinkStart(Internal { spine: 0, id: \"f2\" })",
                "141:4",
                "141:LinkEnd",
                "152:LinkStart(Internal { spine: 0, id: \"f2\" })",
                "166:see@83/sup",
                "166:LinkEnd",
                "180:LinkStart(Internal { spine: 0, id: \"f2\" })",
                "199:5@83/sup",
                "206:+x",
                "206:LinkEnd",
                "212:LinkStart(External(\"http://x.org/#f2\"))",
                "244:6@83/sup",
                "244:LinkEnd",
                "255:LinkStart(Internal { spine: 0, id: \"f2\" })",
                "280:LinkEnd",
                // A body without an id is left out unmarked.
                "288:NoteStart(\"f2\")",
                "288:NoteEnd",
                "391:NoteStart(\"f3\")",
                "391:NoteEnd",
            ]
        );

        // Off, the events of version 3: the same words, joined as they were, and the bodies.
        let mut off = HtmlSource::epub(&path);
        off.set_css_rules(CssRules::VERSION_3);
        let old = notable(drain(&mut off, 1000));
        assert!(old.iter().all(|event| !event.contains("NoteRef") && !event.contains("NoteStart")));
        assert_eq!(old[..3], ["3:one[1],", "56:two", "78:+2@83/sup"]);
        assert!(old.iter().any(|event| event.ends_with("Two.")));

        // A note selected is read alone: a block, or an inline element to the end of its block.
        let note = |spine: u16, id: &str| {
            let mut source = HtmlSource::epub(&path);
            source.select_note(NoteId::new(spine, id), None).unwrap();
            let events = notable(drain(&mut source, 2));
            events.into_iter().skip_while(|event| !event.contains("NoteStart")).collect::<Vec<_>>()
        };
        assert_eq!(
            note(1, "e1"),
            ["1.18:NoteStart(\"e1\")", "1.18:marker 1.", "1.33:End", "1.40:**one**", "1.47:+.", "1.52:NoteEnd"]
        );
        assert_eq!(note(1, "e2"), ["1.64:NoteStart(\"e2\")", "1.93:2.", "1.100:End", "1.104:two.", "1.108:NoteEnd"]);
        assert_eq!(note(0, "f2"), ["288:NoteStart(\"f2\")", "327:Two.", "335:NoteEnd"]);
        // An element around blocks is the note, to its end.
        let rear = note(1, "e3");
        assert_eq!(rear.iter().filter(|event| event.ends_with(".")).count(), 2, "{rear:?}");
        assert!(rear.last().is_some_and(|event| event.ends_with("NoteEnd")), "{rear:?}");
        assert!(note(0, "nowhere").is_empty());
        let mut twice = HtmlSource::epub(&path);
        twice.select_note(NoteId::new(1, "e1"), None).unwrap();
        assert_eq!(twice.select_note(NoteId::new(1, "e1"), None).unwrap_err().kind(), io::ErrorKind::Unsupported);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Rear notes stay in the flow and open alone; a link's path and fragment are compared with
    /// their `%XX` escapes decoded, and an `<a name>` is an id.
    #[test]
    fn rear_notes_stay_and_escaped_links_find_named_anchors() {
        let dir = scratch("notes-named");
        let text = "<p>word<a href=\"%6E.xhtml#n%C3%A9\"><sup>1</sup></a> more</p>";
        let notes = "<p><a name=\"n\u{e9}\">1.</a> Note one.</p><p>Next.</p>";
        let path = epub(&dir, &[("t", text), ("n", notes)], &["t.xhtml"]);
        let mut source = HtmlSource::epub(&path);
        let events = notable(drain(&mut source, 3));
        assert!(events.iter().any(|event| event.ends_with("NoteRef { spine: 1, id: \"n\u{e9}\" }")), "{events:?}");
        let mut alone = HtmlSource::epub(&path);
        alone.select_note(NoteId::new(1, "n\u{e9}"), None).unwrap();
        let note: Vec<String> =
            notable(drain(&mut alone, 2)).into_iter().skip_while(|event| !event.contains("NoteStart")).collect();
        assert_eq!(note, ["1.3:NoteStart(\"n\u{e9}\")", "1.17:1.", "1.24:Note", "1.29:one.", "1.33:NoteEnd"]);

        let path = epub(&dir, &[("t", NOTED_TEXT), ("n", NOTED_NOTES)], &["t.xhtml"]);
        let flow = notable(drain(&mut HtmlSource::epub(&path), 1000));
        assert!(
            flow.iter().any(|event| event.ends_with("Rear.")) && flow.iter().any(|event| event.ends_with("After."))
        );
        assert!(!flow.iter().any(|event| event.contains("NoteStart(\"e3\")")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_documents_of_a_book_follow_each_other() {
        let dir = scratch("epub");
        let path = epub(
            &dir,
            &[("a", "<p id=\"x\">one</p><p id=\"y\">two</p>"), ("gone", ""), ("b", "<h1 id=\"y\">three</h1>")],
            &["a.xhtml", "a.xhtml#y", "b.xhtml#y", "gone.xhtml#z"],
        );
        let log = std::sync::Arc::default();
        let mut source = HtmlSource::epub(&path).with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) }));
        let events = drain(&mut source, 2);
        assert_eq!(
            events,
            [
                "0:lang de",
                "0:<Paragraph Default>",
                "0:<Paragraph Default>",
                // Every id is a target of links.
                "0:Target(\"x\")",
                "10:~",
                "10:one",
                "13:~",
                // Only the ids the table of contents points at are anchors.
                "17:<Paragraph Default>",
                "17:Anchor(\"y\")",
                "17:Target(\"y\")",
                "27:~",
                "27:two",
                "30:~",
                // The next document starts on a new page; a missing one has no events.
                "34:</>",
                "34:PageBreak",
                "2.0:<Paragraph Default>",
                "2.0:<Heading(1) Center>",
                "2.0:Anchor(\"y\")",
                "2.0:Target(\"y\")",
                "2.11:~",
                "2.11:**three**",
                "2.16:~",
                "2.21:</>",
            ]
        );
        assert_eq!(*log.lock().unwrap(), ["part", "part"]);
        let book_size = 34 + 21;
        assert_eq!(source.progress(), Progress { done: book_size, total: book_size });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_book_that_is_gone_for_a_while_is_read_on_and_a_lost_document_is_left_out() {
        let dir = scratch("gone");
        let docs = [("a", "<p>one</p>"), ("b", "<p>two</p>"), ("c", "<p>three</p>")];
        let path = epub(&dir, &docs, &[]);
        let expected = drain(&mut HtmlSource::epub(&path), usize::MAX);
        // The card loses the book between documents: an error, which the next pulls repeat until
        // it is back, and no document is left out.
        let mut source = HtmlSource::epub(&path);
        let mut got = pull_until(&mut source, "PageBreak");
        source.pause();
        let away = dir.join("away.epub");
        std::fs::rename(&path, &away).unwrap();
        for _ in 0..2 {
            let error = source.next_event().map(|_| ()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
        }
        std::fs::rename(&away, &path).unwrap();
        got.extend(drain(&mut source, usize::MAX));
        assert_eq!(got, expected);
        // A book whose archive lost a document since its package was read: that document only
        // is left out, as a document missing from the start is.
        let mut source = HtmlSource::epub(&path);
        let mut got = pull_until(&mut source, "PageBreak");
        let lost = [("a", "<p>one</p>"), ("gone", ""), ("c", "<p>three</p>")];
        let rewritten = epub(&dir, &lost, &[]);
        assert_eq!(rewritten, path);
        got.extend(drain(&mut source, usize::MAX));
        let without_b: Vec<_> = drain(&mut HtmlSource::epub(&path), usize::MAX);
        assert_eq!(got, without_b);
        assert!(got.iter().any(|event| event.ends_with(":three")) && !got.iter().any(|event| event.ends_with(":two")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_book_opens_its_archive_once() {
        let dir = scratch("archive-once");
        let picture = r#"<p>a <img src="pic.png" alt="pic"/>b</p>"#;
        let path = epub(&dir, &[("a", picture), ("b", picture), ("c", "<p>three</p>")], &["a.xhtml", "c.xhtml"]);
        let opened = || crate::zip::OPENED.with(std::cell::Cell::get);
        let before = opened();
        let log = std::sync::Arc::default();
        let mut source = HtmlSource::epub(&path).with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) }));
        // Paused after every event, as the reader pauses after every batch.
        let events = drain(&mut source, 1);
        assert!(!log.lock().unwrap().is_empty(), "the pictures were read");
        assert!(events.iter().any(|event| event.ends_with(":three")));
        assert_eq!(opened() - before, 1, "the package, three documents and two pictures from one index");
        // A changed file is indexed again before it is used.
        let mut source = HtmlSource::epub(&path);
        pull_until(&mut source, "PageBreak");
        let before = opened();
        epub(&dir, &[("a", picture), ("b", "<p>other</p>"), ("c", "<p>three</p>")], &[]);
        let rest = drain(&mut source, usize::MAX);
        assert!(rest.iter().any(|event| event.ends_with(":other")));
        assert_eq!(opened() - before, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_lookup_that_fails_after_the_opening_is_tried_again() {
        let dir = scratch("lookup-fails");
        let path = epub(&dir, &[("a", "<p>one</p>"), ("b", "<p>two</p>")], &[]);
        let good = std::fs::read(&path).unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        // The file keeps its size and its time, so the kept index is still taken as current.
        let put = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        };
        let mut source = HtmlSource::epub(&path);
        pull_until(&mut source, ":one");
        // The record of the second document in the directory (after its local header) breaks.
        let name = b"OPS/b.xhtml";
        let at = good.windows(name.len()).rposition(|window| window == name).unwrap();
        let mut bad = good.clone();
        bad[at - 46] ^= 0xFF;
        put(&bad);
        let error = loop {
            match source.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("the book ended without its second document"),
                Err(error) => break error,
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::Other, "a failure that may pass, not a lost document");
        put(&good);
        let rest = drain(&mut source, usize::MAX);
        assert!(rest.iter().any(|event| event.ends_with(":two")), "{rest:?}");
        std::fs::remove_dir_all(&dir).unwrap();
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
        let dir = scratch("flaky");
        let path = epub(&dir, &[("a", r#"<p>a <img src="pic.png" alt="pic"/>b</p>"#)], &[]);
        let sink = |failures| {
            Box::new(Flaky { failures, inner: Sink { log: std::sync::Arc::default() } }) as Box<dyn ImageSink>
        };
        let expected = drain(&mut HtmlSource::epub(&path).with_images(sink(0)), usize::MAX);
        assert!(expected.iter().any(|event| event.ends_with("image 6 10x20")));
        let mut source = HtmlSource::epub(&path).with_images(sink(2));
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
    fn long_picture_paths_are_broken_and_directions_are_flags() {
        let long = format!("{}.png", "d/".repeat(600));
        let doc = format!(r#"<p dir="rtl">a <img src="{long}" alt="long"/>b</p><p dir="auto">c</p>"#);
        let dir = scratch("long-src");
        let path = epub(&dir, &[("a", &doc)], &[]);
        let log = std::sync::Arc::default();
        let mut source = HtmlSource::epub(&path).with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) }));
        let events = drain(&mut source, usize::MAX);
        assert!(events.iter().any(|event| event.ends_with("marker [Image: long]")), "{events:?}");
        assert!(events.iter().any(|event| event.ends_with(":Rtl")), "{events:?}");
        // The sink is asked with the path cut to 1 KiB and told the picture is broken.
        let logged = log.lock().unwrap();
        let asked = logged.iter().find(|line| line.contains("Err")).unwrap();
        assert!(asked.ends_with("Err(InvalidData) 0") && asked.len() < MAX_SRC_BYTES + 40, "{asked}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `dir` and `direction` are what a source says: `ltr` holds even for a paragraph that
    /// starts with a Hebrew letter, and after the element the direction is the text's again.
    #[test]
    fn explicit_directions_hold_and_end_with_their_element() {
        let doc = r#"<div dir="ltr"><p>אב a</p></div><p>c</p><p style="direction: rtl">d</p><p>e</p>"#;
        let dir = scratch("directions");
        let path = epub(&dir, &[("a", doc)], &[]);
        let events = drain(&mut HtmlSource::epub(&path), usize::MAX);
        let directions: Vec<&str> = events
            .iter()
            .filter_map(|event| ["Ltr", "Rtl", "Auto"].into_iter().find(|name| event.ends_with(&format!(":{name}"))))
            .collect();
        assert_eq!(directions, ["Ltr", "Auto", "Rtl", "Auto"], "{events:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pictures_go_to_the_sink() {
        let doc = "<p>before <img src=\"pic.png\" id=\"p\"/>after</p><img src=\"tiny.png\"/>\
            <img src=\"lost.png\" alt=\"lost one\"/><img src=\"x.svg\"/><img src=\"data:image/png;base64,AAAA\"/>";
        let dir = scratch("pictures");
        let path = epub(&dir, &[("a", doc)], &["a.xhtml#p"]);
        let log = std::sync::Arc::default();
        let mut source = HtmlSource::epub(&path).with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) }));
        let events = drain(&mut source, 1);
        assert_eq!(
            events,
            [
                "0:lang de",
                "0:<Paragraph Default>",
                "0:<Paragraph Default>",
                "3:before",
                "9:~",
                "10:~",
                // The picture's id names it.
                "10:Anchor(\"p\")",
                "10:Target(\"p\")",
                "10:image 6 10x20",
                "37:~",
                "37:after",
                "42:~",
                // Too small: nothing; unreadable: the placeholder; unknown types and data: nothing.
                "67:<Paragraph Center>",
                "67:marker [Image: lost one]",
                "160:</>",
            ]
        );
        assert_eq!(
            *log.lock().unwrap(),
            ["part", "OPS/pic.png Ok(()) 6", "OPS/tiny.png Ok(()) 3", "OPS/lost.png Err(InvalidData) 0"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stop_around_a_picture_keeps_it_for_the_next_pull() {
        let dir = scratch("stopped");
        let path = epub(&dir, &[("a", "<p>a <img src=\"pic.png\"/>b</p>")], &[]);
        let log = std::sync::Arc::default();
        let expected = drain(
            &mut HtmlSource::epub(&path).with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) })),
            usize::MAX,
        );
        // Stopped before the conversion and during it, then let go.
        for stop_at in [1, 2] {
            log.lock().unwrap().clear();
            let mut source = HtmlSource::epub(&path).with_images(Box::new(Sink { log: std::sync::Arc::clone(&log) }));
            let mut got = pull_until(&mut source, "5:~");
            let mut polls = 0;
            // Asked to stop once only: the source must remember it, also when the sink took the
            // stop for a failure.
            let stop = source.next_event_or_abort(&mut || {
                polls += 1;
                polls == stop_at
            });
            let stop = stop.map(|event| event.map(|located| show(&located)));
            assert_eq!(stop.as_ref().err().map(io::Error::kind), Some(io::ErrorKind::Interrupted), "{stop:?}");
            source.pause();
            got.extend(drain(&mut source, usize::MAX));
            assert_eq!(got, expected);
            // The part, and the conversion, again after a stop that came after it began.
            assert_eq!(log.lock().unwrap().len(), stop_at + 1, "{:?}", log.lock().unwrap());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_book_that_is_no_epub_fails_at_every_pull() {
        let dir = scratch("no-epub");
        let mut source = HtmlSource::epub(write(&dir, "book.epub", b"not a zip"));
        for _ in 0..2 {
            assert_eq!(source.next_event().err().map(|error| error.kind()), Some(io::ErrorKind::InvalidData));
        }
        assert!(source.is_broken());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
