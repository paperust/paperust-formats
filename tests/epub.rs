//! Compares EPUB pagination with the C++ firmware (`testdata/golden/pages/reference.epub.txt`,
//! and `images.epub.txt` for pictures on pages).
//!
//! The C++ tool numbers the pages of every spine document from zero; this parser numbers pages
//! through the book. The test compares the page contents in order.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use paperust_fonts::{FontFamily, Style, builtin};
use paperust_formats::epub::EpubParser;
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, Page, PageElement, RenderConfig, WidthMode};
use paperust_text::Codepoints;

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata")).join(path)
}

fn reader_family() -> &'static FontFamily<'static> {
    &builtin::families().iter().find(|(id, _)| *id == builtin::READER_SMALL).expect("reader font").1
}

/// The configuration of the C++ `reader-test` tool.
fn config() -> RenderConfig {
    RenderConfig {
        font_id: builtin::READER_SMALL,
        line_compression: 1.0,
        indent_level: 0,
        spacing_level: 1,
        paragraph_alignment: BlockStyle::Justified,
        hyphenation: true,
        plain_text_hyphenation: false,
        show_images: false,
        viewport_width: 464,
        viewport_height: 765,
    }
}

fn paginate(path: &Path, first_batch: u32) -> (Vec<Page>, EpubParser) {
    paginate_parser(EpubParser::new(path, config()), first_batch)
}

fn paginate_parser(mut parser: EpubParser, first_batch: u32) -> (Vec<Page>, EpubParser) {
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    let mut pages = Vec::new();
    let mut batch = first_batch;
    while parser.has_more_content() {
        let before = pages.len();
        assert!(parser.parse_pages(&measure, &mut |page| pages.push(page), batch, &mut || false), "parse failed");
        assert!(pages.len() > before || !parser.has_more_content(), "no progress after {} pages", pages.len());
        if batch != 0 {
            batch = if pages.len() >= 30 { 50 } else { 5 };
        }
    }
    (pages, parser)
}

fn dump(pages: &[Page]) -> String {
    let family = reader_family();
    let mut out = String::new();
    for page in pages {
        out.push_str("--- page ---\n");
        for element in &page.elements {
            let line = match element {
                PageElement::Line { line, .. } => line,
                PageElement::Image { x, y, width, height, .. } => {
                    writeln!(out, "[image {width}x{height} at {x},{y}]").unwrap();
                    continue;
                }
            };
            for word in &line.words {
                for cp in Codepoints::new(&word.text) {
                    let shown = if family.glyph(cp, Style::Regular).is_some() { char::from_u32(cp) } else { None };
                    out.push(shown.unwrap_or('?'));
                }
                out.push(' ');
            }
            out.push('\n');
        }
    }
    out
}

fn golden(name: &str) -> String {
    let text = std::fs::read_to_string(testdata(&format!("golden/pages/{name}.txt"))).expect("golden dump exists");
    let mut out = String::new();
    let summary = |line: &str| line.starts_with("EPUB:") || line.starts_with("  Spine ") || line.starts_with("Total:");
    for line in text.lines().filter(|line| !summary(line)) {
        if line.starts_with("    --- Page ") {
            out.push_str("--- page ---\n");
        } else {
            writeln!(out, "{line}").unwrap();
        }
    }
    out
}

fn assert_same(actual: &str, expected: &str) {
    let mismatch = actual.lines().zip(expected.lines()).enumerate().find(|(_, (a, e))| a != e);
    if let Some((line, (ours, theirs))) = mismatch {
        panic!("line {} differs\n  rust: {ours:?}\n  c++:  {theirs:?}", line + 1);
    }
    assert_eq!(actual.lines().count(), expected.lines().count(), "number of lines");
}

#[test]
fn epub_pages_match_cpp() {
    let (pages, parser) = paginate(&testdata("books/reference.epub"), 5);
    assert_same(&dump(&pages), &golden("reference.epub"));
    let package = parser.package().unwrap();
    assert_eq!((package.title.as_str(), package.author.as_str()), ("Lorem Reference Book", "Lorem Ipsum"));
    assert_eq!(package.spine.len(), 3);
    // The C++ dump has 9, 11 and 19 pages per spine document.
    let sections: Vec<(u32, &str)> = parser.sections().iter().map(|s| (s.page, s.title.as_str())).collect();
    assert_eq!(sections, [(0, "Lorem Ipsum"), (10, "Лорем ипсум долор"), (19, "Dolor Sit Amet")]);
    assert_eq!(parser.progress().0, parser.progress().1, "the whole book was read");
}

#[test]
fn batch_size_does_not_change_pages() {
    let path = testdata("books/reference.epub");
    let (unlimited, whole) = paginate(&path, 0);
    for batch in [1, 2, 5] {
        let (batched, parser) = paginate(&path, batch);
        assert!(batched == unlimited, "batch size {batch} gives different pages");
        assert_eq!(parser.sections(), whole.sections(), "batch size {batch}");
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-epub-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn files_named(dir: &Path, extension: &str) -> usize {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries.flatten().filter(|entry| entry.path().extension().is_some_and(|found| found == extension)).count()
        })
        .unwrap_or(0)
}

#[test]
fn pictures_are_placed_as_in_cpp() {
    let book = testdata("books/images.epub");
    let images = temp_dir("pictures");
    let (pages, parser) = paginate_parser(EpubParser::new(&book, config()).with_images(images.clone()), 5);
    assert_same(&dump(&pages), &golden("images.epub"));
    // The palette picture is the target of a table of contents entry; the thin rule is left out
    // and its id goes to the next word.
    let sections: Vec<(u32, &str)> = parser.sections().iter().map(|s| (s.page, s.title.as_str())).collect();
    assert_eq!(sections, [(0, "Pictures"), (8, "Palette"), (0, "Rule"), (10, "More")]);
    let shown = pages
        .iter()
        .flat_map(|page| &page.elements)
        .filter_map(|element| match element {
            PageElement::Image { path, .. } => Some(path),
            PageElement::Line { .. } => None,
        })
        .collect::<Vec<_>>();
    assert!(shown.iter().all(|path| Path::new(path).starts_with(&images) && Path::new(path).exists()));
    // Five different pictures are kept; the missing and the broken one are marked as failed, the
    // thin rule is converted but not shown, and no temporary file is left.
    assert_eq!(files_named(&images, "bmp"), 6);
    assert_eq!(files_named(&images, "failed"), 2);
    assert_eq!(std::fs::read_dir(&images).unwrap().count(), 8);

    // A second layout takes the pictures from the folder and gives the same pages.
    let (again, _) = paginate_parser(EpubParser::new(&book, config()).with_images(images.clone()), 0);
    assert!(again == pages, "pages from the image cache differ");
    std::fs::remove_dir_all(&images).unwrap();
}

#[test]
fn batch_size_does_not_change_pictures() {
    let book = testdata("books/images.epub");
    let images = temp_dir("picture-batches");
    let (unlimited, whole) = paginate_parser(EpubParser::new(&book, config()).with_images(images.clone()), 0);
    for batch in [1, 2, 3, 5] {
        let (batched, parser) = paginate_parser(EpubParser::new(&book, config()).with_images(images.clone()), batch);
        assert!(batched == unlimited, "batch size {batch} gives different pages");
        assert_eq!(parser.sections(), whole.sections(), "batch size {batch}");
    }
    std::fs::remove_dir_all(&images).unwrap();
}

#[test]
fn pictures_without_a_folder_are_placeholders() {
    let (pages, _) = paginate(&testdata("books/images.epub"), 0);
    let text = dump(&pages);
    assert!(!text.contains("[image "));
    assert!(text.contains("[Image: A photo]"));
    assert!(text.contains("[Image: Lost & found]"));
}

#[test]
fn a_request_to_stop_ends_the_batch_at_a_picture() {
    let book = testdata("books/images.epub");
    let images = temp_dir("picture-abort");
    let mut parser = EpubParser::new(&book, config()).with_images(images.clone());
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    // The first picture comes on the first page: stop as soon as it is being converted.
    let mut calls = 0;
    let mut pages = Vec::new();
    let finished = parser.parse_pages(&measure, &mut |page| pages.push(page), 0, &mut || {
        calls += 1;
        calls > 1
    });
    assert!(!finished, "the stop is reported");
    assert!(pages.is_empty(), "no page without its picture is given out");
    std::fs::remove_dir_all(&images).ok();
}

/// Writes an EPUB book of the files to a temporary folder; the container points at `content.opf`.
fn write_epub(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-epub-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let container = r#"<container><rootfiles><rootfile full-path="OPS/content.opf"/></rootfiles></container>"#;
    let mut entries: Vec<(&str, &[u8])> =
        vec![("mimetype", b"application/epub+zip"), ("META-INF/container.xml", container.as_bytes())];
    entries.extend(files.iter().map(|(name, text)| (*name, text.as_bytes())));
    let path = dir.join("book.epub");
    std::fs::write(&path, common::zip_stored(&entries)).unwrap();
    path
}

fn page_with(pages: &[Page], text: &str) -> Option<u32> {
    pages
        .iter()
        .position(|page| {
            page.lines().any(|(line, ..)| line.words.iter().any(|word| String::from_utf8_lossy(&word.text) == text))
        })
        .map(|page| page as u32)
}

#[test]
fn table_of_contents_entries_point_into_documents() {
    let paragraph = "<p>Text of the paragraph, long enough to fill a few lines of the page when repeated.</p>";
    let body: String = (1..=4).map(|n| format!("<h2 id=\"s{n}\">Section{n}</h2>{}", paragraph.repeat(30))).collect();
    let big = format!("<html><body>{body}</body></html>");
    let opf = r#"<package><metadata><dc:title>T</dc:title><dc:language>en</dc:language></metadata>
        <manifest>
          <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
          <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
          <item id="cover" href="cover.xhtml" media-type="application/xhtml+xml"/>
          <item id="big" href="text/big.xhtml" media-type="application/xhtml+xml"/>
          <item id="gone" href="text/gone.xhtml" media-type="application/xhtml+xml"/>
          <item id="end" href="text/end.xhtml" media-type="application/xhtml+xml"/>
        </manifest>
        <spine><itemref idref="cover"/><itemref idref="big"/><itemref idref="gone"/><itemref idref="end"/></spine></package>"#;
    // The navigation document reaches every document but one, so the NCX file, which reaches
    // fewer, is not used.
    let nav = r#"<html><body><nav epub:type="toc"><ol>
        <li><a href="text/big.xhtml">Big</a><ol>
          <li><a href="text/big.xhtml#s2">Second</a></li>
          <li><a href="text/big.xhtml#s3">Third</a></li>
          <li><a href="text/big.xhtml#nowhere">Missing id</a></li></ol></li>
        <li><a href="text/elsewhere.xhtml">Not in the spine</a></li>
        <li><a href="text/end.xhtml">End</a></li></ol></nav></body></html>"#;
    let ncx = r#"<ncx><navMap><navPoint><navLabel><text>From NCX</text></navLabel><content src="cover.xhtml"/></navPoint></navMap></ncx>"#;
    let path = write_epub(
        "toc",
        &[
            ("OPS/content.opf", opf),
            ("OPS/nav.xhtml", nav),
            ("OPS/toc.ncx", ncx),
            ("OPS/cover.xhtml", "<html><body><p>Cover</p></body></html>"),
            ("OPS/text/big.xhtml", &big),
            ("OPS/text/end.xhtml", "<html><body><h1>The end</h1></body></html>"),
        ],
    );
    for batch in [0, 1, 3] {
        let (pages, parser) = paginate(&path, batch);
        let sections: Vec<(&str, u32)> = parser.sections().iter().map(|s| (s.title.as_str(), s.page)).collect();
        let big_start = page_with(&pages, "Section1").unwrap();
        assert_eq!(big_start, 1, "the cover takes a page of its own");
        assert_eq!(
            sections,
            [
                ("Big", big_start),
                ("Second", page_with(&pages, "Section2").unwrap()),
                ("Third", page_with(&pages, "Section3").unwrap()),
                ("Missing id", big_start),
                ("End", page_with(&pages, "The").unwrap()),
            ],
            "batch size {batch}"
        );
    }
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn a_book_without_a_table_of_contents_has_a_chapter_per_document() {
    let opf = r#"<package><manifest>
        <item id="a" href="a.xhtml" media-type="application/xhtml+xml"/>
        <item id="b" href="b.xhtml" media-type="application/xhtml+xml"/></manifest>
        <spine><itemref idref="a"/><itemref idref="b"/><itemref idref="a"/></spine></package>"#;
    let path = write_epub(
        "notoc",
        &[("OPS/content.opf", opf), ("OPS/a.xhtml", "<p>first</p>"), ("OPS/b.xhtml", "<p>second</p>")],
    );
    let (pages, parser) = paginate(&path, 1);
    assert_eq!(pages.len(), 3, "a document listed twice is read twice");
    let starts: Vec<u32> = parser.sections().iter().map(|section| section.page).collect();
    assert_eq!(starts, [0, 1, 2]);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn broken_books_fail_without_panicking() {
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    // Not an archive, no package, an empty spine.
    let dir = std::env::temp_dir().join(format!("paperust-epub-broken-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("text.epub"), "not a zip").unwrap();
    let mut parser = EpubParser::new(dir.join("text.epub"), config());
    assert!(!parser.parse_pages(&measure, &mut |_| {}, 0, &mut || false));
    assert!(!parser.has_more_content());
    std::fs::remove_dir_all(&dir).unwrap();

    let path = write_epub("empty", &[("OPS/content.opf", "<package><spine/></package>")]);
    let (pages, _) = paginate(&path, 0);
    assert!(pages.is_empty());
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
