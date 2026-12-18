//! HTML support shared by the EPUB and HTML formats: named entities, the conversion of
//! real-world HTML into something an XML parser accepts, and the layout of a document.

mod book;
pub mod css;
mod entities;
mod entity_table;
mod images;
pub(crate) use images::{Failure, MAX_IMAGE_FILE_BYTES, PageImages, bmp_path, fnv1a64};
mod normalizer;
mod source;

pub use book::HtmlBook;
pub use entities::lookup_entity;
pub(crate) use entities::{attribute_text, reference_text};
pub use normalizer::Html5Normalizer;
pub use source::HtmlSource;
