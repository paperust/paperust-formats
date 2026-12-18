//! Compares FB2 pagination with its snapshots (`testdata/golden/pages/*.fb2.txt`).

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use paperust_fonts::Style;
use paperust_formats::{BookSource, Fb2Source};
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, LongBlocks, Page, PageElement, Paginated, RenderConfig};
use paperust_text::Codepoints;

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata")).join(path)
}

/// The configuration of the snapshots: the X4 portrait viewport with a status bar.
fn config() -> RenderConfig {
    RenderConfig {
        font_id: common::READER_SMALL,
        line_compression: 1.0,
        indent_level: 0,
        spacing_level: 1,
        paragraph_alignment: BlockStyle::Justified,
        hyphenation: true,
        show_images: false,
        viewport_width: 464,
        viewport_height: 765,
    }
}

/// The parser of the reader for the book `entry` of the archive at `path`, or the file at `path`,
/// with its pictures converted into the `images` folder of `work` if it is given.
fn parser(path: &Path, entry: Option<&str>, work: Option<&Path>) -> Box<dyn ContentParser> {
    let source = match entry {
        Some(entry) => BookSource::zip_entry(path, entry),
        None => BookSource::file(path),
    };
    let config = RenderConfig { show_images: work.is_some(), ..config() };
    paperust_formats::open(&source, config, work.unwrap_or(Path::new("/nonexistent"))).unwrap()
}

fn paginate(path: &Path, first_batch: u32) -> (Vec<Page>, Box<dyn ContentParser>) {
    paginate_with(parser(path, None, None), first_batch)
}

fn paginate_with<P: ContentParser + ?Sized>(mut parser: Box<P>, first_batch: u32) -> (Vec<Page>, Box<P>) {
    let measure = FontMeasure::new(common::reader_family());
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
    let family = common::reader_family();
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

#[test]
fn fb2_pages_match_the_snapshot() {
    let (pages, parser) = paginate(&testdata("books/reference.fb2"), 5);
    common::assert_snapshot("reference.fb2.txt", &dump(&pages));
    let fb2 = Paginated::new(Fb2Source::new(testdata("books/reference.fb2")), config());
    let (_, fb2) = paginate_with(Box::new(fb2.with_long_blocks(LongBlocks::MovingMark)), 5);
    assert_eq!(fb2.source().language(), Some("en"));
    // Every section starts on its own page; the chapter starts of the snapshot.
    let sections: Vec<(u32, &str)> = parser.sections().iter().map(|s| (s.page, s.title.as_str())).collect();
    assert_eq!(sections, [(0, "Lorem Ipsum"), (10, "Лорем ипсум долор"), (19, "Dolor Sit Amet")]);
}

/// Thai text has no spaces between words, Arabic and Hebrew text runs right to left; Chinese,
/// Japanese, Korean, Devanagari, pseudo-localised Latin and emoji have no glyphs or only some in
/// the built-in fonts. Arabic and Thai words are measured shaped, as the renderer draws them.
#[test]
fn many_scripts_pages_match_the_snapshot() {
    let (pages, parser) = paginate(&testdata("books/scripts.fb2"), 5);
    common::assert_snapshot("scripts.fb2.txt", &dump(&pages));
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
    let zipped = parser(&testdata("books/reference.fb2.zip"), Some("reference.fb2"), None);
    let (from_zip, zipped) = paginate_with(zipped, 5);
    assert!(from_zip == plain, "the archive must not change the pages");
    assert_eq!(zipped.progress().0, zipped.progress().1, "the whole book was read");
    // A missing entry is refused.
    let measure = FontMeasure::new(common::reader_family());
    let mut wrong = parser(&testdata("books/reference.fb2.zip"), Some("other.fb2"), None);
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
    let measure = FontMeasure::new(common::reader_family());
    let mut parser = parser(&path, None, None);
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

/// The parser of the reader with pictures, converted into `work/images`.
fn picture_parser(path: &Path, entry: Option<&str>, work: &Path) -> Box<dyn ContentParser> {
    parser(path, entry, Some(work))
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-fb2-pictures-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn pictures_are_skipped_without_a_folder() {
    let (pages, parser) = paginate(&testdata("books/images.fb2"), 5);
    common::assert_snapshot("images.fb2.txt", &dump(&pages));
    assert_eq!(parser.sections().len(), 2);
}

#[test]
fn pictures_are_placed_and_text_before_them_is_unchanged() {
    let dir = fresh_dir("placed");
    let (pages, parser) = paginate_with(picture_parser(&testdata("books/images.fb2"), None, &dir), 5);
    let text = dump_with_pictures(&pages);
    // Up to the first picture the pages are those without pictures.
    let first = text.find("[image").unwrap();
    let before = &text[..text[..first].rfind("--- page ---").unwrap()];
    assert!(before.lines().count() > 10);
    let without = dump(&paginate(&testdata("books/images.fb2"), 5).0);
    assert!(without.starts_with(before), "pages before the first picture differ from those without pictures");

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

    let mut files: Vec<String> = std::fs::read_dir(dir.join("images"))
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
fn paginate_fixed(mut parser: Box<dyn ContentParser>, batch: u32) -> (Vec<Page>, Box<dyn ContentParser>) {
    let measure = FontMeasure::new(common::reader_family());
    let mut pages = Vec::new();
    while parser.has_more_content() {
        assert!(parser.parse_pages(&measure, &mut |page| pages.push(page), batch, &mut || false), "parse failed");
    }
    (pages, parser)
}

#[test]
fn a_request_to_stop_ends_the_batch_at_a_picture() {
    let dir = fresh_dir("abort");
    let measure = FontMeasure::new(common::reader_family());
    let mut parser = picture_parser(&testdata("books/images.fb2"), None, &dir);
    let mut calls = 0;
    let mut pages = 0;
    let finished = parser.parse_pages(&measure, &mut |_| pages += 1, 0, &mut || {
        calls += 1;
        calls > 3
    });
    assert!(!finished);
    assert!(pages < 3, "stopped at the first picture, after {pages} pages");
    let left: Vec<_> = std::fs::read_dir(dir.join("images"))
        .map(|dir| dir.flatten().map(|entry| entry.file_name()).collect())
        .unwrap_or_default();
    assert!(left.iter().all(|name| !name.to_string_lossy().starts_with(".tmp")), "{left:?}");
}
