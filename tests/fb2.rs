//! Compares FB2 pagination with the C++ firmware (`testdata/golden/pages/reference.fb2.txt`).
//!
//! The C++ tool paginates every section separately and numbers its pages from zero; this parser
//! numbers pages through the book. The test compares the page contents in order.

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
        for PageElement::Line { line, .. } in &page.elements {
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
    let text = std::fs::read_to_string(testdata("golden/pages/reference.fb2.txt")).expect("golden dump exists");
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
    // Every section starts on its own page; the C++ dump has 9, 11 and 19 pages per section.
    let sections: Vec<(u32, &str)> = parser.sections().iter().map(|s| (s.page, s.title.as_str())).collect();
    assert_eq!(sections, [(0, "Chapter One"), (9, "Глава вторая"), (20, "Chapter Three")]);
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
        .flat_map(|page| &page.elements)
        .flat_map(|PageElement::Line { line, .. }| &line.words)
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
