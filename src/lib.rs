//! Book formats: parsers that turn files into pages.
//!
//! Every parser implements [`paperust_layout::ContentParser`], so the reader treats all formats
//! alike. A book is a file, or a file inside a zip archive ([`BookSource`]); [`open`] picks the
//! parser by the name.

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

use paperust_hyphen::Hyphenator;
use paperust_layout::{ContentParser, LongBlocks, Paginated, RenderConfig};

pub use encoding::{Encoding, detect_encoding};
pub use fb2::Fb2Source;
/// The FB2 filler before the document events, for the differential test only.
#[doc(hidden)]
pub use fb2::legacy::Fb2Parser;
pub use markdown::MarkdownSource;
pub use source::Utf8Source;
pub use text::TextSource;
pub use zip::{ZipArchive, ZipEntry, ZipEntryReader};

/// Changes whenever a parser of this crate gives different pages for the same book and
/// [`paperust_layout::RenderConfig`]: other blocks, styles, pictures or page breaks. A page cache
/// keys on it together with [`paperust_layout::RenderConfig::cache_key`], so that pages of an
/// older parser are not reused.
pub const PARSER_VERSION: u32 = 1;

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
pub fn single_book(archive: &ZipArchive, format: Format) -> Option<&ZipEntry> {
    let mut books = archive.entries().iter().filter(|entry| Format::of_name(&entry.name) == Some(format));
    let first = books.next()?;
    books.next().is_none().then_some(first)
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

    fn format(&self) -> Option<Format> {
        Format::of_name(&self.name())
    }
}

/// Largest text or Markdown book unpacked from an archive. A text of this size is hundreds of
/// thousands of pages; anything larger is a damaged or hostile archive.
const MAX_UNPACKED_BYTES: u64 = 64 * 1024 * 1024;

/// Copies an archive entry to a file, so that a parser that seeks can read it.
fn extract(source: &BookSource, entry_name: &str, target: &Path) -> io::Result<()> {
    let archive = ZipArchive::open(&source.path)?;
    let entry = archive
        .entries()
        .iter()
        .find(|entry| entry.name == entry_name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file in the archive"))?;
    if entry.uncompressed_size > MAX_UNPACKED_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the file in the archive is too large"));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // The reader never yields more than the size stated in the directory, checked above.
    let copied = std::fs::File::create(target).and_then(|mut file| io::copy(&mut archive.read(entry)?, &mut file));
    match copied {
        Ok(_) => Ok(()),
        Err(error) => {
            // Do not leave a partial book behind.
            let _ = std::fs::remove_file(target);
            Err(error)
        }
    }
}

/// An HTML file as a book: its headings are its chapters. Like the C++ firmware, it has no
/// hyphenation language and no style sheet.
fn html_book(source: &BookSource, config: RenderConfig) -> html::HtmlChapterParser {
    html::HtmlChapterParser::new(&source.path, source.entry.clone(), config, Hyphenator::new()).with_header_sections()
}

/// A Markdown file as a book: long paragraphs are laid out by complete lines as they grow.
fn markdown_book(path: PathBuf, config: RenderConfig) -> Paginated<MarkdownSource> {
    Paginated::new(MarkdownSource::new(path), config).with_long_blocks(LongBlocks::KeepLastLine)
}

/// An FB2 book: long paragraphs are laid out by complete lines as they grow, and its pictures,
/// with `show_images`, are converted for the page into the `images` folder of `work_dir`.
fn fb2_book(source: &BookSource, config: RenderConfig, work_dir: &Path) -> Paginated<Fb2Source> {
    let fb2 = match &source.entry {
        Some(entry) => Fb2Source::new_zip_entry(&source.path, entry.clone()),
        None => Fb2Source::new(&source.path),
    };
    let book = if config.show_images {
        let dir = work_dir.join("images");
        let size = (config.viewport_width, config.viewport_height);
        let book = Paginated::new(fb2.with_images(Box::new(html::PageImages::new(dir.clone(), size))), config);
        book.with_image_names(move |handle| html::bmp_path(&dir, handle.0).to_string_lossy().into_owned())
    } else {
        Paginated::new(fb2, config)
    };
    book.with_long_blocks(LongBlocks::MovingMark)
}

fn epub_book(path: PathBuf, config: RenderConfig, work_dir: &Path) -> epub::EpubParser {
    let show_images = config.show_images;
    let parser = epub::EpubParser::new(path, config);
    if show_images { parser.with_images(work_dir.join("images")) } else { parser }
}

/// Creates the parser for a book.
///
/// FB2 and HTML are read straight from an archive; an EPUB book is an archive. Text and Markdown parsers need to seek, so
/// their archive entries are first unpacked into `work_dir`, the book's working folder on the
/// card. With `show_images` in the configuration, the pictures of an EPUB or FB2 book are
/// converted into its `images` folder.
pub fn open(source: &BookSource, config: RenderConfig, work_dir: &Path) -> io::Result<Box<dyn ContentParser>> {
    let format =
        source.format().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "unsupported book format"))?;
    let Some(entry) = &source.entry else {
        return Ok(match format {
            Format::Text => Box::new(Paginated::new(TextSource::new(&source.path), config)),
            Format::Markdown => Box::new(markdown_book(source.path.clone(), config)),
            Format::Fb2 => Box::new(fb2_book(source, config, work_dir)),
            Format::Html => Box::new(html_book(source, config)),
            Format::Epub => Box::new(epub_book(source.path.clone(), config, work_dir)),
        });
    };
    Ok(match format {
        Format::Fb2 => Box::new(fb2_book(source, config, work_dir)),
        Format::Html => Box::new(html_book(source, config)),
        Format::Epub => {
            // An EPUB book is an archive itself; one inside another archive is unpacked first.
            let unpacked = work_dir.join("content.epub");
            extract(source, entry, &unpacked)?;
            Box::new(epub_book(unpacked, config, work_dir))
        }
        Format::Text => {
            let unpacked = work_dir.join("content.txt");
            extract(source, entry, &unpacked)?;
            Box::new(Paginated::new(TextSource::new(unpacked), config))
        }
        Format::Markdown => {
            let unpacked = work_dir.join("content.md");
            extract(source, entry, &unpacked)?;
            Box::new(markdown_book(unpacked, config))
        }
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
        assert!(extract(&source, "big.txt", &target).is_err());
        assert!(!target.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn book_source_names() {
        assert_eq!(BookSource::file("/sd/Книги/роман.fb2").name(), "роман.fb2");
        assert_eq!(BookSource::zip_entry("/sd/a.zip", "папка/глава.md").name(), "глава.md");
    }
}
