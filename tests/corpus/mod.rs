// The books of the tests: the test books of `testdata/books` (with the books inside their
// archives) and the generated books that reach the corners of each format, written to a scratch
// folder. The event tests of this repository read them, and so do the page tests of paperust-app,
// which include this file through `PAPERUST_FORMATS_DIR`, so that the events and the pages of a
// format are checked on the same books. Plain `//` comments: an included file has no inner
// documentation.
//
// Changing a book here, or adding one, changes the event digests of this repository and the page
// digests of paperust-app (`crates/paperust-app/tests`) alike: update both tables together.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use paperust_formats::ZipArchive;

/// A book of the tests: a file, or an entry of an archive; an EPUB book or a book of its format.
pub struct Book {
    pub name: String,
    pub path: PathBuf,
    pub entry: Option<String>,
    pub epub: bool,
}

impl Book {
    pub fn source(&self) -> paperust_formats::BookSource {
        match &self.entry {
            Some(entry) => paperust_formats::BookSource::zip_entry(&self.path, entry.clone()),
            None => paperust_formats::BookSource::file(&self.path),
        }
    }
}

/// A small deterministic generator.
pub struct Lcg(pub u64);

impl Lcg {
    pub fn next(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % below
    }
}

/// CRC-32 of the zip format.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// A zip archive of the files, stored without compression.
pub fn zip_stored(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in files {
        let (crc, size, offset) = (crc32(data), data.len() as u32, out.len() as u32);
        let header = |signature: u32, out: &mut Vec<u8>, central: bool| {
            out.extend(signature.to_le_bytes());
            if central {
                out.extend(20u16.to_le_bytes());
            }
            out.extend([20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend(crc.to_le_bytes());
            out.extend(size.to_le_bytes());
            out.extend(size.to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            if central {
                // Comment length, disk, internal and external attributes.
                out.extend([0u8; 10]);
                out.extend(offset.to_le_bytes());
            }
            out.extend(name.as_bytes());
        };
        header(0x0403_4b50, &mut out, false);
        out.extend(*data);
        header(0x0201_4b50, &mut directory, true);
    }
    let directory_at = out.len() as u32;
    let directory_size = directory.len() as u32;
    out.extend(directory);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0, 0, 0, 0]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend(directory_size.to_le_bytes());
    out.extend(directory_at.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

pub fn base64(data: &[u8]) -> String {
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
pub fn png(width: u32, height: u32) -> Vec<u8> {
    let chunk = |kind: &[u8], data: &[u8], out: &mut Vec<u8>| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc32(&body).to_be_bytes());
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

/// The text files of the test books in `testdata` (the `.txt` entries of their archives unpacked
/// into `dir`), then the generated texts, written to `dir`.
pub fn txt(testdata: &Path, dir: &Path) -> Vec<(String, PathBuf)> {
    let mut files = txt_files(&testdata.join("books"), dir);
    for (name, bytes) in txt_generated() {
        let path = dir.join(format!("{}.txt", name.replace(' ', "-")));
        std::fs::write(&path, bytes).unwrap();
        files.push((name, path));
    }
    files
}

/// The text files of the test books, with the `.txt` entries of their archives unpacked.
fn txt_files(books: &Path, dir: &Path) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    let mut pending = vec![books.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        for path in entries {
            let name = path.strip_prefix(books).unwrap().display().to_string();
            if path.is_dir() {
                pending.push(path);
            } else if name.ends_with(".txt") {
                files.push((name, path));
            } else if let Some(archive) = name.ends_with(".zip").then(|| ZipArchive::open(&path).ok()).flatten() {
                for (index, entry) in archive.entries().map_while(Result::ok).enumerate() {
                    if !entry.name.ends_with(".txt") || entry.uncompressed_size > 1 << 20 {
                        continue;
                    }
                    let mut bytes = Vec::new();
                    let Ok(mut reader) = archive.read(&entry) else { continue };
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

/// Texts that reach the corners of the page filling: paragraphs around the 512-word window, a
/// window that ends exactly at a blank line, the first Arabic word right after a window, CJK,
/// legacy encodings, long runs cut into words, white space of every kind, and random mixtures.
fn txt_generated() -> Vec<(String, Vec<u8>)> {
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

/// The Markdown files of the test books in `testdata` (the Markdown entries of their archives
/// unpacked into `dir`), then the generated texts, written to `dir`.
pub fn markdown(testdata: &Path, dir: &Path) -> Vec<(String, PathBuf)> {
    let mut files = markdown_files(&testdata.join("books"), dir);
    for (name, bytes) in markdown_generated() {
        let path = dir.join(format!("{}.md", name.replace(' ', "-")));
        std::fs::write(&path, bytes).unwrap();
        files.push((name, path));
    }
    files
}

fn is_markdown(name: &str) -> bool {
    let name = name.to_lowercase();
    name.ends_with(".md") || name.ends_with(".markdown")
}

/// The Markdown files of the test books, with the Markdown entries of their archives unpacked.
fn markdown_files(books: &Path, dir: &Path) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    let mut pending = vec![books.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        for path in entries {
            let name = path.strip_prefix(books).unwrap().display().to_string();
            if path.is_dir() {
                pending.push(path);
            } else if is_markdown(&name) {
                files.push((name, path));
            } else if let Some(archive) = name.ends_with(".zip").then(|| ZipArchive::open(&path).ok()).flatten() {
                for (index, entry) in archive.entries().map_while(Result::ok).enumerate() {
                    if !is_markdown(&entry.name) || entry.uncompressed_size > 8 << 20 {
                        continue;
                    }
                    let mut bytes = Vec::new();
                    let Ok(mut reader) = archive.read(&entry) else { continue };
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

/// Texts that reach the corners of the page filling: every kind of block, text right after the
/// blocks that end with their line, paragraphs and lines around the 512-word mark, lines longer
/// than the line buffer, styles glued to words, cut words, broken UTF-8, legacy encodings,
/// right-to-left text, and random mixtures.
fn markdown_generated() -> Vec<(String, Vec<u8>)> {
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
    // Footnotes: references, definitions of one and of several lines, a reference in a
    // heading, a label that is no label.
    let mut notes = String::from("# Notes [^h]\n\n");
    for note in 0..60 {
        writeln!(notes, "{} text[^{note}] and more [^{note}] words.\n", words(30, "lorem")).unwrap();
    }
    notes.push_str("Not a note [^ x] or [^]\n\n[^h]: In the heading.\n\n");
    for note in 0..60 {
        writeln!(notes, "[^{note}]: The note {note},\n{}\n", words(note % 7 * 5, "dolor")).unwrap();
    }
    texts.push(("footnotes".into(), notes.into_bytes()));
    // Links: to the anchors of headings (escaped, of a heading with punctuation), to one no
    // heading has, out of the file, glued to the word before.
    let mut linked = String::from(
        "# Contents\n\n- [Chapter one](#chapter-one)\n- [The last, part!](#the-last-part)\n\
                                   - [Nowhere](#nowhere)\n- [The web](https://example.org/book)\n\n## Chapter one\n\n",
    );
    for paragraph in 0..120 {
        writeln!(
            linked,
            "{} see[the end](#the-last-part) or [back](#contents).\n",
            words(40 + paragraph % 20, "lorem")
        )
        .unwrap();
    }
    linked.push_str("## The last, part!\n\nThe end, [to the top](#contents) and [one](#chapter%20one).\n");
    texts.push(("links".into(), linked.into_bytes()));
    texts
}

/// The FB2 books of the test books in `testdata` (also the entries of their archives), then the
/// generated books, written to `dir`, and five of them in an archive too, which cannot be sought
/// in.
pub fn fb2(testdata: &Path, dir: &Path) -> Vec<Book> {
    let mut all = fb2_files(&testdata.join("books"));
    for (name, bytes) in fb2_generated(&testdata.join("images")) {
        let path = dir.join(format!("{}.fb2", name.replace(' ', "-")));
        std::fs::write(&path, bytes).unwrap();
        all.push(Book { name, path, entry: None, epub: false });
    }
    let zipped = dir.join("generated.fb2.zip");
    let entries: Vec<(String, Vec<u8>)> = ["every element", "pictures", "paragraph 5000", "cp1251", "truncated"]
        .iter()
        .map(|name| {
            let name = format!("{}.fb2", name.replace(' ', "-"));
            let bytes = std::fs::read(dir.join(&name)).unwrap();
            (name, bytes)
        })
        .collect();
    let stored: Vec<(&str, &[u8])> = entries.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect();
    std::fs::write(&zipped, zip_stored(&stored)).unwrap();
    for (name, _) in &entries {
        let book = Book {
            name: format!("generated.fb2.zip:{name}"),
            path: zipped.clone(),
            entry: Some(name.clone()),
            epub: false,
        };
        all.push(book);
    }
    all
}

fn is_fb2(name: &str) -> bool {
    name.to_lowercase().ends_with(".fb2")
}

/// The FB2 books of the test books, with the FB2 entries of their archives.
fn fb2_files(books: &Path) -> Vec<Book> {
    let mut found = Vec::new();
    let mut pending = vec![books.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        for path in entries {
            let name = path.strip_prefix(books).unwrap().display().to_string();
            if path.is_dir() {
                pending.push(path);
            } else if is_fb2(&name) {
                found.push(Book { name, path, entry: None, epub: false });
            } else if let Some(archive) = name.ends_with(".zip").then(|| ZipArchive::open(&path).ok()).flatten() {
                for entry in archive.entries().map_while(Result::ok) {
                    if is_fb2(&entry.name) {
                        let name = format!("{name}:{}", entry.name);
                        found.push(Book { name, path: path.clone(), entry: Some(entry.name.clone()), epub: false });
                    }
                }
            }
        }
    }
    found
}

/// The binaries of the generated books: a small picture, a tall one, one too small to show, one
/// that is no picture, and a JPEG of the test images.
fn fb2_binaries(images: &Path) -> String {
    let jpeg = std::fs::read(images.join("jpeg444.jpg")).unwrap();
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

/// Tables of every kind (parser version 6) in the markup of a format: `cell(text, attributes)`
/// and `header(text, attributes)` give a cell, `row` a row of cells, `table` a table of rows, a
/// caption in HTML. A simple table, cells spanning columns and rows, a long table under a header
/// row (repeated on its pages), one too wide for a page (stacked), a table in a cell, cells of
/// paragraphs and line breaks, a row longer than a page, and a table past the bounds the
/// paginator keeps.
pub struct TableMarkup<'a> {
    pub cell: &'a dyn Fn(&str, &str) -> String,
    pub header: &'a dyn Fn(&str, &str) -> String,
    pub row: &'a dyn Fn(&str) -> String,
    pub table: &'a dyn Fn(&str, &str) -> String,
    /// Two paragraphs in one cell.
    pub paragraphs: &'a dyn Fn(&str, &str) -> String,
}

impl TableMarkup<'_> {
    pub fn tables(&self, huge: bool) -> String {
        let words = |count: usize, word: &str| vec![word; count].join(" ");
        let (cell, header, row, table) = (self.cell, self.header, self.row, self.table);
        let cells = |texts: &[&str]| texts.iter().map(|text| cell(text, "")).collect::<String>();
        let headers = |texts: &[&str]| texts.iter().map(|text| header(text, "")).collect::<String>();
        let mut out = String::new();
        out += &table(
            "Simple",
            &[row(&headers(&["Name", "Value"])), row(&cells(&["alpha", "1"])), row(&cells(&["beta", "22"]))].concat(),
        );
        out += &table(
            "",
            &[
                row(&[header("Spans", "colspan=\"3\""), header("x", "")].concat()),
                row(&[cell("tall", "rowspan=\"3\""), cell("two wide", "colspan=\"2\""), cell("a", "")].concat()),
                row(&cells(&["b", "c", "d"])),
                row(&[cell("e", ""), cell("f", "colspan=\"2\"")].concat()),
                row(&cells(&["g", "h", "i", "j"])),
            ]
            .concat(),
        );
        let long: String = (0..60)
            .map(|index| row(&cells(&[&format!("row {index}"), &words(index % 7 + 1, "word"), &index.to_string()])))
            .collect();
        out += &table("A long table", &[row(&headers(&["Row", "Words", "Number"])), long].concat());
        let wide = (0..20).map(|index| format!("Column{index}")).collect::<Vec<_>>();
        let wide = wide.iter().map(String::as_str).collect::<Vec<_>>();
        let values = (0..20).map(|index| words(index % 4 + 1, "value")).collect::<Vec<_>>();
        let values = values.iter().map(String::as_str).collect::<Vec<_>>();
        out += &table("Too wide", &[row(&headers(&wide)), row(&cells(&values)), row(&cells(&values))].concat());
        let inner = table("", &[row(&cells(&["in", "ner"])), row(&cells(&["rows", "here"]))].concat());
        out += &table(
            "",
            &[
                row(&[cell(&format!("outer {inner} end"), ""), cell("next", "")].concat()),
                row(&[(self.paragraphs)("first paragraph", "second paragraph"), cell(&words(40, "long"), "")].concat()),
                row(&[cell(&words(900, "tall"), ""), cell("short", "")].concat()),
            ]
            .concat(),
        );
        if huge {
            let rows: String = (0..400)
                .map(|index| {
                    let texts = (0..8).map(|column| format!("r{index}c{column}")).collect::<Vec<_>>();
                    row(&cells(&texts.iter().map(String::as_str).collect::<Vec<_>>()))
                })
                .collect();
            out += &table("Huge", &rows);
            let columns: String = (0..100).map(|column| cell(&format!("c{column}"), "")).collect();
            out += &table("", &row(&columns).repeat(3));
        }
        out
    }
}

/// The tables of [`TableMarkup`] in FB2.
fn fb2_tables(huge: bool) -> String {
    let markup = TableMarkup {
        cell: &|text, attributes| format!("<td {attributes}>{text}</td>"),
        header: &|text, attributes| format!("<th {attributes}>{text}</th>"),
        row: &|cells| format!("<tr>{cells}</tr>"),
        table: &|caption, rows| {
            let caption = if caption.is_empty() { String::new() } else { format!("<subtitle>{caption}</subtitle>") };
            format!("{caption}<table>{rows}</table>")
        },
        paragraphs: &|first, second| format!("<td><p>{first}</p><p>{second}</p></td>"),
    };
    markup.tables(huge)
}

/// The tables of [`TableMarkup`] in HTML.
fn html_tables(huge: bool) -> String {
    let markup = TableMarkup {
        cell: &|text, attributes| format!("<td {attributes}>{text}</td>"),
        header: &|text, attributes| format!("<th {attributes}>{text}</th>"),
        row: &|cells| format!("<tr>{cells}</tr>"),
        table: &|caption, rows| {
            let caption = if caption.is_empty() { String::new() } else { format!("<caption>{caption}</caption>") };
            format!("<table>{caption}{rows}</table>")
        },
        paragraphs: &|first, second| format!("<td><p>{first}</p><div>{second}<br/>broken</div></td>"),
    };
    markup.tables(huge)
}

/// A book of `body`, with notes and the binaries after it.
fn fb2_book(body: &str, binaries: &str) -> String {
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
fn fb2_generated(images: &Path) -> Vec<(String, Vec<u8>)> {
    let words = |count: usize, word: &str| vec![word; count].join(" ");
    let binaries = fb2_binaries(images);
    let book = |body: &str| fb2_book(body, &binaries).into_bytes();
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
    // Notes: links of `type="note"` (and one without), a notes body of many sections, with
    // titles, nested, and a section without an id.
    let mut text = String::new();
    for note in 1..=150 {
        write!(
            text,
            "<p>{} note<a l:href=\"#n{note}\" type=\"note\">[{note}]</a>, and <a l:href=\"#n{note}\">plain</a></p>",
            words(note % 40 + 5, "lorem")
        )
        .unwrap();
    }
    let mut notes = String::new();
    for note in 1..=150 {
        write!(notes, "<section id=\"n{note}\"><title><p>{note}</p></title><p>{}</p>", words(note % 30 + 1, "dolor"))
            .unwrap();
        if note % 50 == 0 {
            write!(notes, "<section id=\"n{note}a\"><p>inner</p></section>").unwrap();
        }
        notes.push_str("</section>");
    }
    books.push((
        "notes".into(),
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<FictionBook xmlns:l=\"http://www.w3.org/1999/xlink\">\
             <description><title-info><lang>en</lang></title-info></description><body><section><title><p>One</p>\
             </title>{text}</section></body><body name=\"notes\"><title><p>Notes</p></title>{notes}\
             <section><p>no id</p></section></body></FictionBook>"
        )
        .into_bytes(),
    ));
    // Links: contents to sections and to a paragraph deep in the book, back to the contents, to
    // an id the book does not have, out of the book, and a section of notes by a plain link.
    let mut contents = String::from("<section id=\"top\"><title><p>Contents</p></title>");
    for section in 1..=12 {
        write!(contents, "<p><a l:href=\"#s{section}\">Section {section}</a></p>").unwrap();
    }
    contents.push_str(
        "<p><a l:href=\"#deep\">Deep</a> <a l:href=\"#nowhere\">Nowhere</a> <a l:href=\"https://example.org\">Web</a> \
         <a l:href=\"#n1\">Note</a></p></section>",
    );
    let mut sections = String::new();
    for section in 1..=12 {
        write!(sections, "<section id=\"s{section}\"><title><p>Section {section}</p></title>").unwrap();
        for paragraph in 0..12 {
            let id = if section == 11 && paragraph == 5 { " id=\"deep\"" } else { "" };
            write!(
                sections,
                "<p{id}>{} <a l:href=\"#top\">contents</a>, <a l:href=\"#s{}\">next</a>.</p>",
                words(30 + paragraph * 3, "lorem"),
                section % 12 + 1
            )
            .unwrap();
        }
        sections.push_str("</section>");
    }
    books.push((
        "links".into(),
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<FictionBook xmlns:l=\"http://www.w3.org/1999/xlink\">\
             <description><title-info><lang>en</lang></title-info></description><body>{contents}{sections}</body>\
             <body name=\"notes\"><section id=\"n1\"><title><p>1</p></title><p>The note.</p></section></body>\
             </FictionBook>"
        )
        .into_bytes(),
    ));
    // Tables, and notes, links and targets in their cells.
    let cells = "<table><tr><th id=\"cell\">Note</th><th>Link</th></tr><tr><td>see<a l:href=\"#n1\" \
        type=\"note\">1</a></td><td><a l:href=\"#cell\">back</a> and <a l:href=\"https://example.org\">out</a></td>\
        </tr></table>";
    books.push((
        "tables".into(),
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<FictionBook xmlns:l=\"http://www.w3.org/1999/xlink\">\
             <description><title-info><lang>en</lang></title-info></description><body><section><title><p>Tables\
             </p></title><p>{}</p>{}{cells}<p>after</p></section></body><body name=\"notes\"><section id=\"n1\">\
             <title><p>1</p></title><p>The note.</p></section></body></FictionBook>",
            words(30, "lorem"),
            fb2_tables(false)
        )
        .into_bytes(),
    ));
    books.push((
        "huge table".into(),
        book(&format!("<section><p>before</p>{}<p>after</p></section>", fb2_tables(true))),
    ));
    books
}

/// The HTML files and EPUB books of the test books in `testdata` (also the HTML entries of their
/// archives), then the generated documents as HTML files and as books, written to `dir`, and four
/// of them in an archive too, which cannot be sought in.
pub fn html(testdata: &Path, dir: &Path) -> Vec<Book> {
    let mut all = html_files(&testdata.join("books"));
    let docs = html_documents();
    for (name, text) in &docs {
        let path = dir.join(format!("{}.html", name.replace(' ', "-")));
        std::fs::write(&path, text).unwrap();
        all.push(Book { name: format!("{name}.html"), path, entry: None, epub: false });
    }
    for (name, bytes) in generated_epubs(&docs, &testdata.join("images")) {
        let path = dir.join(name.replace(' ', "-"));
        std::fs::write(&path, bytes).unwrap();
        all.push(Book { name, path, entry: None, epub: true });
    }
    let zipped = dir.join("generated.html.zip");
    let entries: Vec<(String, Vec<u8>)> = ["every element", "pictures", "paragraph 5000", "truncated"]
        .iter()
        .map(|name| {
            let name = format!("{}.html", name.replace(' ', "-"));
            (name.clone(), std::fs::read(dir.join(name)).unwrap())
        })
        .collect();
    let stored: Vec<(&str, &[u8])> = entries.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect();
    std::fs::write(&zipped, zip_stored(&stored)).unwrap();
    for (name, _) in &entries {
        all.push(Book {
            name: format!("generated.html.zip:{name}"),
            path: zipped.clone(),
            entry: Some(name.clone()),
            epub: false,
        });
    }
    all
}

fn is_html(name: &str) -> bool {
    let name = name.to_lowercase();
    name.ends_with(".html") || name.ends_with(".htm") || name.ends_with(".xhtml")
}

/// The HTML files and EPUB books of the test books, with the HTML entries of their archives.
fn html_files(books: &Path) -> Vec<Book> {
    let mut found = Vec::new();
    let mut pending = vec![books.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        for path in entries {
            let name = path.strip_prefix(books).unwrap().display().to_string();
            if path.is_dir() {
                pending.push(path);
            } else if is_html(&name) {
                found.push(Book { name, path, entry: None, epub: false });
            } else if name.to_lowercase().ends_with(".epub") {
                found.push(Book { name, path, entry: None, epub: true });
            } else if let Some(archive) = name.ends_with(".zip").then(|| ZipArchive::open(&path).ok()).flatten() {
                for entry in archive.entries().map_while(Result::ok) {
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

fn html_document(body: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html><head><title>t</title></head><body>{body}</body></html>")
}

/// An EPUB book of documents named `text/<name>.xhtml`, with a navigation document of `toc`
/// (hrefs relative to the package folder; none without entries), the style sheet `css`, and
/// pictures in `img/`. Documents named `missing…` are in the spine but not in the archive.
fn epub(docs: &[(&str, String)], toc: &[(&str, &str)], css: Option<&str>, images: &Path) -> Vec<u8> {
    let jpeg = std::fs::read(images.join("jpeg444.jpg")).unwrap();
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
    zip_stored(&stored)
}

/// Documents that reach the corners of the page filling: every element in every arrangement,
/// paragraphs around the 512-word mark, insets of CSS, lists, tables, pictures in and between
/// paragraphs, references, broken markup, right-to-left text, and random mixtures.
fn html_documents() -> Vec<(String, String)> {
    let words = |count: usize, word: &str| vec![word; count].join(" ");
    let paragraphs = |count: usize, per: usize| format!("<p>{}</p>", words(per, "lorem")).repeat(count);
    let mut docs: Vec<(String, String)> = vec![
        ("empty".into(), html_document("")),
        ("text outside paragraphs".into(), html_document(&format!("text before {} loose {} <p>x</p> tail", paragraphs(3, 40), words(300, "w")))),
        (
            "every element".into(),
            html_document(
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
            html_document(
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
            html_document(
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
        ("paragraph 511".into(), html_document(&format!("<p>{}</p><p>next</p>", words(511, "ipsum")))),
        ("paragraph 512".into(), html_document(&format!("<p>{}</p><p>next</p>", words(512, "ipsum")))),
        ("paragraph 513".into(), html_document(&format!("<p>{}</p><p>next</p>", words(513, "ipsum")))),
        ("paragraph 5000".into(), html_document(&format!("<h1>Long</h1><p>{}</p><p>next</p>", words(5000, "слово")))),
        (
            "styled long paragraph".into(),
            html_document(&format!("<p>{}</p>", "a <i>b</i>c <b>d</b> ".repeat(900))),
        ),
        ("words cut by markup".into(), html_document(&format!("<p>{}</p>", "<i>сл</i>".repeat(3000)))),
        ("text without spaces".into(), html_document(&format!("<p>{}</p>", "<span>abc</span>".repeat(4000)))),
        ("styles without spaces".into(), html_document(&format!("<p>{}</p>", "<b>ab</b><i>cd</i>e".repeat(1500)))),
        (
            "long words".into(),
            html_document(&format!("<p>{} {} {} end</p>", "x".repeat(450), "ж".repeat(333), "y".repeat(199)).repeat(20)),
        ),
        ("long pre".into(), html_document(&format!("<pre>{}</pre>", "a line of the code\n    indented\tline\n".repeat(600)))),
        ("long list".into(), html_document(&format!("<ol>{}</ol>", format!("<li>{}</li>", words(20, "item")).repeat(400)))),
        (
            "empty blocks".into(),
            html_document(&"<p></p><div></div><h2></h2><li></li><p> </p>loose<br/><br/>".repeat(150)),
        ),
        ("nested paragraphs".into(), html_document(&"<p>outer <p>inner</p> tail</p><div>d<p>in</p>t</div>".repeat(150))),
        (
            "headings".into(),
            html_document(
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
        ("many headings".into(), html_document(&"<h2>Глава</h2><p>текст</p>".repeat(1100))),
        (
            "references".into(),
            html_document(&"<p>a&amp;b &lt;c&gt; &#1046;&#x416; &nbsp;x&quot; &mdash; &hellip;&unknown; &#xZZ; &#0; &apos;&copy;</p>".repeat(150)),
        ),
        ("cdata".into(), html_document(&"<p>before <![CDATA[inside <b> text]]>after</p>".repeat(150))),
        (
            "hidden".into(),
            html_document(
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
            html_document(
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
            html_document(&format!("<p>{}</p>", format!("{} <img src=\"../img/pic.png\"/>", words(300, "w")).repeat(12))),
        ),
        ("deep nesting".into(), html_document(&format!("<p>first</p>{}<p>deep</p>", "<div>".repeat(150)))),
        ("unclosed".into(), html_document(&format!("<p>a {}", "<span>".repeat(3000)))),
        (
            "rtl".into(),
            html_document(
                &format!(
                    "<h2>مرحبا</h2><p>latin first مرحبا بالعالم</p><div dir=\"rtl\"><p>{}</p><p dir=\"ltr\">ltr inside</p>\
                     </div><p style=\"direction:rtl\">css rtl</p><p>back</p><p dir=\"rtl\"></p><p>after empty rtl</p>",
                    words(60, "سلام")
                )
                .repeat(20),
            ),
        ),
        ("rtl after 512".into(), html_document(&format!("<p>{} مرحبا</p><p dir=\"rtl\">latin</p>", words(515, "amet")))),
        ("nfd".into(), html_document(&"<h2>Cafe\u{301}</h2><p>e\u{301}te\u{301}</p>".repeat(80))),
        ("crlf".into(), html_document(&"\r\n<p>line\r\none</p>\r\n<p>two\ttabs</p><pre>a\r\nb</pre>\r\n".repeat(100))),
        ("bom".into(), html_document(&"<p>a\u{FEFF}b \u{FEFF}c</p>".repeat(100))),
        ("truncated".into(), {
            let mut text = html_document(&paragraphs(200, 30));
            text.truncate(text.len() / 2);
            text
        }),
        ("broken markup".into(), html_document(&format!("{}<p>after <<oops</p>{}", paragraphs(50, 20), paragraphs(50, 20)))),
        ("bad attribute".into(), html_document(&format!("{}<p a=\"b>x</p>{}", paragraphs(20, 20), paragraphs(20, 20)))),
        ("html5".into(), format!("<!DOCTYPE html><html><body>{}</body></html>", "<p>a<br>b<img src=\"../img/pic.png\">c &nbsp; <p>unclosed".repeat(100))),
        (
            "footnotes".into(),
            html_document(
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
        docs.push((format!("random {index}"), html_document(&body)));
    }
    docs.push((
        "tables".into(),
        html_document(&format!("<h1>Tables</h1><p>{}</p>{}<p>after</p>", words(30, "lorem"), html_tables(false))),
    ));
    docs.push(("huge table".into(), html_document(&format!("<p>before</p>{}<p>after</p>", html_tables(true)))));
    docs
}

/// EPUB books of the documents: one document per book, and books of several documents with a
/// table of contents that points into them (ids, missing ids, duplicates, documents missing from
/// the archive, entries outside the spine), with a style sheet, and without a table of contents.
fn generated_epubs(docs: &[(String, String)], images: &Path) -> Vec<(String, Vec<u8>)> {
    let find = |name: &str| docs.iter().find(|(doc, _)| doc == name).map(|(_, text)| text.clone()).unwrap();
    // The random books pick among the documents before the tables, as they did before them.
    let random_docs = docs.iter().position(|(name, _)| name == "tables").unwrap_or(docs.len());
    let file = |name: &str| name.replace(' ', "-");
    let mut books: Vec<(String, Vec<u8>)> = docs
        .iter()
        .map(|(name, text)| {
            let toc = [(format!("text/{}.xhtml", file(name)), name.clone())];
            let toc: Vec<(&str, &str)> = toc.iter().map(|(href, title)| (href.as_str(), title.as_str())).collect();
            (format!("{name}.epub"), epub(&[(&file(name), text.clone())], &toc, None, images))
        })
        .collect();
    let css = "p { margin-bottom: 0.5em; text-indent: 1em } .c { text-align: center; margin: 1em 2em } \
               h2 { margin-top: 2em; margin-bottom: 1em } blockquote { margin-left: 2em; font-style: italic } \
               .hide { display: none } li { padding-left: 1em } .r { direction: rtl }";
    let classed = html_document(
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
    books.push(("many.epub".into(), epub(&many, &toc, Some(css), images)));
    books.push(("many without toc.epub".into(), epub(&many, &[], Some(css), images)));
    let broken_css = "p { margin-left: 1em } ".repeat(5000);
    books.push(("too much css.epub".into(), epub(&many[..4], &toc[..6], Some(&broken_css), images)));
    let mut random = Lcg(0xb00c);
    for index in 0..6 {
        let docs: Vec<(String, String)> =
            (0..4).map(|_| docs[random.next(random_docs)].clone()).map(|(name, text)| (file(&name), text)).collect();
        let named: Vec<(&str, String)> =
            docs.iter().enumerate().map(|(at, (_, text))| (["a", "b", "c", "d"][at], text.clone())).collect();
        let toc = [("text/b.xhtml", "B"), ("text/a.xhtml#a", "A id"), ("text/c.xhtml#c", "C"), ("text/d.xhtml#b", "D")];
        books.push((format!("random book {index}.epub"), epub(&named, &toc, Some(css), images)));
    }
    let (style_sheet, documents) = css_book();
    let documents: Vec<(&str, String)> = documents.iter().map(|(name, text)| (*name, text.clone())).collect();
    let toc = [
        ("text/selectors.xhtml", "Selectors"),
        ("text/breaks.xhtml#two", "Part two"),
        ("text/display.xhtml", "Display"),
        ("text/sizes.xhtml", "Sizes"),
    ];
    books.push(("css.epub".into(), epub(&documents, &toc, Some(style_sheet), images)));
    // Notes: `noteref` links to the rear notes of another document, raised numbers linking to
    // the paragraphs of a third, and footnotes within the chapter.
    let mut chapter = String::new();
    for note in 1..=80 {
        write!(
            chapter,
            "<p>{} text<a epub:type=\"noteref\" href=\"rear.xhtml#r{note}\">{note}</a> more<sup><a \
             href=\"../text/plain.xhtml#p{note}\">{note}</a></sup> words<a href=\"#f{note}\"><sup>*</sup></a>.</p>\
             <aside epub:type=\"footnote\" id=\"f{note}\"><p>Footnote {note}.</p></aside>",
            "lorem ".repeat(note % 30 + 3)
        )
        .unwrap();
    }
    let rear: String = (1..=80)
        .map(|note| format!("<aside epub:type=\"rearnote\" id=\"r{note}\"><p>{note}. Rear note {note}.</p></aside>"))
        .collect();
    let plain: String = (1..=80)
        .map(|note| format!("<p><a id=\"p{note}\" href=\"chapter.xhtml\">{note}.</a> Plain note.</p>"))
        .collect();
    let documents = [
        ("chapter", html_document(&chapter)),
        ("rear", html_document(&format!("<h1>Notes</h1>{rear}"))),
        ("plain", html_document(&format!("<h1>More notes</h1>{plain}"))),
    ];
    let toc = [("text/chapter.xhtml", "Chapter"), ("text/rear.xhtml#r1", "Notes"), ("text/plain.xhtml", "More")];
    books.push(("notes.epub".into(), epub(&documents, &toc, None, images)));
    // Links: a contents document to the start of a chapter, to an id of another (escaped), to
    // an id of its own, to a document missing from the archive, to an id nowhere, out of the
    // book; chapters that link back and on, the second long.
    let contents = "<h1 id=\"here\">Contents</h1><p><a href=\"one.xhtml\">One</a></p>\
        <p><a href=\"two.xhtml#s%C3%A95\">Two, section 5</a></p><p><a href=\"#here\">Here</a></p>\
        <p><a href=\"missing-gone.xhtml\">Gone</a> <a href=\"two.xhtml#nowhere\">Nowhere</a> \
        <a href=\"https://example.org/book\">The web</a> <a href=\"../other.xhtml\">Other</a></p>";
    let one: String = (0..20)
        .map(|paragraph| {
            format!(
                "<p>{} <a href=\"two.xhtml#s\u{e9}5\">section five</a> or <a href=\"contents.xhtml\">contents</a>.</p>",
                "lorem ".repeat(paragraph % 10 + 20)
            )
        })
        .collect();
    let mut two = String::new();
    for section in 1..=10 {
        write!(two, "<h2 id=\"s\u{e9}{section}\">Section {section}</h2>").unwrap();
        for paragraph in 0..10 {
            write!(
                two,
                "<p>{} <a href=\"contents.xhtml#here\">back</a> <span id=\"p{section}-{paragraph}\">mark</span>.</p>",
                "ipsum ".repeat(paragraph * 4 + 25)
            )
            .unwrap();
        }
    }
    let documents = [
        ("contents", html_document(contents)),
        ("one", html_document(&format!("<h1>One</h1>{one}"))),
        ("missing-gone", String::new()),
        ("two", html_document(&format!("<h1>Two</h1>{two}"))),
    ];
    let toc = [("text/contents.xhtml", "Contents"), ("text/one.xhtml", "One"), ("text/two.xhtml#s\u{e9}5", "Five")];
    books.push(("links.epub".into(), epub(&documents, &toc, None, images)));
    // Tables with notes, links and targets in their cells, a header of `thead`.
    let mut rows = String::new();
    for note in 1..=30 {
        write!(
            rows,
            "<tr><td id=\"t{note}\">{note}</td><td>{} text<a epub:type=\"noteref\" href=\"#f{note}\">{note}</a></td>\
             <td><a href=\"#t{}\">next</a> <a href=\"https://example.org/{note}\">web</a></td></tr>",
            "lorem ".repeat(note % 9 + 1),
            note % 30 + 1
        )
        .unwrap();
    }
    let asides: String = (1..=30)
        .map(|note| format!("<aside epub:type=\"footnote\" id=\"f{note}\"><p>Footnote {note}.</p></aside>"))
        .collect();
    let chapter = format!(
        "<h1>Table notes</h1><table><thead><tr><td>N</td><td>Text</td><td>Links</td></tr></thead><tbody>{rows}</tbody>\
         </table>{asides}<p>after</p>"
    );
    let documents = [("chapter", html_document(&chapter)), ("tables", html_document(&html_tables(false)))];
    let toc = [("text/chapter.xhtml", "Notes"), ("text/tables.xhtml", "Tables")];
    books.push(("table notes.epub".into(), epub(&documents, &toc, None, images)));
    books
}

/// A style sheet with every kind of selector and property the reader reads (parser version 2,
/// and the sizes of version 3), and documents that use them: descendants and children, ids, two
/// classes, `*`, specificity, `!important`, tags in capitals, `text-indent` (also inherited and 0
/// after a heading), page breaks before and after blocks, `white-space` (`pre-line`,
/// `pre-wrap`, `nowrap`), `display` (`block`, `inline`, `none`), and `font-size` (keywords, `em`,
/// `%`, `rem`, `px`, `pt`, `small`, `big`, `sup`, a heading of its own size), `line-height` and
/// `font-variant: small-caps`.
pub fn css_book() -> (&'static str, Vec<(&'static str, String)>) {
    let style_sheet = "div.chapter p { text-indent: 1.5em } div.chapter > p.first, h1 + p { text-indent: 0 }
        body.book div.chapter p { text-align: right }
        #intro { text-align: center } p.note.small { font-style: italic } .note { font-weight: bold }
        p { font-weight: normal; margin: 0 } P.LOUD { text-align: right } * { margin-right: 0 }
        p.force { text-align: left !important } h2 { page-break-before: always; text-align: left }
        div.end { break-after: page } .poem { white-space: pre-line; text-indent: 0 } .keep { white-space: pre-wrap }
        span.nb { white-space: nowrap } span.blockish { display: block; text-align: center }
        div.inline, p.inline, li.inline { display: inline } ul.menu { display: block } .gone { display: none }
        section.flat { text-indent: 0 } a:hover, p::first-line, p + p, p[lang] { margin-left: 9em }
        .title { font-size: 2em; text-align: center } h4.plain { font-size: 1em } .small { font-size: 80% }
        .large { font-size: large } .px { font-size: 13px } .pt { font-size: 15pt } .rem { font-size: 1.4rem }
        div.airy { line-height: 1.6 } p.tight { line-height: 1 } .caps { font-variant: small-caps }";
    let words = |count: usize, word: &str| vec![word; count].join(" ");
    let prose = |count: usize| {
        (0..count).map(|at| format!("<p>{} {at}</p>", words(30 + at % 4 * 25, "dolor"))).collect::<String>()
    };
    let document = |body: String| {
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\"><head>\
             <title>t</title><link rel=\"stylesheet\" href=\"../style.css\"/></head><body class=\"book\">{body}</body></html>"
        )
    };
    let selectors = document(format!(
        "<div class=\"chapter\"><h1>Selectors</h1><p class=\"first\">{}</p>{}<p id=\"intro\">centred by its id</p>\
         <p class=\"note small\">a small note in italic and bold</p><p class=\"note\">a bold note</p>\
         <p class=\"LOUD\">loud to the right</p><p class=\"force\" style=\"text-align: center\">forced to the left</p>\
         <div><p>{}</p></div></div><p>{}</p><section class=\"flat\"><p>{}</p></section>",
        words(40, "first"),
        prose(12),
        words(60, "nested"),
        words(60, "outside"),
        words(60, "flat"),
    ));
    let breaks = document(format!(
        "<h2>Part one</h2>{}<div class=\"end\"><p>{}</p></div><p>{}</p><h2 id=\"two\">Part two</h2>{}\
         <p style=\"page-break-before: always\">{}</p><p style=\"break-after: avoid\">{}</p><h2>Part three</h2>",
        prose(4),
        words(20, "last"),
        words(20, "after"),
        prose(3),
        words(20, "inline"),
        words(20, "avoid"),
    ));
    let white_space = document(format!(
        "<p class=\"poem\">\n  Roses are red,\n  violets are blue,\n\n  sugar is sweet\n</p>\
         <div class=\"keep\">  two  spaces   kept\nand\ta line</div>\
         <p>words <span class=\"nb\">kept together on one line</span> and {}</p>\
         <pre class=\"keep\">code   line\n  indented</pre><p style=\"white-space: nowrap\">{}</p>\
         <div class=\"poem\"><p>a paragraph\nin a poem</p>{}</div>",
        words(50, "more"),
        words(60, "nowrap"),
        prose(6),
    ));
    let display = document(format!(
        "<p>before <span class=\"blockish\">a span as a block</span> after</p><div class=\"inline\">an inline div</div> \
         <p class=\"inline\">an inline paragraph</p> joined text<ul class=\"menu\"><li class=\"inline\">one</li>\
         <li class=\"inline\">two</li></ul><ol><li>first</li><li>second</li></ol><p class=\"gone\">hidden</p>\
         <p>visible <span style=\"display: none\">gone</span> end</p><h3 style=\"display: inline\">inline heading</h3> {}{}",
        words(40, "tail"),
        prose(8),
    ));
    let sizes = document(format!(
        "<p class=\"title\">A title in a paragraph</p><h1>Heading one</h1>{}<h2>Heading two</h2>{}\
         <h3>Heading three</h3><p>words <small>small words</small> and <big>big words</big> and a note<sup>12</sup> \
         <span class=\"large\">large</span> <span class=\"px\">thirteen pixels</span> <span class=\"pt\">fifteen \
         points</span> <span class=\"rem\">rem</span> {}</p><h4 class=\"plain\">A heading of the body size</h4>\
         <p class=\"small\">{}</p><div class=\"airy\">{}</div><p class=\"tight\">{}</p>\
         <p class=\"caps\">Small Capitals for a Line of Text, and Numbers 1984</p><p>In <span class=\"caps\">mid \
         Sentence</span> {}</p>",
        prose(2),
        prose(2),
        words(40, "body"),
        words(50, "smaller"),
        prose(3),
        words(40, "tight"),
        words(30, "after"),
    ));
    let documents = vec![
        ("selectors", selectors),
        ("breaks", breaks),
        ("white-space", white_space),
        ("display", display),
        ("sizes", sizes),
    ];
    (style_sheet, documents)
}
