//! Covers and thumbnails of books: where they are found and what is made of them.

#[allow(dead_code)]
mod corpus;

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use paperust_formats::cover::{CoverOutcome, CoverRequest, book_cover, book_thumbnail};
use paperust_formats::{BookSource, ZipArchive};
use paperust_image::{BmpReader, ConvertConfig, convert_image, is_packed_cover};

const SCREEN: CoverRequest = CoverRequest { max_width: 480, max_height: 800 };

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata")).join(path)
}

fn image(name: &str) -> Vec<u8> {
    std::fs::read(testdata(&format!("images/{name}"))).unwrap()
}

/// A picture larger than a thumbnail, from the book with pictures.
fn tall_png() -> Vec<u8> {
    let archive = ZipArchive::open(&testdata("books/images.epub")).unwrap();
    let entry = archive.entries().iter().find(|entry| entry.name == "OEBPS/images/tall.png").unwrap();
    let mut data = Vec::new();
    archive.read(entry).unwrap().read_to_end(&mut data).unwrap();
    data
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-cover-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("card")).unwrap();
    dir
}

const CONTAINER: &str = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;

fn epub(dir: &Path, name: &str, opf_extra: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let opf = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf"><metadata/>{opf_extra}<spine><itemref idref="t"/></spine></package>"#
    );
    let opf = if opf.contains("<manifest>") {
        opf
    } else {
        opf.replace("<spine>", r#"<manifest><item id="t" href="t.xhtml"/></manifest><spine>"#)
    };
    let text = b"<html><body><p>Text</p></body></html>";
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/t.xhtml", text),
    ];
    entries.extend_from_slice(files);
    let path = dir.join("card").join(name);
    std::fs::write(&path, corpus::zip_stored(&entries)).unwrap();
    path
}

/// The cover the converter makes of these image bytes.
fn converted(data: &[u8]) -> Vec<u8> {
    let config = ConvertConfig { max_width: 480, max_height: 800, one_bit: true, progressive_jpeg: true };
    let mut out = Vec::new();
    convert_image(Cursor::new(data.to_vec()), &mut out, &config, &mut || false).unwrap();
    out
}

fn cover_of(source: &BookSource, work: &Path) -> Vec<u8> {
    match book_cover(source, work, SCREEN, &mut || false) {
        CoverOutcome::Ready(path) => std::fs::read(path).unwrap(),
        other => panic!("no cover: {other:?}"),
    }
}

#[test]
fn epub_cover_image_property() {
    let dir = fresh_dir("property");
    let manifest = r#"<manifest><item id="t" href="t.xhtml"/><item id="x" href="img/c.jpg" properties="cover-image"/><item id="cover" href="img/other.png"/></manifest>"#;
    let jpeg = image("jpeg444.jpg");
    let book = epub(
        &dir,
        "book.epub",
        manifest,
        &[("OEBPS/img/c.jpg", &jpeg), ("OEBPS/img/other.png", &image("png_rgb.png"))],
    );
    let work = dir.join("work");
    assert_eq!(cover_of(&BookSource::file(&book), &work), converted(&jpeg));
    // Made once: the next request finds it.
    std::fs::remove_file(&book).unwrap();
    assert_eq!(cover_of(&BookSource::file(&book), &work), converted(&jpeg));
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 1, "only cover.bmp is left");
}

#[test]
fn epub_cover_page_gives_its_largest_picture() {
    let dir = fresh_dir("page");
    let guide = r#"<guide><reference type="cover" href="text/cover.xhtml"/></guide>"#;
    let page = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><img src="../img/small.png"/><img src="../img/big.jpg"/><img src="../img/missing.jpg"/></body></html>"#;
    let jpeg = image("jpeg444.jpg");
    let book = epub(
        &dir,
        "book.epub",
        guide,
        &[
            ("OEBPS/text/cover.xhtml", page),
            ("OEBPS/img/small.png", &image("png_palette.png")),
            ("OEBPS/img/big.jpg", &jpeg),
        ],
    );
    // 200 x 150 beats 180 x 120.
    assert_eq!(cover_of(&BookSource::file(&book), &dir.join("work")), converted(&jpeg));
}

#[test]
fn epub_landmarks_and_usual_paths() {
    let dir = fresh_dir("landmarks");
    let manifest =
        r#"<manifest><item id="t" href="t.xhtml"/><item id="nav" href="nav.xhtml" properties="nav"/></manifest>"#;
    let nav = br#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="landmarks"><a epub:type="cover" href="img/front.png"/></nav></body></html>"#;
    let png = image("png_gray8.png");
    let book = epub(&dir, "nav.epub", manifest, &[("OEBPS/nav.xhtml", nav), ("OEBPS/img/front.png", &png)]);
    assert_eq!(cover_of(&BookSource::file(&book), &dir.join("work-nav")), converted(&png));

    let usual = epub(&dir, "usual.epub", "", &[("OEBPS/Images/cover.png", &png)]);
    assert_eq!(cover_of(&BookSource::file(&usual), &dir.join("work-usual")), converted(&png));

    let none = epub(&dir, "none.epub", "", &[]);
    assert_eq!(
        book_cover(&BookSource::file(&none), &dir.join("work-none"), SCREEN, &mut || false),
        CoverOutcome::Unavailable
    );
}

#[test]
fn an_image_next_to_the_book_comes_first() {
    let dir = fresh_dir("sidecar");
    let manifest =
        r#"<manifest><item id="t" href="t.xhtml"/><item id="x" href="c.jpg" properties="cover-image"/></manifest>"#;
    let book = epub(&dir, "Книга.epub", manifest, &[("OEBPS/c.jpg", &image("jpeg444.jpg"))]);
    let png = image("png_rgb.png");
    std::fs::write(dir.join("card/Книга.png"), &png).unwrap();
    std::fs::write(dir.join("card/cover.jpg"), b"not an image").unwrap();
    assert_eq!(cover_of(&BookSource::file(&book), &dir.join("work")), converted(&png));

    // A text file has only the image next to it; without one the search is not repeated.
    std::fs::write(dir.join("card/notes.txt"), "text").unwrap();
    let notes = BookSource::file(dir.join("card/notes.txt"));
    let work = dir.join("work-txt");
    assert_eq!(book_cover(&notes, &work, SCREEN, &mut || false), CoverOutcome::Unavailable);
    std::fs::write(dir.join("card/notes.png"), &png).unwrap();
    assert_eq!(book_cover(&notes, &work, SCREEN, &mut || false), CoverOutcome::Unavailable);
    std::fs::remove_file(work.join(".cover.failed")).unwrap();
    assert_eq!(cover_of(&notes, &work), converted(&png));
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for (index, chunk) in data.chunks(3).enumerate() {
        if index % 19 == 0 {
            out.push('\n');
        }
        let bits = chunk.iter().enumerate().fold(0u32, |bits, (i, byte)| bits | u32::from(*byte) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { ALPHABET[(bits >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn fb2(cover: &[u8], encoding: &str) -> Vec<u8> {
    format!(
        r##"<?xml version="1.0" encoding="{encoding}"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
<description><title-info><book-title>Ti&amp;tle</book-title><coverpage><image l:href="#other.png"/><image l:href="#cover.png"/></coverpage></title-info>
<document-info><book-title>Other</book-title></document-info></description>
<body><section><p>Text</p></section></body>
<binary id="cover.png" content-type="image/png">AAAA</binary>
<binary id="other.png" content-type="image/png">AAAA</binary>
<binary content-type="image/png" id="cover.png">{}</binary>
</FictionBook>"##,
        base64(cover)
    )
    .into_bytes()
}

#[test]
fn fb2_cover_is_decoded_from_its_binary() {
    let dir = fresh_dir("fb2");
    let png = image("png_palette.png");
    let book = dir.join("card/book.fb2");
    std::fs::write(&book, fb2(&png, "utf-8")).unwrap();
    assert_eq!(cover_of(&BookSource::file(&book), &dir.join("work")), converted(&png));

    // In a zip archive, and named after its title next to it.
    let zipped = dir.join("card/book.fb2.zip");
    std::fs::write(&zipped, corpus::zip_stored(&[("book.fb2", &fb2(&png, "windows-1251"))])).unwrap();
    assert_eq!(cover_of(&BookSource::zip_entry(&zipped, "book.fb2"), &dir.join("work-zip")), converted(&png));
    let jpeg = image("jpeg444.jpg");
    std::fs::write(dir.join("card/Ti&tle.jpg"), &jpeg).unwrap();
    assert_eq!(cover_of(&BookSource::file(&book), &dir.join("work-title")), converted(&jpeg));

    // A broken binary gives no cover.
    std::fs::remove_file(dir.join("card/Ti&tle.jpg")).unwrap();
    let mut broken = fb2(&png, "utf-8");
    let at = broken.windows(6).rposition(|window| window == b"cover.").unwrap() + 40;
    broken[at] = b'*';
    std::fs::write(dir.join("card/broken.fb2"), broken).unwrap();
    let source = BookSource::file(dir.join("card/broken.fb2"));
    let work = dir.join("work-broken");
    assert_eq!(book_cover(&source, &work, SCREEN, &mut || false), CoverOutcome::Unavailable);
    // Not searched again while the mark is there.
    assert!(work.join(".cover.failed").exists());
    std::fs::write(dir.join("card/broken.png"), &png).unwrap();
    assert_eq!(book_cover(&source, &work, SCREEN, &mut || false), CoverOutcome::Unavailable);
}

fn bmp_size(path: &Path) -> (i32, i32) {
    let bitmap = BmpReader::new(std::fs::File::open(path).unwrap(), false).unwrap();
    assert!(is_packed_cover(&bitmap, 0, 0));
    (bitmap.width(), bitmap.height())
}

#[test]
fn thumbnails_are_reduced_covers() {
    let dir = fresh_dir("thumb");
    let manifest =
        r#"<manifest><item id="t" href="t.xhtml"/><item id="x" href="c.png" properties="cover-image"/></manifest>"#;
    let book = epub(&dir, "book.epub", manifest, &[("OEBPS/c.png", &tall_png())]);
    let work = dir.join("work");
    let CoverOutcome::Ready(thumbnail) = book_thumbnail(&BookSource::file(&book), &work, SCREEN, &mut || false) else {
        panic!("no thumbnail")
    };
    // 600 x 1000 is converted to 480 x 800 and reduced to 264 x 440.
    assert_eq!(bmp_size(&work.join("cover.bmp")), (480, 800));
    assert_eq!(bmp_size(&thumbnail), (264, 440));

    // A small cover is its own thumbnail.
    let small = epub(&dir, "small.epub", manifest, &[("OEBPS/c.png", &image("png_rgb.png"))]);
    let work = dir.join("work-small");
    let CoverOutcome::Ready(thumbnail) = book_thumbnail(&BookSource::file(&small), &work, SCREEN, &mut || false) else {
        panic!("no thumbnail")
    };
    assert_eq!(std::fs::read(thumbnail).unwrap(), std::fs::read(work.join("cover.bmp")).unwrap());
}

#[test]
fn a_request_to_stop_leaves_nothing_behind() {
    let dir = fresh_dir("abort");
    let manifest =
        r#"<manifest><item id="t" href="t.xhtml"/><item id="x" href="c.png" properties="cover-image"/></manifest>"#;
    let book = epub(&dir, "book.epub", manifest, &[("OEBPS/c.png", &tall_png())]);
    let work = dir.join("work");
    for stop_after in [0, 1, 3, 10, 100] {
        let mut calls = 0;
        let outcome = book_thumbnail(&BookSource::file(&book), &work, SCREEN, &mut || {
            calls += 1;
            calls > stop_after
        });
        assert_eq!(outcome, CoverOutcome::Cancelled, "stop after {stop_after} checks");
        let left: Vec<_> =
            std::fs::read_dir(&work).map(|dir| dir.flatten().map(|e| e.file_name()).collect()).unwrap_or_default();
        assert!(left.is_empty(), "stop after {stop_after}: {left:?}");
    }
    assert!(matches!(book_thumbnail(&BookSource::file(&book), &work, SCREEN, &mut || false), CoverOutcome::Ready(_)));
}

#[test]
fn metadata_names_the_book_for_the_home_screen() {
    use paperust_formats::cover::{BookMetadata, book_metadata};
    let dir = std::env::temp_dir().join(format!("paperust-metadata-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fb2 = dir.join("Файл книги.fb2");
    std::fs::write(
        &fb2,
        "<?xml version=\"1.0\"?><FictionBook><description><title-info>\
         <author><first-name>Долор</first-name><middle-name>С.</middle-name><last-name>Аметов</last-name></author>\
         <author><last-name>Tom &amp; Co</last-name></author><author><nickname>x</nickname></author>\
         <book-title>\n  Лорем\nипсум </book-title></title-info>\
         <document-info><author><first-name>Not</first-name></author></document-info></description><body/></FictionBook>",
    )
    .unwrap();
    assert_eq!(
        book_metadata(&BookSource::file(&fb2)),
        BookMetadata { title: "Лорем ипсум".into(), author: "Долор Аметов, Tom & Co".into() }
    );
    // Without a title the file names the book; other formats are named by the file.
    std::fs::write(&fb2, "<FictionBook><description><title-info/></description></FictionBook>").unwrap();
    assert_eq!(book_metadata(&BookSource::file(&fb2)).title, "Файл книги");
    let txt = dir.join("notes.txt");
    std::fs::write(&txt, "Text").unwrap();
    assert_eq!(book_metadata(&BookSource::file(&txt)), BookMetadata { title: "notes".into(), author: String::new() });
    let epub = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/books/reference.epub");
    let epub_meta = book_metadata(&BookSource::file(&epub));
    assert!(!epub_meta.title.is_empty() && epub_meta.title != "reference", "{epub_meta:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn metadata_follows_expat_on_empty_elements_and_stops_at_title_info() {
    use paperust_formats::cover::book_metadata;
    let dir = std::env::temp_dir().join(format!("paperust-metadata-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let book = dir.join("book.fb2");
    let meta = |xml: &str| {
        std::fs::write(&book, xml).unwrap();
        let found = book_metadata(&BookSource::file(&book));
        (found.title, found.author)
    };
    assert_eq!(
        meta(
            "<FictionBook><description><title-info><author><first-name/><middle-name>N</middle-name><last-name><![CDATA[T]]></last-name></author><book-title/><annotation>Long</annotation></title-info></description></FictionBook>"
        ),
        (String::new(), "T".to_string())
    );
    assert_eq!(
        meta(
            "<FictionBook><description><title-info/><document-info><author><first-name>Doc</first-name></author><book-title>X</book-title></document-info></description></FictionBook>"
        ),
        ("book".to_string(), String::new())
    );
    assert_eq!(
        meta(
            "<FictionBook><description><title-info><author><last-name>A</last-name></author><book-title>\u{b}First\u{b}</book-title></title-info><title-info><author><last-name>B</last-name></author><book-title>Second</book-title></title-info></description></FictionBook>"
        ),
        ("First".to_string(), "A".to_string())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
