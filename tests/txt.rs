//! Plain text: the pages of `reference.txt` against their snapshot, and the pages of every text
//! file of the test books (also inside archives) and of a set of generated texts, in several
//! layouts and batch sizes, against the digests that `PlainTextParser` of paperust-layout gave
//! before the paginator replaced it. A digest covers every batch: its pages byte for byte in
//! their debug form (every word, position, style and source index), its result,
//! `has_more_content` and `progress`.

mod common;
#[allow(dead_code)]
mod corpus;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{READER_SMALL, reader_family};
use paperust_fonts::{FontFamily, Style};
use paperust_formats::BookSource;
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, Page, RenderConfig};
use paperust_text::Codepoints;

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

/// The layouts compared: the snapshot's, and every setting that changes the page filling.
fn configs() -> Vec<RenderConfig> {
    let base = base_config();
    vec![
        base.clone(),
        RenderConfig { indent_level: 2, spacing_level: 3, ..base.clone() },
        RenderConfig { indent_level: 3, paragraph_alignment: BlockStyle::Left, hyphenation: false, ..base.clone() },
        RenderConfig { indent_level: 1, paragraph_alignment: BlockStyle::Center, spacing_level: 0, ..base.clone() },
        RenderConfig {
            paragraph_alignment: BlockStyle::Right,
            line_compression: 1.2,
            viewport_width: 300,
            viewport_height: 401,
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

/// Everything a batch tells the reader, as text.
fn run(parser: &mut dyn ContentParser, schedule: Schedule) -> String {
    let measure = FontMeasure::new(reader_family());
    let mut out = String::new();
    let mut pages = 0usize;
    let mut batches = 0;
    writeln!(out, "start {:?} {}", parser.progress(), parser.has_more_content()).unwrap();
    while parser.has_more_content() {
        let mut batch = Vec::new();
        let ok = parser.parse_pages(&measure, &mut |page| batch.push(page), schedule.next(pages), &mut || false);
        pages += batch.len();
        writeln!(out, "batch {ok} {:?} {}", parser.progress(), parser.has_more_content()).unwrap();
        for page in batch {
            writeln!(out, "{page:?}").unwrap();
        }
        batches += 1;
        assert!(batches < 100_000, "no progress");
        if !ok {
            break;
        }
    }
    out
}

/// 64-bit FNV-1a.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Lays out one file in every layout and batch size; returns the pages and a digest of all
/// batches.
/// The positions of the events of the file never go back, also when the source is paused.
fn assert_positions_go_forward(name: &str, path: &Path) {
    use paperust_doc::EventSource;
    let mut source = paperust_formats::TextSource::new(path);
    let mut last = paperust_doc::SourcePos::default();
    let mut events = 0;
    while let Ok(Some(located)) = source.next_event() {
        assert!(located.pos >= last, "{name}: {:?} at {:?} after {last:?}", located.event, located.pos);
        last = located.pos;
        events += 1;
        if events % 97 == 0 {
            source.pause();
        }
    }
}

fn digest(path: &Path) -> (usize, u64) {
    let mut pages = 0;
    let mut all = String::new();
    for config in configs() {
        for schedule in SCHEDULES {
            let work = path.with_extension("work");
            let mut parser = paperust_formats::open(&BookSource::file(path), config.clone(), &work).unwrap();
            let batches = run(parser.as_mut(), schedule);
            pages += batches.lines().filter(|line| line.starts_with("Page")).count();
            all.push_str(&batches);
        }
    }
    (pages, fnv(&all))
}

fn testdata() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata"))
}

fn books() -> PathBuf {
    testdata().join("books")
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-txt-differential-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The digests were taken from `PlainTextParser` while it and the paginator were compared batch
/// by batch (paperust-formats e307af0, `tests/txt_differential.rs`); they show that plain text
/// kept its pages when it moved onto the document events.
#[test]
fn text_pages_are_those_of_the_old_parser() {
    let dir = scratch();
    let files = corpus::txt(&testdata(), &dir);
    assert!(files.len() >= 9 + 45, "only {} texts found", files.len());
    let mut pages = 0;
    let mut digests = String::new();
    for (name, path) in files {
        assert_positions_go_forward(&name, &path);
        let (count, digest) = digest(&path);
        pages += count;
        writeln!(digests, "    ({name:?}, 0x{digest:016x}),").unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(pages > 10_000, "{pages} pages compared");
    let expected: String = DIGESTS.iter().map(|(name, digest)| format!("    ({name:?}, 0x{digest:016x}),\n")).collect();
    assert!(digests == expected, "the digests differ; now:\n{digests}");
}

/// Digests of the batches of every file, in every layout and batch size, as `PlainTextParser`
/// gave them.
const DIGESTS: &[(&str, u64)] = &[
    ("library.zip:Лорем/reference.txt", 0x4158e3004229d97a),
    ("reference.fb2.zip:readme.txt", 0x75caab1f1a799be1),
    ("reference.txt", 0x4158e3004229d97a),
    ("reference.txt.zip:reference.txt", 0x4158e3004229d97a),
    ("two.txt.zip:first.txt", 0x457f3816da44a49d),
    ("two.txt.zip:second.txt", 0xc7cc50c24c5af109),
    ("hostile/bom.txt", 0x0ec4f2df4f10cb1e),
    ("hostile/utf16be.txt", 0x21e97f088d6c9a2f),
    ("hostile/utf16le-no-bom.txt", 0x0f95bd79e8ab5646),
    ("hostile/utf16le.txt", 0x936d7520205c6b78),
    ("empty", 0x822dce8ddea734b5),
    ("blank", 0x5cef9d8ca81425e5),
    ("one word", 0x6c3791518cfaf435),
    ("window 1500", 0xe19394476fcfdc66),
    ("window 511", 0xaa3b0089b6f654d4),
    ("window 512", 0xf1e5ea793051ce72),
    ("window 513", 0x9c86b56b6acfd1df),
    ("window 1024 end", 0x8bb64b2903d715d5),
    ("window 512 line", 0x4724a68f3a84602d),
    ("arabic after window", 0xad324acd5abb9647),
    ("arabic first", 0xaf65baafd95d72e1),
    ("cjk", 0x3032061444e0e270),
    ("cjk window", 0x59de94078fe843a4),
    ("crlf", 0xd4bf44d466fc1122),
    ("long runs", 0xdd8fbfee7f353f43),
    ("long run at the end", 0x5823e99d99556165),
    ("bom only", 0x412c328bd1e26bad),
    ("broken utf-8", 0x89d0d3891bec3e61),
    ("cp1251", 0x837200cf053bf4b7),
    ("koi8-r", 0x837200cf053bf4b7),
    ("windows-1252", 0xfebdfc4c319600e8),
    ("random 0", 0x0af4cb4f61007afa),
    ("random 1", 0xa38d72b435f7a2b3),
    ("random 2", 0xe7573d1b98bcc7ee),
    ("random 3", 0x1ba5d3dedb179ba2),
    ("random 4", 0xc8a8f5ffc45f4f2b),
    ("random 5", 0x725ad2574f1342d1),
    ("random 6", 0x264d00723b0b11a1),
    ("random 7", 0xbebc8223641ee11f),
    ("random 8", 0x9d4f6c646dba3cca),
    ("random 9", 0x91ae911b24c31010),
    ("random 10", 0x645421c0d56c58af),
    ("random 11", 0xe2648f640fcdcd1d),
    ("random 12", 0xc0718d1ef8a01ba1),
    ("random 13", 0xc027f8d6693edf9c),
    ("random 14", 0x02ef4faa8f59311e),
    ("random 15", 0x61d1446eb9ec3773),
    ("random 16", 0xdd82f7fe71066095),
    ("random 17", 0x94059f166f8c9621),
    ("random 18", 0x6c55423a65146b6c),
    ("random 19", 0x3b47e0359f417650),
    ("random 20", 0xbae3f4a792c118a8),
    ("random 21", 0xa99bb11b57737e3c),
    ("random 22", 0xcbb4d2c003930022),
    ("random 23", 0xd52b2289b2c5eb10),
];

/// One line per text line, every word followed by a space, characters without a glyph as `?`,
/// pages separated by a numbered marker.
fn dump(pages: &[Page], family: &FontFamily) -> String {
    let mut out = String::new();
    for (index, page) in pages.iter().enumerate() {
        writeln!(out, "    --- Page {index} ---").unwrap();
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

/// Opens a text file and lays it out in batches as the page cache does: `first_batch` pages,
/// then five at a time, fifty once the cache holds thirty pages (0: all at once).
fn paginate_txt(path: &Path, first_batch: u32, config: RenderConfig) -> Vec<Page> {
    let measure = FontMeasure::new(reader_family());
    // A text file that is no archive entry needs no working folder.
    let mut parser = paperust_formats::open(&BookSource::file(path), config, &std::env::temp_dir()).unwrap();
    let mut pages = Vec::new();
    let mut batch = first_batch;
    while parser.has_more_content() {
        let before = pages.len();
        let ok = parser.parse_pages(&measure, &mut |page| pages.push(page), batch, &mut || false);
        assert!(ok, "parse failed after {} pages", pages.len());
        assert!(pages.len() > before || !parser.has_more_content(), "no progress after {} pages", pages.len());
        if batch != 0 {
            batch = if pages.len() >= 30 { 50 } else { 5 };
        }
    }
    pages
}

fn reference() -> PathBuf {
    books().join("reference.txt")
}

#[test]
fn txt_pages_match_the_snapshot() {
    let pages = paginate_txt(&reference(), 5, base_config());
    common::assert_snapshot("reference.txt.txt", &dump(&pages, reader_family()));
}

#[test]
fn batch_size_does_not_change_pages() {
    let batched = paginate_txt(&reference(), 5, base_config());
    let unlimited = paginate_txt(&reference(), 0, base_config());
    let single = paginate_txt(&reference(), 1, base_config());
    assert_eq!(batched, unlimited);
    assert_eq!(single, unlimited);
}

#[test]
fn detected_language_hyphenates_without_adding_pages() {
    let plain = paginate_txt(&reference(), 0, RenderConfig { hyphenation: false, ..base_config() });
    let with_patterns = paginate_txt(&reference(), 0, base_config());
    assert!(with_patterns.len() <= plain.len(), "{} pages with patterns, {} without", with_patterns.len(), plain.len());
    assert_ne!(
        dump(&plain, reader_family()),
        dump(&with_patterns, reader_family()),
        "English patterns must change some line breaks"
    );
}
