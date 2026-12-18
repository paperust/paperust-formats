//! Markdown: the pages of `reference.md` and `features.md` against their snapshots
//! (`testdata/golden/pages/*.md.txt`), the chapters, and the pages of every Markdown file of the
//! test books (also inside archives) and of a set of generated texts, in several layouts and batch
//! sizes, against their digests. A digest covers every batch: its pages byte for byte in their
//! debug form (every word, position, style and source index), its result, `has_more_content`,
//! `progress` and the chapters. The digests are those of `MarkdownSource` and the paginator when
//! they replaced `MarkdownParser`, the Markdown page filler before them; the two were compared
//! batch by batch, and agreed wherever the old parser's pages did not depend on the batch size.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{READER_SMALL, reader_family};
use paperust_fonts::Style;
use paperust_formats::{BookSource, ZipArchive};
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, Page, RenderConfig, Section};
use paperust_text::Codepoints;

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata")).join(path)
}

/// The configuration of the snapshots: the X4 portrait viewport with a status bar.
fn config() -> RenderConfig {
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
    let base = config();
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
    let mut source = paperust_formats::MarkdownSource::new(path);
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

fn books() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/books"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-md-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn is_markdown(name: &str) -> bool {
    let name = name.to_lowercase();
    name.ends_with(".md") || name.ends_with(".markdown")
}

/// The Markdown files of the test books, with the Markdown entries of their archives unpacked.
fn sample_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    let mut pending = vec![books()];
    while let Some(folder) = pending.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        for path in entries {
            let name = path.strip_prefix(books()).unwrap().display().to_string();
            if path.is_dir() {
                pending.push(path);
            } else if is_markdown(&name) {
                files.push((name, path));
            } else if let Some(archive) = name.ends_with(".zip").then(|| ZipArchive::open(&path).ok()).flatten() {
                for (index, entry) in archive.entries().iter().enumerate() {
                    if !is_markdown(&entry.name) || entry.uncompressed_size > 8 << 20 {
                        continue;
                    }
                    let mut bytes = Vec::new();
                    let Ok(mut reader) = archive.read(entry) else { continue };
                    if std::io::Read::read_to_end(&mut reader, &mut bytes).is_err() {
                        continue;
                    }
                    let unpacked = dir.join(format!("{}-{index}.md", name.replace('/', "_")));
                    std::fs::write(&unpacked, bytes).unwrap();
                    files.push((format!("{name}:{}", entry.name), unpacked));
                }
            }
        }
    }
    files
}

/// A small deterministic generator.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % below
    }
}

/// Texts that reach the corners of the page filling: every kind of block, text right after the
/// blocks that end with their line, paragraphs and lines around the 512-word mark, lines longer
/// than the line buffer, styles glued to words, cut words, broken UTF-8, legacy encodings,
/// right-to-left text, and random mixtures.
fn generated() -> Vec<(String, Vec<u8>)> {
    let words = |count: usize, word: &str| vec![word; count].join(" ");
    // A paragraph of `lines` lines of `per_line` words.
    let lines = |lines: usize, per_line: usize, word: &str| vec![words(per_line, word); lines].join("\n");
    let mut texts: Vec<(String, Vec<u8>)> = vec![
        ("empty".into(), Vec::new()),
        ("blank".into(), b" \r\n\t\n\n  \n".to_vec()),
        ("one word".into(), b"word".to_vec()),
        ("bom only".into(), b"\xEF\xBB\xBF".to_vec()),
        (
            "headings".into(),
            "# One\n\n## Two **bold** *it*\n\n###### Six\n\n# \n\nafter empty\n\n#no\n".repeat(60).into_bytes(),
        ),
        (
            "text after blocks".into(),
            "# Heading\ntext after the heading\n> quote\nlazy line\n\n---\nafter rule\n```\ncode\n```\nafter fence\n\n"
                .repeat(80)
                .into_bytes(),
        ),
        (
            "lists".into(),
            "- one\n- two\ncontinued\n* three\n+ four\n\n1. first\n2. second\n12. twelfth\n300. big\n\n"
                .repeat(80)
                .into_bytes(),
        ),
        ("code".into(), "```rust\n\nfn main() {}\n\n```\n\ntext `inline code` and `a b c`\n\n".repeat(80).into_bytes()),
        (
            "glued styles".into(),
            "**a**b c**d** e*f*g __h__i _j_k `l`m n`o` p~~q~~r [s](t)u ![v](w)x \\*y\\* z\n\n".repeat(120).into_bytes(),
        ),
        ("paragraph 511".into(), format!("{}\n\nnext", lines(1, 511, "ipsum")).into_bytes()),
        ("paragraph 512".into(), format!("{}\n\nnext", lines(1, 512, "ipsum")).into_bytes()),
        ("paragraph 513".into(), format!("{}\n\nnext", lines(1, 513, "ipsum")).into_bytes()),
        ("lines of 10".into(), format!("{}\n\nnext", lines(160, 10, "lorem")).into_bytes()),
        ("lines of 37".into(), format!("{}\n\nnext", lines(90, 37, "dolor")).into_bytes()),
        ("lines of 600".into(), format!("{}\n\nnext", lines(5, 600, "sit")).into_bytes()),
        ("one line of 6000".into(), words(6000, "слово").into_bytes()),
        ("list item of 1500".into(), format!("- {}\n\n- next", lines(50, 30, "amet")).into_bytes()),
        ("quote of 800".into(), format!("> {}\n\nafter", words(800, "quote")).into_bytes()),
        ("heading of 700".into(), format!("# {}\n\nafter", words(700, "title")).into_bytes()),
        ("line over the buffer".into(), format!("{} end", words(14_000, "abcd")).into_bytes()),
        ("line over the buffer without spaces".into(), "x".repeat(70_000).into_bytes()),
        (
            "long words".into(),
            format!("{} {} `{}` end", "x".repeat(450), "ж".repeat(333), "y".repeat(300)).into_bytes(),
        ),
        ("arabic".into(), "# مرحبا\n\nlatin first مرحبا بالعالم\n\n> سلام\nmore\n\n- item".repeat(30).into_bytes()),
        ("arabic after 512".into(), format!("{} مرحبا\nبالعالم\n\nlatin", lines(1, 515, "amet")).into_bytes()),
        ("cjk".into(), "# 日本語\n\n日本語の文章です。**これは**長い段落です。".repeat(60).into_bytes()),
        ("crlf".into(), "# Title\r\nline one\r\nline two\r\n\r\n- item\r\n\r\n".repeat(100).into_bytes()),
        ("lone cr".into(), "a\rb\r\rc\n\nd\re".repeat(50).into_bytes()),
        ("broken utf-8".into(), b"# caf\xC3\n\n\xFF\xFE **wo\xE2\x82rd** \xC3\xA9t\xC3\xA9 `\xE2`\n\n".repeat(200)),
        ("nfd".into(), "# Cafe\u{301}\n\ne\u{301}te\u{301} **e\u{301}**\n\n".repeat(100).into_bytes()),
        ("many headings".into(), "# заголовок\n\n".repeat(1100).into_bytes()),
        (
            "oversized words".into(),
            format!("{}\n\n", vec![format!("consectetur-adipiscing{}", "z".repeat(150)); 6].join(" "))
                .repeat(40)
                .into_bytes(),
        ),
    ];
    // Windows-1251 and KOI8-R: "Лорем ипсум" as a heading and a paragraph.
    texts.push((
        "cp1251".into(),
        b"# \xCB\xEE\xF0\xE5\xEC\n\n\xE8\xEF\xF1\xF3\xEC **\xE8\xEF\xF1\xF3\xEC**\n\n".repeat(150),
    ));
    texts.push((
        "koi8-r".into(),
        b"# \xEC\xCF\xD2\xC5\xCD\n\n\xC9\xD0\xD3\xD5\xCD *\xC9\xD0\xD3\xD5\xCD*\n\n".repeat(150),
    ));
    texts.push(("windows-1252".into(), b"\x93Quoted\x94 \x96 dash \x85\n\n".repeat(200)));
    // Random mixtures of every kind of piece.
    let pieces: [&str; 32] = [
        "lorem",
        "ipsum",
        "consectetur-adipiscing",
        ".",
        ",",
        " ",
        " ",
        "\n",
        "\n\n",
        "\r\n",
        "\t",
        "# ",
        "## ",
        "- ",
        "1. ",
        "> ",
        "---",
        "```",
        "**",
        "*",
        "__",
        "_",
        "`",
        "~~",
        "[link](url)",
        "![alt](img.png)",
        "\\*",
        "Привет",
        "e\u{301}",
        "日本",
        "مرحبا",
        "\u{00AD}",
    ];
    let mut random = Lcg(0x5eed);
    for index in 0..30 {
        let mut text = Vec::new();
        let length = 200 + random.next(12_000);
        while text.len() < length {
            match random.next(60) {
                0 => text.extend(std::iter::repeat_n(b'z', 150 + random.next(100))),
                1 => text.extend(words(100 + random.next(600), "w").bytes()),
                2 => text.push(b'\n'),
                _ => text.extend_from_slice(pieces[random.next(pieces.len())].as_bytes()),
            }
            if random.next(3) > 0 {
                text.push(b' ');
            }
        }
        texts.push((format!("random {index}"), text));
    }
    texts
}

#[test]
fn markdown_pages_keep_their_digests() {
    let dir = scratch("digests");
    let mut files = sample_files(&dir);
    assert!(files.len() >= 5, "only {} Markdown books found", files.len());
    for (name, bytes) in generated() {
        let path = dir.join(format!("{}.md", name.replace(' ', "-")));
        std::fs::write(&path, bytes).unwrap();
        files.push((name, path));
    }
    let mut pages = 0;
    let mut digests = String::new();
    for (name, path) in files {
        assert_positions_go_forward(&name, &path);
        let (count, digest) = digest(&path);
        pages += count;
        writeln!(digests, "    ({name:?}, 0x{digest:016x}),").unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(pages > 50_000, "{pages} pages laid out");
    let expected: String = DIGESTS.iter().map(|(name, digest)| format!("    ({name:?}, 0x{digest:016x}),\n")).collect();
    assert!(digests == expected, "the digests differ; now:\n{digests}");
}

/// Digests of the batches of every file, in every layout and batch size.
const DIGESTS: &[(&str, u64)] = &[
    ("features.md", 0xa83274a6fde6fa0a),
    ("features.md.zip:docs/features.md", 0xa83274a6fde6fa0a),
    ("library.zip:Лорем/Ипсум/features.md", 0xa83274a6fde6fa0a),
    ("reference.md", 0x8034e64a2a1ec2ce),
    ("hostile/bom.md", 0xbdf9a3a81e8b6b01),
    ("hostile/nested.md.zip:nested.md", 0x6f8bd53ac23fe3a9),
    ("empty", 0xfe66925e800eea61),
    ("blank", 0xe5e50ac2d031afa1),
    ("one word", 0x4e80fb34560ccba5),
    ("bom only", 0xc873890489fd6311),
    ("headings", 0xe453ff4fafebe6df),
    ("text after blocks", 0xdae5fd22faf9cebe),
    ("lists", 0x3ea55b92f47094a9),
    ("code", 0x7344fe5199481b82),
    ("glued styles", 0x1c7b8518fed1285a),
    ("paragraph 511", 0xdb55036029263559),
    ("paragraph 512", 0x3886f211e343c878),
    ("paragraph 513", 0x47d2c8c3b6bcfe02),
    ("lines of 10", 0x4c50ebf621aaba2a),
    ("lines of 37", 0x70326609998eb60e),
    ("lines of 600", 0x59fd53bde0a73059),
    ("one line of 6000", 0xfef07822aaf9e591),
    ("list item of 1500", 0x2fe4c83afaaa470c),
    ("quote of 800", 0xa9756ceb8a268172),
    ("heading of 700", 0xcf560421b42fe5c1),
    ("line over the buffer", 0x52dedcc7b866b36d),
    ("line over the buffer without spaces", 0x829b01efce56b30f),
    ("long words", 0x2facaee90d2fd86d),
    ("arabic", 0xf9f87dcecd56b383),
    ("arabic after 512", 0x37205098b6d5cb7d),
    ("cjk", 0xce0ca5ca29bf21a3),
    ("crlf", 0x6f61e9070cb0a9d2),
    ("lone cr", 0x760110be91d2974c),
    ("broken utf-8", 0xc51ebec18c1eb2ee),
    ("nfd", 0x6a2ca3aa7a801b01),
    ("many headings", 0xd59afbbaa306b79c),
    ("oversized words", 0x042349d6eed82a65),
    ("cp1251", 0x3d46a79605f81bfe),
    ("koi8-r", 0x988d61886d905d7d),
    ("windows-1252", 0x0b1007fae32f2c08),
    ("random 0", 0x05aae0bfe3aec44d),
    ("random 1", 0x73ffde376063de16),
    ("random 2", 0x1549a55e33acaadc),
    ("random 3", 0xb9a23fbe3ca6226a),
    ("random 4", 0xdadac5c81a512bf2),
    ("random 5", 0xfab7c297ab637c71),
    ("random 6", 0x3a795c782b8ca4ec),
    ("random 7", 0xb7b8dd2a2b4cdc73),
    ("random 8", 0xa66f7379f9b2b8a0),
    ("random 9", 0xb244a3d745c5832a),
    ("random 10", 0x68361b0eecf3a8d6),
    ("random 11", 0xe9d9cbb9a1f36dfc),
    ("random 12", 0xf42a8f3a33e4ab3b),
    ("random 13", 0x36b754ac20f258e7),
    ("random 14", 0xea15e66d403a7187),
    ("random 15", 0x94472598030aa917),
    ("random 16", 0xad2e96fd71eec039),
    ("random 17", 0x3e9f370f86ba3e31),
    ("random 18", 0x86e62ceeb1677b19),
    ("random 19", 0x352e00a28b7ca738),
    ("random 20", 0xe2d6a82d13cc431d),
    ("random 21", 0x97672304426f1e9a),
    ("random 22", 0x9457fc29ce84b022),
    ("random 23", 0x7ccedc5d308f0779),
    ("random 24", 0xcbfd2fc21f20fa2b),
    ("random 25", 0xf803ee8fb0b053d4),
    ("random 26", 0x0317b923bd1d850c),
    ("random 27", 0x56805051154bf052),
    ("random 28", 0x857d8abca93ae79f),
    ("random 29", 0x0c5b055bab09d6b5),
];

fn paginate(path: &Path, first_batch: u32) -> Vec<Page> {
    paginate_with_sections(path, first_batch).0
}

fn paginate_with_sections(path: &Path, first_batch: u32) -> (Vec<Page>, Vec<Section>) {
    paginate_with_config(path, first_batch, config())
}

fn paginate_with_config(path: &Path, first_batch: u32, config: RenderConfig) -> (Vec<Page>, Vec<Section>) {
    let measure = FontMeasure::new(common::reader_family());
    let mut parser = paperust_formats::open(&BookSource::file(path), config, &path.with_extension("work")).unwrap();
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
fn reference_book_matches_the_snapshot() {
    common::assert_snapshot("reference.md.txt", &dump(&paginate(&testdata("books/reference.md"), 5)));
}

#[test]
fn every_markdown_construct_matches_the_snapshot() {
    common::assert_snapshot("features.md.txt", &dump(&paginate(&testdata("books/features.md"), 5)));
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
            page.lines().any(|(line, ..)| {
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
    let expected: Vec<Section> = ["Lorem Ipsum", "Лорем ипсум долор", "Dolor Sit Amet"]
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
        .flat_map(|page| page.lines())
        .flat_map(|(line, ..)| &line.words)
        .map(|word| String::from_utf8_lossy(&word.text).into_owned())
        .collect()
}

#[test]
fn a_line_break_separates_words() {
    let path = write_book("lines", "первая строка\nвторая строка\n\nновый абзац".as_bytes());
    let pages = paginate(&path, 5);
    assert_eq!(words(&pages), ["первая", "строка", "вторая", "строка", "новый", "абзац"]);
    // The two lines are one paragraph: both on the first text line.
    let (line, ..) = pages[0].lines().next().unwrap();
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
    // "Лорем ипсум" in Windows-1251 with a header.
    let path = write_book("cp1251", b"# \xCB\xEE\xF0\xE5\xEC\n\n\xE8\xEF\xF1\xF3\xEC\n");
    assert_eq!(words(&paginate(&path, 5)), ["Лорем", "ипсум"]);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();

    let path = write_book("empty", b"");
    assert!(paginate(&path, 5).is_empty());
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn detected_language_hyphenates_without_adding_pages() {
    let hyphenated = config();
    let book = testdata("books/reference.md");
    let (plain, _) = paginate_with_config(&book, 0, RenderConfig { hyphenation: false, ..config() });
    let (with_patterns, _) = paginate_with_config(&book, 0, hyphenated.clone());
    assert!(with_patterns.len() <= plain.len(), "{} pages with patterns, {} without", with_patterns.len(), plain.len());
    assert_ne!(dump(&with_patterns), dump(&plain), "English patterns must change some line breaks");
    for batch in [1, 5] {
        assert!(paginate_with_config(&book, batch, hyphenated.clone()).0 == with_patterns, "batch size {batch}");
    }
}

#[test]
fn an_abort_is_seen_while_the_words_of_many_lines_are_dropped() {
    // After a header the words of the lines are dropped until a blank line: 4 MB of them.
    let dir = scratch("dropped");
    let path = dir.join("dropped.md");
    let lines = 400_000;
    std::fs::write(&path, format!("# Title\n{}", "dropped words\n".repeat(lines))).unwrap();
    let measure = FontMeasure::new(reader_family());
    let work = path.with_extension("work");

    let mut parser = paperust_formats::open(&BookSource::file(&path), config(), &work).unwrap();
    assert!(!parser.parse_pages(&measure, &mut |_| {}, 0, &mut || true));
    let (done, total) = parser.progress();
    assert!(done < 1024, "stopped after {done} of {total} bytes");

    let mut parser = paperust_formats::open(&BookSource::file(&path), config(), &work).unwrap();
    let mut polls = 0;
    assert!(parser.parse_pages(&measure, &mut |_| {}, 0, &mut || {
        polls += 1;
        false
    }));
    assert!(polls >= lines / 20, "{polls} polls for {lines} lines");
    std::fs::remove_dir_all(&dir).unwrap();
}
