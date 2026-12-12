//! Compares Markdown pagination with the C++ firmware (`testdata/golden/pages/*.md.txt`).

use std::path::{Path, PathBuf};

use paperust_fonts::{FontFamily, Style, builtin};
use paperust_formats::MarkdownParser;
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, Page, PageElement, RenderConfig, Section, WidthMode};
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

fn paginate(path: &Path, first_batch: u32) -> Vec<Page> {
    paginate_with_sections(path, first_batch).0
}

fn paginate_with_sections(path: &Path, first_batch: u32) -> (Vec<Page>, Vec<Section>) {
    paginate_with_config(path, first_batch, config())
}

fn paginate_with_config(path: &Path, first_batch: u32, config: RenderConfig) -> (Vec<Page>, Vec<Section>) {
    let measure = FontMeasure::new(reader_family(), WidthMode::AdvanceSum);
    let mut parser = MarkdownParser::new(path, config);
    let mut pages = Vec::new();
    let mut batch = first_batch;
    let mut rounds = 0;
    while parser.has_more_content() {
        assert!(parser.parse_pages(&measure, &mut |page| pages.push(page), batch, &mut || false), "parse failed");
        rounds += 1;
        assert!(rounds < 10_000, "the parser makes no progress");
        if batch != 0 {
            batch = if pages.len() >= 30 { 50 } else { 5 };
        }
    }
    let sections = parser.sections().to_vec();
    (pages, sections)
}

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

fn golden(name: &str) -> String {
    let text = std::fs::read_to_string(testdata("golden/pages").join(name)).expect("golden dump exists");
    let mut out = String::new();
    for line in text.lines().filter(|line| !line.starts_with("Markdown:")) {
        out.push_str(if line.starts_with("    --- Page ") { "--- page ---" } else { line });
        out.push('\n');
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
fn reference_book_matches_cpp() {
    assert_same(&dump(&paginate(&testdata("books/reference.md"), 5)), &golden("reference.md.txt"));
}

#[test]
fn every_markdown_construct_matches_cpp() {
    assert_same(&dump(&paginate(&testdata("books/features.md"), 5)), &golden("features.md.txt"));
}

#[test]
fn batch_size_does_not_change_pages() {
    for book in ["books/reference.md", "books/features.md"] {
        let unlimited = paginate(&testdata(book), 0);
        for batch in [1, 2, 5] {
            assert!(paginate(&testdata(book), batch) == unlimited, "{book}: batch size {batch} gives different pages");
        }
    }
}

/// The page that holds a line starting with `text`.
fn page_of(pages: &[Page], text: &str) -> u32 {
    pages
        .iter()
        .position(|page| {
            page.elements.iter().any(|PageElement::Line { line, .. }| {
                let words: Vec<_> = line.words.iter().map(|word| String::from_utf8_lossy(&word.text)).collect();
                words.join(" ").starts_with(text)
            })
        })
        .unwrap_or_else(|| panic!("no line starts with {text:?}")) as u32
}

#[test]
fn headers_are_chapter_starts_whatever_the_batch_size() {
    let path = testdata("books/reference.md");
    let (pages, sections) = paginate_with_sections(&path, 0);
    let expected: Vec<Section> = ["Chapter One", "Глава вторая", "Chapter Three"]
        .into_iter()
        .map(|title| Section { page: page_of(&pages, title), title: title.to_string() })
        .collect();
    assert_eq!(sections, expected);
    assert!(expected[0].page == 0 && expected[1].page > 5 && expected[2].page > expected[1].page);
    for batch in [1, 2, 5] {
        assert_eq!(paginate_with_sections(&path, batch).1, expected, "batch size {batch}");
    }
}

#[test]
fn the_number_of_chapters_is_capped() {
    let text = "# заголовок\n\n".repeat(paperust_layout::MAX_SECTIONS + 500);
    let path = write_book("headers", text.as_bytes());
    let (pages, sections) = paginate_with_sections(&path, 5);
    assert_eq!(sections.len(), paperust_layout::MAX_SECTIONS);
    // The text itself is all there.
    assert_eq!(words(&pages).len(), paperust_layout::MAX_SECTIONS + 500);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

fn write_book(name: &str, text: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-md-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("book.md");
    std::fs::write(&path, text).unwrap();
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
fn a_line_break_separates_words() {
    let path = write_book("lines", "первая строка\nвторая строка\n\nновый абзац".as_bytes());
    let pages = paginate(&path, 5);
    assert_eq!(words(&pages), ["первая", "строка", "вторая", "строка", "новый", "абзац"]);
    // The two lines are one paragraph: both on the first text line.
    let PageElement::Line { line, .. } = &pages[0].elements[0];
    assert_eq!(line.words.len(), 4);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn long_lines_and_paragraphs_keep_every_word() {
    // One line of 6000 words: far beyond the C++ line buffer and the block size limit.
    let text = "слово ".repeat(6000);
    let path = write_book("long", text.as_bytes());
    let pages = paginate(&path, 5);
    assert_eq!(words(&pages).len(), 6000);
    assert!(words(&pages).iter().all(|word| word == "слово"), "no word is cut");
    assert!(pages == paginate(&path, 0));
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn windows_1251_and_empty_files() {
    // "Привет, мир" in Windows-1251 with a header.
    let path = write_book("cp1251", b"# \xCF\xF0\xE8\xE2\xE5\xF2\n\n\xEC\xE8\xF0\n");
    assert_eq!(words(&paginate(&path, 5)), ["Привет", "мир"]);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();

    let path = write_book("empty", b"");
    assert!(paginate(&path, 5).is_empty());
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn detected_language_hyphenates_without_adding_pages() {
    let hyphenated = RenderConfig { plain_text_hyphenation: true, ..config() };
    let book = testdata("books/reference.md");
    let plain = paginate(&book, 0);
    let (with_patterns, _) = paginate_with_config(&book, 0, hyphenated.clone());
    assert!(with_patterns.len() <= plain.len(), "{} pages with patterns, {} without", with_patterns.len(), plain.len());
    assert_ne!(dump(&with_patterns), dump(&plain), "English patterns must change some line breaks");
    for batch in [1, 5] {
        assert!(paginate_with_config(&book, batch, hyphenated.clone()).0 == with_patterns, "batch size {batch}");
    }
}
