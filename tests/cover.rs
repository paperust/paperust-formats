//! Where the cover of a book is found, and what names the book on the home screen.

#[allow(dead_code)]
mod corpus;

use std::path::{Path, PathBuf};

use paperust_formats::cover::{CoverStep, find_cover};
use paperust_formats::{BookSource, ZipLimits};

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata")).join(path)
}

fn image(name: &str) -> Vec<u8> {
    std::fs::read(testdata(&format!("images/{name}"))).unwrap()
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-find-cover-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("card")).unwrap();
    std::fs::create_dir_all(dir.join("work")).unwrap();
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

/// The images the search gives the converter, in order, while the converter refuses the first
/// `refuse` of them; and what the search ends with. Nothing of the search is left in `work`.
fn offered(source: &BookSource, work: &Path, refuse: usize) -> (Vec<Vec<u8>>, CoverStep) {
    let mut images = Vec::new();
    let step = find_cover(
        source,
        work,
        &mut |path, _| {
            images.push(std::fs::read(path).unwrap());
            if images.len() > refuse { CoverStep::Done } else { CoverStep::NotFound }
        },
        &mut || false,
        ZipLimits::DEFAULT,
    );
    let left: Vec<_> = std::fs::read_dir(work).unwrap().flatten().map(|entry| entry.file_name()).collect();
    assert!(left.is_empty(), "left behind: {left:?}");
    (images, step)
}

#[test]
fn epub_covers_come_in_the_order_of_the_cpp_firmware() {
    let dir = fresh_dir("epub");
    let work = dir.join("work");
    let manifest = r#"<manifest><item id="t" href="t.xhtml"/><item id="x" href="img/c.jpg" properties="cover-image"/><item id="cover" href="img/other.png"/></manifest>"#;
    let (jpeg, png) = (image("jpeg444.jpg"), image("png_rgb.png"));
    let book = epub(&dir, "book.epub", manifest, &[("OEBPS/img/c.jpg", &jpeg), ("OEBPS/img/other.png", &png)]);
    let source = BookSource::file(&book);
    assert_eq!(offered(&source, &work, 0), (vec![jpeg.clone()], CoverStep::Done));
    // An image that does not convert gives way to the next one.
    assert_eq!(offered(&source, &work, 1), (vec![jpeg.clone(), png.clone()], CoverStep::Done));
    assert_eq!(offered(&source, &work, 2), (vec![jpeg.clone(), png.clone()], CoverStep::NotFound));

    // A cover page gives its largest picture first: 200 x 150 beats 180 x 120.
    let guide = r#"<guide><reference type="cover" href="text/cover.xhtml"/></guide>"#;
    let page = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><img src="../img/small.png"/><img src="../img/big.jpg"/><img src="../img/missing.jpg"/></body></html>"#;
    let small = image("png_palette.png");
    let book = epub(
        &dir,
        "page.epub",
        guide,
        &[("OEBPS/text/cover.xhtml", page), ("OEBPS/img/small.png", &small), ("OEBPS/img/big.jpg", &jpeg)],
    );
    assert_eq!(offered(&BookSource::file(&book), &work, 9).0, [jpeg.clone(), small]);

    // The landmarks of the navigation document, then the usual paths.
    let manifest =
        r#"<manifest><item id="t" href="t.xhtml"/><item id="nav" href="nav.xhtml" properties="nav"/></manifest>"#;
    let nav = br#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="landmarks"><a epub:type="cover" href="img/front.png"/></nav></body></html>"#;
    let gray = image("png_gray8.png");
    let book = epub(&dir, "nav.epub", manifest, &[("OEBPS/nav.xhtml", nav), ("OEBPS/img/front.png", &gray)]);
    assert_eq!(offered(&BookSource::file(&book), &work, 0).0, std::slice::from_ref(&gray));
    let usual = epub(&dir, "usual.epub", "", &[("OEBPS/Images/cover.png", &gray)]);
    assert_eq!(offered(&BookSource::file(&usual), &work, 0).0, [gray]);
    let none = epub(&dir, "none.epub", "", &[]);
    assert_eq!(offered(&BookSource::file(&none), &work, 0), (vec![], CoverStep::NotFound));

    // An image next to the book comes first, and alone; a file that is no image is passed over.
    let book = epub(
        &dir,
        "Книга.epub",
        r#"<manifest><item id="t" href="t.xhtml"/><item id="x" href="c.jpg" properties="cover-image"/></manifest>"#,
        &[("OEBPS/c.jpg", &jpeg)],
    );
    std::fs::write(dir.join("card/Книга.png"), &png).unwrap();
    std::fs::write(dir.join("card/cover.jpg"), b"not an image").unwrap();
    assert_eq!(offered(&BookSource::file(&book), &work, 9), (vec![png], CoverStep::NotFound));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fb2_covers_are_decoded_from_their_binary() {
    let dir = fresh_dir("fb2");
    let work = dir.join("work");
    let png = image("png_palette.png");
    let fb2 = |encoding: &str| {
        format!(
            r##"<?xml version="1.0" encoding="{encoding}"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
<description><title-info><book-title>Ti&amp;tle</book-title><coverpage><image l:href="#other.png"/><image l:href="#cover.png"/></coverpage></title-info></description>
<body><section><p>Text</p></section></body>
<binary id="cover.png" content-type="image/png">AAAA</binary>
<binary id="other.png" content-type="image/png">AAAA</binary>
<binary content-type="image/png" id="cover.png">{}</binary>
</FictionBook>"##,
            corpus::base64(&png)
        )
        .into_bytes()
    };
    let book = dir.join("card/book.fb2");
    std::fs::write(&book, fb2("utf-8")).unwrap();
    assert_eq!(offered(&BookSource::file(&book), &work, 0), (vec![png.clone()], CoverStep::Done));
    let zipped = dir.join("card/book.fb2.zip");
    std::fs::write(&zipped, corpus::zip_stored(&[("book.fb2", &fb2("windows-1251"))])).unwrap();
    assert_eq!(offered(&BookSource::zip_entry(&zipped, "book.fb2"), &work, 0).0, std::slice::from_ref(&png));
    // An image named after the title comes first, and alone, as in C++.
    let jpeg = image("jpeg444.jpg");
    std::fs::write(dir.join("card/Ti&tle.jpg"), &jpeg).unwrap();
    assert_eq!(offered(&BookSource::file(&book), &work, 9), (vec![jpeg.clone()], CoverStep::NotFound));
    // Text has only the image next to it.
    std::fs::write(dir.join("card/notes.txt"), "text").unwrap();
    let notes = BookSource::file(dir.join("card/notes.txt"));
    assert_eq!(offered(&notes, &work, 0), (vec![], CoverStep::NotFound));
    std::fs::write(dir.join("card/notes.jpg"), &jpeg).unwrap();
    assert_eq!(offered(&notes, &work, 0), (vec![jpeg], CoverStep::Done));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_request_to_stop_ends_the_search() {
    let dir = fresh_dir("abort");
    let manifest =
        r#"<manifest><item id="t" href="t.xhtml"/><item id="x" href="c.png" properties="cover-image"/></manifest>"#;
    let book = epub(&dir, "book.epub", manifest, &[("OEBPS/c.png", &image("png_rgb.png"))]);
    let work = dir.join("work");
    let step =
        find_cover(&BookSource::file(&book), &work, &mut |_, _| unreachable!(), &mut || true, ZipLimits::DEFAULT);
    assert_eq!(step, CoverStep::Cancelled);
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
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
        book_metadata(&BookSource::file(&fb2), ZipLimits::DEFAULT),
        BookMetadata { title: "Лорем ипсум".into(), author: "Долор Аметов, Tom & Co".into() }
    );
    // Without a title the file names the book; other formats are named by the file.
    std::fs::write(&fb2, "<FictionBook><description><title-info/></description></FictionBook>").unwrap();
    assert_eq!(book_metadata(&BookSource::file(&fb2), ZipLimits::DEFAULT).title, "Файл книги");
    let txt = dir.join("notes.txt");
    std::fs::write(&txt, "Text").unwrap();
    assert_eq!(
        book_metadata(&BookSource::file(&txt), ZipLimits::DEFAULT),
        BookMetadata { title: "notes".into(), author: String::new() }
    );
    let epub = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/books/reference.epub");
    let epub_meta = book_metadata(&BookSource::file(&epub), ZipLimits::DEFAULT);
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
        let found = book_metadata(&BookSource::file(&book), ZipLimits::DEFAULT);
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
