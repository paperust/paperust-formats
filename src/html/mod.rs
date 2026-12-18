//! HTML support shared by the EPUB and HTML formats: named entities, the conversion of
//! real-world HTML into something an XML parser accepts, and the layout of a document.

mod chapter;
pub mod css;
mod entities;
mod entity_table;
mod images;
pub(crate) use images::{CachedImage, Failure, ImageCache, MAX_IMAGE_FILE_BYTES, Outcome, PageImages, bmp_path};
mod normalizer;

pub use chapter::HtmlChapterParser;
pub(crate) use chapter::{attribute_text, reference_text};
pub use entities::lookup_entity;
pub use normalizer::Html5Normalizer;
