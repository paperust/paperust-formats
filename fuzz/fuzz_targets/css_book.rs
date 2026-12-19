#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

// A style sheet and a document in an EPUB book, read to the end: the input up to its first
// zero byte is the style sheet, the rest the body of the document.
fuzz_target!(|data: &[u8]| {
    let (css, body) = data.split_at(data.iter().position(|byte| *byte == 0).unwrap_or(data.len()));
    let body = body.get(1..).unwrap_or_default();
    let mut document = b"<?xml version=\"1.0\"?><html><head><title>t</title></head><body>".to_vec();
    document.extend_from_slice(body);
    document.extend_from_slice(b"</body></html>");
    let opf = br#"<package><manifest><item id="d" href="d.xhtml" media-type="application/xhtml+xml"/><item id="s" href="s.css" media-type="text/css"/></manifest><spine><itemref idref="d"/><itemref idref="d"/></spine></package>"#;
    let book = common::zip_stored(&[
        ("META-INF/container.xml", common::CONTAINER),
        ("OEBPS/content.opf", opf),
        ("OEBPS/s.css", css),
        ("OEBPS/d.xhtml", &document),
    ]);
    common::read_book("book.epub", &book);
});
