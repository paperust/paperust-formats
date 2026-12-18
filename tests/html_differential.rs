//! The HTML and EPUB pages of the paginator against those of `HtmlChapterParser` and the EPUB
//! parser around it, the page filler they replace: every HTML file and EPUB book of the test books
//! (HTML also inside archives, read from them as the reader does) and a set of generated ones, in
//! several layouts and batch sizes. Each batch must give the same pages, byte for byte in their
//! debug form (every word, position, style, source index and picture), the same result, the same
//! `has_more_content`, the same `progress` and the same chapters.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{READER_SMALL, reader_family};
use paperust_formats::epub::LegacyEpubParser;
use paperust_formats::html::HtmlChapterParser;
use paperust_formats::{BookSource, ZipArchive};
use paperust_hyphen::Hyphenator;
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

/// The whole comparison takes minutes in an optimised build (`cargo test --release`); a debug
/// build, as `just check` makes, compares one layout with pictures as the reader asks for pages.
const FULL: bool = !cfg!(debug_assertions);

fn compared_configs() -> Vec<RenderConfig> {
    let configs = configs();
    if FULL { configs } else { configs.into_iter().skip(1).take(1).collect() }
}

fn compared_schedules() -> &'static [Schedule] {
    if FULL { &SCHEDULES } else { &[Schedule::Reader, Schedule::Fixed(0)] }
}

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

/// The pages and the chapters at the end.
fn outcome(batches: &str) -> String {
    let last = batches.lines().rfind(|line| line.starts_with("batch")).unwrap_or_default();
    let sections = last.find(" [").map_or("", |at| &last[at..]);
    format!("{}\n{sections}", pages_only(batches))
}

/// The batches without their progress.
fn without_progress(batches: &str) -> String {
    batches
        .lines()
        .map(|line| match line.strip_prefix("batch ") {
            Some(rest) => {
                let ok = rest.split(' ').next().unwrap_or_default();
                let rest = rest.find(") ").map_or("", |at| &rest[at + 2..]);
                format!("batch {ok} {rest}")
            }
            None => line.to_string(),
        })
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
        "{name} with {config:?}, {schedule:?}: differs at line {line:?} of {} and {}\n old: {:.600}\n new: {:.600}",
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
    epub: bool,
}

/// A run in a fresh working folder, so that every run converts its pictures itself.
fn fresh(work: &Path) {
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work).unwrap();
}

fn old_run(book: &Book, config: &RenderConfig, schedule: Schedule, work: &Path) -> String {
    fresh(work);
    if book.epub {
        let parser = LegacyEpubParser::new(&book.path, config.clone());
        let mut parser = if config.show_images { parser.with_images(work.join("images")) } else { parser };
        run(&mut parser, schedule, work)
    } else {
        let mut parser = HtmlChapterParser::new(&book.path, book.entry.clone(), config.clone(), Hyphenator::new())
            .with_header_sections();
        run(&mut parser, schedule, work)
    }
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
/// the end of a batch that the paginator does not copy, as they make its pages depend on the batch
/// size: when the limit comes in the middle of a block, it breaks the lines of the rest of the
/// block anew in the next batch, and a word that its line breaking had split goes back together,
/// so lines can differ. A run that differs is accepted only if the old parser's pages with that
/// batch size differ from its own pages without a limit, or only the progress after some batches
/// differs (the source reads ahead in other steps than the old parser), or the pages are the same
/// and only the old parser gave a batch more pages than asked for. The new pages and chapters must
/// not depend on the batch size at all.
fn compare(book: &Book, work: &Path) -> Found {
    let mut found = Found::default();
    for config in compared_configs() {
        let old_unlimited = old_run(book, &config, Schedule::Fixed(0), work);
        let new_unlimited = new_run(book, &config, Schedule::Fixed(0), work);
        for &schedule in compared_schedules() {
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
            if outcome(&new) != outcome(&new_unlimited) {
                found.new_varies += 1;
                found.differ.push(format!("[new varies] {}", report(&book.name, &config, schedule, &old, &new)));
            }
            if old == new {
                continue;
            }
            let limited = !matches!(schedule, Schedule::Fixed(0));
            if limited && pages_only(&old) != pages_only(&old_unlimited) {
                found.old_varies += 1;
            } else if limited && without_progress(&old) == without_progress(&new) {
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
    let dir = std::env::temp_dir().join(format!("paperust-html-differential-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn is_html(name: &str) -> bool {
    let name = name.to_lowercase();
    name.ends_with(".html") || name.ends_with(".htm") || name.ends_with(".xhtml")
}

/// The HTML files and EPUB books of the test books, with the HTML entries of their archives.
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
            } else if is_html(&name) {
                found.push(Book { name, path, entry: None, epub: false });
            } else if name.to_lowercase().ends_with(".epub") {
                found.push(Book { name, path, entry: None, epub: true });
            } else if let Some(archive) = name.ends_with(".zip").then(|| ZipArchive::open(&path).ok()).flatten() {
                for entry in archive.entries() {
                    if is_html(&entry.name) {
                        let name = format!("{name}:{}", entry.name);
                        found.push(Book { name, path: path.clone(), entry: Some(entry.name.clone()), epub: false });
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

fn html(body: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html><head><title>t</title></head><body>{body}</body></html>")
}

/// An EPUB book of documents named `text/<name>.xhtml`, with a navigation document of `toc`
/// (hrefs relative to the package folder; none without entries), the style sheet `css`, and
/// pictures in `img/`. Documents named `missing…` are in the spine but not in the archive.
fn epub(docs: &[(&str, String)], toc: &[(&str, &str)], css: Option<&str>) -> Vec<u8> {
    let jpeg = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/images/jpeg444.jpg")).unwrap();
    let mut manifest = String::new();
    let mut spine = String::new();
    for (index, (name, _)) in docs.iter().enumerate() {
        write!(manifest, "<item id=\"d{index}\" href=\"text/{name}.xhtml\" media-type=\"application/xhtml+xml\"/>")
            .unwrap();
        write!(spine, "<itemref idref=\"d{index}\"/>").unwrap();
    }
    if css.is_some() {
        manifest.push_str("<item id=\"css\" href=\"style.css\" media-type=\"text/css\"/>");
    }
    if !toc.is_empty() {
        manifest
            .push_str("<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>");
    }
    let opf = format!(
        "<package><metadata><dc:title>T</dc:title><dc:language>en</dc:language></metadata><manifest>{manifest}\
         </manifest><spine>{spine}</spine></package>"
    );
    let nav: String = toc.iter().map(|(href, title)| format!("<li><a href=\"{href}\">{title}</a></li>")).collect();
    let nav = format!("<html><body><nav epub:type=\"toc\"><ol>{nav}</ol></nav></body></html>");
    let container = r#"<container><rootfiles><rootfile full-path="OPS/content.opf"/></rootfiles></container>"#;
    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("mimetype".into(), b"application/epub+zip".to_vec()),
        ("META-INF/container.xml".into(), container.as_bytes().to_vec()),
        ("OPS/content.opf".into(), opf.into_bytes()),
        ("OPS/nav.xhtml".into(), nav.into_bytes()),
        ("OPS/img/pic.png".into(), png(120, 80)),
        ("OPS/img/tall.png".into(), png(90, 700)),
        ("OPS/img/wide.png".into(), png(900, 120)),
        ("OPS/img/tiny.png".into(), png(8, 8)),
        ("OPS/img/bad.png".into(), b"not a picture at all".to_vec()),
        ("OPS/img/photo.jpg".into(), jpeg),
    ];
    if let Some(css) = css {
        files.push(("OPS/style.css".into(), css.as_bytes().to_vec()));
    }
    for (name, body) in docs {
        if !name.starts_with("missing") {
            files.push((format!("OPS/text/{name}.xhtml"), body.clone().into_bytes()));
        }
    }
    let stored: Vec<(&str, &[u8])> = files.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect();
    common::zip_stored(&stored)
}

/// Documents that reach the corners of the page filling: every element in every arrangement,
/// paragraphs around the 512-word mark, insets of CSS, lists, tables, pictures in and between
/// paragraphs, references, broken markup, right-to-left text, and random mixtures.
fn documents() -> Vec<(String, String)> {
    let words = |count: usize, word: &str| vec![word; count].join(" ");
    let paragraphs = |count: usize, per: usize| format!("<p>{}</p>", words(per, "lorem")).repeat(count);
    let mut docs: Vec<(String, String)> = vec![
        ("empty".into(), html("")),
        ("text outside paragraphs".into(), html(&format!("text before {} loose {} <p>x</p> tail", paragraphs(3, 40), words(300, "w")))),
        (
            "every element".into(),
            html(
                &"<h1 id=\"top\">Chapter <i>one</i></h1><h2>Sub <b>heading</b></h2><p>Text <b>bold</b> and <em>emph<strong>both</strong></em> and \
                  <code>code</code> <span style=\"font-weight:bold\">css bold</span> <span style=\"font-style:italic\">css it</span>.</p>\
                  <blockquote><p>quoted</p><blockquote>deeper</blockquote></blockquote><div>div<div>inner div</div>after</div>\
                  <ul><li>one</li><li>two<ol><li>a</li><li>b</li></ol></li><li></li></ul><ol><li>x</li><li>y</li></ol>\
                  <pre>  pre\ttext\n  second   line\n\nthird</pre><p>line<br/>break<br/><br/>twice</p>\
                  <table><tr><td>cell</td></tr></table><p id=\"after\">after</p><hr/><question>q</question><answer>a</answer>\
                  <h3></h3><h4> </h4><p></p><h5>five</h5><h6>six</h6>"
                    .repeat(30),
            ),
        ),
        (
            "insets".into(),
            html(
                &format!(
                    "<p style=\"margin-left:2em;margin-right:1em\">{}</p><div style=\"padding:1em;margin:3em\"><p>{}</p>\
                     <div style=\"margin-left:10%\"><p style=\"text-indent:2em\">{}</p></div></div>\
                     <p style=\"margin-top:5em;margin-bottom:9em\">tall margins</p><p style=\"padding-bottom:2em\">pad</p>\
                     <blockquote style=\"margin:0 0 0 1.5em\">{}<br/>{}</blockquote><p style=\"margin-left:-3em\">neg</p>\
                     <p style=\"margin-left:100em\">huge</p><div style=\"margin-bottom:2em\"><div style=\"margin-bottom:3em\">\
                     <p style=\"padding-bottom:1em\">nested bottoms</p></div></div>loose<p style=\"margin-top:1em\"></p>\
                     <p style=\"margin-top:2em\">collapsed</p>",
                    words(60, "inset"),
                    words(40, "box"),
                    words(80, "deep"),
                    words(30, "quote"),
                    words(30, "more")
                )
                .repeat(10),
            ),
        ),
        (
            "alignment".into(),
            html(
                &format!(
                    "<p style=\"text-align:center\">{}</p><div style=\"text-align:right\"><p>{}</p><p style=\"text-align:left\">l</p>\
                     </div><p style=\"text-align:justify\">{}</p><div style=\"text-align:center\"></div><p>after empty</p>\
                     <h2 style=\"text-align:left\">left heading</h2><p style=\"text-align:center\"></p>tail words",
                    words(40, "c"),
                    words(40, "r"),
                    words(40, "j")
                )
                .repeat(15),
            ),
        ),
        ("paragraph 511".into(), html(&format!("<p>{}</p><p>next</p>", words(511, "ipsum")))),
        ("paragraph 512".into(), html(&format!("<p>{}</p><p>next</p>", words(512, "ipsum")))),
        ("paragraph 513".into(), html(&format!("<p>{}</p><p>next</p>", words(513, "ipsum")))),
        ("paragraph 5000".into(), html(&format!("<h1>Long</h1><p>{}</p><p>next</p>", words(5000, "слово")))),
        (
            "styled long paragraph".into(),
            html(&format!("<p>{}</p>", "a <i>b</i>c <b>d</b> ".repeat(900))),
        ),
        ("words cut by markup".into(), html(&format!("<p>{}</p>", "<i>сл</i>".repeat(3000)))),
        ("text without spaces".into(), html(&format!("<p>{}</p>", "<span>abc</span>".repeat(4000)))),
        ("styles without spaces".into(), html(&format!("<p>{}</p>", "<b>ab</b><i>cd</i>e".repeat(1500)))),
        (
            "long words".into(),
            html(&format!("<p>{} {} {} end</p>", "x".repeat(450), "ж".repeat(333), "y".repeat(199)).repeat(20)),
        ),
        ("long pre".into(), html(&format!("<pre>{}</pre>", "a line of the code\n    indented\tline\n".repeat(600)))),
        ("long list".into(), html(&format!("<ol>{}</ol>", format!("<li>{}</li>", words(20, "item")).repeat(400)))),
        (
            "empty blocks".into(),
            html(&"<p></p><div></div><h2></h2><li></li><p> </p>loose<br/><br/>".repeat(150)),
        ),
        ("nested paragraphs".into(), html(&"<p>outer <p>inner</p> tail</p><div>d<p>in</p>t</div>".repeat(150))),
        (
            "headings".into(),
            html(
                &format!(
                    "<h1>Part <b>one</b></h1><h2>Chapter</h2>{}<h2>{}</h2>{}<h3><img src=\"x.png\" alt=\"pic\"/></h3><h2><p>in p</p> tail</h2>\
                     <h1>a<br/>b</h1><h2><table><tr><td>t</td></tr></table>after table</h2>",
                    paragraphs(6, 30),
                    words(300, "title"),
                    paragraphs(1, 9)
                )
                .repeat(12),
            ),
        ),
        ("many headings".into(), html(&"<h2>Глава</h2><p>текст</p>".repeat(1100))),
        (
            "references".into(),
            html(&"<p>a&amp;b &lt;c&gt; &#1046;&#x416; &nbsp;x&quot; &mdash; &hellip;&unknown; &#xZZ; &#0; &apos;&copy;</p>".repeat(150)),
        ),
        ("cdata".into(), html(&"<p>before <![CDATA[inside <b> text]]>after</p>".repeat(150))),
        (
            "hidden".into(),
            html(
                &format!(
                    "<p hidden=\"\">{}</p><div style=\"display:none\"><p>gone</p></div><span epub:type=\"pagebreak\">12</span>\
                     <a aria-hidden=\"true\">x</a><p>shown</p><head><p>head</p></head>",
                    words(100, "hidden")
                )
                .repeat(40),
            ),
        ),
        (
            "pictures".into(),
            html(
                &format!(
                    "<h2>Pictures</h2><p>before</p><img src=\"../img/pic.png\"/><p>after</p>\
                     <p>in <img src=\"../img/pic.png\" id=\"pic1\"/> the paragraph</p><p>{}</p><img src=\"../img/tall.png\"/>\
                     <p>mid<img src=\"../img/tiny.png\" id=\"tiny1\"/>word</p><img src=\"../img/missing.png\" alt=\"a lost picture\"/>\
                     <img src=\"../img/bad.png\"/><img src=\"data:image/png;base64,AAAA\"/><img src=\"x.svg\" id=\"svg\"/><img/>\
                     <p><img src=\"../img/photo.jpg\"></img></p><h3><img src=\"../img/pic.png\"/></h3><img src=\"../img/wide.png\"/>\
                     <p style=\"margin-left:3em\">inset <img src=\"../img/pic.png\"/> picture</p><img src=\"../img/tall.png\"/>\
                     <img src=\"../img/tall.png\"/>",
                    words(150, "text")
                )
                .repeat(6),
            ),
        ),
        (
            "pictures in a long paragraph".into(),
            html(&format!("<p>{}</p>", format!("{} <img src=\"../img/pic.png\"/>", words(300, "w")).repeat(12))),
        ),
        ("deep nesting".into(), html(&format!("<p>first</p>{}<p>deep</p>", "<div>".repeat(150)))),
        ("unclosed".into(), html(&format!("<p>a {}", "<span>".repeat(3000)))),
        (
            "rtl".into(),
            html(
                &format!(
                    "<h2>مرحبا</h2><p>latin first مرحبا بالعالم</p><div dir=\"rtl\"><p>{}</p><p dir=\"ltr\">ltr inside</p>\
                     </div><p style=\"direction:rtl\">css rtl</p><p>back</p><p dir=\"rtl\"></p><p>after empty rtl</p>",
                    words(60, "سلام")
                )
                .repeat(20),
            ),
        ),
        ("rtl after 512".into(), html(&format!("<p>{} مرحبا</p><p dir=\"rtl\">latin</p>", words(515, "amet")))),
        ("nfd".into(), html(&"<h2>Cafe\u{301}</h2><p>e\u{301}te\u{301}</p>".repeat(80))),
        ("crlf".into(), html(&"\r\n<p>line\r\none</p>\r\n<p>two\ttabs</p><pre>a\r\nb</pre>\r\n".repeat(100))),
        ("bom".into(), html(&"<p>a\u{FEFF}b \u{FEFF}c</p>".repeat(100))),
        ("truncated".into(), {
            let mut text = html(&paragraphs(200, 30));
            text.truncate(text.len() / 2);
            text
        }),
        ("broken markup".into(), html(&format!("{}<p>after <<oops</p>{}", paragraphs(50, 20), paragraphs(50, 20)))),
        ("bad attribute".into(), html(&format!("{}<p a=\"b>x</p>{}", paragraphs(20, 20), paragraphs(20, 20)))),
        ("html5".into(), format!("<!DOCTYPE html><html><body>{}</body></html>", "<p>a<br>b<img src=\"../img/pic.png\">c &nbsp; <p>unclosed".repeat(100))),
        (
            "footnotes".into(),
            html(
                &format!(
                    "{}<p>text<a href=\"#n1\" id=\"r1\"><sup>1</sup></a> more</p>{}<aside id=\"n1\" epub:type=\"footnote\"><p>note one</p></aside>\
                     <div id=\"n2\"><p>note two</p></div>",
                    paragraphs(20, 40),
                    paragraphs(20, 40)
                )
                .repeat(3),
            ),
        ),
    ];
    // Random mixtures of every kind of piece.
    let pieces: [&str; 52] = [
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
        "<div>",
        "</div>",
        "<h2>",
        "</h2>",
        "<h3 id=\"a\">",
        "</h3>",
        "<br/>",
        "<ul>",
        "</ul>",
        "<li>",
        "</li>",
        "<blockquote>",
        "</blockquote>",
        "<pre>",
        "</pre>",
        "<b>",
        "</b>",
        "<i>",
        "</i>",
        "<span style=\"margin-left:1em\">",
        "</span>",
        "<p style=\"margin:1em 2em\">",
        "<div style=\"text-align:center;padding-bottom:1em\">",
        "<p dir=\"rtl\">",
        "<table><tr><td>t</td></tr></table>",
        "<img src=\"../img/pic.png\"/>",
        "<img src=\"../img/tall.png\" id=\"b\"/>",
        "<img src=\"../img/tiny.png\"/>",
        "<img src=\"../img/gone.png\" alt=\"gone\"/>",
        "<p id=\"c\">",
        "<span id=\"d\">x</span>",
        "&amp;",
        "&#1046;",
        "&nbsp;",
        "<![CDATA[cdata text]]>",
        "Привет",
        "مرحبا",
        "e\u{301}",
        "\t",
        "<hr/>",
        "<h1>",
    ];
    let mut random = Lcg(0x5eed);
    for index in 0..30 {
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
        docs.push((format!("random {index}"), html(&body)));
    }
    docs
}

/// EPUB books of the documents: one document per book, and books of several documents with a
/// table of contents that points into them (ids, missing ids, duplicates, documents missing from
/// the archive, entries outside the spine), with a style sheet, and without a table of contents.
fn generated_epubs(docs: &[(String, String)]) -> Vec<(String, Vec<u8>)> {
    let find = |name: &str| docs.iter().find(|(doc, _)| doc == name).map(|(_, text)| text.clone()).unwrap();
    let file = |name: &str| name.replace(' ', "-");
    let mut books: Vec<(String, Vec<u8>)> = docs
        .iter()
        .map(|(name, text)| {
            let toc = [(format!("text/{}.xhtml", file(name)), name.clone())];
            let toc: Vec<(&str, &str)> = toc.iter().map(|(href, title)| (href.as_str(), title.as_str())).collect();
            (format!("{name}.epub"), epub(&[(&file(name), text.clone())], &toc, None))
        })
        .collect();
    let css = "p { margin-bottom: 0.5em; text-indent: 1em } .c { text-align: center; margin: 1em 2em } \
               h2 { margin-top: 2em; margin-bottom: 1em } blockquote { margin-left: 2em; font-style: italic } \
               .hide { display: none } li { padding-left: 1em } .r { direction: rtl }";
    let classed = html(
        &"<h2>Styled</h2><p class=\"c\">centred with margins</p><p>plain paragraph of some words here</p>\
          <blockquote><p>quoted in italic</p></blockquote><p class=\"hide\">hidden</p><ul><li>item</li></ul>\
          <p class=\"r\">rtl class</p>"
            .repeat(40),
    );
    let names = ["every element", "footnotes", "pictures", "headings", "insets", "paragraph 5000", "empty", "rtl"];
    let mut many: Vec<(&str, String)> = names.iter().map(|name| (*name, find(name))).collect();
    let files: Vec<String> = names.iter().map(|name| file(name)).collect();
    for (doc, file) in many.iter_mut().zip(&files) {
        doc.0 = file;
    }
    many.insert(2, ("missing-one", String::new()));
    many.push(("classed", classed));
    let toc = [
        ("text/every-element.xhtml", "Every"),
        ("text/every-element.xhtml#after", "After table"),
        ("text/every-element.xhtml#top", "Top"),
        ("text/footnotes.xhtml#n1", "Note one"),
        ("text/footnotes.xhtml#n2", "Note two"),
        ("text/footnotes.xhtml#n1", "Note one again"),
        ("text/footnotes.xhtml#nowhere", "Nowhere"),
        ("text/pictures.xhtml#pic1", "Picture"),
        ("text/pictures.xhtml#tiny1", "Tiny"),
        ("text/pictures.xhtml#svg", "Svg"),
        ("text/elsewhere.xhtml", "Outside"),
        ("text/headings.xhtml", "Headings"),
        ("text/empty.xhtml", "Empty"),
        ("text/rtl.xhtml", "Rtl"),
        ("text/classed.xhtml", "Classed"),
        ("text/insets.xhtml", "Insets out of order"),
        ("text/missing-one.xhtml", "Missing"),
        ("text/missing-one.xhtml#x", "Missing id"),
        ("text/paragraph-5000.xhtml", "Never"),
    ];
    books.push(("many.epub".into(), epub(&many, &toc, Some(css))));
    books.push(("many without toc.epub".into(), epub(&many, &[], Some(css))));
    let broken_css = "p { margin-left: 1em } ".repeat(5000);
    books.push(("too much css.epub".into(), epub(&many[..4], &toc[..6], Some(&broken_css))));
    let mut random = Lcg(0xb00c);
    for index in 0..6 {
        let docs: Vec<(String, String)> =
            (0..4).map(|_| docs[random.next(docs.len())].clone()).map(|(name, text)| (file(&name), text)).collect();
        let named: Vec<(&str, String)> =
            docs.iter().enumerate().map(|(at, (_, text))| (["a", "b", "c", "d"][at], text.clone())).collect();
        let toc = [("text/b.xhtml", "B"), ("text/a.xhtml#a", "A id"), ("text/c.xhtml#c", "C"), ("text/d.xhtml#b", "D")];
        books.push((format!("random book {index}.epub"), epub(&named, &toc, Some(css))));
    }
    books
}

#[test]
fn html_and_epub_pages_are_those_of_the_old_parser() {
    let dir = scratch();
    let work = dir.join("work");
    let mut all = sample_books();
    assert!(all.len() >= 10, "only {} books found", all.len());
    let docs = documents();
    for (name, text) in &docs {
        let path = dir.join(format!("{}.html", name.replace(' ', "-")));
        std::fs::write(&path, text).unwrap();
        all.push(Book { name: format!("{name}.html"), path, entry: None, epub: false });
    }
    for (name, bytes) in generated_epubs(&docs) {
        let path = dir.join(name.replace(' ', "-"));
        std::fs::write(&path, bytes).unwrap();
        all.push(Book { name, path, entry: None, epub: true });
    }
    // Documents in an archive too, which cannot be sought in.
    let zipped = dir.join("generated.html.zip");
    let entries: Vec<(String, Vec<u8>)> = ["every element", "pictures", "paragraph 5000", "truncated"]
        .iter()
        .map(|name| {
            let name = format!("{}.html", name.replace(' ', "-"));
            (name.clone(), std::fs::read(dir.join(name)).unwrap())
        })
        .collect();
    let stored: Vec<(&str, &[u8])> = entries.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect();
    std::fs::write(&zipped, common::zip_stored(&stored)).unwrap();
    for (name, _) in &entries {
        all.push(Book {
            name: format!("generated.html.zip:{name}"),
            path: zipped.clone(),
            entry: Some(name.clone()),
            epub: false,
        });
    }
    let only = std::env::var("HTML_DIFF_ONLY").ok();
    let mut total = Found::default();
    let mut summary = String::new();
    let mut compared = 0;
    for book in all.iter().filter(|book| only.as_ref().is_none_or(|only| book.name.contains(only.as_str()))) {
        let found = compare(book, &work);
        compared += 1;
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
        "{compared} books, {} runs, {} pages, {} pictures; the old parser varies in {} runs, overshoots in {}, the \
         progress differs in {}\n{summary}",
        total.runs, total.pages, total.pictures, total.old_varies, total.old_overshoots, total.progress_only
    );
    let shown: Vec<&String> = total.differ.iter().take(12).collect();
    assert!(
        total.differ.is_empty(),
        "{} runs differ:\n{}",
        total.differ.len(),
        shown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")
    );
    if only.is_none() {
        let (pages, pictures) = if FULL { (20_000, 500) } else { (2_000, 100) };
        assert!(total.pages > pages, "{} pages compared", total.pages);
        assert!(total.pictures > pictures, "{} pictures compared", total.pictures);
    }
}
