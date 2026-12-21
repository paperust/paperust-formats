//! HTML support shared by the EPUB and HTML formats: named entities, the conversion of
//! real-world HTML into something an XML parser accepts, and the events of a document.

pub mod css;
mod entities;
mod entity_table;
mod images;
pub(crate) use images::{Failure, MAX_IMAGE_FILE_BYTES, fnv1a64};
mod normalizer;
mod source;

pub use entities::lookup_entity;
pub(crate) use entities::{attribute_text, decoded_id, percent_decoded, reference_text};
pub use normalizer::Html5Normalizer;
pub use source::HtmlSource;
pub(crate) use source::{MAX_COLSPAN, MAX_ROWSPAN, span_value};
