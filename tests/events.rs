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
    Event, EventSource, Image, ImageHandle, ImageSink, MAX_RUN_BYTES, Picture, PictureBytes, SourcePos,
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

#[test]
fn markdown_events_keep_their_digests() {
    let dir = scratch("md");
    let files = corpus::markdown(&testdata(), &dir);
    let digests = files_digests(&files, |path| Box::new(MarkdownSource::new(path)));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_digests(&digests, MARKDOWN);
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

#[test]
fn fb2_events_keep_their_digests() {
    let dir = scratch("fb2");
    let books = corpus::fb2(&testdata(), &dir);
    let digests = book_digests(
        &books,
        |_| true,
        |book, sink| {
            let source = match &book.entry {
                Some(entry) => Fb2Source::new_zip_entry(&book.path, entry.clone()),
                None => Fb2Source::new(&book.path),
            };
            Box::new(match sink {
                Some(sink) => source.with_images(sink),
                None => source,
            })
        },
    );
    std::fs::remove_dir_all(&dir).unwrap();
    assert_digests(&digests, FB2);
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

/// With the style sheets read as parser version 1 did, the events are those of version 1.
#[test]
fn html_and_epub_events_of_version_1_keep_their_digests() {
    assert_digests(&html_digests(CssRules::VERSION_1), HTML_VERSION_1);
}

#[test]
fn html_and_epub_events_keep_their_digests() {
    assert_digests(&html_digests(CssRules::CURRENT), HTML);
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
];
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
/// The digests of version 1 of the parser (`CssRules::VERSION_1`), unchanged since then.
const HTML_VERSION_1: &[(&str, u64)] = &[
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
    ("insets.html", 0xf03f37e5b50bd854),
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
    ("rtl.html", 0x50c05e938e24090f),
    ("rtl after 512.html", 0xea338a577f50dfc7),
    ("nfd.html", 0xa979dfecd90bb3b6),
    ("crlf.html", 0xaf95bede487bc7d8),
    ("bom.html", 0x46ec5d83c045efca),
    ("truncated.html", 0x40a42cebfda5e0e2),
    ("broken markup.html", 0xe07bc96ed4c8e436),
    ("bad attribute.html", 0x61705a86a4823ab1),
    ("html5.html", 0xb7c032323d20296e),
    ("footnotes.html", 0xe5fc883d523f37c9),
    ("random 0.html", 0xa47d5c05d9cfb38e),
    ("random 1.html", 0x70f28d751cd353cb),
    ("random 2.html", 0x6dec733e4e2eca42),
    ("random 3.html", 0xf31f4a282030beb3),
    ("random 4.html", 0x13e6dbb9510ffc13),
    ("random 5.html", 0xe21aa7190d96c28c),
    ("random 6.html", 0xbf9cbcefd49e681c),
    ("random 7.html", 0x7e63ab6082168497),
    ("random 8.html", 0x46a11d27e6adb5bf),
    ("random 9.html", 0x66bfe5054e489e94),
    ("random 10.html", 0xac417bccef01b76e),
    ("random 11.html", 0x3c868183b87f8821),
    ("random 12.html", 0xcebd044ff5e185fa),
    ("random 13.html", 0xd5854f077222cc48),
    ("random 14.html", 0x7e360e9cc6eb8702),
    ("random 15.html", 0x5044815c1825df98),
    ("random 16.html", 0x5bfa06e970062dc9),
    ("random 17.html", 0x4725b21af4019a4e),
    ("random 18.html", 0xfb451c69673257ea),
    ("random 19.html", 0x219457ad8cb31a22),
    ("random 20.html", 0x6d07455b0892ec96),
    ("random 21.html", 0x62d88c2bc74a8fd3),
    ("random 22.html", 0xa928b92bba0fdb92),
    ("random 23.html", 0xa1b9e72b8b26e84d),
    ("random 24.html", 0x190d51e96f503c79),
    ("random 25.html", 0x7baea10419d3c51b),
    ("random 26.html", 0xecf57c7badab960b),
    ("random 27.html", 0x3ef31d3ed5634ac3),
    ("random 28.html", 0xece6a06ff0ed857f),
    ("random 29.html", 0x270db3c91c61c4e5),
    ("empty.epub", 0xb16f362431885e79),
    ("empty.epub +pictures", 0xb16f362431885e79),
    ("text outside paragraphs.epub", 0x0193e40a71115340),
    ("text outside paragraphs.epub +pictures", 0x0193e40a71115340),
    ("every element.epub", 0x6b0c39422b731d62),
    ("every element.epub +pictures", 0x6b0c39422b731d62),
    ("insets.epub", 0xd6c6d0d890644bb4),
    ("insets.epub +pictures", 0xd6c6d0d890644bb4),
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
    ("rtl.epub", 0xdae90728607e0e41),
    ("rtl.epub +pictures", 0xdae90728607e0e41),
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
    ("random 0.epub", 0xf3982cc6bfabd749),
    ("random 0.epub +pictures", 0x7ccdc2f78aad7811),
    ("random 1.epub", 0x9aadf7a7851a8557),
    ("random 1.epub +pictures", 0xf534df690fde5fde),
    ("random 2.epub", 0xebec72d0c0de6141),
    ("random 2.epub +pictures", 0x8f9404019abe7b4b),
    ("random 3.epub", 0xa635e3c76d7b4c53),
    ("random 3.epub +pictures", 0x6d74872ae068283a),
    ("random 4.epub", 0x425a78e9d6b483f6),
    ("random 4.epub +pictures", 0x9747bb6a353e64fe),
    ("random 5.epub", 0x7b2ec802f8551494),
    ("random 5.epub +pictures", 0x12a8f5c388dd3dae),
    ("random 6.epub", 0xbfb6273e9f944c14),
    ("random 6.epub +pictures", 0x53d3c0d27b814e8f),
    ("random 7.epub", 0xc4a0d22229d05bb7),
    ("random 7.epub +pictures", 0x14e5b9933a66570c),
    ("random 8.epub", 0x2fcf2499f37acf90),
    ("random 8.epub +pictures", 0xb0e520a7c21d3631),
    ("random 9.epub", 0x4fe4116c6eab3685),
    ("random 9.epub +pictures", 0xf4a00ec95928caf9),
    ("random 10.epub", 0x86c8f395e747671f),
    ("random 10.epub +pictures", 0x45a1339fbd14dc55),
    ("random 11.epub", 0x65fddfa316cae801),
    ("random 11.epub +pictures", 0xe5716dcda12b29e0),
    ("random 12.epub", 0xcf4be4fef4bf7731),
    ("random 12.epub +pictures", 0x76408d2ce0840373),
    ("random 13.epub", 0xe243ae147bf0927c),
    ("random 13.epub +pictures", 0x35cef4cf892edb41),
    ("random 14.epub", 0x15cbfe0ce152c4d0),
    ("random 14.epub +pictures", 0xc359e6e19c17cb6c),
    ("random 15.epub", 0xeb8d869cc4c67b52),
    ("random 15.epub +pictures", 0x63bb6b30dd6ef007),
    ("random 16.epub", 0x45638b9c4fd4cfe9),
    ("random 16.epub +pictures", 0xf140f13123887d72),
    ("random 17.epub", 0xbae256e4f31213a0),
    ("random 17.epub +pictures", 0xed28978aeaa130e7),
    ("random 18.epub", 0xfb929081b5b7dc6f),
    ("random 18.epub +pictures", 0xcccf99b69d091f55),
    ("random 19.epub", 0xfbe6740cb1d389ae),
    ("random 19.epub +pictures", 0xae731c45b48a2a61),
    ("random 20.epub", 0x42394df3e52da3f6),
    ("random 20.epub +pictures", 0x55e05c7d77d9dfb1),
    ("random 21.epub", 0x1a9a4e8d43dcd0bc),
    ("random 21.epub +pictures", 0xa6abec7d93c34e4a),
    ("random 22.epub", 0xf3bd1457e2095ff2),
    ("random 22.epub +pictures", 0x295722a634536aaa),
    ("random 23.epub", 0x7e28d1cc291c9e24),
    ("random 23.epub +pictures", 0xd3c45f6bd7d9aeb4),
    ("random 24.epub", 0xf184958ee7473b47),
    ("random 24.epub +pictures", 0x37d0985f9d490805),
    ("random 25.epub", 0xbc008dcb01475dfb),
    ("random 25.epub +pictures", 0x8ceb7268d5c5d139),
    ("random 26.epub", 0x3ae082d10c06da8d),
    ("random 26.epub +pictures", 0xda5e06e8458127ba),
    ("random 27.epub", 0xcc6009e61eb8f1f5),
    ("random 27.epub +pictures", 0xd736cfd5f1981b85),
    ("random 28.epub", 0x2b86671ae2c7fb1f),
    ("random 28.epub +pictures", 0xb2a3051d49981275),
    ("random 29.epub", 0xdadde2cca25d6405),
    ("random 29.epub +pictures", 0xdadde2cca25d6405),
    ("many.epub", 0x781d37b9fac5b986),
    ("many.epub +pictures", 0xecde278fb3894478),
    ("many without toc.epub", 0xdb2be862b4e97e2d),
    ("many without toc.epub +pictures", 0x4bf263535e518611),
    ("too much css.epub", 0x88cbb18b8f789753),
    ("too much css.epub +pictures", 0xf1017209c8508a91),
    ("random book 0.epub", 0xe4b6139291a0d69c),
    ("random book 0.epub +pictures", 0xd09faa9811ac04cc),
    ("random book 1.epub", 0x8789ad4c802fafff),
    ("random book 1.epub +pictures", 0x87963a6ff751b03e),
    ("random book 2.epub", 0xbbd3e36cfaea7706),
    ("random book 2.epub +pictures", 0x111b3a66c3e22dae),
    ("random book 3.epub", 0x0a9b293dc9675d91),
    ("random book 3.epub +pictures", 0x7a4b4232b9a4844c),
    ("random book 4.epub", 0xe9db82442480e18e),
    ("random book 4.epub +pictures", 0x6d2ddb71552e9591),
    ("random book 5.epub", 0xb0cca85b5197d0d0),
    ("random book 5.epub +pictures", 0x00ac97df592bfff0),
    ("css.epub", 0x9a6f21787f032669),
    ("css.epub +pictures", 0x9a6f21787f032669),
    ("generated.html.zip:every-element.html", 0x0406596a88360afd),
    ("generated.html.zip:pictures.html", 0x6739a0ea53652de8),
    ("generated.html.zip:paragraph-5000.html", 0xa273a7beb374d72a),
    ("generated.html.zip:truncated.html", 0x40a42cebfda5e0e2),
];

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
    ("rtl.html", 0x50c05e938e24090f),
    ("rtl after 512.html", 0xea338a577f50dfc7),
    ("nfd.html", 0xa979dfecd90bb3b6),
    ("crlf.html", 0xaf95bede487bc7d8),
    ("bom.html", 0x46ec5d83c045efca),
    ("truncated.html", 0x40a42cebfda5e0e2),
    ("broken markup.html", 0xe07bc96ed4c8e436),
    ("bad attribute.html", 0x61705a86a4823ab1),
    ("html5.html", 0xb7c032323d20296e),
    ("footnotes.html", 0xe5fc883d523f37c9),
    ("random 0.html", 0xa47d5c05d9cfb38e),
    ("random 1.html", 0x70f28d751cd353cb),
    ("random 2.html", 0x6dec733e4e2eca42),
    ("random 3.html", 0xf31f4a282030beb3),
    ("random 4.html", 0x13e6dbb9510ffc13),
    ("random 5.html", 0xe21aa7190d96c28c),
    ("random 6.html", 0xbf9cbcefd49e681c),
    ("random 7.html", 0x7e63ab6082168497),
    ("random 8.html", 0x46a11d27e6adb5bf),
    ("random 9.html", 0x66bfe5054e489e94),
    ("random 10.html", 0xac417bccef01b76e),
    ("random 11.html", 0x3c868183b87f8821),
    ("random 12.html", 0xcebd044ff5e185fa),
    ("random 13.html", 0xd5854f077222cc48),
    ("random 14.html", 0x7e360e9cc6eb8702),
    ("random 15.html", 0x5044815c1825df98),
    ("random 16.html", 0x5bfa06e970062dc9),
    ("random 17.html", 0x4725b21af4019a4e),
    ("random 18.html", 0xfb451c69673257ea),
    ("random 19.html", 0x219457ad8cb31a22),
    ("random 20.html", 0x6d07455b0892ec96),
    ("random 21.html", 0x62d88c2bc74a8fd3),
    ("random 22.html", 0xa928b92bba0fdb92),
    ("random 23.html", 0xa1b9e72b8b26e84d),
    ("random 24.html", 0x190d51e96f503c79),
    ("random 25.html", 0x7baea10419d3c51b),
    ("random 26.html", 0xecf57c7badab960b),
    ("random 27.html", 0x3ef31d3ed5634ac3),
    ("random 28.html", 0xece6a06ff0ed857f),
    ("random 29.html", 0x270db3c91c61c4e5),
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
    ("rtl.epub", 0xdae90728607e0e41),
    ("rtl.epub +pictures", 0xdae90728607e0e41),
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
    ("random 0.epub", 0xf3982cc6bfabd749),
    ("random 0.epub +pictures", 0x7ccdc2f78aad7811),
    ("random 1.epub", 0x9aadf7a7851a8557),
    ("random 1.epub +pictures", 0xf534df690fde5fde),
    ("random 2.epub", 0xebec72d0c0de6141),
    ("random 2.epub +pictures", 0x8f9404019abe7b4b),
    ("random 3.epub", 0xa635e3c76d7b4c53),
    ("random 3.epub +pictures", 0x6d74872ae068283a),
    ("random 4.epub", 0x425a78e9d6b483f6),
    ("random 4.epub +pictures", 0x9747bb6a353e64fe),
    ("random 5.epub", 0x7b2ec802f8551494),
    ("random 5.epub +pictures", 0x12a8f5c388dd3dae),
    ("random 6.epub", 0xbfb6273e9f944c14),
    ("random 6.epub +pictures", 0x53d3c0d27b814e8f),
    ("random 7.epub", 0xc4a0d22229d05bb7),
    ("random 7.epub +pictures", 0x14e5b9933a66570c),
    ("random 8.epub", 0x2fcf2499f37acf90),
    ("random 8.epub +pictures", 0xb0e520a7c21d3631),
    ("random 9.epub", 0x4fe4116c6eab3685),
    ("random 9.epub +pictures", 0xf4a00ec95928caf9),
    ("random 10.epub", 0x86c8f395e747671f),
    ("random 10.epub +pictures", 0x45a1339fbd14dc55),
    ("random 11.epub", 0x65fddfa316cae801),
    ("random 11.epub +pictures", 0xe5716dcda12b29e0),
    ("random 12.epub", 0xcf4be4fef4bf7731),
    ("random 12.epub +pictures", 0x76408d2ce0840373),
    ("random 13.epub", 0xe243ae147bf0927c),
    ("random 13.epub +pictures", 0x35cef4cf892edb41),
    ("random 14.epub", 0x15cbfe0ce152c4d0),
    ("random 14.epub +pictures", 0xc359e6e19c17cb6c),
    ("random 15.epub", 0xeb8d869cc4c67b52),
    ("random 15.epub +pictures", 0x63bb6b30dd6ef007),
    ("random 16.epub", 0x45638b9c4fd4cfe9),
    ("random 16.epub +pictures", 0xf140f13123887d72),
    ("random 17.epub", 0xbae256e4f31213a0),
    ("random 17.epub +pictures", 0xed28978aeaa130e7),
    ("random 18.epub", 0xfb929081b5b7dc6f),
    ("random 18.epub +pictures", 0xcccf99b69d091f55),
    ("random 19.epub", 0xfbe6740cb1d389ae),
    ("random 19.epub +pictures", 0xae731c45b48a2a61),
    ("random 20.epub", 0x42394df3e52da3f6),
    ("random 20.epub +pictures", 0x55e05c7d77d9dfb1),
    ("random 21.epub", 0x1a9a4e8d43dcd0bc),
    ("random 21.epub +pictures", 0xa6abec7d93c34e4a),
    ("random 22.epub", 0xf3bd1457e2095ff2),
    ("random 22.epub +pictures", 0x295722a634536aaa),
    ("random 23.epub", 0x7e28d1cc291c9e24),
    ("random 23.epub +pictures", 0xd3c45f6bd7d9aeb4),
    ("random 24.epub", 0xf184958ee7473b47),
    ("random 24.epub +pictures", 0x37d0985f9d490805),
    ("random 25.epub", 0xbc008dcb01475dfb),
    ("random 25.epub +pictures", 0x8ceb7268d5c5d139),
    ("random 26.epub", 0x3ae082d10c06da8d),
    ("random 26.epub +pictures", 0xda5e06e8458127ba),
    ("random 27.epub", 0xcc6009e61eb8f1f5),
    ("random 27.epub +pictures", 0xd736cfd5f1981b85),
    ("random 28.epub", 0x2b86671ae2c7fb1f),
    ("random 28.epub +pictures", 0xb2a3051d49981275),
    ("random 29.epub", 0xdadde2cca25d6405),
    ("random 29.epub +pictures", 0xdadde2cca25d6405),
    ("many.epub", 0x713a86812f02d00c),
    ("many.epub +pictures", 0xb813908de0d52408),
    ("many without toc.epub", 0x13ba2c5a33b2f62b),
    ("many without toc.epub +pictures", 0xca7e24c27b9e3b09),
    ("too much css.epub", 0x88cbb18b8f789753),
    ("too much css.epub +pictures", 0xf1017209c8508a91),
    ("random book 0.epub", 0x5300a999f6ba4e60),
    ("random book 0.epub +pictures", 0xa9c4c79e485589e2),
    ("random book 1.epub", 0xd4c8cf8fca1f1315),
    ("random book 1.epub +pictures", 0xefadfea7c7015b38),
    ("random book 2.epub", 0xfba9575910829eb8),
    ("random book 2.epub +pictures", 0x08a6cf3ba22b8266),
    ("random book 3.epub", 0xeeeeb03e011fec65),
    ("random book 3.epub +pictures", 0x9b3d580682e60f44),
    ("random book 4.epub", 0xc8d0caf3f866fa9a),
    ("random book 4.epub +pictures", 0x5c66b83f8637e7c5),
    ("random book 5.epub", 0x1f661cdf2aeba6bc),
    ("random book 5.epub +pictures", 0x61ea6d0960be37aa),
    ("css.epub", 0xc980cb095499ca1c),
    ("css.epub +pictures", 0xc980cb095499ca1c),
    ("generated.html.zip:every-element.html", 0x0406596a88360afd),
    ("generated.html.zip:pictures.html", 0x6739a0ea53652de8),
    ("generated.html.zip:paragraph-5000.html", 0xa273a7beb374d72a),
    ("generated.html.zip:truncated.html", 0x40a42cebfda5e0e2),
];
