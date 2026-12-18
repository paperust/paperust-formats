//! The Markdown pages of the paginator against those of `MarkdownParser`, the page filler it
//! replaces: every Markdown file of the test books (also inside archives) and a set of generated
//! texts, in several layouts and batch sizes. Each batch must give the same pages, byte for byte
//! in their debug form (every word, position, style and source index), the same result, the same
//! `has_more_content`, the same `progress` and the same chapters.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{READER_SMALL, reader_family};
use paperust_formats::{BookSource, MarkdownParser, ZipArchive};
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

/// The pages alone, without the batches.
fn pages_only(batches: &str) -> String {
    batches.lines().filter(|line| line.starts_with("Page")).collect::<Vec<_>>().join("\n")
}

/// The batches without their progress.
fn without_progress(batches: &str) -> String {
    batches
        .lines()
        .map(|line| if line.starts_with("batch") { line.split(" (").next().unwrap_or(line) } else { line })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the comparison of one file found.
#[derive(Default)]
struct Found {
    pages: usize,
    runs: usize,
    /// Runs that differ only in the progress after some batches.
    progress_only: usize,
    /// Runs where the old parser's pages depend on the batch size.
    old_varies: usize,
    /// Runs where the new pages depend on the batch size.
    new_varies: usize,
    /// Runs that differ otherwise: failures.
    differ: Vec<String>,
}

fn report(name: &str, config: &RenderConfig, schedule: Schedule, old: &str, new: &str) -> String {
    let line = old.lines().zip(new.lines()).position(|(a, b)| a != b);
    format!(
        "{name} with {config:?}, {schedule:?}: differs at line {line:?}\n old: {:.300}\n new: {:.300}",
        line.and_then(|line| old.lines().nth(line)).unwrap_or_default(),
        line.and_then(|line| new.lines().nth(line)).unwrap_or_default()
    )
}

fn new_run(path: &Path, config: &RenderConfig, schedule: Schedule) -> String {
    let work = path.with_extension("work");
    let mut parser = paperust_formats::open(&BookSource::file(path), config.clone(), &work).unwrap();
    run(parser.as_mut(), schedule)
}

/// Compares the parsers on one file.
///
/// Without a page limit the two must agree on everything. With one, the old parser has two
/// quirks at the end of a batch that the paginator does not copy, as they make its pages depend
/// on the batch size: the next batch opens a paragraph, so the words of the lines after a
/// header, a quote line, a code fence or a rule are kept, which are dropped otherwise; and it
/// lays out the complete lines of the open paragraph before it reads on, so that a batch can end
/// a line earlier, with the same pages. A run that differs is accepted only if the old parser's
/// pages with that batch size differ from its own pages without a limit (the first quirk), or
/// only the progress after some batches differs (the second).
fn compare(name: &str, path: &Path) -> Found {
    let mut found = Found::default();
    for config in configs() {
        let old_unlimited = run(&mut MarkdownParser::new(path, config.clone()), Schedule::Fixed(0));
        let new_unlimited = new_run(path, &config, Schedule::Fixed(0));
        for schedule in SCHEDULES {
            let old = match schedule {
                Schedule::Fixed(0) => old_unlimited.clone(),
                _ => run(&mut MarkdownParser::new(path, config.clone()), schedule),
            };
            let new = new_run(path, &config, schedule);
            found.pages += old.lines().filter(|line| line.starts_with("Page")).count();
            found.runs += 1;
            if pages_only(&new) != pages_only(&new_unlimited) {
                found.new_varies += 1;
                if pages_only(&old) == pages_only(&old_unlimited) {
                    found.differ.push(format!("[new varies alone] {}", report(name, &config, schedule, &old, &new)));
                }
            }
            if old == new {
                continue;
            }
            if !matches!(schedule, Schedule::Fixed(0)) && pages_only(&old) != pages_only(&old_unlimited) {
                found.old_varies += 1;
            } else if !matches!(schedule, Schedule::Fixed(0)) && without_progress(&old) == without_progress(&new) {
                found.progress_only += 1;
            } else {
                found.differ.push(report(name, &config, schedule, &old, &new));
            }
        }
    }
    found
}

fn books() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/books"))
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-md-differential-{}", std::process::id()));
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
fn markdown_pages_are_those_of_the_old_parser() {
    let dir = scratch();
    let mut files = sample_files(&dir);
    assert!(files.len() >= 5, "only {} Markdown books found", files.len());
    for (name, bytes) in generated() {
        let path = dir.join(format!("{}.md", name.replace(' ', "-")));
        std::fs::write(&path, bytes).unwrap();
        files.push((name, path));
    }
    let mut total = Found::default();
    let mut summary = String::new();
    for (name, path) in &files {
        let found = compare(name, path);
        if found.old_varies + found.progress_only + found.new_varies > 0 {
            writeln!(
                summary,
                "{name}: old parser varies in {}, progress differs in {}, new pages vary in {} of {} runs",
                found.old_varies, found.progress_only, found.new_varies, found.runs
            )
            .unwrap();
        }
        total.pages += found.pages;
        total.runs += found.runs;
        total.old_varies += found.old_varies;
        total.progress_only += found.progress_only;
        total.differ.extend(found.differ);
    }
    std::fs::remove_dir_all(&dir).unwrap();
    println!(
        "{} files, {} runs, {} pages; the old parser varies in {} runs, the progress differs in {}\n{summary}",
        files.len(),
        total.runs,
        total.pages,
        total.old_varies,
        total.progress_only
    );
    assert!(total.pages > 50_000, "{} pages compared", total.pages);
    assert!(total.differ.is_empty(), "{} runs differ:\n{}", total.differ.len(), total.differ.join("\n"));
}
