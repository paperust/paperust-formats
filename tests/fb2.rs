//! Compares FB2 pagination with the C++ firmware (`testdata/golden/pages/reference.fb2.txt`).
//!
//! The C++ tool paginates every section separately and numbers its pages from zero; this parser
//! numbers pages through the book. The test compares the page contents in order.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use paperust_fonts::{FontFamily, Style, builtin};
use paperust_formats::Fb2Parser;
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

fn paginate(path: &Path, first_batch: u32) -> (Vec<Page>, Fb2Parser) {
    paginate_with(Fb2Parser::new(path, config()), first_batch)
}

fn paginate_with(mut parser: Fb2Parser, first_batch: u32) -> (Vec<Page>, Fb2Parser) {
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

/// One line per text line, every word followed by a space, pages separated by a marker.
fn dump(pages: &[Page]) -> String {
    let family = reader_family();
    let mut out = String::new();
    for page in pages {
        out.push_str("--- page ---\n");
        for (line, ..) in page.lines() {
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

fn golden() -> String {
    golden_of("reference.fb2")
}

fn golden_of(book: &str) -> String {
    let text = std::fs::read_to_string(testdata(&format!("golden/pages/{book}.txt"))).expect("golden dump exists");
    let mut out = String::new();
    for line in text.lines().filter(|line| !line.starts_with("FB2:")) {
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
fn fb2_pages_match_cpp() {
    let (pages, parser) = paginate(&testdata("books/reference.fb2"), 5);
    assert_same(&dump(&pages), &golden());
    assert_eq!(parser.language(), Some("en"));
    // Every section starts on its own page; the C++ dump has 10, 9 and 18 pages per section.
    let sections: Vec<(u32, &str)> = parser.sections().iter().map(|s| (s.page, s.title.as_str())).collect();
    assert_eq!(sections, [(0, "Lorem Ipsum"), (10, "Лорем ипсум долор"), (19, "Dolor Sit Amet")]);
}

/// Thai text has no spaces between words, Arabic and Hebrew text runs right to left; Chinese,
/// Japanese, Korean, Devanagari, pseudo-localised Latin and emoji have no glyphs or only some in
/// the built-in fonts. The C++ tool measures unshaped advances, as `WidthMode::AdvanceSum` does.
#[test]
fn many_scripts_pages_match_cpp() {
    let (pages, parser) = paginate(&testdata("books/scripts.fb2"), 5);
    assert_same(&dump(&pages), &golden_of("scripts.fb2"));
    let sections: Vec<&str> = parser.sections().iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        sections,
        [
            "ซิทลอเร็ม",
            "سيت أليكوا",
            "埃利特拉博雷",
            "しっと根施句帝",
            "에이우스모드 아멧",
            "אמט סיט",
            "ईयुस्मॉड टेम्पोर",
            "[Ðîçţå Éŕŕöŕ]",
            "Architecto Adipisci📚"
        ]
    );
}

#[test]
fn zipped_fb2_gives_the_same_pages() {
    let (plain, _) = paginate(&testdata("books/reference.fb2"), 5);
    let zipped = Fb2Parser::new_zip_entry(testdata("books/reference.fb2.zip"), "reference.fb2", config());
    let (from_zip, parser) = paginate_with(zipped, 5);
    assert!(from_zip == plain, "the archive must not change the pages");
    assert_eq!(parser.progress().0, parser.progress().1, "the whole book was read");
    // A missing entry is refused.
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    let mut wrong = Fb2Parser::new_zip_entry(testdata("books/reference.fb2.zip"), "other.fb2", config());
    assert!(!wrong.parse_pages(&measure, &mut |_| {}, 0, &mut || false));
}

#[test]
fn batch_size_does_not_change_pages() {
    let path = testdata("books/reference.fb2");
    let (unlimited, _) = paginate(&path, 0);
    for batch in [1, 2, 5] {
        let (batched, _) = paginate(&path, batch);
        assert!(batched == unlimited, "batch size {batch} gives different pages");
    }
}

#[test]
fn windows_1251_books_give_the_same_pages() {
    let utf8 = std::fs::read_to_string(testdata("books/reference.fb2")).unwrap();
    // Characters outside Windows-1251 would be lost, so the comparison is on the Cyrillic chapter
    // and ASCII punctuation only.
    let text: String = utf8
        .replace("encoding=\"utf-8\"", "encoding=\"windows-1251\"")
        .chars()
        .filter(|ch| ch.is_ascii() || ('\u{0400}'..='\u{04FF}').contains(ch))
        .collect();
    let encoded: Vec<u8> = text
        .chars()
        .map(|ch| match ch {
            'А'..='я' => (ch as u32 - 0x0410 + 0xC0) as u8,
            'ё' => 0xB8,
            'Ё' => 0xA8,
            _ => ch as u8,
        })
        .collect();
    let dir = std::env::temp_dir().join(format!("paperust-fb2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("utf8.fb2"), text.replace("windows-1251", "utf-8")).unwrap();
    std::fs::write(dir.join("cp1251.fb2"), encoded).unwrap();

    let (from_utf8, _) = paginate(&dir.join("utf8.fb2"), 5);
    let (from_cp1251, _) = paginate(&dir.join("cp1251.fb2"), 5);
    assert!(from_utf8.len() > 20);
    assert!(from_utf8 == from_cp1251, "the encoding must not change the pages");
    std::fs::remove_dir_all(&dir).unwrap();
}

fn write_book(name: &str, body: &str, tail: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-fb2-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("book.fb2");
    let book = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><FictionBook><description><title-info><lang>ru</lang>\
         </title-info></description><body>{body}</body>{tail}</FictionBook>"
    );
    std::fs::write(&path, book).unwrap();
    path
}

fn words(pages: &[Page]) -> Vec<String> {
    pages
        .iter()
        .flat_map(|page| page.lines())
        .flat_map(|(line, ..)| &line.words)
        .map(|word| String::from_utf8_lossy(&word.text).into_owned())
        .collect()
}

#[test]
fn embedded_images_are_skipped_without_buffering() {
    // A 3 MB "image" between two paragraphs: far above the event size limit.
    let image = "QUJD".repeat(750_000);
    let tail = format!("<binary id=\"cover.jpg\" content-type=\"image/jpeg\">{image}</binary>");
    let path = write_book("binary", "<section><p>перед картинкой</p></section>", &tail);
    let (pages, _) = paginate(&path, 5);
    assert_eq!(words(&pages), ["перед", "картинкой"]);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn a_huge_paragraph_is_laid_out_in_pieces() {
    let paragraph = "слово ".repeat(5000);
    let path = write_book("long", &format!("<section><p>{paragraph}</p><p>конец</p></section>"), "");
    let (pages, _) = paginate(&path, 5);
    let all = words(&pages);
    assert_eq!(all.len(), 5001);
    assert_eq!(all.last().map(String::as_str), Some("конец"));
    // The same pages come out whatever the batch size, although the paragraph is cut in pieces.
    let (unlimited, _) = paginate(&path, 0);
    assert!(pages == unlimited);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn words_split_by_markup_are_bounded_too() {
    // No whitespace at all: every word ends at a tag.
    let paragraph = "<emphasis>сл</emphasis>".repeat(4000);
    let path = write_book("markup", &format!("<section><p>{paragraph}</p></section>"), "");
    let (pages, _) = paginate(&path, 5);
    assert_eq!(words(&pages).len(), 4000);
    let (unlimited, _) = paginate(&path, 0);
    assert!(pages == unlimited);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn section_titles_come_from_the_first_title_only() {
    let body = "<title><p>Название книги</p></title>\
        <section><title><p>Часть <emphasis>первая</emphasis></p><p>Начало</p></title>\
        <section><title><p>Глава 1</p></title><p>текст</p><title><p>не название</p></title></section>\
        <section><p>без названия</p></section></section>";
    let path = write_book("titles", body, "");
    let (_, parser) = paginate(&path, 1);
    let titles: Vec<&str> = parser.sections().iter().map(|section| section.title.as_str()).collect();
    // The book title belongs to no section; a title of several paragraphs is joined.
    assert_eq!(titles, ["Часть первая Начало", "Глава 1", ""]);
    let pages: Vec<u32> = parser.sections().iter().map(|section| section.page).collect();
    assert!(pages.windows(2).all(|pair| pair[0] < pair[1]), "{pages:?}");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn oversized_markup_is_rejected() {
    // 300 KB of text without a single tag is over the event limit.
    let path = write_book("oversized", &format!("<section><p>{}</p></section>", "x".repeat(300_000)), "");
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    let mut parser = Fb2Parser::new(&path, config());
    assert!(!parser.parse_pages(&measure, &mut |_| {}, 0, &mut || false));
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn unclosed_elements_do_not_end_a_long_book() {
    // `<empty-line>` without its slash never closes. More of them than the XML reader may keep
    // open must not make the book fail (`paginate` asserts that every batch parses); the text
    // after them is deeper than 100 levels and skipped, as in C++.
    let body = format!("<section><p>first</p>{}<p>deep</p></section>", "<empty-line>".repeat(12_000));
    let path = write_book("unclosed", &body, "");
    let (pages, _) = paginate(&path, 5);
    assert_eq!(words(&pages), ["first"]);
}

fn images_golden() -> String {
    let text = std::fs::read_to_string(testdata("golden/pages/images.fb2.txt")).expect("golden dump exists");
    let mut out = String::new();
    for line in text.lines().filter(|line| !line.starts_with("FB2:")) {
        if line.starts_with("    --- Page ") {
            out.push_str("--- page ---\n");
        } else {
            writeln!(out, "{line}").unwrap();
        }
    }
    out
}

/// Like [`dump`], with the pictures.
fn dump_with_pictures(pages: &[Page]) -> String {
    let mut out = String::new();
    for page in pages {
        out.push_str("--- page ---\n");
        for element in &page.elements {
            match element {
                PageElement::Image { x, y, width, height, .. } => {
                    writeln!(out, "[image {width}x{height} at {x},{y}]").unwrap();
                }
                PageElement::Line { line, .. } => {
                    for word in &line.words {
                        out.push_str(&String::from_utf8_lossy(&word.text));
                        out.push(' ');
                    }
                    out.push('\n');
                }
            }
        }
    }
    out
}

fn picture_parser(path: &Path, entry: Option<&str>, dir: &Path) -> Fb2Parser {
    let config = RenderConfig { show_images: true, ..config() };
    let parser = match entry {
        Some(entry) => Fb2Parser::new_zip_entry(path, entry, config),
        None => Fb2Parser::new(path, config),
    };
    parser.with_images(dir.to_path_buf())
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-fb2-pictures-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn pictures_are_skipped_like_cpp_without_a_folder() {
    // C++ skips FB2 pictures: without pictures the pages are the same.
    let (pages, parser) = paginate(&testdata("books/images.fb2"), 5);
    assert_same(&dump(&pages), &images_golden());
    assert_eq!(parser.sections().len(), 2);
}

#[test]
fn pictures_are_placed_and_text_before_them_matches_cpp() {
    let dir = fresh_dir("placed");
    let (pages, parser) = paginate_with(picture_parser(&testdata("books/images.fb2"), None, &dir), 5);
    let text = dump_with_pictures(&pages);
    // Up to the first picture the pages are those of C++.
    let first = text.find("[image").unwrap();
    let before = &text[..text[..first].rfind("--- page ---").unwrap()];
    assert!(before.lines().count() > 10);
    assert!(images_golden().starts_with(before), "pages before the first picture differ from C++");

    let pictures: Vec<&str> = text.lines().filter(|line| line.starts_with("[image")).collect();
    assert_eq!(
        pictures,
        [
            "[image 200x150 at 132,",
            "[image 180x120 at 142,",
            "[image 459x765 at 2,0]",
            "[image 300x500 at 82,132]",
            "[image 200x150 at 132,",
            "[image 464x116 at 0,",
        ]
        .iter()
        .zip(&pictures)
        .map(|(prefix, line)| {
            assert!(line.starts_with(prefix), "{line} should start with {prefix}");
            *line
        })
        .collect::<Vec<_>>()
    );
    let placeholders: Vec<&str> = text.lines().filter(|line| line.contains("[Image")).collect();
    assert_eq!(placeholders, ["[Image: Lost & found] ", "[Image] ", "[Image] ", "[Image] "]);
    // The inline picture splits its paragraph; the words after it go on.
    assert!(text.contains("Before the palette \n") && text.contains("after the palette. \n"), "{text}");
    let sections: Vec<&str> = parser.sections().iter().map(|section| section.title.as_str()).collect();
    assert_eq!(sections, ["Кульпа Консекват", "More"]);

    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files.iter().filter(|name| name.ends_with(".bmp")).count(), 6, "{files:?}");
    assert_eq!(files.iter().filter(|name| name.ends_with(".failed")).count(), 3, "{files:?}");
    assert_eq!(files.len(), 9, "no temporary files are left: {files:?}");

    // A second layout finds the pictures and gives the same pages, and so does a first layout
    // in any batch size, the stops falling before, on and after every picture.
    for batch in [0, 1, 2, 7] {
        let (again, _) = paginate_with(picture_parser(&testdata("books/images.fb2"), None, &dir), batch);
        assert!(again == pages, "batch size {batch} gives different pages from the cache");
    }
    for batch in 1..=pages.len() as u32 {
        let cold = fresh_dir(&format!("cold-{batch}"));
        let (again, _) = paginate_fixed(picture_parser(&testdata("books/images.fb2"), None, &cold), batch);
        assert!(file_names(again) == file_names(pages.clone()), "batch size {batch} gives different pages");
        std::fs::remove_dir_all(&cold).unwrap();
    }
    // The book in a (deflated) archive is the same book.
    let zipped = fresh_dir("zipped");
    let (from_zip, _) =
        paginate_with(picture_parser(&testdata("books/images.fb2.zip"), Some("images.fb2"), &zipped), 3);
    assert!(file_names(from_zip) == file_names(pages), "the archive gives different pages");
}

/// The pages with only the file names of their pictures, which are in different folders.
fn file_names(mut pages: Vec<Page>) -> Vec<Page> {
    for element in pages.iter_mut().flat_map(|page| page.elements.iter_mut()) {
        if let PageElement::Image { path, .. } = element {
            *path = Path::new(path.as_str()).file_name().unwrap().to_string_lossy().into_owned();
        }
    }
    pages
}

/// Like [`paginate_with`], every batch of the same size.
fn paginate_fixed(mut parser: Fb2Parser, batch: u32) -> (Vec<Page>, Fb2Parser) {
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    let mut pages = Vec::new();
    while parser.has_more_content() {
        assert!(parser.parse_pages(&measure, &mut |page| pages.push(page), batch, &mut || false), "parse failed");
    }
    (pages, parser)
}

#[test]
fn a_request_to_stop_ends_the_batch_at_a_picture() {
    let dir = fresh_dir("abort");
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    let mut parser = picture_parser(&testdata("books/images.fb2"), None, &dir);
    let mut calls = 0;
    let mut pages = 0;
    let finished = parser.parse_pages(&measure, &mut |_| pages += 1, 0, &mut || {
        calls += 1;
        calls > 3
    });
    assert!(!finished);
    assert!(pages < 3, "stopped at the first picture, after {pages} pages");
    let left: Vec<_> =
        std::fs::read_dir(&dir).map(|dir| dir.flatten().map(|entry| entry.file_name()).collect()).unwrap_or_default();
    assert!(left.iter().all(|name| !name.to_string_lossy().starts_with(".tmp")), "{left:?}");
}
