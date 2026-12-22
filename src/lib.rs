//! Book formats: parsers that turn files into the document events of `paperust-doc`.
//!
//! A book is a file, or a file inside a zip archive ([`BookSource`]); [`open`] picks the parser
//! by the name and returns its events ([`BookEvents`]) with the rules of the page filling its
//! format needs ([`Rules`]). Laying the events out into pages is the work of a paginator, such as
//! the one of paperust-layout; converting pictures is the work of the [`ImageSink`] given to
//! [`open`].

mod base64;
pub mod cover;
mod encoding;
pub mod epub;
mod fb2;
mod fb2_binary;
pub mod html;
mod markdown;
mod source;
mod text;
mod zip;

use std::io;
use std::path::{Path, PathBuf};

use paperust_doc::{EventSource, ImageSink};

pub use encoding::{Encoding, detect_encoding};
pub use epub::EpubBook;
pub use fb2::Fb2Source;
pub use html::css::CssRules;
pub use markdown::{MAX_TITLE_BYTES as MAX_MARKDOWN_TITLE_BYTES, MarkdownSource};
pub use source::Utf8Source;
pub use text::TextSource;
pub use zip::{Entries, Lookups, ZipArchive, ZipEntry, ZipEntryReader, ZipLimits};

/// Changes whenever a parser of this crate gives different events, and so different pages, for
/// the same book: other blocks, styles, pictures or page breaks, or other [`Rules`]. A page cache
/// keys on it together with the version and settings of its layout, so that pages of an older
/// parser are not reused.
///
/// Version 2: the style sheets of HTML and EPUB books ([`CssRules`]): selectors by specificity
/// with ids, `*`, two classes and an ancestor, `!important`, and `text-indent`, `white-space`,
/// `display: block` and `inline` and the page breaks before and after a block. The decoded
/// streams, and so the positions, are those of version 1.
///
/// Version 3: the sizes of HTML and EPUB books, `font-size`, `line-height` and
/// `font-variant: small-caps` ([`CssRules::VERSION_3`]), as `Block::size`,
/// `Block::line_height`, `InlineStyle::size` and `InlineStyle::small_caps` of paperust-doc;
/// `small`, `sub`, `sup` and `big` smaller or larger. The positions are those of version 2.
///
/// Version 4: notes ([`CssRules::notes`]): `NoteRef` after the references to notes of EPUB, HTML,
/// FB2 and Markdown, the bodies of notes left out of the flow as `NoteStart` and `NoteEnd`, and
/// [`paperust_doc::EventSource::select_note`] to read one. An FB2 link to a note and a Markdown
/// reference end the word before them, which goes on glued. The positions are those of version 3.
///
/// Version 5: links ([`CssRules::links`]): `LinkStart` and `LinkEnd` around the words of the
/// links of EPUB, HTML, FB2 and Markdown that are not references to notes, and a `Target` for
/// every element with an id and every Markdown heading. The positions are those of version 4.
///
/// Version 6: tables ([`CssRules::tables`]): the rows and cells of HTML, EPUB and FB2 tables
/// between `TableStart` and `TableEnd` (an HTML table was `[Table omitted]`, an FB2 table its
/// loose text). The positions are those of version 5.
pub const PARSER_VERSION: u32 = 6;

/// Formats the reader can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Markdown,
    Fb2,
    Html,
    Epub,
}

impl Format {
    /// The format of a file by the extension of its name, ignoring case.
    pub fn of_name(name: &str) -> Option<Self> {
        let (_, extension) = name.rsplit_once('.')?;
        match extension.to_lowercase().as_str() {
            "txt" => Some(Format::Text),
            "md" | "markdown" => Some(Format::Markdown),
            "fb2" => Some(Format::Fb2),
            "html" | "htm" | "xhtml" => Some(Format::Html),
            "epub" => Some(Format::Epub),
            _ => None,
        }
    }

    /// Books of this format have pictures, which [`open`] hands to its image sink: FB2 and EPUB.
    pub fn has_pictures(self) -> bool {
        matches!(self, Format::Fb2 | Format::Epub)
    }

    /// [`paperust_doc::EventSource::select_note`] of this format starts reading at the position
    /// it is given: FB2, whose notes are at the end of one long file, so that an index of where
    /// the notes are saves reading the book to them. The others read the note's file from its
    /// start, which is short (EPUB, HTML) or the note is near (Markdown).
    pub fn seeks_notes(self) -> bool {
        self == Format::Fb2
    }
}

/// What a file on the card is to the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// A book.
    Book(Format),
    /// An archive named after a book format, such as `novel.fb2.zip`: a book if it holds
    /// exactly one file of that format, see [`single_book`].
    ZippedBook(Format),
    /// Any other zip archive; browsed like a folder.
    Archive,
}

impl FileKind {
    /// Classifies a file by its name; `None` for files the reader has no use for.
    pub fn of_name(name: &str) -> Option<Self> {
        let (stem, extension) = name.rsplit_once('.')?;
        match extension.to_lowercase().as_str() {
            "fbz" => Some(FileKind::ZippedBook(Format::Fb2)),
            "zip" => Some(Format::of_name(stem).map_or(FileKind::Archive, FileKind::ZippedBook)),
            _ => Format::of_name(name).map(FileKind::Book),
        }
    }
}

/// The only entry of `format` in an archive, or `None` if there is none or more than one.
pub fn single_book(archive: &ZipArchive, format: Format) -> io::Result<Option<ZipEntry>> {
    let mut first = None;
    for entry in archive.entries() {
        let entry = entry?;
        if Format::of_name(&entry.name) == Some(format) {
            if first.is_some() {
                return Ok(None);
            }
            first = Some(entry);
        }
    }
    Ok(first)
}

/// Where a book is: a file, or an entry of a zip archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookSource {
    pub path: PathBuf,
    /// Name of the entry when `path` is a zip archive.
    pub entry: Option<String>,
}

impl BookSource {
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), entry: None }
    }

    pub fn zip_entry(path: impl Into<PathBuf>, entry: impl Into<String>) -> Self {
        Self { path: path.into(), entry: Some(entry.into()) }
    }

    /// Name of the book file, without folders.
    pub fn name(&self) -> String {
        match &self.entry {
            Some(entry) => entry.rsplit('/').next().unwrap_or(entry).to_string(),
            None => self.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }

    /// The format of the book, by the name of its file.
    pub fn format(&self) -> Option<Format> {
        Format::of_name(&self.name())
    }
}

/// Largest text or Markdown book unpacked from an archive. A text of this size is hundreds of
/// thousands of pages; anything larger is a damaged or hostile archive.
const MAX_UNPACKED_BYTES: u64 = 64 * 1024 * 1024;

/// Copies an archive entry to a file, so that a parser that seeks can read it.
fn extract(source: &BookSource, entry_name: &str, target: &Path, zip: ZipLimits) -> io::Result<()> {
    let archive = ZipArchive::open_with(&source.path, zip)?;
    let entry = archive.entry(entry_name)?;
    if entry.uncompressed_size > MAX_UNPACKED_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the file in the archive is too large"));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // The reader never yields more than the size stated in the directory, checked above.
    let copied = std::fs::File::create(target).and_then(|mut file| io::copy(&mut archive.read(&entry)?, &mut file));
    match copied {
        Ok(_) => Ok(()),
        Err(error) => {
            // Do not leave a partial book behind.
            let _ = std::fs::remove_file(target);
            Err(error)
        }
    }
}

/// How the paginator lays out a block longer than the window of its line breaking (512 words):
/// each format keeps the rule of the page filler it had before the events, so that its pages
/// stay the same. The rules are those of `LongBlocks` of paperust-layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LongBlocks {
    /// Plain text: the block is laid out with its last line, and goes on in a fresh piece, which
    /// indents again.
    Cut,
    /// Markdown: at a `SoftBreak`, the complete lines are laid out; the last line waits.
    KeepLastLine,
    /// FB2: as the words come, at a mark that moves on after each layout, the complete lines are
    /// laid out; the last line waits.
    MovingMark,
    /// HTML and EPUB: as `MovingMark`, checked at a `SoftBreak` only.
    MarkAtSoftBreak,
}

/// The rules of the page filling that the events of a format are made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    pub long_blocks: LongBlocks,
    /// The HTML rules of the paginator (`Paginator::with_html_blocks` of paperust-layout): a
    /// block that starts before any word restyles the open one, a picture lays out the block
    /// before it to its end, every `PageBreak` ends a part of the book with a page of its own,
    /// and the pages do not depend on the batch size.
    pub html_blocks: bool,
}

/// Where the chapters of a book come from.
#[derive(Clone, Copy)]
pub enum Chapters<'a> {
    /// Its events: `Chapter`, `ChapterStart` and the titles.
    Events,
    /// The table of contents of an EPUB book, `None` until the first pull read the package. Its
    /// entries point at the documents of the spine (the parts of the paginator's HTML rules),
    /// some with a fragment, an id for which the source emits an `Anchor`.
    Toc(Option<&'a EpubBook>),
}

/// The events of a book, with what a reader needs besides them to lay them out. `Send`: a reader
/// may lay a book out on a thread of its own.
pub trait BookEvents: EventSource + Send {
    /// The size of 1em (the line height of the font) and the width of the page, in pixels, for
    /// the lengths of CSS; to be given before the first pull. Formats without CSS ignore it.
    fn set_em(&mut self, em: u16, page_width: u16) {
        let _ = (em, page_width);
    }

    /// Reads style sheets by `rules` ([`CssRules::CURRENT`] unless set), to show what each part
    /// of them changes; before the first pull. Formats without CSS ignore it.
    fn set_css_rules(&mut self, rules: CssRules) {
        let _ = rules;
    }

    /// Where the chapters of the book come from.
    fn chapters(&self) -> Chapters<'_> {
        Chapters::Events
    }

    /// The book cannot be read (an EPUB package that cannot be read): it has no pages, and every
    /// pull fails.
    fn is_broken(&self) -> bool {
        false
    }
}

impl BookEvents for TextSource {}

impl BookEvents for MarkdownSource {
    fn set_css_rules(&mut self, rules: CssRules) {
        MarkdownSource::set_css_rules(self, rules);
    }
}

impl BookEvents for Fb2Source {
    fn set_css_rules(&mut self, rules: CssRules) {
        Fb2Source::set_css_rules(self, rules);
    }
}

/// A book opened for layout: its events and the rules of its format.
pub struct OpenBook {
    pub events: Box<dyn BookEvents>,
    pub rules: Rules,
}

impl OpenBook {
    fn new(events: impl BookEvents + 'static, rules: Rules) -> Self {
        Self { events: Box::new(events), rules }
    }
}

const TEXT: Rules = Rules { long_blocks: LongBlocks::Cut, html_blocks: false };
const MARKDOWN: Rules = Rules { long_blocks: LongBlocks::KeepLastLine, html_blocks: false };
const FB2: Rules = Rules { long_blocks: LongBlocks::MovingMark, html_blocks: false };
const HTML: Rules = Rules { long_blocks: LongBlocks::MarkAtSoftBreak, html_blocks: true };

fn fb2_book(source: &BookSource, images: Option<Box<dyn ImageSink>>, zip: ZipLimits) -> OpenBook {
    let fb2 = match &source.entry {
        Some(entry) => Fb2Source::new_zip_entry(&source.path, entry.clone()),
        None => Fb2Source::new(&source.path),
    };
    let mut fb2 = match images {
        Some(sink) => fb2.with_images(sink),
        None => fb2,
    };
    fb2.zip = zip;
    OpenBook::new(fb2, FB2)
}

/// An HTML file is a book whose headings are its chapters. Like the C++ firmware, it has no
/// hyphenation language, no style sheet and no pictures.
fn html_book(source: &BookSource, zip: ZipLimits) -> OpenBook {
    let mut html = html::HtmlSource::html(&source.path, source.entry.clone()).with_header_sections();
    html.zip = zip;
    OpenBook::new(html, HTML)
}

fn epub_book(path: PathBuf, images: Option<Box<dyn ImageSink>>, zip: ZipLimits) -> OpenBook {
    let epub = html::HtmlSource::epub(path);
    let mut epub = match images {
        Some(sink) => epub.with_images(sink),
        None => epub,
    };
    epub.zip = zip;
    OpenBook::new(epub, HTML)
}

/// Opens a book: its events and the rules of its format.
///
/// FB2 and HTML are read straight from an archive; an EPUB book is an archive. Text and Markdown
/// sources need to seek, so their archive entries are first unpacked into `work_dir`, the book's
/// working folder on the card, and so is an EPUB book inside another archive. The pictures of an
/// FB2 or EPUB book ([`Format::has_pictures`]) go to `images`; without a sink they are left out
/// (FB2) or shown as placeholders (EPUB). The other formats drop the sink. An archive beyond
/// `zip` does not open.
pub fn open(
    source: &BookSource,
    work_dir: &Path,
    images: Option<Box<dyn ImageSink>>,
    zip: ZipLimits,
) -> io::Result<OpenBook> {
    open_book(source, work_dir, images, zip, true)
}

/// Opens a book a second time while [`open`] has it open (the popup of a note beside the
/// reading): an archive entry that `open` unpacked into `work_dir` is read from there as it is,
/// and unpacked only if it is not there. The file the first source reads is not rewritten under
/// it, which FatFs refuses anyway for a file that is open.
pub fn open_again(
    source: &BookSource,
    work_dir: &Path,
    images: Option<Box<dyn ImageSink>>,
    zip: ZipLimits,
) -> io::Result<OpenBook> {
    open_book(source, work_dir, images, zip, false)
}

fn open_book(
    source: &BookSource,
    work_dir: &Path,
    images: Option<Box<dyn ImageSink>>,
    zip: ZipLimits,
    unpack_again: bool,
) -> io::Result<OpenBook> {
    let format =
        source.format().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "unsupported book format"))?;
    let Some(entry) = &source.entry else {
        return Ok(match format {
            Format::Text => OpenBook::new(TextSource::new(&source.path), TEXT),
            Format::Markdown => OpenBook::new(MarkdownSource::new(&source.path), MARKDOWN),
            Format::Fb2 => fb2_book(source, images, zip),
            Format::Html => html_book(source, zip),
            Format::Epub => epub_book(source.path.clone(), images, zip),
        });
    };
    let unpack = |name: &str| -> io::Result<PathBuf> {
        let unpacked = work_dir.join(name);
        if unpack_again || !unpacked.is_file() {
            extract(source, entry, &unpacked, zip)?;
        }
        Ok(unpacked)
    };
    Ok(match format {
        Format::Fb2 => fb2_book(source, images, zip),
        Format::Html => html_book(source, zip),
        // An EPUB book is an archive itself; one inside another archive is unpacked first.
        Format::Epub => epub_book(unpack("content.epub")?, images, zip),
        Format::Text => OpenBook::new(TextSource::new(unpack("content.txt")?), TEXT),
        Format::Markdown => OpenBook::new(MarkdownSource::new(unpack("content.md")?), MARKDOWN),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_by_extension() {
        assert_eq!(Format::of_name("Книга.FB2"), Some(Format::Fb2));
        assert_eq!(Format::of_name("notes.txt"), Some(Format::Text));
        assert_eq!(Format::of_name("README.md"), Some(Format::Markdown));
        assert_eq!(Format::of_name("doc.Markdown"), Some(Format::Markdown));
        assert_eq!(Format::of_name("page.HTML"), Some(Format::Html));
        assert_eq!(Format::of_name("page.htm"), Some(Format::Html));
        assert_eq!(Format::of_name("chapter.xhtml"), Some(Format::Html));
        assert_eq!(Format::of_name("Роман.EPUB"), Some(Format::Epub));
        assert_eq!(Format::of_name("cover.jpg"), None);
        assert_eq!(Format::of_name("noextension"), None);
        let seeking =
            [Format::Text, Format::Markdown, Format::Fb2, Format::Html, Format::Epub].map(Format::seeks_notes);
        assert_eq!(seeking, [false, false, true, false, false]);
    }

    #[test]
    fn file_kinds() {
        assert_eq!(FileKind::of_name("a.txt"), Some(FileKind::Book(Format::Text)));
        assert_eq!(FileKind::of_name("Роман.fb2.zip"), Some(FileKind::ZippedBook(Format::Fb2)));
        assert_eq!(FileKind::of_name("notes.MD.ZIP"), Some(FileKind::ZippedBook(Format::Markdown)));
        assert_eq!(FileKind::of_name("story.txt.zip"), Some(FileKind::ZippedBook(Format::Text)));
        assert_eq!(FileKind::of_name("book.fbz"), Some(FileKind::ZippedBook(Format::Fb2)));
        assert_eq!(FileKind::of_name("site.html.zip"), Some(FileKind::ZippedBook(Format::Html)));
        assert_eq!(FileKind::of_name("library.zip"), Some(FileKind::Archive));
        assert_eq!(FileKind::of_name("cover.jpg"), None);
    }

    #[test]
    fn oversized_archive_entries_are_not_unpacked() {
        // The directory claims 3 GiB for a tiny entry: refused before anything is written.
        let mut zip = zip::tests::build_zip(&[("big.txt", b"tiny", false)]);
        let size_field = zip.windows(4).rposition(|window| window == [0x50, 0x4b, 0x01, 0x02]).unwrap() + 24;
        zip[size_field..size_field + 4].copy_from_slice(&(3u32 << 30).to_le_bytes());
        let dir = std::env::temp_dir().join(format!("paperust-extract-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bomb.txt.zip"), zip).unwrap();
        let source = BookSource::zip_entry(dir.join("bomb.txt.zip"), "big.txt");
        let target = dir.join("work/content.txt");
        assert!(extract(&source, "big.txt", &target, ZipLimits::DEFAULT).is_err());
        assert!(!target.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A second open of an unpacked entry reads the file the first unpacked, unpacked only when
    /// it is missing; a first open unpacks it again.
    #[test]
    fn a_book_opened_again_keeps_its_unpacked_entry() {
        let dir = std::env::temp_dir().join(format!("paperust-again-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("book.md.zip"), zip::tests::build_zip(&[("book.md", b"Words.", true)])).unwrap();
        let source = BookSource::zip_entry(dir.join("book.md.zip"), "book.md");
        let (work, unpacked) = (dir.join("work"), dir.join("work/content.md"));
        open(&source, &work, None, ZipLimits::DEFAULT).unwrap();
        std::fs::write(&unpacked, "Kept.").unwrap();
        open_again(&source, &work, None, ZipLimits::DEFAULT).unwrap();
        assert_eq!(std::fs::read(&unpacked).unwrap(), b"Kept.");
        std::fs::remove_file(&unpacked).unwrap();
        open_again(&source, &work, None, ZipLimits::DEFAULT).unwrap();
        assert_eq!(std::fs::read(&unpacked).unwrap(), b"Words.");
        std::fs::write(&unpacked, "Kept.").unwrap();
        open(&source, &work, None, ZipLimits::DEFAULT).unwrap();
        assert_eq!(std::fs::read(&unpacked).unwrap(), b"Words.");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn book_source_names() {
        assert_eq!(BookSource::file("/sd/Книги/роман.fb2").name(), "роман.fb2");
        assert_eq!(BookSource::zip_entry("/sd/a.zip", "папка/глава.md").name(), "глава.md");
    }
}
