//! FB2: the pages of `reference.fb2`, `scripts.fb2` and `images.fb2` against their snapshots
//! (`testdata/golden/pages/*.fb2.txt`), the chapters, the pictures, and the pages of every FB2
//! book of the test books (also inside archives) and of a set of generated books, in several
//! layouts (with and without pictures) and batch sizes, against their digests. A digest covers
//! every batch: its pages byte for byte in their debug form (every word, position, style, source
//! index and picture), its result, `has_more_content`, `progress` and the chapters. The digests
//! are those of `Fb2Source` and the paginator when they replaced `Fb2Parser`, the FB2 page filler
//! before them; the two were compared batch by batch, and agreed wherever the old parser's pages
//! did not depend on the batch size.

mod common;
#[allow(dead_code)]
mod corpus;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::reader_family;
use corpus::Book;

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

/// The layouts compared: the snapshot's, and every setting that changes the page filling, three
/// of them with pictures.
fn configs() -> Vec<RenderConfig> {
    let base = config();
    vec![
        base.clone(),
        RenderConfig { show_images: true, ..base.clone() },
        RenderConfig { indent_level: 2, spacing_level: 3, show_images: true, ..base.clone() },
        RenderConfig { indent_level: 3, paragraph_alignment: BlockStyle::Left, hyphenation: false, ..base.clone() },
        RenderConfig { indent_level: 1, paragraph_alignment: BlockStyle::Center, spacing_level: 0, ..base.clone() },
        RenderConfig {
            paragraph_alignment: BlockStyle::Right,
            line_compression: 1.2,
            viewport_width: 300,
            viewport_height: 401,
            show_images: true,
            ..base
        },
    ]
}

/// Batch sizes: as the reader's page cache asks (5, then 50 from 30 pages on), one page, a few,
/// and everything at once.
#[derive(Clone, Copy, Debug)]
enum Schedule {
    Reader,
    Fixed(u32),
}

impl Schedule {
    fn next(self, pages: usize) -> u32 {
        match self {
            Schedule::Reader if pages >= 30 => 50,
            Schedule::Reader => 5,
            Schedule::Fixed(size) => size,
        }
    }
}

const SCHEDULES: [Schedule; 4] = [Schedule::Reader, Schedule::Fixed(1), Schedule::Fixed(3), Schedule::Fixed(0)];

/// Everything a batch tells the reader, as text, with the picture folder `work` written `<work>`.
fn run(parser: &mut dyn ContentParser, schedule: Schedule, work: &Path) -> String {
    let measure = FontMeasure::new(reader_family());
    let mut out = String::new();
    let mut pages = 0usize;
    let mut batches = 0;
    writeln!(out, "start {:?} {}", parser.progress(), parser.has_more_content()).unwrap();
    while parser.has_more_content() {
        let mut batch = Vec::new();
        let ok = parser.parse_pages(&measure, &mut |page| batch.push(page), schedule.next(pages), &mut || false);
        pages += batch.len();
        writeln!(out, "batch {ok} {:?} {} {:?}", parser.progress(), parser.has_more_content(), parser.sections())
            .unwrap();
        for page in batch {
            writeln!(out, "{page:?}").unwrap();
        }
        batches += 1;
        assert!(batches < 100_000, "no progress");
        if !ok {
            break;
        }
    }
    out.replace(&*work.to_string_lossy(), "<work>")
}

/// A run in a fresh working folder, so that every run converts its pictures itself.
fn fresh(work: &Path) {
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work).unwrap();
}

fn new_run(book: &Book, config: &RenderConfig, schedule: Schedule, work: &Path) -> String {
    fresh(work);
    let source = match &book.entry {
        Some(entry) => BookSource::zip_entry(&book.path, entry.clone()),
        None => BookSource::file(&book.path),
    };
    let mut parser = paperust_formats::open(&source, config.clone(), work).unwrap();
    run(parser.as_mut(), schedule, work)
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

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-fb2-digests-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 64-bit FNV-1a.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Lays out one book in every layout and batch size; returns the pages, the pictures and a
/// digest of all batches.
/// A sink that shows no picture, so that every picture of the book makes its placeholder.
struct NoPictures;

impl paperust_doc::ImageSink for NoPictures {
    fn picture(
        &mut self,
        _key: &[u8],
        _bytes: &mut dyn paperust_doc::PictureBytes,
        _should_abort: &mut dyn FnMut() -> bool,
    ) -> paperust_doc::Picture {
        paperust_doc::Picture::Missing
    }
}

/// The positions of the events of `book` never go back, with and without placeholders.
fn assert_positions_go_forward(book: &Book) {
    use paperust_doc::EventSource;
    for placeholders in [false, true] {
        let source = match &book.entry {
            Some(entry) => Fb2Source::new_zip_entry(&book.path, entry.clone()),
            None => Fb2Source::new(&book.path),
        };
        let mut source = if placeholders { source.with_images(Box::new(NoPictures)) } else { source };
        let mut last = paperust_doc::SourcePos::default();
        let mut events = 0;
        while let Ok(Some(located)) = source.next_event() {
            assert!(located.pos >= last, "{}: {:?} at {:?} after {last:?}", book.name, located.event, located.pos);
            last = located.pos;
            events += 1;
            if events % 97 == 0 {
                source.pause();
            }
        }
    }
}

fn digest(book: &Book, work: &Path) -> (usize, usize, u64) {
    let (mut pages, mut pictures) = (0, 0);
    let mut all = String::new();
    for config in configs() {
        for schedule in SCHEDULES {
            let batches = new_run(book, &config, schedule, work);
            pages += batches.lines().filter(|line| line.starts_with("Page")).count();
            pictures += batches.matches("Image {").count();
            all.push_str(&batches);
        }
    }
    (pages, pictures, fnv(&all))
}

#[test]
fn fb2_pages_keep_their_digests() {
    let dir = scratch();
    let work = dir.join("work");
    let all = corpus::fb2(&testdata(""), &dir);
    assert!(all.len() >= 8 + 80 + 5, "only {} FB2 books found", all.len());
    let (mut pages, mut pictures) = (0, 0);
    let mut digests = String::new();
    for book in &all {
        assert_positions_go_forward(book);
        let (count, shown, digest) = digest(book, &work);
        (pages, pictures) = (pages + count, pictures + shown);
        writeln!(digests, "    ({:?}, 0x{digest:016x}),", book.name).unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(pages > 50_000, "{pages} pages laid out");
    assert!(pictures > 1_000, "{pictures} pictures placed");
    let expected: String = DIGESTS.iter().map(|(name, digest)| format!("    ({name:?}, 0x{digest:016x}),\n")).collect();
    assert!(digests == expected, "the digests differ; now:\n{digests}");
}

/// Digests of the batches of every book, in every layout and batch size.
const DIGESTS: &[(&str, u64)] = &[
    ("images.fb2", 0x98e59465c1ed9ad3),
    ("images.fb2.zip:images.fb2", 0x98e59465c1ed9ad3),
    ("library.zip:reference.fb2", 0xd6228db974b1449c),
    ("library.zip:__MACOSX/._reference.fb2", 0x60ab8ac5f46d8f4d),
    ("reference.fb2", 0xd6228db974b1449c),
    ("reference.fb2.zip:reference.fb2", 0xd6228db974b1449c),
    ("scripts.fb2", 0xb739ebe30a78d4da),
    ("hostile/empty.fb2", 0x3c05fada339f62ed),
    ("hostile/garbage.fb2", 0x8ff17e287c875e7d),
    ("hostile/laughs.fb2", 0x52a066e69892c67d),
    ("hostile/long-names.fb2.zip:long-names.fb2", 0x4b881a106f4d00cd),
    ("hostile/nested.fb2.zip:nested.fb2", 0x404c249f85bc7b0d),
    ("hostile/truncated.fb2", 0xc1237562fa5209ae),
    ("hostile/utf16.fb2", 0x4dbd937a7036f6a5),
    ("empty body", 0xb2637a0e6f59401d),
    ("text outside paragraphs", 0x21bacf90049600d9),
    ("every element", 0x6b2f5e7963b1eeab),
    ("nested sections", 0x02052c0489397b02),
    ("empty sections", 0x2fd6cb015da4f219),
    ("titles before sections", 0xd6c2386701aa48ba),
    ("long titles", 0x3a32a59d958f5cde),
    ("many sections", 0x580edd0df904992b),
    ("paragraph 511", 0x4d04de25ef9d8763),
    ("paragraph 512", 0x67843611f2a7935b),
    ("paragraph 513", 0x468b7b9e69a49e19),
    ("paragraph 5000", 0x92aa6502891e83ce),
    ("styled long paragraph", 0x8b33f28ce2df2940),
    ("words cut by markup", 0xace9731f9f05b3c8),
    ("long words", 0xecba5462f58ccc9d),
    ("long poem", 0xa2e966478843a0dc),
    ("empty lines", 0xa09cffe92b46c402),
    ("empty blocks", 0x8fd6aafea6106c38),
    ("nested paragraphs", 0x7057e64990dba3da),
    ("references", 0xcf9ae62d514e0b0c),
    ("cdata", 0x0aa3bdea2c689061),
    ("pictures", 0xd177d12e71c2769e),
    ("pictures in a long paragraph", 0x2c332781551871bf),
    ("pictures between sections", 0xddb67ab43bc011bc),
    ("deep nesting", 0x0a2cf1237cee633d),
    ("unclosed", 0x67f22b9a516109c9),
    ("arabic", 0x2f9f8636a93a80dd),
    ("arabic after 512", 0x5f18a6bef28d4984),
    ("nfd", 0xbb81e48af9f2a211),
    ("crlf", 0xa2bc0bed1693610d),
    ("truncated", 0x8e37fd07866611e0),
    ("broken markup", 0x746b5856c28a85f5),
    ("bad attribute", 0x1169b37a54c9f66b),
    ("no lang", 0x30b86233b7257cc2),
    ("cp1251", 0xf5baedbe0681637d),
    ("random 0", 0x729a16fb9744e368),
    ("random 1", 0x904e563ae7661626),
    ("random 2", 0xc492b3146e8257aa),
    ("random 3", 0x269c7074c35dbf30),
    ("random 4", 0x61a8fc99840023bb),
    ("random 5", 0xec42493650822d5c),
    ("random 6", 0x4ceeed6b474fc67e),
    ("random 7", 0xfde81eaad70d736b),
    ("random 8", 0xaee8e676ce2efb31),
    ("random 9", 0x3c643551971818a2),
    ("random 10", 0x5f35cb2b7edf2a7a),
    ("random 11", 0xae77a29895eb4956),
    ("random 12", 0xcc42fd71ef08ce67),
    ("random 13", 0xabd7aa9086931a8f),
    ("random 14", 0xaef39ac077c1a2f2),
    ("random 15", 0x833a4f5448655c2a),
    ("random 16", 0x57db8c9014c2cb53),
    ("random 17", 0x28118001001e1bca),
    ("random 18", 0xf654306431cf88aa),
    ("random 19", 0xa5c7c03899de3bf7),
    ("random 20", 0xf7b6213bcb25b3c1),
    ("random 21", 0x91e70b1c87278bb6),
    ("random 22", 0xc46205db5619dc86),
    ("random 23", 0x20319d451a318754),
    ("random 24", 0x7a14d8f84c2b5922),
    ("random 25", 0x9e2bdb365ab96335),
    ("random 26", 0x65b45e2759aee540),
    ("random 27", 0x423a070218973b5f),
    ("random 28", 0xbca8cd98e797d032),
    ("random 29", 0xbb92f213dab22b75),
    ("random 30", 0x3efd2ff21b6542c9),
    ("random 31", 0x4d0611219c1a53ed),
    ("random 32", 0xa91577b70d4f3d1f),
    ("random 33", 0xbe648abb04b9627b),
    ("random 34", 0xe7aa4655b95be8af),
    ("random 35", 0x5674e4efc5b1af79),
    ("random 36", 0xf302cb8e532ef689),
    ("random 37", 0x700d0c5446a29b62),
    ("random 38", 0x84291c835d69f34f),
    ("random 39", 0xcf3bc93eed5c8f7b),
    ("generated.fb2.zip:every-element.fb2", 0x6b2f5e7963b1eeab),
    ("generated.fb2.zip:pictures.fb2", 0xd177d12e71c2769e),
    ("generated.fb2.zip:paragraph-5000.fb2", 0x92aa6502891e83ce),
    ("generated.fb2.zip:cp1251.fb2", 0xf5baedbe0681637d),
    ("generated.fb2.zip:truncated.fb2", 0x8e37fd07866611e0),
];
