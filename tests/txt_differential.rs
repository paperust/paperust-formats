//! The plain text pages of the paginator against those of `PlainTextParser`, the page filler of
//! paperust-layout it replaces: every text file of the test books (also inside archives) and a
//! set of generated texts, in several layouts and batch sizes. Each batch must give the same
//! pages, byte for byte in their debug form (every word, position, style and source index), the
//! same result, the same `has_more_content` and the same `progress`.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{READER_SMALL, reader_family};
use paperust_formats::{BookSource, ZipArchive};
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, PlainTextParser, RenderConfig};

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

/// Compares the parsers on one file; returns the pages compared and a digest of all batches.
fn compare(name: &str, path: &Path) -> (usize, u64) {
    let mut pages = 0;
    let mut all = String::new();
    for config in configs() {
        for schedule in SCHEDULES {
            let old = run(&mut PlainTextParser::new(path, config.clone()), schedule);
            let work = path.with_extension("work");
            let mut new_parser = paperust_formats::open(&BookSource::file(path), config.clone(), &work).unwrap();
            let new = run(new_parser.as_mut(), schedule);
            if old != new {
                let line = old.lines().zip(new.lines()).position(|(a, b)| a != b);
                panic!(
                    "{name} with {config:?}, {schedule:?}: differs at line {line:?}\n old: {:?}\n new: {:?}",
                    line.and_then(|line| old.lines().nth(line)),
                    line.and_then(|line| new.lines().nth(line))
                );
            }
            pages += old.lines().filter(|line| line.starts_with("Page")).count();
            all.push_str(&old);
        }
    }
    (pages, fnv(&all))
}

fn books() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/books"))
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-txt-differential-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The text files of the test books, with the `.txt` entries of their archives unpacked.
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
            } else if name.ends_with(".txt") {
                files.push((name, path));
            } else if let Some(archive) = name.ends_with(".zip").then(|| ZipArchive::open(&path).ok()).flatten() {
                for (index, entry) in archive.entries().iter().enumerate() {
                    if !entry.name.ends_with(".txt") || entry.uncompressed_size > 1 << 20 {
                        continue;
                    }
                    let mut bytes = Vec::new();
                    let Ok(mut reader) = archive.read(entry) else { continue };
                    if std::io::Read::read_to_end(&mut reader, &mut bytes).is_err() {
                        continue;
                    }
                    let unpacked = dir.join(format!("{}-{index}.txt", name.replace('/', "_")));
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

/// Texts that reach the corners of the page filling: paragraphs around the 512-word window, a
/// window that ends exactly at a blank line, the first Arabic word right after a window, CJK,
/// legacy encodings, long runs cut into words, white space of every kind, and random mixtures.
fn generated() -> Vec<(String, Vec<u8>)> {
    let words = |count: usize, word: &str| vec![word; count].join(" ");
    let mut texts: Vec<(String, Vec<u8>)> = vec![
        ("empty".into(), Vec::new()),
        ("blank".into(), b" \r\n\t\n\n  \n".to_vec()),
        ("one word".into(), b"word".to_vec()),
        ("window 1500".into(), words(1500, "lorem").into_bytes()),
        ("window 511".into(), format!("{}\n\nnext paragraph", words(511, "ipsum")).into_bytes()),
        ("window 512".into(), format!("{}\n\nnext paragraph", words(512, "ipsum")).into_bytes()),
        ("window 513".into(), format!("{}\n\nnext paragraph", words(513, "ipsum")).into_bytes()),
        ("window 1024 end".into(), words(1024, "dolor").into_bytes()),
        ("window 512 line".into(), format!("{}\nnext line\n\nlast", words(512, "sit")).into_bytes()),
        ("arabic after window".into(), format!("{} مرحبا بالعالم\n\nlatin after", words(512, "amet")).into_bytes()),
        ("arabic first".into(), "مرحبا بالعالم and more\n\nسلام second paragraph".as_bytes().to_vec()),
        ("cjk".into(), "日本語の文章です。これは長い段落です。".repeat(80).into_bytes()),
        ("cjk window".into(), format!("{} 日本語の文章です。{}", words(500, "a"), words(30, "b")).into_bytes()),
        ("crlf".into(), "Line one\r\nline two\r\n\r\nParagraph two\r\n".repeat(200).into_bytes()),
        ("long runs".into(), format!("{} {} end", "x".repeat(450), "ж".repeat(333)).into_bytes()),
        ("long run at the end".into(), "y".repeat(101).into_bytes()),
        ("bom only".into(), b"\xEF\xBB\xBF".to_vec()),
        ("broken utf-8".into(), b"caf\xC3 \xFF\xFE word \xE2\x82 end\n\n\xC3\xA9t\xC3\xA9".repeat(300)),
    ];
    // "Лорем ипсум долор сит амет" in Windows-1251 and KOI8-R, with a long run of letters.
    let cp1251: &[u8] = b"\xCB\xEE\xF0\xE5\xEC \xE8\xEF\xF1\xF3\xEC \xE4\xEE\xEB\xEE\xF0 \xF1\xE8\xF2 \xE0\xEC\xE5\xF2";
    let koi8: &[u8] = b"\xEC\xCF\xD2\xC5\xCD \xC9\xD0\xD3\xD5\xCD \xC4\xCF\xCC\xCF\xD2 \xD3\xC9\xD4 \xC1\xCD\xC5\xD4";
    for (name, sentence, letter) in [("cp1251", cp1251, 0xE6u8), ("koi8-r", koi8, 0xD6u8)] {
        let mut text = Vec::new();
        for paragraph in 0..120 {
            for _ in 0..paragraph % 9 + 1 {
                text.extend_from_slice(sentence);
                text.extend_from_slice(b". ");
            }
            if paragraph % 17 == 0 {
                text.extend(std::iter::repeat_n(letter, 130));
            }
            text.extend_from_slice(b"\n\n");
        }
        texts.push((name.into(), text));
    }
    texts.push(("windows-1252".into(), b"\x93Quoted\x94 \x96 dash \x85\n\n".repeat(200)));
    // Random mixtures of every kind of piece.
    let pieces: [&[u8]; 16] = [
        b"lorem",
        b"ipsum",
        b"consectetur-adipiscing",
        b"aspernatur",
        b".",
        b",",
        "\u{201D}".as_bytes(),
        " ".as_bytes(),
        b"\n",
        b"\n\n",
        b"\r\n",
        b"\t",
        "Привет".as_bytes(),
        "e\u{301}".as_bytes(),
        "日本".as_bytes(),
        "\u{00AD}".as_bytes(),
    ];
    let mut random = Lcg(0x5eed);
    for index in 0..24 {
        let mut text = Vec::new();
        let length = 200 + random.next(6000);
        while text.len() < length {
            match random.next(40) {
                0 => text.extend(std::iter::repeat_n(b'z', 90 + random.next(30))),
                1 => text.extend_from_slice("مرحبا".as_bytes()),
                2 => text.extend(std::iter::repeat_n(b' ', random.next(5))),
                _ => text.extend_from_slice(pieces[random.next(pieces.len())]),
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
fn text_pages_are_those_of_the_old_parser() {
    let dir = scratch();
    let mut files = sample_files(&dir);
    assert!(files.len() >= 9, "only {} text books found", files.len());
    for (name, bytes) in generated() {
        let path = dir.join(format!("{}.txt", name.replace(' ', "-")));
        std::fs::write(&path, bytes).unwrap();
        files.push((name, path));
    }
    let mut pages = 0;
    let mut digests = String::new();
    for (name, path) in files {
        let (count, digest) = compare(&name, &path);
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
