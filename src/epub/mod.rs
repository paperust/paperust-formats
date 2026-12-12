//! EPUB books (`.epub`): a zip archive of XHTML documents with a package file that orders them.
//!
//! The documents of the spine are laid out one after the other, each from a new page, as the
//! C++ firmware does; pages are numbered through the book. The table of contents gives the
//! chapters: an entry that points at a document starts on that document's first page, an entry
//! with a fragment on the page of the element with that id. The language of the book selects
//! the hyphenation patterns. The style sheets of the manifest style every document; as in the
//! C++ firmware, a book with a style sheet that is missing or larger than 64 KiB is read without
//! any. With an image folder ([`EpubParser::with_images`]) pictures are shown on the pages.

mod package;
mod toc;

use std::path::PathBuf;
use std::sync::Arc;

use paperust_hyphen::Hyphenator;
use paperust_layout::{ContentParser, MAX_SECTIONS, Page, RenderConfig, Section, TextMeasure};

pub use package::{EpubPackage, read_package};
pub(crate) use package::{append_bounded, attribute, find_entry, folder_of, local_name, read_entry, resolve};
pub use toc::{TocEntry, read_toc};

use crate::html::HtmlChapterParser;
use crate::html::css::{MAX_STYLE_SHEET_BYTES, StyleSheet};
use crate::zip::ZipArchive;

/// What the parser knows once the package is read.
struct Book {
    package: EpubPackage,
    toc: Vec<TocEntry>,
    /// Name in the archive of each document of the spine, if it is there.
    entries: Vec<Option<String>>,
    /// Uncompressed size of each document of the spine.
    sizes: Vec<u64>,
    hyphenator: Hyphenator,
    style_sheet: Option<Arc<StyleSheet>>,
}

/// The rules of all style sheets of the book, or none if one of them cannot be used.
fn load_style_sheets(archive: &ZipArchive, package: &EpubPackage) -> Option<Arc<StyleSheet>> {
    let mut sheet = StyleSheet::default();
    for path in &package.style_sheets {
        let css = package::read_entry(archive, path, MAX_STYLE_SHEET_BYTES as u64).ok()?;
        if !sheet.add(&css) {
            return None;
        }
    }
    (!sheet.is_empty()).then(|| Arc::new(sheet))
}

/// Resumable parser of an EPUB book.
pub struct EpubParser {
    path: PathBuf,
    config: RenderConfig,
    /// Folder of the converted pictures; without one, pictures are placeholders.
    image_dir: Option<PathBuf>,
    book: Option<Book>,
    /// Index in the spine of the document being laid out, and its parser.
    chapter_index: usize,
    chapter: Option<HtmlChapterParser>,
    /// For the open document: the table of contents entries that point into it by id, in the
    /// order of the ids given to its parser.
    chapter_anchor_entries: Vec<usize>,
    /// First page of each document of the spine, once it is reached.
    chapter_starts: Vec<Option<u32>>,
    /// Page of each table of contents entry, once known.
    entry_pages: Vec<Option<u32>>,
    /// Entries of the table of contents already given out as sections.
    entries_done: usize,
    sections: Vec<Section>,
    pages_total: u32,
    consumed_before: u64,
    has_more: bool,
}

impl EpubParser {
    pub fn new(path: impl Into<PathBuf>, config: RenderConfig) -> Self {
        Self {
            path: path.into(),
            config,
            image_dir: None,
            book: None,
            chapter_index: 0,
            chapter: None,
            chapter_anchor_entries: Vec::new(),
            chapter_starts: Vec::new(),
            entry_pages: Vec::new(),
            entries_done: 0,
            sections: Vec::new(),
            pages_total: 0,
            consumed_before: 0,
            has_more: true,
        }
    }

    /// Shows the pictures of the book, converted into the folder `dir`.
    pub fn with_images(mut self, dir: PathBuf) -> Self {
        self.image_dir = Some(dir);
        self
    }

    /// The package of the book, once the first batch has read it.
    pub fn package(&self) -> Option<&EpubPackage> {
        self.book.as_ref().map(|book| &book.package)
    }

    /// The table of contents, once the first batch has read it.
    pub fn toc(&self) -> &[TocEntry] {
        self.book.as_ref().map_or(&[], |book| &book.toc)
    }

    fn open_book(&mut self) -> std::io::Result<()> {
        let archive = ZipArchive::open(&self.path)?;
        let package = read_package(&archive)?;
        let toc = read_toc(&archive, &package);
        let found: Vec<Option<&crate::zip::ZipEntry>> =
            package.spine.iter().map(|path| package::find_entry(&archive, path)).collect();
        let entries = found.iter().map(|entry| entry.map(|entry| entry.name.clone())).collect();
        let sizes = found.iter().map(|entry| entry.map_or(0, |entry| entry.uncompressed_size)).collect();
        let hyphenator = Hyphenator::for_language(&package.language);
        let style_sheet = load_style_sheets(&archive, &package);
        self.chapter_starts = vec![None; package.spine.len()];
        self.entry_pages = vec![None; toc.len()];
        self.book = Some(Book { package, toc, entries, sizes, hyphenator, style_sheet });
        Ok(())
    }

    /// Opens the next document of the spine; false when the book is done.
    fn open_chapter(&mut self) -> bool {
        let Some(book) = &self.book else { return false };
        while self.chapter_index < book.package.spine.len() {
            let index = self.chapter_index;
            self.chapter_starts[index] = Some(self.pages_total);
            let Some(entry) = book.entries[index].clone() else {
                // A document missing from the archive has no pages.
                self.chapter_index += 1;
                continue;
            };
            let path = &book.package.spine[index];
            self.chapter_anchor_entries = (0..book.toc.len())
                .filter(|&entry| book.toc[entry].href == *path && book.toc[entry].fragment.is_some())
                .collect();
            let ids =
                self.chapter_anchor_entries.iter().filter_map(|&entry| book.toc[entry].fragment.clone()).collect();
            let mut chapter = HtmlChapterParser::new(&self.path, Some(entry), self.config.clone(), book.hyphenator)
                .with_style_sheet(book.style_sheet.clone())
                .with_anchors(ids);
            if let Some(dir) = &self.image_dir {
                chapter = chapter.with_images(dir.clone());
            }
            self.chapter = Some(chapter);
            return true;
        }
        false
    }

    /// Records the pages of the open document's entries and moves to the next document.
    fn close_chapter(&mut self) {
        let start = self.chapter_starts[self.chapter_index].unwrap_or(self.pages_total);
        if let Some(chapter) = self.chapter.take() {
            for (position, &entry) in self.chapter_anchor_entries.iter().enumerate() {
                // An id that is not in the document leads to the document's start.
                self.entry_pages[entry] = Some(start + chapter.anchor_page(position).unwrap_or(0));
            }
        }
        if let Some(book) = &self.book {
            self.consumed_before += book.sizes[self.chapter_index];
        }
        self.chapter_index += 1;
        self.chapter_anchor_entries.clear();
    }

    /// Gives out the entries of the table of contents whose pages are known, in their order.
    fn update_sections(&mut self) {
        let Some(book) = &self.book else { return };
        if book.toc.is_empty() {
            // Without a table of contents every document of the spine is a chapter.
            while self.sections.len() < MAX_SECTIONS
                && let Some(Some(page)) = self.chapter_starts.get(self.sections.len())
            {
                self.sections.push(Section { page: *page, title: String::new() });
            }
            return;
        }
        while self.entries_done < book.toc.len() && self.sections.len() < MAX_SECTIONS {
            let entry = &book.toc[self.entries_done];
            let Some(spine_index) = book.package.spine.iter().position(|path| *path == entry.href) else {
                // An entry outside the spine leads nowhere.
                self.entries_done += 1;
                continue;
            };
            let page = match &entry.fragment {
                None => self.chapter_starts[spine_index],
                Some(_) => self.entry_pages[self.entries_done],
            };
            let Some(page) = page else { break };
            self.sections.push(Section { page, title: entry.title.clone() });
            self.entries_done += 1;
        }
    }
}

impl ContentParser for EpubParser {
    fn parse_pages(
        &mut self,
        measure: &dyn TextMeasure,
        on_page: &mut dyn FnMut(Page),
        max_pages: u32,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> bool {
        if self.book.is_none() && self.open_book().is_err() {
            self.has_more = false;
            return false;
        }
        let mut produced = 0u32;
        loop {
            if self.chapter.is_none() && !self.open_chapter() {
                self.has_more = false;
                self.update_sections();
                return true;
            }
            self.update_sections();
            let budget = if max_pages == 0 { 0 } else { max_pages - produced };
            let Some(chapter) = self.chapter.as_mut() else { return false };
            let pages_total = &mut self.pages_total;
            let mut stopped = false;
            let ok = chapter.parse_pages(
                measure,
                &mut |page| {
                    produced += 1;
                    *pages_total += 1;
                    on_page(page);
                },
                budget,
                &mut || {
                    let stop = should_abort();
                    stopped |= stop;
                    stop
                },
            );
            if !ok && stopped {
                // Stopped from outside. The parser cannot continue the book; the caller starts over.
                return false;
            }
            if !chapter.has_more_content() || !ok {
                // A document that cannot be read ends where it stopped.
                self.close_chapter();
                self.update_sections();
            }
            if self.chapter.is_some() || (max_pages > 0 && produced >= max_pages) {
                self.has_more = self.chapter.is_some()
                    || self.book.as_ref().is_some_and(|book| self.chapter_index < book.package.spine.len());
                if !self.has_more {
                    self.update_sections();
                }
                return true;
            }
        }
    }

    fn has_more_content(&self) -> bool {
        self.has_more
    }

    fn progress(&self) -> (u64, u64) {
        let total = self.book.as_ref().map_or(0, |book| book.sizes.iter().sum());
        let current = self.chapter.as_ref().map_or(0, |chapter| chapter.progress().0);
        (self.consumed_before + current, total)
    }

    fn sections(&self) -> &[Section] {
        &self.sections
    }
}
