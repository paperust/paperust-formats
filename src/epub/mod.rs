//! EPUB books (`.epub`): a zip archive of XHTML documents with a package file that orders them.
//!
//! The documents of the spine are read one after the other ([`crate::html::HtmlSource::epub`]),
//! each from a new page, as the C++ firmware does; pages are numbered through the book. The table
//! of contents gives the chapters ([`crate::html::HtmlBook`]): an entry that points at a document
//! starts on that document's first page, an entry with a fragment on the page of the element with
//! that id. The language of the book selects the hyphenation patterns. The style sheets of the
//! manifest style every document; as in the C++ firmware, a book with a style sheet that is
//! missing or larger than 64 KiB is read without any. With an image sink pictures are shown on
//! the pages.

mod legacy;
mod package;
mod toc;

use std::path::Path;
use std::sync::Arc;

#[doc(hidden)]
pub use legacy::LegacyEpubParser;
pub use package::{EpubPackage, read_package};
pub(crate) use package::{append_bounded, attribute, find_entry, folder_of, local_name, read_entry, resolve};
pub use toc::{TocEntry, read_toc};

use crate::html::css::{MAX_STYLE_SHEET_BYTES, StyleSheet};
use crate::zip::ZipArchive;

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

/// What a book is made of once its package is read.
pub(crate) struct EpubBook {
    pub package: EpubPackage,
    pub toc: Vec<TocEntry>,
    /// Name in the archive of each document of the spine, if it is there.
    pub entries: Vec<Option<String>>,
    /// Uncompressed size of each document of the spine.
    sizes: Vec<u64>,
    pub style_sheet: Option<Arc<StyleSheet>>,
}

impl EpubBook {
    /// Reads the package, the table of contents and the style sheets of the book at `path`.
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let archive = ZipArchive::open(path)?;
        let package = read_package(&archive)?;
        let toc = read_toc(&archive, &package);
        let found: Vec<Option<&crate::zip::ZipEntry>> =
            package.spine.iter().map(|path| package::find_entry(&archive, path)).collect();
        let entries = found.iter().map(|entry| entry.map(|entry| entry.name.clone())).collect();
        let sizes = found.iter().map(|entry| entry.map_or(0, |entry| entry.uncompressed_size)).collect();
        let style_sheet = load_style_sheets(&archive, &package);
        Ok(Self { package, toc, entries, sizes, style_sheet })
    }

    /// The uncompressed size of the document `spine`.
    pub fn size(&self, spine: u16) -> u64 {
        self.sizes.get(usize::from(spine)).copied().unwrap_or(0)
    }

    /// The uncompressed size of all documents.
    pub fn total_size(&self) -> u64 {
        self.sizes.iter().sum()
    }

    /// The ids of the document `spine` that the table of contents points at, in its order.
    pub fn anchor_ids(&self, spine: u16) -> Vec<String> {
        let Some(path) = self.package.spine.get(usize::from(spine)) else { return Vec::new() };
        self.toc.iter().filter(|entry| entry.href == *path).filter_map(|entry| entry.fragment.clone()).collect()
    }
}
