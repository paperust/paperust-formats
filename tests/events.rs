//! The events of every book of the tests, kept by digests: the test books of each format (also
//! inside archives) and the generated ones (`corpus`). A digest covers each event with its
//! position, in its debug form, the end of the events (or the error that stopped them) and the
//! progress, with the source paused after every 97 events. FB2 and EPUB books are read twice:
//! without an image sink, and with a sink that reads the bytes of each picture and shows it at a
//! size made of their number (HTML files show none). The digests need no fonts and no layout; the pages of the same books
//! are kept by the page tests of paperust-app, which lays these events out.
//!
//! Every source is also checked for positions that never go back and runs and markers within
//! `MAX_RUN_BYTES`.

#[allow(dead_code)]
mod corpus;

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use corpus::Book;
use paperust_doc::{
    Event, EventSource, Image, ImageHandle, ImageSink, Link, MAX_RUN_BYTES, Picture, PictureBytes, SourcePos,
};
use paperust_formats::html::HtmlSource;
use paperust_formats::{BookSource, Chapters, CssRules, Fb2Source, LongBlocks, MarkdownSource, TextSource, ZipLimits};

fn testdata() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-events-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 64-bit FNV-1a.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// A sink that reads every picture to its end: one that cannot be read is missing, one of fewer
/// than 64 bytes too small to see, any other shown at a size made of its length.
struct Reading;

impl ImageSink for Reading {
    fn picture(&mut self, key: &[u8], bytes: &mut dyn PictureBytes, should_abort: &mut dyn FnMut() -> bool) -> Picture {
        let mut length = 0u64;
        let read = bytes.write_to(
            &mut |piece| {
                length += piece.len() as u64;
                Ok(())
            },
            should_abort,
        );
        match read {
            Err(error) if error.kind() == io::ErrorKind::InvalidData => Picture::Missing,
            Err(_) => Picture::Unavailable,
            Ok(()) if length < 64 => Picture::TooSmall,
            Ok(()) => Picture::Shown(Image {
                handle: ImageHandle(fnv(key)),
                width: (length % 500) as u16 + 20,
                height: (length / 7 % 900) as u16 + 20,
            }),
        }
    }
}

/// The digest of all events of `source`, and their number; checks their positions and sizes.
fn digest(name: &str, source: &mut dyn EventSource) -> (u64, usize) {
    let mut out = String::new();
    let mut last = SourcePos::default();
    let mut events = 0;
    loop {
        match source.next_event() {
            Ok(Some(located)) => {
                assert!(located.pos >= last, "{name}: {:?} at {:?} after {last:?}", located.event, located.pos);
                if let Event::Run { text, .. } | Event::Marker { text, .. } = located.event {
                    assert!(text.len() <= MAX_RUN_BYTES, "{name}: a run of {} bytes", text.len());
                }
                if let Event::Target(text) | Event::LinkStart(Link::Internal { id: text, .. } | Link::External(text)) =
                    located.event
                {
                    assert!(text.len() <= MAX_RUN_BYTES, "{name}: a link or target of {} bytes", text.len());
                }
                last = located.pos;
                writeln!(out, "{:?} {:?}", located.pos, located.event).unwrap();
            }
            Ok(None) => {
                writeln!(out, "end").unwrap();
                break;
            }
            Err(error) => {
                writeln!(out, "error {:?}", error.kind()).unwrap();
                break;
            }
        }
        events += 1;
        assert!(events < 10_000_000, "{name}: the events do not end");
        if events % 97 == 0 {
            source.pause();
        }
    }
    writeln!(out, "{:?}", source.progress()).unwrap();
    (fnv(out.as_bytes()), events)
}

/// Compares the digests with the table; prints the new table if they differ.
fn assert_digests(found: &[(String, u64)], expected: &[(&str, u64)]) {
    let line = |name: &str, digest: u64| format!("    ({name:?}, 0x{digest:016x}),\n");
    let now: String = found.iter().map(|(name, digest)| line(name, *digest)).collect();
    let before: String = expected.iter().map(|(name, digest)| line(name, *digest)).collect();
    assert!(now == before, "the digests differ; now:\n{now}");
}

fn files_digests(files: &[(String, PathBuf)], source: impl Fn(&Path) -> Box<dyn EventSource>) -> Vec<(String, u64)> {
    let mut events = 0;
    let digests = files
        .iter()
        .map(|(name, path)| {
            let (digest, count) = digest(name, source(path).as_mut());
            events += count;
            (name.clone(), digest)
        })
        .collect();
    assert!(events > 10_000, "{events} events");
    digests
}

#[test]
fn text_events_keep_their_digests() {
    let dir = scratch("txt");
    let files = corpus::txt(&testdata(), &dir);
    let digests = files_digests(&files, |path| Box::new(TextSource::new(path)));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_digests(&digests, TEXT);
}

/// The table `base` with the digests of `changed` in place of its own.
fn with_changes<'a>(base: &[(&'a str, u64)], changed: &[&[(&'a str, u64)]]) -> Vec<(&'a str, u64)> {
    base.iter()
        .map(|&(name, digest)| {
            changed
                .iter()
                .rev()
                .find_map(|table| table.iter().find(|(other, _)| *other == name).copied())
                .unwrap_or((name, digest))
        })
        .collect()
}

fn markdown_digests(rules: CssRules) -> Vec<(String, u64)> {
    let dir = scratch(&format!("md-{}", rules.bits()));
    let files = corpus::markdown(&testdata(), &dir);
    let digests = files_digests(&files, |path| {
        let mut source = MarkdownSource::new(path);
        source.set_css_rules(rules);
        Box::new(source)
    });
    std::fs::remove_dir_all(&dir).unwrap();
    digests
}

/// The events of parser version 5: those of version 4 but for the books of [`MARKDOWN_LINKS`].
#[test]
fn markdown_events_keep_their_digests() {
    assert_digests(&markdown_digests(CssRules::CURRENT), &with_changes(MARKDOWN, &[MARKDOWN_NOTES, MARKDOWN_LINKS]));
}

/// The events of parser version 4: those of version 3 but for the books of [`MARKDOWN_NOTES`].
#[test]
fn markdown_events_of_version_4_keep_their_digests() {
    assert_digests(&markdown_digests(CssRules::VERSION_4), &with_changes(MARKDOWN, &[MARKDOWN_NOTES]));
}

/// Without notes, the events of version 3.
#[test]
fn markdown_events_of_version_3_keep_their_digests() {
    assert_digests(&markdown_digests(CssRules::VERSION_3), MARKDOWN);
}

/// The digests of the books without pictures, and with them as `<name> +pictures` if `pictures`
/// says the book can have them.
fn book_digests(
    books: &[Book],
    pictures_of: impl Fn(&Book) -> bool,
    source: impl Fn(&Book, Option<Box<dyn ImageSink>>) -> Box<dyn EventSource>,
) -> Vec<(String, u64)> {
    let mut digests = Vec::new();
    let mut events = 0;
    for book in books {
        for pictures in [false, true] {
            if pictures && !pictures_of(book) {
                continue;
            }
            let sink = pictures.then(|| Box::new(Reading) as Box<dyn ImageSink>);
            let name = if pictures { format!("{} +pictures", book.name) } else { book.name.clone() };
            let (digest, count) = digest(&name, source(book, sink).as_mut());
            events += count;
            digests.push((name, digest));
        }
    }
    assert!(events > 10_000, "{events} events");
    digests
}

fn fb2_digests(rules: CssRules) -> Vec<(String, u64)> {
    let dir = scratch(&format!("fb2-{}", rules.bits()));
    let books = corpus::fb2(&testdata(), &dir);
    let digests = book_digests(
        &books,
        |_| true,
        |book, sink| {
            let mut source = match &book.entry {
                Some(entry) => Fb2Source::new_zip_entry(&book.path, entry.clone()),
                None => Fb2Source::new(&book.path),
            };
            source.set_css_rules(rules);
            Box::new(match sink {
                Some(sink) => source.with_images(sink),
                None => source,
            })
        },
    );
    std::fs::remove_dir_all(&dir).unwrap();
    digests
}

/// The events of parser version 6: those of version 5 but for the books of [`FB2_TABLES`].
#[test]
fn fb2_events_of_version_6_keep_their_digests() {
    assert_digests(&fb2_digests(CssRules::VERSION_6), &with_changes(FB2, &[FB2_NOTES, FB2_LINKS, FB2_TABLES]));
}

/// The events of parser version 5: those of version 4 but for the books of [`FB2_LINKS`].
#[test]
fn fb2_events_keep_their_digests() {
    assert_digests(&fb2_digests(CssRules::VERSION_5), &with_changes(FB2, &[FB2_NOTES, FB2_LINKS]));
}

/// The events of parser version 4: those of version 3 but for the books of [`FB2_NOTES`].
#[test]
fn fb2_events_of_version_4_keep_their_digests() {
    assert_digests(&fb2_digests(CssRules::VERSION_4), &with_changes(FB2, &[FB2_NOTES]));
}

/// Without notes, the events of version 3.
#[test]
fn fb2_events_of_version_3_keep_their_digests() {
    assert_digests(&fb2_digests(CssRules::VERSION_3), FB2);
}

/// The digests of the HTML and EPUB books, their style sheets read by `rules`.
fn html_digests(rules: CssRules) -> Vec<(String, u64)> {
    let dir = scratch(&format!("html-{}", rules.bits()));
    let books = corpus::html(&testdata(), &dir);
    let digests = book_digests(
        &books,
        |book| book.epub,
        |book, sink| {
            let mut source = match book.epub {
                true => HtmlSource::epub(&book.path),
                false => HtmlSource::html(&book.path, book.entry.clone()).with_header_sections(),
            };
            source.set_css_rules(rules);
            Box::new(match sink {
                Some(sink) => source.with_images(sink),
                None => source,
            })
        },
    );
    std::fs::remove_dir_all(&dir).unwrap();
    digests
}

/// The events of parser version 6: those of version 5 but for the books of [`HTML_TABLES`].
#[test]
fn html_and_epub_events_of_version_6_keep_their_digests() {
    assert_digests(
        &html_digests(CssRules::VERSION_6),
        &with_changes(HTML, &[HTML_SIZES, HTML_NOTES, HTML_LINKS, HTML_TABLES]),
    );
}

/// The events of parser version 5: those of version 4 but for the books of [`HTML_LINKS`].
#[test]
fn html_and_epub_events_keep_their_digests() {
    assert_digests(&html_digests(CssRules::VERSION_5), &with_changes(HTML, &[HTML_SIZES, HTML_NOTES, HTML_LINKS]));
}

/// The events of parser version 4: those of version 3 but for the books of [`HTML_NOTES`].
#[test]
fn html_and_epub_events_of_version_4_keep_their_digests() {
    assert_digests(&html_digests(CssRules::VERSION_4), &with_changes(HTML, &[HTML_SIZES, HTML_NOTES]));
}

/// The events of parser version 3: those of version 2 but for the books of [`HTML_SIZES`].
#[test]
fn html_and_epub_events_of_version_3_keep_their_digests() {
    assert_digests(&html_digests(CssRules::VERSION_3), &with_changes(HTML, &[HTML_SIZES]));
}

/// With the parts of version 2 alone, the events are those of version 2.
#[test]
fn html_and_epub_events_of_version_2_keep_their_digests() {
    assert_digests(&html_digests(CssRules::VERSION_2), HTML);
}

/// `open` picks the source by the name and gives the rules of its format.
#[test]
fn open_gives_the_rules_of_each_format() {
    let books = testdata().join("books");
    let work = scratch("open");
    let rules = |name: &str| {
        let source = match name.split_once(':') {
            Some((archive, entry)) => BookSource::zip_entry(books.join(archive), entry),
            None => BookSource::file(books.join(name)),
        };
        let rules = paperust_formats::open(&source, &work, None, ZipLimits::DEFAULT).unwrap().rules;
        (rules.long_blocks, rules.html_blocks)
    };
    assert_eq!(rules("reference.txt"), (LongBlocks::Cut, false));
    assert_eq!(rules("reference.txt.zip:reference.txt"), (LongBlocks::Cut, false));
    assert_eq!(rules("reference.md"), (LongBlocks::KeepLastLine, false));
    assert_eq!(rules("reference.fb2"), (LongBlocks::MovingMark, false));
    assert_eq!(rules("reference.fb2.zip:reference.fb2"), (LongBlocks::MovingMark, false));
    assert_eq!(rules("reference.html"), (LongBlocks::MarkAtSoftBreak, true));
    assert_eq!(rules("reference.epub"), (LongBlocks::MarkAtSoftBreak, true));
    assert!(
        paperust_formats::open(&BookSource::file(books.join("cover.jpg")), &work, None, ZipLimits::DEFAULT).is_err()
    );
    std::fs::remove_dir_all(&work).unwrap();
}

/// The package of an EPUB book is read with its first event, and so is the language of an FB2
/// book with its description.
#[test]
fn the_package_and_the_language_are_read_as_the_events_come() {
    let books = testdata().join("books");
    let mut epub = paperust_formats::open(
        &BookSource::file(books.join("reference.epub")),
        &std::env::temp_dir(),
        None,
        ZipLimits::DEFAULT,
    )
    .unwrap()
    .events;
    assert!(matches!(epub.chapters(), Chapters::Toc(None)));
    epub.next_event().unwrap();
    let Chapters::Toc(Some(book)) = epub.chapters() else { panic!("no package after the first event") };
    let package = book.package();
    assert_eq!((package.title.as_str(), package.author.as_str()), ("Lorem Reference Book", "Lorem Ipsum"));
    assert_eq!(book.spine().len(), 3);
    assert_eq!(book.toc().len(), 3);
    assert!((0..3).all(|spine| book.has_document(spine)));
    assert!(!epub.is_broken());

    let mut fb2 = Fb2Source::new(books.join("reference.fb2"));
    assert_eq!(fb2.language(), None);
    while let Ok(Some(located)) = fb2.next_event() {
        if matches!(located.event, Event::Language(_)) {
            break;
        }
    }
    assert_eq!(fb2.language(), Some("en"));
}

const TEXT: &[(&str, u64)] = &[
    ("library.zip:Лорем/reference.txt", 0x34b1346a52f00ee4),
    ("reference.fb2.zip:readme.txt", 0x391c7da59c08f369),
    ("reference.txt", 0x34b1346a52f00ee4),
    ("reference.txt.zip:reference.txt", 0x34b1346a52f00ee4),
    ("two.txt.zip:first.txt", 0x6b50ab5680ace85c),
    ("two.txt.zip:second.txt", 0x2c1ffce2ac528207),
    ("hostile/bom.txt", 0x9ab657f3d40b5d70),
    ("hostile/utf16be.txt", 0x10ba67b59e43b226),
    ("hostile/utf16le-no-bom.txt", 0x054105ee93d17221),
    ("hostile/utf16le.txt", 0x893c3ffa0510eab8),
    ("empty", 0x11b21958e1163963),
    ("blank", 0x667fea069b34e48b),
    ("one word", 0xd0946dd4d7b60b46),
    ("window 1500", 0xcd857a6f7cd6a1ef),
    ("window 511", 0xf55db8215d8a1ce3),
    ("window 512", 0x57c04663ea1e8eb1),
    ("window 513", 0x96271036c2c5a9b1),
    ("window 1024 end", 0x98959a1ed6e4f242),
    ("window 512 line", 0xaf0a0ad040866311),
    ("arabic after window", 0x983497da76ac7a6a),
    ("arabic first", 0x5a16c6e82a7fd1c9),
    ("cjk", 0x6c1d825d4563896a),
    ("cjk window", 0xf162061919716fac),
    ("crlf", 0xa16592e507380638),
    ("long runs", 0x2f004605e4877319),
    ("long run at the end", 0x90e5ad9ea338b2b1),
    ("bom only", 0x07ab8002b7ee8133),
    ("broken utf-8", 0x679cfd35d06ce8a4),
    ("cp1251", 0x14878284ba50beeb),
    ("koi8-r", 0x14878284ba50beeb),
    ("windows-1252", 0xcff70001a375043b),
    ("random 0", 0xc52e1203e3500d29),
    ("random 1", 0x53fe92c70dcd45a9),
    ("random 2", 0x055bcebd7ee7b664),
    ("random 3", 0xae9a67b7e4f7dc6f),
    ("random 4", 0x2c6aa1e9a8c2223b),
    ("random 5", 0xf72316ce526356cd),
    ("random 6", 0x705a90d371ab672a),
    ("random 7", 0x365812067521558d),
    ("random 8", 0x5c9fbd7afa357c5b),
    ("random 9", 0x1a4990a7d2fc1ca9),
    ("random 10", 0x842a9def88d0b41c),
    ("random 11", 0x609d9815f772391a),
    ("random 12", 0xe46c65d964fe9c3f),
    ("random 13", 0x7f5e590d102eecf4),
    ("random 14", 0xe5ed5f922b5986bd),
    ("random 15", 0x312f76dff02b5e3d),
    ("random 16", 0x777b9e79d78befa7),
    ("random 17", 0xa8d2f27f75a51f4a),
    ("random 18", 0x699ea4f571c34593),
    ("random 19", 0x571f3d05dcd796bb),
    ("random 20", 0x4d93b5360f171be7),
    ("random 21", 0x71459634a515712a),
    ("random 22", 0xfe810879e65d6652),
    ("random 23", 0x5279db3a9ca8c7de),
];

/// The books whose events parser version 5 changed, and their digests now: those with links
/// or ids (and headings, in Markdown).
const MARKDOWN_LINKS: &[(&str, u64)] = &[
    ("features.md", 0xa6a54d32da222cb0),
    ("features.md.zip:docs/features.md", 0xa6a54d32da222cb0),
    ("library.zip:Лорем/Ипсум/features.md", 0xa6a54d32da222cb0),
    ("reference.md", 0x45e15edcfe4d1713),
    ("hostile/bom.md", 0x336aee7c2050d4ab),
    ("headings", 0x6c335564a3a2920b),
    ("text after blocks", 0x512edc80810106a4),
    ("glued styles", 0xa9da1cab74508d1c),
    ("heading of 700", 0x83ae1e882456f054),
    ("arabic", 0x48d18c4cd4341d87),
    ("cjk", 0x026c14563351fbc9),
    ("crlf", 0x1474574627389c15),
    ("broken utf-8", 0x8fa15babc477605c),
    ("nfd", 0x63472c094cff697f),
    ("many headings", 0x8289dbee50dc851b),
    ("cp1251", 0x483c867f825f667d),
    ("koi8-r", 0x687e30f87746af24),
    ("random 0", 0xe93620b4f24af73c),
    ("random 1", 0x8af423ffec785cf7),
    ("random 2", 0x7d1334032f7b80c4),
    ("random 3", 0xcfe4aeda1bdeb6fe),
    ("random 4", 0xa4fcc888a174110d),
    ("random 5", 0xf218ebe5654041f0),
    ("random 6", 0x313ea266a7d941f1),
    ("random 7", 0xca61c662b0a9151e),
    ("random 8", 0x38c4f29892c29396),
    ("random 9", 0x2416db5df51331a3),
    ("random 10", 0xeb77e78648d91dc6),
    ("random 11", 0xdc161256bebc57c0),
    ("random 12", 0x9763022de24ef2a2),
    ("random 13", 0x7b63004477c2be33),
    ("random 14", 0x11293a6469a2b1d3),
    ("random 15", 0x4e82a052acd48d3d),
    ("random 16", 0x7a2d9b24130de3df),
    ("random 17", 0xff05f51f91d668ba),
    ("random 18", 0x841a3c61186050a0),
    ("random 19", 0xde6c2dffe6c542fb),
    ("random 20", 0xf10614073fbb550a),
    ("random 21", 0x002c6ba3147ecc31),
    ("random 22", 0x73062605b8374a8e),
    ("random 23", 0x0a51ef749bf8abaa),
    ("random 26", 0x66f8ff7d7a2cdcbf),
    ("random 27", 0x61d597dd924533ea),
    ("random 28", 0xae9c4aecd590a132),
    ("random 29", 0xfafc047aa4439f1d),
    ("footnotes", 0xa1a79641f2266635),
    ("links", 0xcc4597c25f79cb03),
];

/// The books whose events parser version 4 changed, and their digests now: those with notes.
const MARKDOWN_NOTES: &[(&str, u64)] = &[("footnotes", 0x14f7dde9f39ba4d8)];

/// The digests of parser version 3 ([`CssRules::VERSION_3`]).
const MARKDOWN: &[(&str, u64)] = &[
    ("features.md", 0x96cfa7ef7f4b57bf),
    ("features.md.zip:docs/features.md", 0x96cfa7ef7f4b57bf),
    ("library.zip:Лорем/Ипсум/features.md", 0x96cfa7ef7f4b57bf),
    ("reference.md", 0xfdba3fca0de29f57),
    ("hostile/bom.md", 0xc085b82dcc2fbaad),
    ("hostile/nested.md.zip:nested.md", 0xd7d4362c445bea1a),
    ("empty", 0x11b21958e1163963),
    ("blank", 0x0b3690d52046ee76),
    ("one word", 0x27fe2764bcd0a487),
    ("bom only", 0xc8ec6c5094e75c0b),
    ("headings", 0xf6cdb34c2412967b),
    ("text after blocks", 0x63af16b1ff5cb8c8),
    ("lists", 0xf98427369fc16b79),
    ("code", 0x926990661907f8a1),
    ("glued styles", 0x96c197d92597bf3c),
    ("paragraph 511", 0xc12a2bcc2019be83),
    ("paragraph 512", 0x08561f2201c0a544),
    ("paragraph 513", 0x05d036890b1c3d7e),
    ("lines of 10", 0xad822a228750a205),
    ("lines of 37", 0x63f4ab3b5be9d75a),
    ("lines of 600", 0x46e975787a40a483),
    ("one line of 6000", 0xabcc833d882f1801),
    ("list item of 1500", 0xe54773301fdc0126),
    ("quote of 800", 0x36feab6d417b6e56),
    ("heading of 700", 0x2eb043bd36f05efb),
    ("line over the buffer", 0x55c9169ee507b417),
    ("line over the buffer without spaces", 0xca9e57280dcd6452),
    ("long words", 0x11b91bed88c9b7d4),
    ("arabic", 0xe9ecc2e2a045779c),
    ("arabic after 512", 0x800e6d7e026e567b),
    ("cjk", 0xde847e2bf1983fe1),
    ("crlf", 0x4c64bf55ec2fbb5a),
    ("lone cr", 0x39fac7ceabe126ed),
    ("broken utf-8", 0xfb7574b701e56a5f),
    ("nfd", 0xf57cd9e4a1388eb0),
    ("many headings", 0xb2598467f08acd24),
    ("oversized words", 0x8452618e5f5ed030),
    ("cp1251", 0x80dc8e6b8cbe409d),
    ("koi8-r", 0x34bf2b41c36fdf23),
    ("windows-1252", 0x3e0e749fb3d3eb88),
    ("random 0", 0x04941bfdfb285c32),
    ("random 1", 0x3dee66eeb240c09e),
    ("random 2", 0xbdaf8232f3c8d572),
    ("random 3", 0xafb93111e98d4fcd),
    ("random 4", 0xef1ef96e6092eac8),
    ("random 5", 0x69b50dc2195fd916),
    ("random 6", 0x501789c1b810d578),
    ("random 7", 0x9983d788d8d40878),
    ("random 8", 0xb4063ee989d67bbb),
    ("random 9", 0xd6e831070d57854a),
    ("random 10", 0x5efac484cf123870),
    ("random 11", 0xc99dc6aae0b90426),
    ("random 12", 0x9039c8916ce43a0a),
    ("random 13", 0x9bc54a368fe76f7a),
    ("random 14", 0x5065bf487f67dac5),
    ("random 15", 0x0ab420498a39bf2b),
    ("random 16", 0x935b5550fc520e6d),
    ("random 17", 0x28a95d1b7b46eeaf),
    ("random 18", 0x815e67ac42e45b84),
    ("random 19", 0x5dee00414d19fb4f),
    ("random 20", 0x9045138d80858d02),
    ("random 21", 0x44e35b1f725c21bd),
    ("random 22", 0xba27e6dd14513220),
    ("random 23", 0x00e5b40b01fa82bd),
    ("random 24", 0x7a446935b1dc4a84),
    ("random 25", 0x65b99bf85b4cbdff),
    ("random 26", 0x29905b2a211a5d8a),
    ("random 27", 0xbc785b3681c238a1),
    ("random 28", 0xf680ffded65dd0b4),
    ("random 29", 0xa1dd344d7bd2b0db),
    ("footnotes", 0x4f5fd9106e2645f5),
    ("links", 0x5629258e9225489e),
];

/// The books whose events parser version 5 changed, and their digests now: those with links
/// or ids (and headings, in Markdown).
/// The books whose events tables (parser version 6) change.
const FB2_TABLES: &[(&str, u64)] = &[
    ("every element", 0xc237a268fa10e119),
    ("every element +pictures", 0xc237a268fa10e119),
    ("tables", 0xebb734e28b9eb367),
    ("tables +pictures", 0xebb734e28b9eb367),
    ("huge table", 0x6bfde308a6ac1c6b),
    ("huge table +pictures", 0x6bfde308a6ac1c6b),
    ("generated.fb2.zip:every-element.fb2", 0xc237a268fa10e119),
    ("generated.fb2.zip:every-element.fb2 +pictures", 0xc237a268fa10e119),
];

const FB2_LINKS: &[(&str, u64)] = &[
    ("notes", 0x2eaa192e18180c18),
    ("notes +pictures", 0x2eaa192e18180c18),
    ("links", 0x5f79c9ddb06d0835),
    ("links +pictures", 0x5f79c9ddb06d0835),
    ("tables", 0x18f8e7bc258d2b6b),
    ("tables +pictures", 0x18f8e7bc258d2b6b),
];

/// The books whose events parser version 4 changed, and their digests now: those with notes.
const FB2_NOTES: &[(&str, u64)] = &[
    ("notes", 0xe8c1525f03513c80),
    ("notes +pictures", 0xe8c1525f03513c80),
    ("links", 0x25d2d43365cbbb35),
    ("links +pictures", 0x25d2d43365cbbb35),
    ("tables", 0xc3e44090897eb8bf),
    ("tables +pictures", 0xc3e44090897eb8bf),
];

/// The digests of parser version 3 ([`CssRules::VERSION_3`]).
const FB2: &[(&str, u64)] = &[
    ("images.fb2", 0x995c6a8050ebabba),
    ("images.fb2 +pictures", 0x3fb790a5eec736cf),
    ("images.fb2.zip:images.fb2", 0x995c6a8050ebabba),
    ("images.fb2.zip:images.fb2 +pictures", 0x3fb790a5eec736cf),
    ("library.zip:reference.fb2", 0x2ac470be5aec50c8),
    ("library.zip:reference.fb2 +pictures", 0x2ac470be5aec50c8),
    ("library.zip:__MACOSX/._reference.fb2", 0xc7213d755ed544c3),
    ("library.zip:__MACOSX/._reference.fb2 +pictures", 0xc7213d755ed544c3),
    ("reference.fb2", 0x2ac470be5aec50c8),
    ("reference.fb2 +pictures", 0x2ac470be5aec50c8),
    ("reference.fb2.zip:reference.fb2", 0x2ac470be5aec50c8),
    ("reference.fb2.zip:reference.fb2 +pictures", 0x2ac470be5aec50c8),
    ("scripts.fb2", 0xec345eead8024f5e),
    ("scripts.fb2 +pictures", 0xec345eead8024f5e),
    ("hostile/empty.fb2", 0x11b21958e1163963),
    ("hostile/empty.fb2 +pictures", 0x11b21958e1163963),
    ("hostile/garbage.fb2", 0x9a9c1bd106562317),
    ("hostile/garbage.fb2 +pictures", 0x9a9c1bd106562317),
    ("hostile/laughs.fb2", 0xb5f0e988e7fce49e),
    ("hostile/laughs.fb2 +pictures", 0xb5f0e988e7fce49e),
    ("hostile/long-names.fb2.zip:long-names.fb2", 0x2046d98339b892ff),
    ("hostile/long-names.fb2.zip:long-names.fb2 +pictures", 0x2046d98339b892ff),
    ("hostile/nested.fb2.zip:nested.fb2", 0x4a3b8c952581c8b7),
    ("hostile/nested.fb2.zip:nested.fb2 +pictures", 0x4a3b8c952581c8b7),
    ("hostile/truncated.fb2", 0xc7718f91994eb29c),
    ("hostile/truncated.fb2 +pictures", 0xc7718f91994eb29c),
    ("hostile/utf16.fb2", 0x24cd067a805bc1ae),
    ("hostile/utf16.fb2 +pictures", 0x24cd067a805bc1ae),
    ("empty body", 0x1f20193bf989f5cf),
    ("empty body +pictures", 0x1f20193bf989f5cf),
    ("text outside paragraphs", 0x3ccde9daded84842),
    ("text outside paragraphs +pictures", 0x3ccde9daded84842),
    ("every element", 0xce11eb0aa04d40e7),
    ("every element +pictures", 0xce11eb0aa04d40e7),
    ("nested sections", 0x6a1c16ab5deeb117),
    ("nested sections +pictures", 0x6a1c16ab5deeb117),
    ("empty sections", 0xd58f7711af96da0f),
    ("empty sections +pictures", 0xd58f7711af96da0f),
    ("titles before sections", 0x9fc32b827b886c71),
    ("titles before sections +pictures", 0x9fc32b827b886c71),
    ("long titles", 0xf33e6f85cf0f5d75),
    ("long titles +pictures", 0xf33e6f85cf0f5d75),
    ("many sections", 0x4e9d2a5ea92ebc46),
    ("many sections +pictures", 0x4e9d2a5ea92ebc46),
    ("paragraph 511", 0x00b08451e6ad0aed),
    ("paragraph 511 +pictures", 0x00b08451e6ad0aed),
    ("paragraph 512", 0xccb88ccb195a11b1),
    ("paragraph 512 +pictures", 0xccb88ccb195a11b1),
    ("paragraph 513", 0x5bad34c57803be2a),
    ("paragraph 513 +pictures", 0x5bad34c57803be2a),
    ("paragraph 5000", 0xb0cc49a302ed0964),
    ("paragraph 5000 +pictures", 0xb0cc49a302ed0964),
    ("styled long paragraph", 0x9f1746849e914190),
    ("styled long paragraph +pictures", 0x9f1746849e914190),
    ("words cut by markup", 0x21bd08aa13ec8d9e),
    ("words cut by markup +pictures", 0x21bd08aa13ec8d9e),
    ("long words", 0x21d6d527a9e41c87),
    ("long words +pictures", 0x21d6d527a9e41c87),
    ("long poem", 0x4072189508d60d8e),
    ("long poem +pictures", 0x4072189508d60d8e),
    ("empty lines", 0x06c381163f3538a2),
    ("empty lines +pictures", 0x06c381163f3538a2),
    ("empty blocks", 0x24f9e01fb80f180b),
    ("empty blocks +pictures", 0x24f9e01fb80f180b),
    ("nested paragraphs", 0x81e91f8b3cdaf597),
    ("nested paragraphs +pictures", 0x81e91f8b3cdaf597),
    ("references", 0x335d664c43ccbfb4),
    ("references +pictures", 0x335d664c43ccbfb4),
    ("cdata", 0x0c603cdab44e6922),
    ("cdata +pictures", 0x0c603cdab44e6922),
    ("pictures", 0x17d53cdfe0ff17ff),
    ("pictures +pictures", 0xec868bd3206178d5),
    ("pictures in a long paragraph", 0x13778ad82ae38821),
    ("pictures in a long paragraph +pictures", 0x16eb4f99419839ce),
    ("pictures between sections", 0x5bd8d0a90086ffae),
    ("pictures between sections +pictures", 0xb06d9973cab88a79),
    ("deep nesting", 0xa3a398fd66b88cae),
    ("deep nesting +pictures", 0xa3a398fd66b88cae),
    ("unclosed", 0x05cd91e1a704c960),
    ("unclosed +pictures", 0x05cd91e1a704c960),
    ("arabic", 0x5e56ff514cc1654d),
    ("arabic +pictures", 0x5e56ff514cc1654d),
    ("arabic after 512", 0xf93ebd4782d604c5),
    ("arabic after 512 +pictures", 0xf93ebd4782d604c5),
    ("nfd", 0x8ef8a5b7f891bddf),
    ("nfd +pictures", 0x8ef8a5b7f891bddf),
    ("crlf", 0xd238d9235caf81c2),
    ("crlf +pictures", 0xd238d9235caf81c2),
    ("truncated", 0xf0b1cbbda036a9a8),
    ("truncated +pictures", 0xf0b1cbbda036a9a8),
    ("broken markup", 0x0c395682a9485fc2),
    ("broken markup +pictures", 0x0c395682a9485fc2),
    ("bad attribute", 0xd34ac1d01e83a712),
    ("bad attribute +pictures", 0xd34ac1d01e83a712),
    ("no lang", 0xd4ef47a02831b992),
    ("no lang +pictures", 0xd4ef47a02831b992),
    ("cp1251", 0x71039c6e6930841e),
    ("cp1251 +pictures", 0x22405e7cf86c0915),
    ("random 0", 0x4b952573b0760521),
    ("random 0 +pictures", 0xd58a2667eade6294),
    ("random 1", 0x246c56487cc95f2a),
    ("random 1 +pictures", 0xf259123cb66a0d10),
    ("random 2", 0x7b8a0e7e5250cc8f),
    ("random 2 +pictures", 0x85db326bf6ae198e),
    ("random 3", 0x9960bbc6ca096dd0),
    ("random 3 +pictures", 0x31cfcff71e2ecad1),
    ("random 4", 0x250fa5dcaf380ee3),
    ("random 4 +pictures", 0xf343e9ebe271c52a),
    ("random 5", 0x76ec475948063cf1),
    ("random 5 +pictures", 0x146b65eca185d1d9),
    ("random 6", 0x4463ee68e2d93b4c),
    ("random 6 +pictures", 0xd8e54c236f8084a6),
    ("random 7", 0x619ce382a0f8d9f6),
    ("random 7 +pictures", 0x5bc020c947c9605a),
    ("random 8", 0xa926232c1fb9a63f),
    ("random 8 +pictures", 0x8b7edaaaa3baf8b9),
    ("random 9", 0x276633b9f91c2859),
    ("random 9 +pictures", 0x462b07cdaf0ee309),
    ("random 10", 0x456a73c374be0bbb),
    ("random 10 +pictures", 0x17fbaa99a2b4170f),
    ("random 11", 0xf617d0670b367cf9),
    ("random 11 +pictures", 0x9fab52fb2e8f8c7b),
    ("random 12", 0x9fbd856e426f57c8),
    ("random 12 +pictures", 0x301fdbbffd8a5f63),
    ("random 13", 0x68790de356470c57),
    ("random 13 +pictures", 0x7085c60de70e571a),
    ("random 14", 0xc675ceb89fa79dde),
    ("random 14 +pictures", 0x2324263076e6b897),
    ("random 15", 0x4281080a71c6f867),
    ("random 15 +pictures", 0x0e536a15212adc16),
    ("random 16", 0xa1f11e6fde196f4c),
    ("random 16 +pictures", 0x7c132310c3559c20),
    ("random 17", 0x5ecca3508e37a769),
    ("random 17 +pictures", 0xa1a60da2b92b5d00),
    ("random 18", 0x6dc2998d04ddf141),
    ("random 18 +pictures", 0xd99aed9340ff34ae),
    ("random 19", 0x1c81a57819f003f2),
    ("random 19 +pictures", 0x063c48ca3ca54a7d),
    ("random 20", 0x6553661b47e45eaf),
    ("random 20 +pictures", 0x4e818bc9279e37ef),
    ("random 21", 0xf8c4627f6304ec6b),
    ("random 21 +pictures", 0x1767492d7dea8e3d),
    ("random 22", 0x054735a3b31d753f),
    ("random 22 +pictures", 0x73f81521971b579a),
    ("random 23", 0x19073c99c91c9df9),
    ("random 23 +pictures", 0xecd17207dea53afb),
    ("random 24", 0xae99c2307de49f13),
    ("random 24 +pictures", 0xf2962dd6d06bbe03),
    ("random 25", 0x44337918ad6284fd),
    ("random 25 +pictures", 0x39247bf1f44dfc1d),
    ("random 26", 0xbf4ccf06874b9088),
    ("random 26 +pictures", 0x570ca993599167ea),
    ("random 27", 0xdb3c6f260c16fd84),
    ("random 27 +pictures", 0x447254b6deb57f69),
    ("random 28", 0xeb9acbc0d57faab8),
    ("random 28 +pictures", 0x640beb1232c2396b),
    ("random 29", 0x5f8d6911964ca8cd),
    ("random 29 +pictures", 0x1dec205d8c8715e7),
    ("random 30", 0xcfd7b5054c1b81cb),
    ("random 30 +pictures", 0xcbcf826d46284dae),
    ("random 31", 0xefb307ef85959b9e),
    ("random 31 +pictures", 0x11ea7d317e7dbece),
    ("random 32", 0x9d4193b5812f4932),
    ("random 32 +pictures", 0xa0e370c0379ca402),
    ("random 33", 0xec2fae8e66e8cbb9),
    ("random 33 +pictures", 0xe555e2fa5672d2a6),
    ("random 34", 0xc59c0beeafa3a8aa),
    ("random 34 +pictures", 0x58cad3d5669804a9),
    ("random 35", 0x4df7c01e9597211b),
    ("random 35 +pictures", 0x570393244527c37d),
    ("random 36", 0xb10e965855bab75e),
    ("random 36 +pictures", 0x8977103f860cc56f),
    ("random 37", 0x1457f38b206e1ab8),
    ("random 37 +pictures", 0x788b2e5bb27bf83c),
    ("random 38", 0x2a09dfc7f4e3100b),
    ("random 38 +pictures", 0x62fc99935eb1e9ce),
    ("random 39", 0x029180032948470e),
    ("random 39 +pictures", 0x47166b1b1de233c5),
    ("notes", 0x010c510568276cc5),
    ("notes +pictures", 0x010c510568276cc5),
    ("links", 0xa089009a3de933ba),
    ("links +pictures", 0xa089009a3de933ba),
    ("tables", 0x32279501f997e690),
    ("tables +pictures", 0x32279501f997e690),
    ("huge table", 0xc815bdc57a484880),
    ("huge table +pictures", 0xc815bdc57a484880),
    ("generated.fb2.zip:every-element.fb2", 0xce11eb0aa04d40e7),
    ("generated.fb2.zip:every-element.fb2 +pictures", 0xce11eb0aa04d40e7),
    ("generated.fb2.zip:pictures.fb2", 0x17d53cdfe0ff17ff),
    ("generated.fb2.zip:pictures.fb2 +pictures", 0xec868bd3206178d5),
    ("generated.fb2.zip:paragraph-5000.fb2", 0xb0cc49a302ed0964),
    ("generated.fb2.zip:paragraph-5000.fb2 +pictures", 0xb0cc49a302ed0964),
    ("generated.fb2.zip:cp1251.fb2", 0x71039c6e6930841e),
    ("generated.fb2.zip:cp1251.fb2 +pictures", 0x22405e7cf86c0915),
    ("generated.fb2.zip:truncated.fb2", 0xf0b1cbbda036a9a8),
    ("generated.fb2.zip:truncated.fb2 +pictures", 0xf0b1cbbda036a9a8),
];

/// The books whose events parser version 3 changed, and their digests now: those with `sup`
/// (`footnotes` and the books made of it), the generated ones with a style sheet of sizes, and
/// those with a word cut by markup, which goes on with `glue`.
const HTML_SIZES: &[(&str, u64)] = &[
    ("reference.epub", 0xe17ebb4d2fe6332d),
    ("reference.epub +pictures", 0xe17ebb4d2fe6332d),
    ("every element.html", 0x0d4c93592e68fad7),
    ("styled long paragraph.html", 0x13f7576f0e3fccde),
    ("styles without spaces.html", 0x0a574c527538f8df),
    ("footnotes.html", 0x42c36defddc9d46e),
    ("every element.epub", 0xacf41349b8b3494c),
    ("every element.epub +pictures", 0xacf41349b8b3494c),
    ("styled long paragraph.epub", 0xc30430edaa56d9be),
    ("styled long paragraph.epub +pictures", 0xc30430edaa56d9be),
    ("styles without spaces.epub", 0x924eefecdc57563f),
    ("styles without spaces.epub +pictures", 0x924eefecdc57563f),
    ("footnotes.epub", 0xb5f83f1393ec2c4e),
    ("footnotes.epub +pictures", 0xb5f83f1393ec2c4e),
    ("many.epub", 0xc93fab0417c04137),
    ("many.epub +pictures", 0x8ce3a77305694ac3),
    ("many without toc.epub", 0x84efb2998bff73b4),
    ("many without toc.epub +pictures", 0xa0295ac33ff9c816),
    ("too much css.epub", 0x932dc0d0688deb41),
    ("too much css.epub +pictures", 0x74780243ef5aba3f),
    ("random book 0.epub", 0xe9a2d931ea6feaf2),
    ("random book 0.epub +pictures", 0x812f1cf203df155e),
    ("random book 1.epub", 0x312ea9876f542ed9),
    ("random book 1.epub +pictures", 0x963c75b88fdc0da6),
    ("css.epub", 0x442c892b6a375b3c),
    ("css.epub +pictures", 0x442c892b6a375b3c),
    ("notes.epub", 0xf82af9d1b88665f2),
    ("notes.epub +pictures", 0xf82af9d1b88665f2),
    ("generated.html.zip:every-element.html", 0x0d4c93592e68fad7),
];

/// The books whose events parser version 5 changed, and their digests now: those with links
/// or ids (and headings, in Markdown).
/// The books whose events tables (parser version 6) change.
const HTML_TABLES: &[(&str, u64)] = &[
    ("every element.html", 0x3b42957b1cb81e6e),
    ("headings.html", 0xf29d54f1a98d614a),
    ("random 0.html", 0x0b945c11e5da9bf9),
    ("random 1.html", 0x2587be82250a0baf),
    ("random 2.html", 0x0595bf3b4af56a0b),
    ("random 4.html", 0xfa859a9aa8206da4),
    ("random 5.html", 0x850f0463180ed6fd),
    ("random 6.html", 0xd3fff54f8ada7edf),
    ("random 7.html", 0xec63c6efd16aa6f3),
    ("random 8.html", 0xc6952c191465c3bf),
    ("random 9.html", 0xa38bd65942d2c9ef),
    ("random 10.html", 0x14f4fc9a154bea2b),
    ("random 11.html", 0xd2dbd7974892f3ac),
    ("random 12.html", 0x4bc5764853d7fd20),
    ("random 13.html", 0xd39eb55e6e4fe3da),
    ("random 14.html", 0x37569cf6a902f41e),
    ("random 15.html", 0x18e4a10cf462b74a),
    ("random 16.html", 0x8216b8024a002f8f),
    ("random 17.html", 0xac475dce039d98bf),
    ("random 18.html", 0x5845501c94d3defb),
    ("random 19.html", 0xd00aa43cd3b20b01),
    ("random 20.html", 0x257a91dc6d10d3ad),
    ("random 21.html", 0x77a9766392352245),
    ("random 22.html", 0xadc74581e10c7a80),
    ("random 23.html", 0x5c99d7f86ef06322),
    ("random 25.html", 0x360da22739a74587),
    ("random 27.html", 0x059c5391b71ec804),
    ("random 28.html", 0xa1ffd8c33dadefa4),
    ("tables.html", 0x29810e0ecf562a8b),
    ("huge table.html", 0x10d44873a3ef071f),
    ("every element.epub", 0xd9226e9f1feff7f7),
    ("every element.epub +pictures", 0xd9226e9f1feff7f7),
    ("headings.epub", 0xd59604e34078a926),
    ("headings.epub +pictures", 0xd59604e34078a926),
    ("random 0.epub", 0xff1c281ef4b20f70),
    ("random 0.epub +pictures", 0xd9fef12eb4c141cb),
    ("random 1.epub", 0x47f5604eacf41efd),
    ("random 1.epub +pictures", 0x1ef4986a5238ce4a),
    ("random 2.epub", 0x0994b769eb2b06dc),
    ("random 2.epub +pictures", 0x978e8905e97a46a4),
    ("random 4.epub", 0x81f63a69bc479d81),
    ("random 4.epub +pictures", 0x614538fe1d29cf0f),
    ("random 5.epub", 0x7e46d76028fff359),
    ("random 5.epub +pictures", 0xdf0c8c38fefa8441),
    ("random 6.epub", 0x919a8a63598bfbd3),
    ("random 6.epub +pictures", 0xa3e0d46a36763440),
    ("random 7.epub", 0x2ac4f59ea6bd2cd3),
    ("random 7.epub +pictures", 0x29ea57b2485722ee),
    ("random 8.epub", 0x278abb61ad072ee4),
    ("random 8.epub +pictures", 0x9e0465bbf61d3c5f),
    ("random 9.epub", 0x5266b56c753595ce),
    ("random 9.epub +pictures", 0x26e55dbd6f6b9736),
    ("random 10.epub", 0x02245d76183aedfe),
    ("random 10.epub +pictures", 0xfab62bc6a6a61621),
    ("random 11.epub", 0xc4bcd85ec4d4b5cc),
    ("random 11.epub +pictures", 0xdbc2d2ac2d420ba3),
    ("random 12.epub", 0x989ed0b364cb4877),
    ("random 12.epub +pictures", 0x24b32892771379f7),
    ("random 13.epub", 0xf74ec0025d383636),
    ("random 13.epub +pictures", 0x579ac790c5b6159f),
    ("random 14.epub", 0xcffd40cc3162ad90),
    ("random 14.epub +pictures", 0x796c91407f807974),
    ("random 15.epub", 0x363f527b1c905bec),
    ("random 15.epub +pictures", 0x202bc8ac843ce6f5),
    ("random 16.epub", 0xa0e12d8066a8c66f),
    ("random 16.epub +pictures", 0x4a36a279b286a26a),
    ("random 17.epub", 0x42925dbb7fa040bf),
    ("random 17.epub +pictures", 0x34a7326d5e49241c),
    ("random 18.epub", 0x4f2082f2ce359520),
    ("random 18.epub +pictures", 0x5adc397d0daecfa0),
    ("random 19.epub", 0xf7afbe290ded3f2d),
    ("random 19.epub +pictures", 0x772d3aa7f217adf0),
    ("random 20.epub", 0x1f2013df3790fd4d),
    ("random 20.epub +pictures", 0x09d22386980ee43a),
    ("random 21.epub", 0x25d709d76cbe9ce0),
    ("random 21.epub +pictures", 0xf0df06c50a5357d3),
    ("random 22.epub", 0xacf007f96e8a10a0),
    ("random 22.epub +pictures", 0xe4dc2fb086e2df50),
    ("random 23.epub", 0x1038e1108df9bb49),
    ("random 23.epub +pictures", 0xd2d232486c62055d),
    ("random 25.epub", 0xd32b87a71fc13b67),
    ("random 25.epub +pictures", 0x92840e2747d771bd),
    ("random 27.epub", 0xe0527046b3a7557e),
    ("random 27.epub +pictures", 0xe9d99dc0fb6ead9d),
    ("random 28.epub", 0xedfc6a825616c0c4),
    ("random 28.epub +pictures", 0x607d69090341a4ce),
    ("tables.epub", 0x2cba00be0aec5287),
    ("tables.epub +pictures", 0x2cba00be0aec5287),
    ("huge table.epub", 0xab67c6b3190eafbf),
    ("huge table.epub +pictures", 0xab67c6b3190eafbf),
    ("many.epub", 0x5e4b53fad293efdd),
    ("many.epub +pictures", 0xb553e2670e6a77cd),
    ("many without toc.epub", 0xef6e9bf4848cca94),
    ("many without toc.epub +pictures", 0xdd23471670ec6d72),
    ("too much css.epub", 0xefb043b6ca2210e7),
    ("too much css.epub +pictures", 0xcc55211717295949),
    ("random book 0.epub", 0xbee22443a2985cf5),
    ("random book 0.epub +pictures", 0x46c4bf5c9307d09e),
    ("random book 1.epub", 0xc47edce14ee3a47d),
    ("random book 1.epub +pictures", 0xe275670ce5cf286c),
    ("random book 2.epub", 0x2b761f659c650c92),
    ("random book 2.epub +pictures", 0x1dda6c5865d91706),
    ("random book 3.epub", 0x2d46c2fb57564532),
    ("random book 3.epub +pictures", 0x513ee62f5cec0aaf),
    ("random book 4.epub", 0x28c1fedd161344db),
    ("random book 4.epub +pictures", 0xf729c320f92e382e),
    ("random book 5.epub", 0x0ab8b9c7dedf95bc),
    ("random book 5.epub +pictures", 0x2a5803118aa58bec),
    ("table notes.epub", 0x6dfb2058fc7521f7),
    ("table notes.epub +pictures", 0x6dfb2058fc7521f7),
    ("generated.html.zip:every-element.html", 0x3b42957b1cb81e6e),
];

const HTML_LINKS: &[(&str, u64)] = &[
    ("images.epub", 0x1995fc20ec10b746),
    ("images.epub +pictures", 0x098abc6bfce8c4d2),
    ("hostile/spine-self.epub", 0xd3771ce201f62e07),
    ("hostile/spine-self.epub +pictures", 0xd3771ce201f62e07),
    ("every element.html", 0x0288c7f58893df89),
    ("pictures.html", 0x1fb7d3e4e2a8edd8),
    ("footnotes.html", 0x9958aaadbdc70bd3),
    ("random 0.html", 0x9c4e28361d48658c),
    ("random 1.html", 0x3d05198e49bd120e),
    ("random 2.html", 0x8c9bb477231fa769),
    ("random 3.html", 0x8e607a1ca6c64797),
    ("random 4.html", 0xa3536d3e31607e6d),
    ("random 5.html", 0x0d1be893538f9c66),
    ("random 6.html", 0x4e9b783fa1716193),
    ("random 7.html", 0x4916813ce7f99308),
    ("random 8.html", 0x293f49c2f3c5937f),
    ("random 9.html", 0xdca1fb2429608839),
    ("random 10.html", 0x8e8a2255aa0edb5d),
    ("random 11.html", 0x64601672751ad50e),
    ("random 12.html", 0xa83f359d952be667),
    ("random 13.html", 0x528441b27f4cde08),
    ("random 14.html", 0xa652704a6d72e11c),
    ("random 15.html", 0x72d4cd9b603f6ed3),
    ("random 16.html", 0x35de566a3782fc50),
    ("random 17.html", 0x850362f4b03175ec),
    ("random 18.html", 0xf57c52f35ecb1dc4),
    ("random 19.html", 0x8e43ec6d31717357),
    ("random 20.html", 0x6173506ad97624ae),
    ("random 21.html", 0x32ee4ef324fb36bf),
    ("random 22.html", 0x553434142d7f9fb1),
    ("random 23.html", 0x1e977da3a2ab8193),
    ("random 25.html", 0x5af68ead6d28569b),
    ("random 26.html", 0x8bc6bee22ef13ca5),
    ("random 27.html", 0x04e66d77ecca527c),
    ("random 28.html", 0x116fbeaf54f95035),
    ("every element.epub", 0xcd24276b3c39c0b8),
    ("every element.epub +pictures", 0xcd24276b3c39c0b8),
    ("pictures.epub", 0xd100ea78caba8496),
    ("pictures.epub +pictures", 0x75ad16b1dc6f33b6),
    ("footnotes.epub", 0xa52f43e61c88b5f3),
    ("footnotes.epub +pictures", 0xa52f43e61c88b5f3),
    ("random 0.epub", 0x65c28e8b22394caf),
    ("random 0.epub +pictures", 0x1d5d141baf14f22d),
    ("random 1.epub", 0x07b9182bc6f3009c),
    ("random 1.epub +pictures", 0x42743671af462e01),
    ("random 2.epub", 0xe95ed19cf42a2a98),
    ("random 2.epub +pictures", 0xebeca1041ee1bae2),
    ("random 3.epub", 0x5ea3a698d0f6da37),
    ("random 3.epub +pictures", 0xe2218158a33697fa),
    ("random 4.epub", 0x1774040fa7bc72ea),
    ("random 4.epub +pictures", 0xb6ba56a64bfcbefc),
    ("random 5.epub", 0xa89784041a7acc54),
    ("random 5.epub +pictures", 0xaa8aee144d0183f8),
    ("random 6.epub", 0xa44452c7dd573a37),
    ("random 6.epub +pictures", 0xd8038f58171e4c94),
    ("random 7.epub", 0x59b1da2d57e3f528),
    ("random 7.epub +pictures", 0x80c6bf184e6da929),
    ("random 8.epub", 0x9705a78ae912a824),
    ("random 8.epub +pictures", 0x8795282e41257267),
    ("random 9.epub", 0x23774a2fe3ec274e),
    ("random 9.epub +pictures", 0xb002ea1b96f44272),
    ("random 10.epub", 0x42cb8ba3a15c0d14),
    ("random 10.epub +pictures", 0x8414e8227b223cd4),
    ("random 11.epub", 0x4f7dbff154ce6c6e),
    ("random 11.epub +pictures", 0x43cac84bbe61ad2d),
    ("random 12.epub", 0x385b5a7c9da58bd8),
    ("random 12.epub +pictures", 0x1e4c4c3bf0d1005c),
    ("random 13.epub", 0x7761942857686bcc),
    ("random 13.epub +pictures", 0x165f0316481b10b7),
    ("random 14.epub", 0xaeabe2b245197c36),
    ("random 14.epub +pictures", 0xc4a4f39afff2c52e),
    ("random 15.epub", 0x86d5751b15b749e1),
    ("random 15.epub +pictures", 0x65fd21d3beda8d8a),
    ("random 16.epub", 0xe5530b050f6a99f0),
    ("random 16.epub +pictures", 0xc735a9922e30d86b),
    ("random 17.epub", 0xa9fbb34a5eff1b26),
    ("random 17.epub +pictures", 0xaf4e69008e508789),
    ("random 18.epub", 0x10df2e1996bd9bab),
    ("random 18.epub +pictures", 0x7d967dd3b8bbbf49),
    ("random 19.epub", 0x6ed1468e02b109e7),
    ("random 19.epub +pictures", 0xfcf0ac9263ad4b2e),
    ("random 20.epub", 0x31b09582cb07a80e),
    ("random 20.epub +pictures", 0x028b1ce62e039e31),
    ("random 21.epub", 0xb52241676ffd3858),
    ("random 21.epub +pictures", 0x7939d51dbf67f266),
    ("random 22.epub", 0x864fecb53e6b4111),
    ("random 22.epub +pictures", 0x00a6093840f0da43),
    ("random 23.epub", 0x442535ef980fdf9c),
    ("random 23.epub +pictures", 0x4e8eb837c72a4100),
    ("random 25.epub", 0x894f5c8b7ec426fb),
    ("random 25.epub +pictures", 0x6309e5b9bbd6a113),
    ("random 26.epub", 0x0bdd52d3067fce8f),
    ("random 26.epub +pictures", 0x155b8cc877f2c130),
    ("random 27.epub", 0x3a4e30388dc4d516),
    ("random 27.epub +pictures", 0x3fa977e113cf7de1),
    ("random 28.epub", 0x20716465ca60f9d5),
    ("random 28.epub +pictures", 0x9f7b801f636c5f3f),
    ("many.epub", 0x356d81d67bae6490),
    ("many.epub +pictures", 0xf6b90a990b62726a),
    ("many without toc.epub", 0x64a0f9492146b9ab),
    ("many without toc.epub +pictures", 0x4e5710bdc2c33143),
    ("too much css.epub", 0xbde2bbf219d8adb8),
    ("too much css.epub +pictures", 0x8bda7a51e1f88874),
    ("random book 0.epub", 0xafb6a5e8abecc4c0),
    ("random book 0.epub +pictures", 0x5182e153d5bc6596),
    ("random book 1.epub", 0x22ff190103cf4db3),
    ("random book 1.epub +pictures", 0xefa7a4976ed2d918),
    ("random book 2.epub", 0x8daa66eeb06f4156),
    ("random book 2.epub +pictures", 0xf0feb97ca98b45d2),
    ("random book 3.epub", 0x881ebc2d6d816303),
    ("random book 3.epub +pictures", 0x97c569c6e98c01ec),
    ("random book 4.epub", 0x88b9a708aa0d8b4d),
    ("random book 4.epub +pictures", 0x7f7e8d145195ccd8),
    ("random book 5.epub", 0x02319a6e7bf28f4a),
    ("random book 5.epub +pictures", 0x3f8907c14d67a704),
    ("css.epub", 0xf0e5ba16ed5d8a5d),
    ("css.epub +pictures", 0xf0e5ba16ed5d8a5d),
    ("notes.epub", 0xe6a7dd9168f91510),
    ("notes.epub +pictures", 0xe6a7dd9168f91510),
    ("links.epub", 0x3a99c28d9edf348f),
    ("links.epub +pictures", 0x3a99c28d9edf348f),
    ("generated.html.zip:every-element.html", 0x0288c7f58893df89),
    ("generated.html.zip:pictures.html", 0x1fb7d3e4e2a8edd8),
];

/// The books whose events parser version 4 changed, and their digests now: those with notes.
const HTML_NOTES: &[(&str, u64)] = &[
    ("footnotes.html", 0x2562a3454ecd1290),
    ("footnotes.epub", 0x8a93fc327426edf0),
    ("footnotes.epub +pictures", 0x8a93fc327426edf0),
    ("many.epub", 0xfebd6e183155f22a),
    ("many.epub +pictures", 0x76440784e56dc804),
    ("many without toc.epub", 0x6081e633e581b7f5),
    ("many without toc.epub +pictures", 0xc2947253a0084455),
    ("too much css.epub", 0x706c2fbed93bd832),
    ("too much css.epub +pictures", 0xaf36bc7ce464f9f6),
    ("random book 0.epub", 0xa0f2f8c040990763),
    ("random book 0.epub +pictures", 0xb344c93c45f12247),
    ("notes.epub", 0x721489ae97583613),
    ("notes.epub +pictures", 0x721489ae97583613),
    ("table notes.epub", 0x273c45d8e2c053ab),
    ("table notes.epub +pictures", 0x273c45d8e2c053ab),
];

/// The digests of parser version 2 ([`CssRules::VERSION_2`]).
const HTML: &[(&str, u64)] = &[
    ("images.epub", 0xb7885c19cb3a1ee1),
    ("images.epub +pictures", 0xd0be163228bb9749),
    ("reference.epub", 0x09b26dc752641108),
    ("reference.epub +pictures", 0x09b26dc752641108),
    ("reference.html", 0x91326905b7cb0dba),
    ("hostile/bomb.epub", 0xe00d6d5768ed9289),
    ("hostile/bomb.epub +pictures", 0xe00d6d5768ed9289),
    ("hostile/empty.epub", 0x48b06cbb24f1db9b),
    ("hostile/empty.epub +pictures", 0x48b06cbb24f1db9b),
    ("hostile/garbage.epub", 0x48b06cbb24f1db9b),
    ("hostile/garbage.epub +pictures", 0x48b06cbb24f1db9b),
    ("hostile/garbage.html", 0x87c4709557232d81),
    ("hostile/huge-css.epub", 0x5dbcd9d0b95078a2),
    ("hostile/huge-css.epub +pictures", 0x5dbcd9d0b95078a2),
    ("hostile/long-words.html.zip:long-words.html", 0x6ad38c094da5f3f6),
    ("hostile/many-rules.epub", 0x4623c68c54b69fe2),
    ("hostile/many-rules.epub +pictures", 0x4623c68c54b69fe2),
    ("hostile/nested-toc.epub", 0x9d1c26f848393623),
    ("hostile/nested-toc.epub +pictures", 0x9d1c26f848393623),
    ("hostile/nested.epub", 0x6a63805d3673b500),
    ("hostile/nested.epub +pictures", 0x6a63805d3673b500),
    ("hostile/nested.html.zip:nested.html", 0x682091e7f784d944),
    ("hostile/no-package.epub", 0x48b06cbb24f1db9b),
    ("hostile/no-package.epub +pictures", 0x48b06cbb24f1db9b),
    ("hostile/spine-loop.epub", 0x4f92b40904a2ad98),
    ("hostile/spine-loop.epub +pictures", 0x4f92b40904a2ad98),
    ("hostile/spine-self.epub", 0x9ce22ae8f035f72b),
    ("hostile/spine-self.epub +pictures", 0x9ce22ae8f035f72b),
    ("hostile/truncated-directory.epub", 0x48b06cbb24f1db9b),
    ("hostile/truncated-directory.epub +pictures", 0x48b06cbb24f1db9b),
    ("hostile/truncated.epub", 0x48b06cbb24f1db9b),
    ("hostile/truncated.epub +pictures", 0x48b06cbb24f1db9b),
    ("hostile/utf16.html", 0xac4eec823ee26b34),
    ("empty.html", 0x75719efa68fa2499),
    ("text outside paragraphs.html", 0x3520bd0d8b763de0),
    ("every element.html", 0x0406596a88360afd),
    ("insets.html", 0x208d86747a245aea),
    ("alignment.html", 0xc00f9a2087095792),
    ("paragraph 511.html", 0xd6beea85f0206d40),
    ("paragraph 512.html", 0x7d25c589ead19685),
    ("paragraph 513.html", 0x033ed5fc77d39457),
    ("paragraph 5000.html", 0xa273a7beb374d72a),
    ("styled long paragraph.html", 0xca5d3d694482a020),
    ("words cut by markup.html", 0x321f26d40292540d),
    ("text without spaces.html", 0x48505dd6a58230db),
    ("styles without spaces.html", 0x563e531d5ebf1d9e),
    ("long words.html", 0x8cd23180a4da615e),
    ("long pre.html", 0xbd90cd503d3d0242),
    ("long list.html", 0x79672c2771d197cc),
    ("empty blocks.html", 0xb006406a2e88cc9c),
    ("nested paragraphs.html", 0x74520d714bb49d94),
    ("headings.html", 0x3c7e57815f4e0074),
    ("many headings.html", 0xd061fa27bfa83121),
    ("references.html", 0xee5e923befddb48e),
    ("cdata.html", 0x0dd01b6ed88c9c8c),
    ("hidden.html", 0x4d04e47f524e5d23),
    ("pictures.html", 0x6739a0ea53652de8),
    ("pictures in a long paragraph.html", 0xcd14bfd0f95691f3),
    ("deep nesting.html", 0x2235c1d25e662a34),
    ("unclosed.html", 0xcba33f2cce143339),
    ("rtl.html", 0x0d337349d7d74007),
    ("rtl after 512.html", 0xea338a577f50dfc7),
    ("nfd.html", 0xa979dfecd90bb3b6),
    ("crlf.html", 0xaf95bede487bc7d8),
    ("bom.html", 0x46ec5d83c045efca),
    ("truncated.html", 0x40a42cebfda5e0e2),
    ("broken markup.html", 0xe07bc96ed4c8e436),
    ("bad attribute.html", 0x61705a86a4823ab1),
    ("html5.html", 0xb7c032323d20296e),
    ("footnotes.html", 0xe5fc883d523f37c9),
    ("random 0.html", 0x8bb301ebf166f444),
    ("random 1.html", 0x70f28d751cd353cb),
    ("random 2.html", 0x6dec733e4e2eca42),
    ("random 3.html", 0xf31f4a282030beb3),
    ("random 4.html", 0x24ec2969f612703b),
    ("random 5.html", 0x1d3f56618215c49c),
    ("random 6.html", 0x065449e5ed22756f),
    ("random 7.html", 0x03ffda22f1320eaf),
    ("random 8.html", 0x46a11d27e6adb5bf),
    ("random 9.html", 0x1e1b5e0bcc923149),
    ("random 10.html", 0x6ab73badf46ec7ce),
    ("random 11.html", 0xe08bfdf119c7d810),
    ("random 12.html", 0x7cfb84c6d672ad15),
    ("random 13.html", 0xd5854f077222cc48),
    ("random 14.html", 0x7e360e9cc6eb8702),
    ("random 15.html", 0x5044815c1825df98),
    ("random 16.html", 0x15c1c4f907b9403c),
    ("random 17.html", 0x17d50e32be33b627),
    ("random 18.html", 0xe69477bcacc47b43),
    ("random 19.html", 0x219457ad8cb31a22),
    ("random 20.html", 0x365a45dc5ddda11b),
    ("random 21.html", 0x06a57ca07bb5b00c),
    ("random 22.html", 0xa928b92bba0fdb92),
    ("random 23.html", 0xca8dfac8644e4c1c),
    ("random 24.html", 0x190d51e96f503c79),
    ("random 25.html", 0x06aec056cc961900),
    ("random 26.html", 0xecf57c7badab960b),
    ("random 27.html", 0xb2178a4807c5a354),
    ("random 28.html", 0xece6a06ff0ed857f),
    ("random 29.html", 0x270db3c91c61c4e5),
    ("tables.html", 0x9b6c0bedb4fdfe37),
    ("huge table.html", 0x176189fd0e870bbb),
    ("empty.epub", 0xb16f362431885e79),
    ("empty.epub +pictures", 0xb16f362431885e79),
    ("text outside paragraphs.epub", 0x0193e40a71115340),
    ("text outside paragraphs.epub +pictures", 0x0193e40a71115340),
    ("every element.epub", 0x6b0c39422b731d62),
    ("every element.epub +pictures", 0x6b0c39422b731d62),
    ("insets.epub", 0x37fc8999e0fb3dca),
    ("insets.epub +pictures", 0x37fc8999e0fb3dca),
    ("alignment.epub", 0x941f3f6c83401eac),
    ("alignment.epub +pictures", 0x941f3f6c83401eac),
    ("paragraph 511.epub", 0xf16e2ecd60758520),
    ("paragraph 511.epub +pictures", 0xf16e2ecd60758520),
    ("paragraph 512.epub", 0x75aece0523fcbea5),
    ("paragraph 512.epub +pictures", 0x75aece0523fcbea5),
    ("paragraph 513.epub", 0x04c0667edbcbbe37),
    ("paragraph 513.epub +pictures", 0x04c0667edbcbbe37),
    ("paragraph 5000.epub", 0x7a46bd1b1310b491),
    ("paragraph 5000.epub +pictures", 0x7a46bd1b1310b491),
    ("styled long paragraph.epub", 0xe79eb493893d0280),
    ("styled long paragraph.epub +pictures", 0xe79eb493893d0280),
    ("words cut by markup.epub", 0x80891ae18685146d),
    ("words cut by markup.epub +pictures", 0x80891ae18685146d),
    ("text without spaces.epub", 0xa80f267e57b7b53b),
    ("text without spaces.epub +pictures", 0xa80f267e57b7b53b),
    ("styles without spaces.epub", 0x10ff9d7f46f869fe),
    ("styles without spaces.epub +pictures", 0x10ff9d7f46f869fe),
    ("long words.epub", 0x53fec8edd5dfd13e),
    ("long words.epub +pictures", 0x53fec8edd5dfd13e),
    ("long pre.epub", 0xba58620d3d961662),
    ("long pre.epub +pictures", 0xba58620d3d961662),
    ("long list.epub", 0xe0b865ae85a51e2c),
    ("long list.epub +pictures", 0xe0b865ae85a51e2c),
    ("empty blocks.epub", 0xe198c32f0f1ecb7c),
    ("empty blocks.epub +pictures", 0xe198c32f0f1ecb7c),
    ("nested paragraphs.epub", 0xe1067664952690f4),
    ("nested paragraphs.epub +pictures", 0xe1067664952690f4),
    ("headings.epub", 0x87083c6831ce4d54),
    ("headings.epub +pictures", 0x87083c6831ce4d54),
    ("many headings.epub", 0xb3a08821654276e3),
    ("many headings.epub +pictures", 0xb3a08821654276e3),
    ("references.epub", 0x656cbf65148d11ee),
    ("references.epub +pictures", 0x656cbf65148d11ee),
    ("cdata.epub", 0x2f13b5dac24a6cec),
    ("cdata.epub +pictures", 0x2f13b5dac24a6cec),
    ("hidden.epub", 0xcc7208543e27d383),
    ("hidden.epub +pictures", 0xcc7208543e27d383),
    ("pictures.epub", 0x103231b83395baee),
    ("pictures.epub +pictures", 0xf36598ce79d92a7e),
    ("pictures in a long paragraph.epub", 0x39b06cbd67dbb493),
    ("pictures in a long paragraph.epub +pictures", 0x813b3a55ef0b32a0),
    ("deep nesting.epub", 0xb0591f0f253b4f14),
    ("deep nesting.epub +pictures", 0xb0591f0f253b4f14),
    ("unclosed.epub", 0x3c8aa35f247fcfd9),
    ("unclosed.epub +pictures", 0x3c8aa35f247fcfd9),
    ("rtl.epub", 0x219dbd648a61859d),
    ("rtl.epub +pictures", 0x219dbd648a61859d),
    ("rtl after 512.epub", 0xbe53d4839b6ec7a7),
    ("rtl after 512.epub +pictures", 0xbe53d4839b6ec7a7),
    ("nfd.epub", 0xa4800304065aa178),
    ("nfd.epub +pictures", 0xa4800304065aa178),
    ("crlf.epub", 0x8f742f1ad2448af8),
    ("crlf.epub +pictures", 0x8f742f1ad2448af8),
    ("bom.epub", 0xb0070b41f6fff6aa),
    ("bom.epub +pictures", 0xb0070b41f6fff6aa),
    ("truncated.epub", 0xa0b6e3af87e43902),
    ("truncated.epub +pictures", 0xa0b6e3af87e43902),
    ("broken markup.epub", 0x2293540c33085756),
    ("broken markup.epub +pictures", 0x2293540c33085756),
    ("bad attribute.epub", 0x20bdf4bec3bc9bd1),
    ("bad attribute.epub +pictures", 0x20bdf4bec3bc9bd1),
    ("html5.epub", 0x88291e4972f9aace),
    ("html5.epub +pictures", 0xe6e152c8c52b7731),
    ("footnotes.epub", 0x3d0f1746d36fb469),
    ("footnotes.epub +pictures", 0x3d0f1746d36fb469),
    ("random 0.epub", 0xeef16d28648ded07),
    ("random 0.epub +pictures", 0x82028343930695e9),
    ("random 1.epub", 0x9aadf7a7851a8557),
    ("random 1.epub +pictures", 0xf534df690fde5fde),
    ("random 2.epub", 0xebec72d0c0de6141),
    ("random 2.epub +pictures", 0x8f9404019abe7b4b),
    ("random 3.epub", 0xa635e3c76d7b4c53),
    ("random 3.epub +pictures", 0x6d74872ae068283a),
    ("random 4.epub", 0xed8507aae77aa7b4),
    ("random 4.epub +pictures", 0x2b697554adbbe8dc),
    ("random 5.epub", 0x67ccdd8be0ec5e92),
    ("random 5.epub +pictures", 0x6593024c7cf02230),
    ("random 6.epub", 0x4bf2e17e13e11e8b),
    ("random 6.epub +pictures", 0xb9d3fd0b95cef66c),
    ("random 7.epub", 0xfc819608b19d0b4f),
    ("random 7.epub +pictures", 0x8e8b19a96171956a),
    ("random 8.epub", 0x2fcf2499f37acf90),
    ("random 8.epub +pictures", 0xb0e520a7c21d3631),
    ("random 9.epub", 0xe4ccbc0ec468e9b8),
    ("random 9.epub +pictures", 0x1e21b6fb0665e784),
    ("random 10.epub", 0x455c9e2da4c51aaf),
    ("random 10.epub +pictures", 0x188e07533274f4df),
    ("random 11.epub", 0x799adaadb5d04ff0),
    ("random 11.epub +pictures", 0xd10bfe080cd33995),
    ("random 12.epub", 0xc05ddd776ca62a00),
    ("random 12.epub +pictures", 0x050e9b62dfe03456),
    ("random 13.epub", 0xe243ae147bf0927c),
    ("random 13.epub +pictures", 0x35cef4cf892edb41),
    ("random 14.epub", 0x15cbfe0ce152c4d0),
    ("random 14.epub +pictures", 0xc359e6e19c17cb6c),
    ("random 15.epub", 0xeb8d869cc4c67b52),
    ("random 15.epub +pictures", 0x63bb6b30dd6ef007),
    ("random 16.epub", 0x6ef04cacdd4bba5c),
    ("random 16.epub +pictures", 0x6f94cf3d0daaa285),
    ("random 17.epub", 0x8f5873a8279041ef),
    ("random 17.epub +pictures", 0x263cb763aaa6faf6),
    ("random 18.epub", 0xd40b94f460d4b070),
    ("random 18.epub +pictures", 0xaf52291b9de353d2),
    ("random 19.epub", 0xfbe6740cb1d389ae),
    ("random 19.epub +pictures", 0xae731c45b48a2a61),
    ("random 20.epub", 0x5942682285c2f8fb),
    ("random 20.epub +pictures", 0x589e31488e84bb0c),
    ("random 21.epub", 0xc068a1da09c1be2d),
    ("random 21.epub +pictures", 0xc102978224b89593),
    ("random 22.epub", 0xf3bd1457e2095ff2),
    ("random 22.epub +pictures", 0x295722a634536aaa),
    ("random 23.epub", 0xe61488e87d952ad7),
    ("random 23.epub +pictures", 0xee764a5b60df002b),
    ("random 24.epub", 0xf184958ee7473b47),
    ("random 24.epub +pictures", 0x37d0985f9d490805),
    ("random 25.epub", 0x41d90cb2e57ad0e0),
    ("random 25.epub +pictures", 0x8373ff86ae7a6a4c),
    ("random 26.epub", 0x3ae082d10c06da8d),
    ("random 26.epub +pictures", 0xda5e06e8458127ba),
    ("random 27.epub", 0xbed9ebe71adede5a),
    ("random 27.epub +pictures", 0xee5f6ee1aec042e1),
    ("random 28.epub", 0x2b86671ae2c7fb1f),
    ("random 28.epub +pictures", 0xb2a3051d49981275),
    ("random 29.epub", 0xdadde2cca25d6405),
    ("random 29.epub +pictures", 0xdadde2cca25d6405),
    ("tables.epub", 0x36ca62992f87bbfb),
    ("tables.epub +pictures", 0x36ca62992f87bbfb),
    ("huge table.epub", 0xfbbd1c4b9d51fedb),
    ("huge table.epub +pictures", 0xfbbd1c4b9d51fedb),
    ("many.epub", 0xa4a8ecfd99c82f3f),
    ("many.epub +pictures", 0x72e3d9e253010e3b),
    ("many without toc.epub", 0x84fabac3cd0fd3f2),
    ("many without toc.epub +pictures", 0xf20987f4a004803c),
    ("too much css.epub", 0x88cbb18b8f789753),
    ("too much css.epub +pictures", 0xf1017209c8508a91),
    ("random book 0.epub", 0xcffb9165818981bc),
    ("random book 0.epub +pictures", 0x963a97b9cafa5e08),
    ("random book 1.epub", 0xeb05048e9818d319),
    ("random book 1.epub +pictures", 0xd734b76928d1a376),
    ("random book 2.epub", 0xfba9575910829eb8),
    ("random book 2.epub +pictures", 0x08a6cf3ba22b8266),
    ("random book 3.epub", 0xa0e26e3d46b8dcf8),
    ("random book 3.epub +pictures", 0xf19838ab60cbf8a3),
    ("random book 4.epub", 0x0d46e5f7c94b21ad),
    ("random book 4.epub +pictures", 0x2247e86b516a04d4),
    ("random book 5.epub", 0x12923a9f0668b3e0),
    ("random book 5.epub +pictures", 0xbea5d5ff74dd55e4),
    ("css.epub", 0xa5116c4dd0b05a62),
    ("css.epub +pictures", 0xa5116c4dd0b05a62),
    ("notes.epub", 0xf1e758ff0042438a),
    ("notes.epub +pictures", 0xf1e758ff0042438a),
    ("links.epub", 0xb3c3191f14948d09),
    ("links.epub +pictures", 0xb3c3191f14948d09),
    ("table notes.epub", 0xb9afeb65f04a6bde),
    ("table notes.epub +pictures", 0xb9afeb65f04a6bde),
    ("generated.html.zip:every-element.html", 0x0406596a88360afd),
    ("generated.html.zip:pictures.html", 0x6739a0ea53652de8),
    ("generated.html.zip:paragraph-5000.html", 0xa273a7beb374d72a),
    ("generated.html.zip:truncated.html", 0x40a42cebfda5e0e2),
];
