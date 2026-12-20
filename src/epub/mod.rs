//! EPUB books (`.epub`): a zip archive of XHTML documents with a package file that orders them.
//!
//! The documents of the spine are read one after the other ([`crate::html::HtmlSource::epub`]),
//! each from a new page, as the C++ firmware does; pages are numbered through the book. The table
//! of contents gives the chapters ([`EpubBook::toc`], [`crate::Chapters::Toc`]): an entry points
//! at a document of the spine, and an entry with a fragment at the element with that id, for
//! which the source emits an `Anchor`. The language of the book is a `Language` event, which
//! selects the hyphenation patterns of the layout. The style sheets of the manifest style every
//! document; as in the C++ firmware, a book with a style sheet that is missing or larger than
//! 64 KiB is read without any. With an image sink pictures are shown on the pages.

mod package;
mod toc;

use std::sync::Arc;

pub use package::{EpubPackage, read_package};
pub(crate) use package::{append_bounded, attribute, find_entry, folder_of, local_name, read_entry, resolve};
pub use toc::{MAX_TOC_ENTRIES, TocEntry, read_toc};

use crate::html::css::{CssRules, MAX_STYLE_SHEET_BYTES, StyleSheet};
use crate::zip::ZipArchive;

/// The rules of all style sheets of the book, as `rules` read them, or none if one of the sheets
/// is missing, damaged or cannot be used. An error is the card's: a book laid out without its
/// sheets would keep those pages.
fn load_style_sheets(
    archive: &ZipArchive,
    package: &EpubPackage,
    rules: CssRules,
) -> std::io::Result<Option<Arc<StyleSheet>>> {
    let mut sheet = StyleSheet::new(rules);
    for path in &package.style_sheets {
        let Some(css) = package::read_optional(archive, path, MAX_STYLE_SHEET_BYTES as u64)? else { return Ok(None) };
        if !sheet.add(&css) {
            return Ok(None);
        }
    }
    Ok((!sheet.is_empty()).then(|| Arc::new(sheet)))
}

/// What a book is made of once its package is read.
pub struct EpubBook {
    pub(crate) package: EpubPackage,
    pub(crate) toc: Vec<TocEntry>,
    /// Name in the archive of each document of the spine, if it is there.
    pub(crate) entries: Vec<Option<String>>,
    /// Uncompressed size of each document of the spine.
    sizes: Vec<u64>,
    pub(crate) style_sheet: Option<Arc<StyleSheet>>,
}

impl EpubBook {
    /// The package of the book.
    pub fn package(&self) -> &EpubPackage {
        &self.package
    }

    /// The table of contents, in its order.
    pub fn toc(&self) -> &[TocEntry] {
        &self.toc
    }

    /// The paths of the documents of the spine in the archive, in their order.
    pub fn spine(&self) -> &[String] {
        &self.package.spine
    }

    /// True if the document `spine` is in the archive. One that is not has no events: it starts
    /// where the next one does.
    pub fn has_document(&self, spine: u16) -> bool {
        self.entries.get(usize::from(spine)).is_some_and(Option::is_some)
    }

    /// Reads the package, the table of contents and the style sheets of the book in `archive`,
    /// the latter as `rules` read them. `should_abort` is polled between the documents of the
    /// spine, which may be thousands; an abort is an `Interrupted` error.
    // Once a book: kept out of the source's event loop, which would grow by a copy of it.
    #[inline(never)]
    pub(crate) fn open(
        archive: &ZipArchive,
        rules: CssRules,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> std::io::Result<Self> {
        let package = read_package(archive)?;
        let toc = read_toc(archive, &package)?;
        let mut entries = Vec::with_capacity(package.spine.len());
        let mut sizes = Vec::with_capacity(package.spine.len());
        // The lookups keep the file open; it is let go before the style sheets are read, which
        // open it for each sheet and its data.
        let mut lookups = archive.lookups();
        for path in &package.spine {
            if should_abort() {
                return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
            }
            let entry = package::find_entry_in(&mut lookups, path)?;
            sizes.push(entry.as_ref().map_or(0, |entry| entry.uncompressed_size));
            entries.push(entry.map(|entry| entry.name));
        }
        drop(lookups);
        let style_sheet = load_style_sheets(archive, &package, rules)?;
        Ok(Self { package, toc, entries, sizes, style_sheet })
    }

    /// The uncompressed size of the document `spine`.
    pub(crate) fn size(&self, spine: u16) -> u64 {
        self.sizes.get(usize::from(spine)).copied().unwrap_or(0)
    }

    /// The uncompressed size of all documents.
    pub(crate) fn total_size(&self) -> u64 {
        self.sizes.iter().sum()
    }

    /// The document of the spine that `href` (without its fragment) names, relative to the
    /// document `from`.
    pub(crate) fn spine_of(&self, from: u16, href: &str) -> Option<u16> {
        let base = self.package.spine.get(usize::from(from))?;
        let path = package::resolve(package::folder_of(base), href);
        // Paths compared with their `%XX` escapes decoded, on both sides.
        let decoded = |text: &str| package::percent_decode(text).unwrap_or_else(|| text.to_string());
        let path = decoded(&path);
        let index = self.package.spine.iter().position(|document| decoded(document) == path)?;
        u16::try_from(index).ok()
    }

    /// The ids of the document `spine` that the table of contents points at, in its order.
    pub(crate) fn anchor_ids(&self, spine: u16) -> Vec<String> {
        let Some(path) = self.package.spine.get(usize::from(spine)) else { return Vec::new() };
        self.toc.iter().filter(|entry| entry.href == *path).filter_map(|entry| entry.fragment.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_error_is_not_a_book_without_its_style_sheets_or_contents() {
        let dir = std::env::temp_dir().join(format!("paperust-epub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let opf = "<package><manifest><item id=\"d\" href=\"d.xhtml\" media-type=\"application/xhtml+xml\"/>\
                   <item id=\"s\" href=\"s.css\" media-type=\"text/css\"/>\
                   <item id=\"n\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\
                   </manifest><spine><itemref idref=\"d\"/></spine></package>";
        let container = r#"<container><rootfiles><rootfile full-path="OPS/content.opf"/></rootfiles></container>"#;
        let nav = r#"<html><body><nav epub:type="toc"><ol><li><a href="d.xhtml">d</a></li></ol></nav></body></html>"#;
        let entries: [(&str, &[u8], bool); 5] = [
            ("META-INF/container.xml", container.as_bytes(), true),
            ("OPS/content.opf", opf.as_bytes(), true),
            ("OPS/d.xhtml", b"<html><body><p>d</p></body></html>", true),
            ("OPS/s.css", b"p { font-weight: bold }", true),
            ("OPS/nav.xhtml", nav.as_bytes(), true),
        ];
        let path = dir.join("book.epub");
        std::fs::write(&path, crate::zip::tests::build_zip(&entries)).unwrap();
        let archive = ZipArchive::open(&path).unwrap();
        let mut package = read_package(&archive).unwrap();
        assert!(load_style_sheets(&archive, &package, CssRules::default()).unwrap().is_some());
        assert_eq!(read_toc(&archive, &package).unwrap().len(), 1);
        // A sheet the book does not have: the book goes without its sheets.
        package.style_sheets.push("OPS/missing.css".into());
        assert!(load_style_sheets(&archive, &package, CssRules::default()).unwrap().is_none());
        // The card fails (the file is gone): an error, not a book without sheets or contents.
        std::fs::remove_file(&path).unwrap();
        let error = load_style_sheets(&archive, &package, CssRules::default()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(read_toc(&archive, &package).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
