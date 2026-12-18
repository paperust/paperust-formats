//! The HTML and EPUB pages of `HtmlSource` and the paginator, kept by digests: every HTML file
//! and EPUB book of the test books (HTML also inside archives, read from them as the reader does)
//! and a set of generated ones, in several layouts and batch sizes. A digest covers each batch:
//! the pages byte for byte in their debug form (every word, position, style, source index and
//! picture), the result, `has_more_content`, `progress` and the chapters.
//!
//! The digests are those the events gave when they replaced the page filler of HTML and EPUB
//! (`HtmlChapterParser` and the `EpubParser` around it), after a differential test of 3984 runs
//! (383891 pages, 8832 pictures) on these books: without a page limit the two agreed byte for byte
//! on every batch. With one they agreed too, except where the old pages depended on the batch size
//! (it broke the rest of a block anew after the limit, and a word its line breaking had split went
//! back together) and in the progress after some batches, as the source reads ahead in other steps.

mod common;
#[allow(dead_code)]
mod corpus;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{READER_SMALL, reader_family};
use corpus::Book;
use paperust_doc::{Event, EventSource, MAX_RUN_BYTES, SourcePos};
use paperust_formats::BookSource;
use paperust_formats::html::HtmlSource;
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, RenderConfig};

fn base_config() -> RenderConfig {
    RenderConfig {
        font_id: READER_SMALL,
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
    let base = base_config();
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

/// Batch sizes: as the reader's page cache asks (5, then 50 from 30 pages on), and everything at
/// once. The pages must be the same in both; smaller batches only take longer (the differential
/// test compared one page and three pages per batch too).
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

const SCHEDULES: [Schedule; 2] = [Schedule::Reader, Schedule::Fixed(0)];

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

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-html-digests-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 64-bit FNV-1a.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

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

/// The positions of the events of `book` never go back, with and without placeholders, and its
/// runs and markers are at most `MAX_RUN_BYTES`.
fn assert_events_are_bounded_and_go_forward(book: &Book) {
    for placeholders in [false, true] {
        let source = match (&book.entry, book.epub) {
            (_, true) => HtmlSource::epub(&book.path),
            (entry, false) => HtmlSource::html(&book.path, entry.clone()).with_header_sections(),
        };
        let mut source = if placeholders { source.with_images(Box::new(NoPictures)) } else { source };
        let mut last = SourcePos::default();
        let mut events = 0;
        while let Ok(Some(located)) = source.next_event() {
            assert!(located.pos >= last, "{}: {:?} at {:?} after {last:?}", book.name, located.event, located.pos);
            if let Event::Run { text, .. } | Event::Marker { text, .. } = located.event {
                assert!(text.len() <= MAX_RUN_BYTES, "{}: a run of {} bytes", book.name, text.len());
            }
            last = located.pos;
            events += 1;
            if events % 97 == 0 {
                source.pause();
            }
        }
    }
}

/// Lays out one book in every layout and batch size; returns the pages, the pictures and a
/// digest of all batches.
fn digest(book: &Book, work: &Path) -> (usize, usize, u64) {
    let (mut pages, mut pictures) = (0, 0);
    let mut all = String::new();
    for config in configs() {
        let mut first: Option<Vec<String>> = None;
        for schedule in SCHEDULES {
            let batches = new_run(book, &config, schedule, work);
            let book_pages: Vec<String> =
                batches.lines().filter(|line| line.starts_with("Page")).map(str::to_string).collect();
            match &first {
                Some(first) => assert!(*first == book_pages, "{}: the pages depend on the batches", book.name),
                None => first = Some(book_pages.clone()),
            }
            pages += book_pages.len();
            pictures += batches.matches("Image {").count();
            all.push_str(&batches);
        }
    }
    (pages, pictures, fnv(&all))
}

#[test]
fn html_and_epub_pages_keep_their_digests() {
    let dir = scratch();
    let work = dir.join("work");
    let all = corpus::html(&PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata")), &dir);
    assert!(all.len() >= 10 + 67 * 2 + 9 + 4, "only {} books found", all.len());
    let (mut pages, mut pictures) = (0, 0);
    let mut digests = String::new();
    for book in &all {
        assert_events_are_bounded_and_go_forward(book);
        let (count, shown, digest) = digest(book, &work);
        (pages, pictures) = (pages + count, pictures + shown);
        writeln!(digests, "    ({:?}, 0x{digest:016x}),", book.name).unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(pages > 20_000, "{pages} pages laid out");
    assert!(pictures > 500, "{pictures} pictures placed");
    let expected: String = DIGESTS.iter().map(|(name, digest)| format!("    ({name:?}, 0x{digest:016x}),\n")).collect();
    assert!(digests == expected, "the digests differ; now:\n{digests}");
}

/// Digests of the batches of every book, in every layout and batch size.
const DIGESTS: &[(&str, u64)] = &[
    ("images.epub", 0x278793aad2887833),
    ("reference.epub", 0x66c920108ce7b907),
    ("reference.html", 0x0856fc5b8231b14b),
    ("hostile/bomb.epub", 0xfea8a7a07a680857),
    ("hostile/empty.epub", 0xe0aa18034179ba8d),
    ("hostile/garbage.epub", 0xe0aa18034179ba8d),
    ("hostile/garbage.html", 0xf2ba60f9493cc6e7),
    ("hostile/huge-css.epub", 0xd9dbaf2fcd69bc33),
    ("hostile/long-words.html.zip:long-words.html", 0x690f2e9bfb82e135),
    ("hostile/many-rules.epub", 0x56ba4c62462e01d7),
    ("hostile/nested-toc.epub", 0x9e9c231d42072c41),
    ("hostile/nested.epub", 0x3db75abad82f711b),
    ("hostile/nested.html.zip:nested.html", 0xd4a35b9ddff99253),
    ("hostile/no-package.epub", 0xe0aa18034179ba8d),
    ("hostile/spine-loop.epub", 0x59a39990ac4e3d49),
    ("hostile/spine-self.epub", 0x9c65408bc6e832c5),
    ("hostile/truncated-directory.epub", 0xe0aa18034179ba8d),
    ("hostile/truncated.epub", 0xe0aa18034179ba8d),
    ("hostile/utf16.html", 0x6ca17917f608e8af),
    ("empty.html", 0xdc4387bb952718f1),
    ("text outside paragraphs.html", 0x76fb9aba23bd5e16),
    ("every element.html", 0xae186a412ba421e5),
    ("insets.html", 0x09b0bf3e45d08e84),
    ("alignment.html", 0x90f2513e1b86d7e8),
    ("paragraph 511.html", 0xe040c0c618b03c32),
    ("paragraph 512.html", 0xa69a4a88a43ffe7a),
    ("paragraph 513.html", 0xd67b218cd92d2864),
    ("paragraph 5000.html", 0x79c590de0dfc87ec),
    ("styled long paragraph.html", 0x41d4758fd134e6e5),
    ("words cut by markup.html", 0x52f9215890b9b8af),
    ("text without spaces.html", 0xe21952d482d1e229),
    ("styles without spaces.html", 0x64ea011fdbb5dc86),
    ("long words.html", 0x2be97e48177a7991),
    ("long pre.html", 0x0563a00d4f19eca6),
    ("long list.html", 0x5646130358ef2299),
    ("empty blocks.html", 0x32adbd15a2f2d8fd),
    ("nested paragraphs.html", 0xe0b5b8fb0275cf7d),
    ("headings.html", 0xa3e9694405916d24),
    ("many headings.html", 0xd2ef9ae7f399e757),
    ("references.html", 0x9f43ddbe113431a2),
    ("cdata.html", 0x2c4b49086fc678de),
    ("hidden.html", 0x296f3504e50912e5),
    ("pictures.html", 0x2f7ba9d3dde34b95),
    ("pictures in a long paragraph.html", 0xe6ebe75a8d371de7),
    ("deep nesting.html", 0x3e9cd8ea5fea8f59),
    ("unclosed.html", 0x9cc5f57c9035fae3),
    ("rtl.html", 0x1afe9a3eb91dc42c),
    ("rtl after 512.html", 0x51534057e6dee633),
    ("nfd.html", 0x9562d78beb695bb6),
    ("crlf.html", 0xf8681b0c45e12985),
    ("bom.html", 0x35d1268e3ebc4905),
    ("truncated.html", 0x9db369ae1c64b7cc),
    ("broken markup.html", 0x8aabf04b2240b8e3),
    ("bad attribute.html", 0x6d5c05b8c9795a78),
    ("html5.html", 0x4dd8a1422e73edd5),
    ("footnotes.html", 0x767827aacdb5145c),
    ("random 0.html", 0x008bd042361eea63),
    ("random 1.html", 0x50d7b8ffaf5cbe6b),
    ("random 2.html", 0xd8018e469a0ba990),
    ("random 3.html", 0x4b22e326d338c15c),
    ("random 4.html", 0x59cef81ae3527e11),
    ("random 5.html", 0xd6366d69bb693080),
    ("random 6.html", 0x880d597e06f0eef8),
    ("random 7.html", 0x087beb4813c2db96),
    ("random 8.html", 0x366fed6c2ca1d28c),
    ("random 9.html", 0x2eb8d82aa8747e55),
    ("random 10.html", 0x5b176c7dddd007b3),
    ("random 11.html", 0x770e2de3310a766c),
    ("random 12.html", 0x074d8cee73c6c390),
    ("random 13.html", 0xe19330941d3d7f48),
    ("random 14.html", 0x5c69ca747bcd3699),
    ("random 15.html", 0xf0be9181e9d39e89),
    ("random 16.html", 0xd17baa88ea1b34d0),
    ("random 17.html", 0xdb1418ad104f5437),
    ("random 18.html", 0x77a1b145961f3715),
    ("random 19.html", 0x2524353a7ed6a2f1),
    ("random 20.html", 0x5158b242ab9303a7),
    ("random 21.html", 0x97f751244ea5c141),
    ("random 22.html", 0x3ac64c01d4f0ae45),
    ("random 23.html", 0x5d157fee18e81dd3),
    ("random 24.html", 0xffeb3a886dd6330f),
    ("random 25.html", 0x8c776bc5c95aa2af),
    ("random 26.html", 0x8daa7c8c3904a285),
    ("random 27.html", 0x2649e569a5b8e244),
    ("random 28.html", 0xb7de308a28a9ef09),
    ("random 29.html", 0x89a7ea75c0bcf686),
    ("empty.epub", 0xc1c65a5da323b9c5),
    ("text outside paragraphs.epub", 0x3f3ccb887459d5c9),
    ("every element.epub", 0x7b4251a5a4ee7eaf),
    ("insets.epub", 0x8d746351d99e8942),
    ("alignment.epub", 0x054607eba8689095),
    ("paragraph 511.epub", 0xd93f84539317f607),
    ("paragraph 512.epub", 0x75ced9777498b4e0),
    ("paragraph 513.epub", 0x311ff677c75cb895),
    ("paragraph 5000.epub", 0x1e927353ea9d394e),
    ("styled long paragraph.epub", 0x9610085e22beb273),
    ("words cut by markup.epub", 0x2b19fdfccef227df),
    ("text without spaces.epub", 0x2c4c0fe967f99889),
    ("styles without spaces.epub", 0xb325740a3ce80ef3),
    ("long words.epub", 0x2c3b1c4ab01d6b75),
    ("long pre.epub", 0x50c0556e052e2bdf),
    ("long list.epub", 0x3451e0168d2e4efb),
    ("empty blocks.epub", 0x27c95b69487b6f16),
    ("nested paragraphs.epub", 0x55f09d614b07aced),
    ("headings.epub", 0x3d7150f3e70f76a5),
    ("many headings.epub", 0xe9f48ae0c6feb179),
    ("references.epub", 0x5805d40507525660),
    ("cdata.epub", 0x68525b44083e71f6),
    ("hidden.epub", 0xd540c22cb535a261),
    ("pictures.epub", 0xa23349dc0db2c197),
    ("pictures in a long paragraph.epub", 0x1469ab2fd81cea63),
    ("deep nesting.epub", 0xe37fd935d2ba03d1),
    ("unclosed.epub", 0xb21ab9f1c018dd39),
    ("rtl.epub", 0xc8b1decac67a4a9b),
    ("rtl after 512.epub", 0x65c45447804f4ab5),
    ("nfd.epub", 0x2d7a76b8e0ff6e94),
    ("crlf.epub", 0xbd415526a59ed86a),
    ("bom.epub", 0x7c6bc9bb84a512ef),
    ("truncated.epub", 0x1687f80f82724790),
    ("broken markup.epub", 0xec2273df7a6932c3),
    ("bad attribute.epub", 0xb2d5d0e449d2cbf3),
    ("html5.epub", 0xf24d7af0f0f24569),
    ("footnotes.epub", 0xcbc0fcb5d1043a29),
    ("random 0.epub", 0xf9d6cce229f6e03f),
    ("random 1.epub", 0x0ea70a8da6b58bcc),
    ("random 2.epub", 0xcb1034443e0a3249),
    ("random 3.epub", 0xa657a11237e7777e),
    ("random 4.epub", 0x8ab6a02eaf5f771b),
    ("random 5.epub", 0xc9b6077107b135c5),
    ("random 6.epub", 0x5a9012643dcc4ba1),
    ("random 7.epub", 0x618aeb19680a2c90),
    ("random 8.epub", 0xe35036cca1b6e6fa),
    ("random 9.epub", 0x497d2d160b083c4b),
    ("random 10.epub", 0x3415b7034c669737),
    ("random 11.epub", 0x01869c10c3a603b7),
    ("random 12.epub", 0x462ad86645a5575b),
    ("random 13.epub", 0x56323f98266f42c5),
    ("random 14.epub", 0x253729c7f2fb45af),
    ("random 15.epub", 0xc58eb6c76db0cdf5),
    ("random 16.epub", 0x900738dfb0fd3a84),
    ("random 17.epub", 0x991fbd156774d141),
    ("random 18.epub", 0x8767edb41ba87b5f),
    ("random 19.epub", 0xdb6ebc06dcab0d43),
    ("random 20.epub", 0x931ebd5f3e2088a6),
    ("random 21.epub", 0x4ea640dc3122aa4b),
    ("random 22.epub", 0xd56cfeae9f1f3bc9),
    ("random 23.epub", 0x8b27ec0e06d6e680),
    ("random 24.epub", 0xea089369be417b05),
    ("random 25.epub", 0xdaaabf45cd34efcf),
    ("random 26.epub", 0x64fd677eba7bf327),
    ("random 27.epub", 0x1ad6043b90585b89),
    ("random 28.epub", 0xe8a7c5fdbba8b879),
    ("random 29.epub", 0x83c5c0a578ae5148),
    ("many.epub", 0x3b65507561410191),
    ("many without toc.epub", 0xc4637ab95ad6d80e),
    ("too much css.epub", 0xbe65117f150adbf3),
    ("random book 0.epub", 0xdb8ff3651a2838f2),
    ("random book 1.epub", 0x8569a4def15d4aa2),
    ("random book 2.epub", 0x8954c430d250b3e4),
    ("random book 3.epub", 0xee4d6e2e0b25c5ee),
    ("random book 4.epub", 0x4d795d9954d0f638),
    ("random book 5.epub", 0x57e1f14ba6e5f574),
    ("generated.html.zip:every-element.html", 0xae186a412ba421e5),
    ("generated.html.zip:pictures.html", 0x2f7ba9d3dde34b95),
    ("generated.html.zip:paragraph-5000.html", 0x79c590de0dfc87ec),
    ("generated.html.zip:truncated.html", 0x9db369ae1c64b7cc),
];
