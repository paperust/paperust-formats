#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

use paperust_formats::ZipArchive;
use paperust_formats::epub::{read_package, read_toc};

const OPF: &[u8] = br#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>T</dc:title></metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="a" href="a.xhtml" media-type="application/xhtml+xml"/>
    <item id="b" href="b/b.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx"><itemref idref="a"/><itemref idref="b"/></spine>
</package>"#;

// The navigation document or the NCX, chosen by the first byte, and the book it leads into.
fuzz_target!(|data: &[u8]| {
    let Some((selector, toc)) = data.split_first() else { return };
    let (nav, ncx): (&[u8], &[u8]) = if selector & 1 == 0 { (toc, b"") } else { (b"", toc) };
    let zip = common::zip_stored(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", common::CONTAINER),
        ("OEBPS/content.opf", OPF),
        ("OEBPS/nav.xhtml", nav),
        ("OEBPS/toc.ncx", ncx),
        ("OEBPS/a.xhtml", b"<html><body><h1 id=\"x\">One</h1><p>Text.</p></body></html>"),
        ("OEBPS/b/b.xhtml", b"<html><body><p id=\"y\">Two.</p></body></html>"),
    ]);
    let path = common::scratch("toc.epub");
    std::fs::write(&path, &zip).expect("scratch file");
    let Ok(archive) = ZipArchive::open(&path) else { return };
    if let Ok(package) = read_package(&archive) {
        let _ = read_toc(&archive, &package);
    }
    common::read_book("toc-book.epub", &zip);
});
