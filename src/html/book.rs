//! HTML files and EPUB books as [`ContentParser`]s: their events ([`HtmlSource`]) laid out by the
//! paginator's HTML rules, with the chapters of the book.

use std::path::{Path, PathBuf};

use paperust_layout::{ContentParser, LongBlocks, MAX_SECTIONS, Page, Paginated, RenderConfig, Section, TextMeasure};

use super::{HtmlSource, PageImages, bmp_path};
use crate::epub::{EpubPackage, TocEntry};

/// The pages of an HTML file or an EPUB book.
///
/// The chapters of an HTML file are its headings ([`HtmlSource::with_header_sections`]). Those of
/// an EPUB book are the entries of its table of contents, in its order, each given out once its
/// page is known: an entry that points at a document starts on the document's first page, one
/// with a fragment on the page of the element with that id, or on the document's first page if
/// the document has no such element (or an earlier entry has the same fragment). An entry that
/// points outside the spine is left out; one with a fragment in a document missing from the
/// archive holds back the entries after it. A book without a table of contents has a chapter
/// for every document of the spine.
pub struct HtmlBook {
    book: Paginated<HtmlSource>,
    epub: bool,
    /// Entries of the table of contents already given out as sections.
    entries_done: usize,
    sections: Vec<Section>,
}

impl HtmlBook {
    /// The pages of `source`. Long paragraphs are laid out by complete lines where the filler
    /// before the events checked their size.
    pub fn new(source: HtmlSource, config: RenderConfig) -> Self {
        Self::with(Paginated::new(source, config))
    }

    /// An HTML file, or the file `entry` of the zip archive at `path`, as a book: its headings are
    /// its chapters. Like the C++ firmware, it has no hyphenation language and no style sheet.
    pub fn html(path: impl Into<PathBuf>, entry: Option<String>, config: RenderConfig) -> Self {
        Self::new(HtmlSource::html(path, entry).with_header_sections(), config)
    }

    /// The EPUB book at `path`. With `images`, its pictures are converted for the page into that
    /// folder and shown.
    pub fn epub(path: impl Into<PathBuf>, config: RenderConfig, images: Option<&Path>) -> Self {
        let source = HtmlSource::epub(path);
        let Some(dir) = images else { return Self::new(source, config) };
        let dir = dir.to_path_buf();
        let size = (config.viewport_width, config.viewport_height);
        let source = source.with_images(Box::new(PageImages::new(dir.clone(), size)));
        let book = Paginated::new(source, config)
            .with_image_names(move |handle| bmp_path(&dir, handle.0).to_string_lossy().into_owned());
        Self::with(book)
    }

    /// Like [`Self::new`], with a paginator already set up (pictures named).
    pub fn with(book: Paginated<HtmlSource>) -> Self {
        let epub = book.source().is_epub();
        let book = book.with_html_blocks().with_long_blocks(LongBlocks::MarkAtSoftBreak);
        Self { book, epub, entries_done: 0, sections: Vec::new() }
    }

    /// The package of the EPUB book, once the first batch has read it.
    pub fn package(&self) -> Option<&EpubPackage> {
        self.book.source().book().map(|book| &book.package)
    }

    /// The table of contents of the EPUB book, once the first batch has read it.
    pub fn toc(&self) -> &[TocEntry] {
        self.book.source().book().map_or(&[], |book| &book.toc)
    }

    /// The source of the events.
    pub fn source(&self) -> &HtmlSource {
        self.book.source()
    }

    /// The first page of the document `spine`, once the paginator reached it or went past it.
    fn document_start(&self, spine: u16, finished: bool) -> Option<u32> {
        let paginator = self.book.paginator();
        // A document without events (missing, unreadable) starts where the next one does, and
        // one after the last on the last page.
        paginator.part_start(spine).or_else(|| finished.then(|| paginator.page_count().saturating_sub(1)))
    }

    /// Gives out the entries of the table of contents whose pages are known, in their order.
    fn update_sections(&mut self) {
        let Some(book) = self.book.source().book() else { return };
        let paginator = self.book.paginator();
        let finished = !self.book.has_more_content();
        let spine_len = book.package.spine.len();
        if book.toc.is_empty() {
            // Without a table of contents every document of the spine is a chapter.
            while self.sections.len() < MAX_SECTIONS && self.sections.len() < spine_len {
                let spine = self.sections.len() as u16;
                let Some(page) = self.document_start(spine, finished) else { break };
                self.sections.push(Section { page, title: String::new() });
            }
            return;
        }
        while self.entries_done < book.toc.len() && self.sections.len() < MAX_SECTIONS {
            let entry = &book.toc[self.entries_done];
            let Some(spine) = book.package.spine.iter().position(|path| *path == entry.href) else {
                // An entry outside the spine leads nowhere.
                self.entries_done += 1;
                continue;
            };
            let spine = spine as u16;
            let page = match &entry.fragment {
                None => self.document_start(spine, finished),
                // An id is known once its document is laid out to its end; a document missing
                // from the archive never is, and its entries take where it would start.
                Some(_) if book.entries[usize::from(spine)].is_none() => self.document_start(spine, finished),
                Some(_) if !finished && paginator.parts_done() <= spine => None,
                Some(fragment) => {
                    let earlier = book.toc[..self.entries_done]
                        .iter()
                        .any(|other| other.href == entry.href && other.fragment.as_ref() == Some(fragment));
                    let anchor = if earlier { None } else { paginator.anchor_page(spine, fragment) };
                    anchor.or_else(|| self.document_start(spine, true))
                }
            };
            let Some(mut page) = page else { break };
            if finished {
                // No chapter starts past the last page (an anchor bound to the empty end of a
                // book).
                page = page.min(paginator.page_count().saturating_sub(1));
            }
            self.sections.push(Section { page, title: entry.title.clone() });
            self.entries_done += 1;
        }
    }
}

impl ContentParser for HtmlBook {
    fn parse_pages(
        &mut self,
        measure: &dyn TextMeasure,
        on_page: &mut dyn FnMut(Page),
        max_pages: u32,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> bool {
        // CSS lengths in em are lengths in lines of the font.
        let width = self.book.paginator().config().viewport_width;
        let em = u16::try_from(measure.line_height().max(0)).unwrap_or(u16::MAX);
        self.book.source_mut().set_em(em, width);
        let ok = self.book.parse_pages(measure, on_page, max_pages, should_abort);
        if self.epub {
            self.update_sections();
        }
        ok
    }

    fn has_more_content(&self) -> bool {
        // A book whose package cannot be read has no pages.
        self.book.has_more_content() && !self.book.source().is_broken()
    }

    fn progress(&self) -> (u64, u64) {
        self.book.progress()
    }

    fn sections(&self) -> &[Section] {
        if self.epub { &self.sections } else { self.book.sections() }
    }
}
