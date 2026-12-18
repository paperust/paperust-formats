//! The FB2 pages of the paginator against those of `Fb2Parser`, the page filler it replaces:
//! every FB2 book of the test books (also inside archives, read from them as the reader does)
//! and a set of generated books, with and without pictures, in several layouts and batch sizes.
//! Each batch must give the same pages, byte for byte in their debug form (every word, position,
//! style, source index and picture), the same result, the same `has_more_content`, the same
//! `progress` and the same chapters.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{READER_SMALL, reader_family};
use paperust_formats::{BookSource, Fb2Parser, ZipArchive};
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

/// True if a batch of `batches` gave more pages than `schedule` asked for.
fn overshoots(batches: &str, schedule: Schedule) -> bool {
    // The pages of a batch follow its line.
    let mut sizes = Vec::new();
    for line in batches.lines().skip(1) {
        match sizes.last_mut() {
            Some(size) if !line.starts_with("batch") => *size += 1,
            _ => sizes.push(0usize),
        }
    }
    let mut before = 0;
    sizes.iter().any(|size| {
        let limit = schedule.next(before) as usize;
        before += size;
        limit > 0 && *size > limit
    })
}

/// What the comparison of one book found.
#[derive(Default)]
struct Found {
    pages: usize,
    pictures: usize,
    runs: usize,
    /// Runs that differ only in the progress after some batches.
    progress_only: usize,
    /// Runs where the old parser's pages depend on the batch size.
    old_varies: usize,
    /// Runs with the same pages where a batch of the old parser has more pages than asked for.
    old_overshoots: usize,
    /// Runs where the new pages depend on the batch size.
    new_varies: usize,
    /// Runs that differ otherwise: failures.
    differ: Vec<String>,
}

fn report(name: &str, config: &RenderConfig, schedule: Schedule, old: &str, new: &str) -> String {
    let line = old.lines().zip(new.lines()).position(|(a, b)| a != b);
    let line = line
        .or_else(|| (old.lines().count() != new.lines().count()).then(|| old.lines().count().min(new.lines().count())));
    format!(
        "{name} with {config:?}, {schedule:?}: differs at line {line:?} of {} and {}\n old: {:.400}\n new: {:.400}",
        old.lines().count(),
        new.lines().count(),
        line.and_then(|line| old.lines().nth(line)).unwrap_or_default(),
        line.and_then(|line| new.lines().nth(line)).unwrap_or_default()
    )
}

/// A book of the test: a file, or an entry of an archive.
struct Book {
    name: String,
    path: PathBuf,
    entry: Option<String>,
}

/// A run in a fresh working folder, so that every run converts its pictures itself.
fn fresh(work: &Path) {
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work).unwrap();
}

fn old_run(book: &Book, config: &RenderConfig, schedule: Schedule, work: &Path) -> String {
    fresh(work);
    let parser = match &book.entry {
        Some(entry) => Fb2Parser::new_zip_entry(&book.path, entry.clone(), config.clone()),
        None => Fb2Parser::new(&book.path, config.clone()),
    };
    let mut parser = if config.show_images { parser.with_images(work.join("images")) } else { parser };
    run(&mut parser, schedule, work)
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

/// Compares the parsers on one book.
///
/// Without a page limit the two must agree on everything. With one, the old parser has quirks at
/// the end of a batch that the paginator does not copy, as they make its pages depend on the
/// batch size: once the limit is reached it ignores the start of a title or a subtitle that
/// comes in the same markup, so their words are dropped (or kept in another style); it adds the
/// empty line after a title, a subtitle or a poem before the lines of their last block that did
/// not fit; and a section that starts where the limit stopped the last paragraph takes the rest
/// of that paragraph onto its own first page. It also gives more pages than asked for when a
/// section starts or the book ends right after the limit was reached. A run that differs is
/// accepted only if the old parser's pages with that batch size differ from its own pages without
/// a limit, or only the progress after some batches differs, or the pages are the same and only
/// the old parser gave a batch more pages than asked for. The new pages must not depend on the
/// batch size at all.
fn compare(book: &Book, work: &Path) -> Found {
    let mut found = Found::default();
    for config in configs() {
        let old_unlimited = old_run(book, &config, Schedule::Fixed(0), work);
        let new_unlimited = new_run(book, &config, Schedule::Fixed(0), work);
        for schedule in SCHEDULES {
            let old = match schedule {
                Schedule::Fixed(0) => old_unlimited.clone(),
                _ => old_run(book, &config, schedule, work),
            };
            let new = match schedule {
                Schedule::Fixed(0) => new_unlimited.clone(),
                _ => new_run(book, &config, schedule, work),
            };
            found.pages += old.lines().filter(|line| line.starts_with("Page")).count();
            found.pictures += old.matches("Image {").count();
            found.runs += 1;
            if pages_only(&new) != pages_only(&new_unlimited) {
                found.new_varies += 1;
                if pages_only(&old) == pages_only(&old_unlimited) {
                    found
                        .differ
                        .push(format!("[new varies alone] {}", report(&book.name, &config, schedule, &old, &new)));
                }
            }
            if old == new {
                continue;
            }
            if !matches!(schedule, Schedule::Fixed(0)) && pages_only(&old) != pages_only(&old_unlimited) {
                found.old_varies += 1;
            } else if !matches!(schedule, Schedule::Fixed(0)) && without_progress(&old) == without_progress(&new) {
                found.progress_only += 1;
            } else if pages_only(&old) == pages_only(&new) && overshoots(&old, schedule) && !overshoots(&new, schedule)
            {
                found.old_overshoots += 1;
            } else {
                found.differ.push(report(&book.name, &config, schedule, &old, &new));
            }
        }
    }
    found
}

fn books() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/books"))
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-fb2-differential-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn is_fb2(name: &str) -> bool {
    name.to_lowercase().ends_with(".fb2")
}

/// The FB2 books of the test books, with the FB2 entries of their archives.
fn sample_books() -> Vec<Book> {
    let mut found = Vec::new();
    let mut pending = vec![books()];
    while let Some(folder) = pending.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        for path in entries {
            let name = path.strip_prefix(books()).unwrap().display().to_string();
            if path.is_dir() {
                pending.push(path);
            } else if is_fb2(&name) {
                found.push(Book { name, path, entry: None });
            } else if let Some(archive) = name.ends_with(".zip").then(|| ZipArchive::open(&path).ok()).flatten() {
                for entry in archive.entries() {
                    if is_fb2(&entry.name) {
                        let name = format!("{name}:{}", entry.name);
                        found.push(Book { name, path: path.clone(), entry: Some(entry.name.clone()) });
                    }
                }
            }
        }
    }
    found
}

/// A small deterministic generator.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % below
    }
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let bytes = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let value = u32::from(bytes[0]) << 16 | u32::from(bytes[1]) << 8 | u32::from(bytes[2]);
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(char::from(ALPHABET[(value >> (18 - 6 * index) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
        if out.len() % 77 == 76 {
            out.push('\n');
        }
    }
    out
}

/// A grey PNG of `width` by `height`, stored without compression.
fn png(width: u32, height: u32) -> Vec<u8> {
    let chunk = |kind: &[u8], data: &[u8], out: &mut Vec<u8>| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(common::crc32(&body).to_be_bytes());
    };
    let mut raw = Vec::new();
    for row in 0..height {
        raw.push(0);
        raw.extend((0..width).map(|column| ((row * 7 + column * 3) % 256) as u8));
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (index, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(index + 1 == blocks.len()));
        zlib.extend((block.len() as u16).to_le_bytes());
        zlib.extend((!(block.len() as u16)).to_le_bytes());
        zlib.extend(*block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend((b << 16 | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 0, 0, 0, 0]);
    chunk(b"IHDR", &header, &mut out);
    chunk(b"IDAT", &zlib, &mut out);
    chunk(b"IEND", &[], &mut out);
    out
}

/// The binaries of the generated books: a small picture, a tall one, one too small to show, one
/// that is no picture, and a JPEG of the test images.
fn binaries() -> String {
    let jpeg = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/images/jpeg444.jpg")).unwrap();
    [
        ("pic", "image/png", png(120, 80)),
        ("tall", "image/png", png(90, 700)),
        ("tiny", "image/png", png(8, 8)),
        ("bad", "image/png", b"not a picture at all".to_vec()),
        ("photo.jpg", "image/jpeg", jpeg),
    ]
    .iter()
    .map(|(id, kind, data)| format!("<binary id=\"{id}\" content-type=\"{kind}\">{}</binary>", base64(data)))
    .collect()
}

/// A book of `body`, with notes and the binaries after it.
fn book(body: &str, binaries: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\" \
         xmlns:l=\"http://www.w3.org/1999/xlink\"><description><title-info><book-title>Book</book-title>\
         <lang>ru</lang></title-info></description><body>{body}</body><body name=\"notes\"><section><title><p>Notes\
         </p></title><p>note text</p></section></body>{binaries}</FictionBook>"
    )
}

/// Books that reach the corners of the page filling: every element, sections and titles in every
/// arrangement, paragraphs and lines around the 512-word mark, pictures in and between
/// paragraphs, references, CDATA, broken markup, legacy encodings, right-to-left text, and random
/// mixtures.
fn generated() -> Vec<(String, Vec<u8>)> {
    let words = |count: usize, word: &str| vec![word; count].join(" ");
    let binaries = binaries();
    let book = |body: &str| book(body, &binaries).into_bytes();
    let paragraphs = |count: usize, per: usize| format!("<p>{}</p>", words(per, "lorem")).repeat(count);
    let mut books: Vec<(String, Vec<u8>)> = vec![
        ("empty body".into(), book("")),
        ("text outside paragraphs".into(), book(&format!("text before <section>{} loose {}</section>", paragraphs(3, 40), words(300, "w")))),
        (
            "every element".into(),
            book(
                &"<section><title><p>Chapter <emphasis>one</emphasis></p><p>second line</p></title>\
                  <epigraph><p>epigraph text</p><text-author>Author</text-author></epigraph>\
                  <p>Text <strong>strong</strong> and <emphasis>emph<strong>both</strong></emphasis> and <code>code</code>.</p>\
                  <empty-line/><subtitle>A subtitle</subtitle><poem><title><p>Poem</p></title><stanza><v>line one</v>\
                  <v>line two</v></stanza><stanza><v>third</v></stanza><text-author>Poet</text-author></poem>\
                  <cite><p>cited</p><text-author>Someone</text-author></cite><annotation><p>note</p></annotation>\
                  <table><tr><td>cell</td></tr></table><p>after</p></section>"
                    .repeat(40),
            ),
        ),
        (
            "nested sections".into(),
            book(
                &format!(
                    "<section><section><title><p>Part</p></title><section><title><p>Chapter</p></title>{}</section>\
                     <section>{}</section></section><section><title><p>Empty</p></title></section></section>",
                    paragraphs(12, 30),
                    paragraphs(2, 9)
                )
                .repeat(25),
            ),
        ),
        ("empty sections".into(), book(&"<section></section><section><section/></section><section><p>x</p></section>".repeat(60))),
        (
            "titles before sections".into(),
            book(&format!(
                "<title><p>Book title</p></title><epigraph><p>e</p></epigraph>{}",
                format!("<section><p>{}</p><title><p>late title</p></title></section>", words(80, "a")).repeat(30)
            )),
        ),
        (
            "long titles".into(),
            book(&format!("<section><title><p>{}</p></title>{}</section>", words(700, "title"), paragraphs(2, 50)).repeat(3)),
        ),
        ("many sections".into(), book(&"<section><title><p>Глава</p></title><p>текст</p></section>".repeat(1100))),
        ("paragraph 511".into(), book(&format!("<section><p>{}</p><p>next</p></section>", words(511, "ipsum")))),
        ("paragraph 512".into(), book(&format!("<section><p>{}</p><p>next</p></section>", words(512, "ipsum")))),
        ("paragraph 513".into(), book(&format!("<section><p>{}</p><p>next</p></section>", words(513, "ipsum")))),
        ("paragraph 5000".into(), book(&format!("<section><p>{}</p><p>next</p></section>", words(5000, "слово")))),
        (
            "styled long paragraph".into(),
            book(&format!("<section><p>{}</p></section>", "a <emphasis>b</emphasis>c <strong>d</strong> ".repeat(900))),
        ),
        ("words cut by markup".into(), book(&format!("<section><p>{}</p></section>", "<emphasis>сл</emphasis>".repeat(3000)))),
        (
            "long words".into(),
            book(&format!("<section><p>{} {} {} end</p></section>", "x".repeat(450), "ж".repeat(333), "y".repeat(199)).repeat(20)),
        ),
        (
            "long poem".into(),
            book(&format!("<section><poem><stanza>{}</stanza></poem></section>", "<v>a line of the verse</v>".repeat(800))),
        ),
        (
            "empty lines".into(),
            book(&format!("<section>{}</section>", "<empty-line/><p>x</p><empty-line/><empty-line/><p></p><p>y</p>".repeat(200))),
        ),
        (
            "empty blocks".into(),
            book(&format!("<section>{}</section>", "<p></p><v></v><title></title><subtitle/><p> </p>loose".repeat(150))),
        ),
        (
            "nested paragraphs".into(),
            book(&format!("<section>{}</section>", "<p>outer <p>inner</p> tail</p><v>verse<p>in</p></v>".repeat(150))),
        ),
        (
            "references".into(),
            book(&format!(
                "<section>{}</section>",
                "<p>a&amp;b &lt;c&gt; &#1046;&#x416; &nbsp;x&quot; &unknown; &#xZZ; &#0; &apos;</p>".repeat(150)
            )),
        ),
        (
            "cdata".into(),
            book(&format!("<section>{}</section>", "<p>before <![CDATA[inside <b> text]]>after</p>".repeat(150))),
        ),
        (
            "pictures".into(),
            book(
                &format!(
                    "<section><title><p>Pictures</p></title><p>before</p><image l:href=\"#pic\"/><p>after</p>\
                     <p>in <image l:href=\"#pic\"/> the paragraph</p><p>{}</p><image l:href=\"#tall\"/>\
                     <p>mid<image l:href=\"#tiny\"/>word</p><image l:href=\"#missing\" alt=\"a lost picture\"/>\
                     <image l:href=\"#bad\"/><image l:href=\"http://example.com/x.png\"/><image/>\
                     <p><image l:href=\"#photo.jpg\"></image></p><title><image l:href=\"#pic\"/></title>\
                     <subtitle>sub<image l:href=\"#missing\"/>title</subtitle><empty-line/><image l:href=\"#tall\"/>\
                     <image l:href=\"#tall\"/></section>",
                    words(150, "text")
                )
                .repeat(8),
            ),
        ),
        (
            "pictures in a long paragraph".into(),
            book(&format!("<section><p>{}</p></section>", format!("{} <image l:href=\"#pic\"/>", words(300, "w")).repeat(12))),
        ),
        (
            "pictures between sections".into(),
            book(&"<section><image l:href=\"#tall\"/></section><section><image l:href=\"#pic\"/><p>x</p></section>".repeat(20)),
        ),
        ("deep nesting".into(), book(&format!("<section><p>first</p>{}<p>deep</p></section>", "<cite>".repeat(150)))),
        ("unclosed".into(), book(&format!("<section><p>a {}</p>", "<empty-line>".repeat(3000)))),
        (
            "arabic".into(),
            book(&"<section><title><p>مرحبا</p></title><p>latin first مرحبا بالعالم</p><poem><stanza><v>سلام</v></stanza></poem></section>".repeat(30)),
        ),
        ("arabic after 512".into(), book(&format!("<section><p>{} مرحبا</p><p>latin</p></section>", words(515, "amet")))),
        ("nfd".into(), book(&"<section><title><p>Cafe\u{301}</p></title><p>e\u{301}te\u{301}</p></section>".repeat(80))),
        ("crlf".into(), book(&"<section>\r\n<p>line\r\none</p>\r\n<p>two\ttabs</p></section>\r\n".repeat(100))),
        ("truncated".into(), {
            let mut bytes = book(&paragraphs(200, 30));
            bytes.truncate(bytes.len() / 2);
            bytes
        }),
        ("broken markup".into(), book(&format!("{}<p>after <<oops</p>{}", paragraphs(50, 20), paragraphs(50, 20)))),
        ("bad attribute".into(), book(&format!("{}<p a=\"b>x</p>{}", paragraphs(20, 20), paragraphs(20, 20)))),
    ];
    books.push((
        "no lang".into(),
        String::from_utf8(book(&paragraphs(30, 40))).unwrap().replace("<lang>ru</lang>", "").into_bytes(),
    ));
    // Windows-1251: "Лорем ипсум" as a title and a paragraph.
    let cp1251 = format!(
        "<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook xmlns:l=\"http://www.w3.org/1999/xlink\">\
         <description><title-info><lang>ru</lang></title-info></description><body>{}</body>{binaries}</FictionBook>",
        "<section><title><p>@T</p></title><p>@P <emphasis>@P</emphasis> &#1046; @P</p><image l:href=\"#pic\"/></section>"
            .repeat(150)
    );
    let mut bytes = Vec::new();
    for (index, piece) in cp1251.split('@').enumerate() {
        let piece = match (index > 0).then(|| piece.as_bytes()[0]) {
            Some(b'T') => {
                bytes.extend_from_slice(b"\xCB\xEE\xF0\xE5\xEC");
                &piece[1..]
            }
            Some(b'P') => {
                bytes.extend_from_slice(b"\xE8\xEF\xF1\xF3\xEC");
                &piece[1..]
            }
            _ => piece,
        };
        bytes.extend_from_slice(piece.as_bytes());
    }
    books.push(("cp1251".into(), bytes));
    // Random mixtures of every kind of piece.
    let pieces: [&str; 46] = [
        "lorem",
        "ipsum",
        "consectetur-adipiscing",
        " ",
        " ",
        " ",
        "\n",
        "<p>",
        "</p>",
        "<p>",
        "</p>",
        "<section>",
        "</section>",
        "<title>",
        "</title>",
        "<subtitle>",
        "</subtitle>",
        "<empty-line/>",
        "<poem>",
        "</poem>",
        "<stanza>",
        "</stanza>",
        "<v>",
        "</v>",
        "<cite>",
        "</cite>",
        "<epigraph>",
        "</epigraph>",
        "<text-author>",
        "</text-author>",
        "<emphasis>",
        "</emphasis>",
        "<strong>",
        "</strong>",
        "<code>",
        "</code>",
        "<image l:href=\"#pic\"/>",
        "<image l:href=\"#tall\"/>",
        "<image l:href=\"#tiny\"/>",
        "<image l:href=\"#gone\" alt=\"gone\"/>",
        "&amp;",
        "&#1046;",
        "<![CDATA[cdata text]]>",
        "Привет",
        "مرحبا",
        "e\u{301}",
    ];
    let mut random = Lcg(0x5eed);
    for index in 0..40 {
        let mut body = String::new();
        let length = 200 + random.next(14_000);
        while body.len() < length {
            match random.next(60) {
                0 => body.push_str(&"z".repeat(150 + random.next(150))),
                1 => body.push_str(&words(100 + random.next(700), "w")),
                _ => body.push_str(pieces[random.next(pieces.len())]),
            }
            if random.next(3) > 0 {
                body.push(' ');
            }
        }
        books.push((format!("random {index}"), book(&body)));
    }
    books
}

#[test]
fn fb2_pages_are_those_of_the_old_parser() {
    let dir = scratch();
    let work = dir.join("work");
    let mut all = sample_books();
    assert!(all.len() >= 8, "only {} FB2 books found", all.len());
    for (name, bytes) in generated() {
        let path = dir.join(format!("{}.fb2", name.replace(' ', "-")));
        std::fs::write(&path, bytes).unwrap();
        all.push(Book { name, path, entry: None });
    }
    // The generated books in an archive too, which cannot be sought in.
    let zipped = dir.join("generated.fb2.zip");
    let entries: Vec<(String, Vec<u8>)> = ["every element", "pictures", "paragraph 5000", "cp1251", "truncated"]
        .iter()
        .map(|name| {
            let path = dir.join(format!("{}.fb2", name.replace(' ', "-")));
            (format!("{}.fb2", name.replace(' ', "-")), std::fs::read(path).unwrap())
        })
        .collect();
    let stored: Vec<(&str, &[u8])> = entries.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect();
    std::fs::write(&zipped, common::zip_stored(&stored)).unwrap();
    for (name, _) in &entries {
        all.push(Book { name: format!("generated.fb2.zip:{name}"), path: zipped.clone(), entry: Some(name.clone()) });
    }
    let only = std::env::var("FB2_DIFF_ONLY").ok();
    let mut total = Found::default();
    let mut summary = String::new();
    for book in all.iter().filter(|book| only.as_ref().is_none_or(|only| book.name.contains(only.as_str()))) {
        let found = compare(book, &work);
        if found.old_varies + found.old_overshoots + found.progress_only + found.new_varies > 0 {
            writeln!(
                summary,
                "{}: old parser varies in {}, overshoots in {}, progress differs in {}, new pages vary in {} of {} runs",
                book.name, found.old_varies, found.old_overshoots, found.progress_only, found.new_varies, found.runs
            )
            .unwrap();
        }
        total.pages += found.pages;
        total.pictures += found.pictures;
        total.runs += found.runs;
        total.old_varies += found.old_varies;
        total.old_overshoots += found.old_overshoots;
        total.progress_only += found.progress_only;
        total.differ.extend(found.differ);
    }
    std::fs::remove_dir_all(&dir).unwrap();
    println!(
        "{} books, {} runs, {} pages, {} pictures; the old parser varies in {} runs, overshoots in {}, the progress \
         differs in {}\n{summary}",
        all.len(),
        total.runs,
        total.pages,
        total.pictures,
        total.old_varies,
        total.old_overshoots,
        total.progress_only
    );
    assert!(total.differ.is_empty(), "{} runs differ:\n{}", total.differ.len(), total.differ.join("\n"));
    if only.is_none() {
        assert!(total.pages > 50_000, "{} pages compared", total.pages);
        assert!(total.pictures > 1_000, "{} pictures compared", total.pictures);
    }
}
