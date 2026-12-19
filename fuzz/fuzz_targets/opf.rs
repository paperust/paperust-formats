#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

use paperust_formats::ZipArchive;
use paperust_formats::epub::{read_package, read_toc};

// The package document, with the input as content.opf, then the whole book.
fuzz_target!(|data: &[u8]| {
    let zip = common::zip_stored(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", common::CONTAINER),
        ("OEBPS/content.opf", data),
        ("OEBPS/a.xhtml", b"<html><body><p>Text.</p></body></html>"),
    ]);
    let path = common::scratch("package.epub");
    std::fs::write(&path, &zip).expect("scratch file");
    let Ok(archive) = ZipArchive::open(&path) else { return };
    if let Ok(package) = read_package(&archive) {
        let _ = read_toc(&archive, &package);
    }
    common::read_book("package-book.epub", &zip);
});
