# paperust-formats

Book formats: EPUB 2/3 with CSS, FB2, HTML, Markdown, plain text with its encodings, ZIP, pictures, covers and metadata.

The book parsers of [Paperust](https://github.com/paperust/paperust), an independent project for
[Xteink](https://www.xteink.com) e-paper readers. Each format is a streaming parser that
implements the `ContentParser` trait of
[paperust-layout](https://github.com/paperust/paperust-layout) and turns a book into pages in
batches, in bounded memory. Every format only emits the document events of
[paperust-doc](https://github.com/paperust/paperust-doc) and leaves the pages to the `Paginator`
of paperust-layout (`docs/DOC_IR.md` of the paperust repository). Pictures are converted for the
panel with
[paperust-image](https://github.com/paperust/paperust-image). The crate also reads zip archives,
finds covers and makes home-screen thumbnails. [paperust-app](https://github.com/paperust/paperust/tree/main/crates/paperust-app)
opens books, covers and metadata through it, and [paperust-net](https://github.com/paperust/paperust-net)
uses `FileKind` to tell which uploaded files are books.

## Features

- `open(source, config, work_dir)` returns the parser for a `BookSource` (a file, or an entry
  of a zip archive), chosen by the file extension (`Format`). Text and Markdown entries of an
  archive, and an EPUB inside another archive, are first unpacked into `work_dir`.
- `FileKind::of_name` classifies a file for the library: a book, a zipped book (`.fb2.zip`,
  `.fbz`, `.md.zip`, `.txt.zip`, `.html.zip`, `.epub.zip`; a book when `single_book` finds
  exactly one file of that format in it), or any other zip, browsed as a folder.
- `PARSER_VERSION` changes whenever a parser gives different pages for the same book and
  settings; a page cache keys on it together with `RenderConfig::cache_key`.
- EPUB 2 and 3 (`HtmlSource::epub`, laid out by `HtmlBook::epub`): container, OPF package
  (`read_package`), spine, NCX and nav tables of contents (`read_toc`). Spine documents are read
  one after the other, each from a new page (`PageBreak` between them; every document is a part
  of the paginator's HTML rules and ends with a page of its own), with pages numbered through the
  book; the position of an event is its document's index in the spine and its offset in it. The
  source emits an `Anchor` for each id the table of contents points at, and an entry with a
  fragment starts on the page the paginator binds it to. The book language selects the
  hyphenation patterns. The manifest's style sheets apply to every document; a book with a
  style sheet that is missing or larger than 64 KiB is read without any. With `show_images` the
  pictures go to the image sink of `open` (the book's `images` folder, converted for the page),
  which reads the zip entry in 4 KiB pieces, polling `should_abort`; the archive stays open for
  the pictures of a document until the batch or the document ends. A picture that could not be
  converted for a reason that may pass (a failing card) is an error of the batch, not a
  placeholder: the next batch asks for it again. A document missing from the archive or damaged
  has no events; any other read error (also an archive that cannot be opened) leaves the source
  where it was, and the next batch opens the document again and skips to the last markup read.
- FB2 (`Fb2Source`), also from a zip archive: emits the document events, and `open` pairs it
  with the `Paginator` (`LongBlocks::MovingMark`: a paragraph of more than 512 words is laid out
  by its complete lines as its words come). Read once, front to back, with continuous page
  numbers; every `<section>` starts a page and a chapter, named by its first `<title>`; titles
  and subtitles are centred and bold, `<emphasis>` italic, `<strong>` bold; `<empty-line/>`,
  titles, poems, stanzas, cites, epigraphs and annotations add empty lines; `<lang>` selects the
  hyphenation patterns; only the first `<body>` is read. With `show_images` the pictures go to
  the image sink of `open` (the book's `images` folder, converted for the page): their
  `<binary>` is decoded only when a picture is not converted yet, and the paginator places them.
  Each event carries its offset in the decoded text (UTF-8 without the byte order mark, as the
  XML reader reads it); the source keeps the file open between batches (an archive entry cannot
  be sought in) and frees its markup buffer. A read error, or markup that cannot be read, leaves
  the source where it was: the next batch opens the book again and skips to the last markup
  read. `should_abort` is polled every 256 elements and texts, and around each picture.
- HTML and XHTML (`HtmlSource`, also the source of the documents of EPUB; `HtmlBook` pairs it
  with the `Paginator`'s HTML rules and `LongBlocks::MarkAtSoftBreak`): block and inline elements,
  lists, `pre`, hidden elements and tables left out (a table becomes the `Marker`
  `[Table omitted]`, a picture that cannot be shown `[Image]`), pictures between blocks, margins
  and paddings as block `Insets` and `SpaceBelow`, `<br>` as `LineBreak`; a whole `.html` file
  takes its headings as chapters. `should_abort` is polled every 256 elements and texts, after
  each 4 KiB of skipped text, and around each picture. `Html5Normalizer` makes real-world HTML acceptable to the XML parser on the fly;
  `lookup_entity` holds the named entities, a table generated once from PapyriX and kept as code.
- CSS (`html::css`): `tag`, `.class` and `tag.class` selectors and the `style` attribute;
  `text-align`, `font-style`, `font-weight`, `direction`, `margin*`, `padding*` and `display`.
- Markdown (`MarkdownSource`): emits the document events, and `open` pairs it with the
  `Paginator` (`LongBlocks::KeepLastLine`: a paragraph of more than 512 words is laid out by its
  complete lines at the end of each line of the file). Headers (centred, bold, and chapters with
  their words as titles), bold, italic, lists, block quotes and inline code (italic); code
  fences and images become markers, link targets are dropped. As in the C++ firmware, every line
  is tokenized on its own, so styles end with the line, and the lines right after a header, a
  quote line, a code fence or a rule are dropped until a blank line or the next block opens.
  Every line ends with a soft break, also a dropped one, so the paginator polls for an abort as
  it goes. The encoding comes from the
  first 512 bytes and the language from the first 4 KiB, the first Arabic word turns the rest
  right-to-left, a word is cut after `MAX_WORD_BYTES` (200) bytes, and a line of more than
  `MAX_LINE_BYTES` (64 KiB) at its last white space. Each event carries its offset in the
  decoded text (UTF-8, without the byte order mark and carriage returns); between batches the
  source closes the file and frees its line, and reads the line again if it stopped inside it
  (a line that is not the same then is an error). A read error leaves the source where it was,
  so a later batch goes on.
- Plain text (`TextSource`): the first parser that only emits the document events of
  [paperust-doc](https://github.com/paperust/paperust-doc); `open` pairs it with the `Paginator`
  of paperust-layout (`Paginated`). A blank line ends a paragraph, a line break inside one is a
  space; the encoding (`detect_encoding`: UTF-8 with or without a byte order mark,
  Windows-1251, KOI8-R or Windows-1252) and the language of the hyphenation patterns come from
  the first 4 KiB, the first Arabic word turns the rest right-to-left, and a run of more than
  `MAX_WORD_BYTES` (100) bytes without white space is cut at a character boundary. UTF-16 is not
  supported: such a file is read in one of the encodings above, as garbage. Each event carries
  the offset of its word in the decoded text (UTF-8, without the byte order mark and carriage
  returns, words in NFC); between batches the source closes the file and frees its 4 KiB chunk.
- `Utf8Source`: text or XML in UTF-8, Windows-1251, KOI8-R or Windows-1252, from the XML
  declaration, an HTML `<meta charset>` or byte statistics; UTF-16 is not supported.
- `ZipArchive`: stored and deflated entries (`miniz_oxide`), streamed with one 32 KiB inflate
  window; the CRC-32 of every entry read to the end is checked. No zip64, encryption or
  multi-disk archives.
- Pictures in EPUB and FB2 books: JPEG, PNG and BMP by file extension (in FB2, by their first
  bytes; at most 16 MiB of a picture is copied), converted to 2-bit BMPs
  that fit the page and cached as `<hash>.bmp` in the book's `images` folder; a picture that
  cannot be converted leaves a `.failed` marker and shows as `[Image]` or `[Image: alt text]`;
  pictures under 20 pixels are left out.
- `cover`: `book_cover` makes `cover.bmp` (1-bit, at most `CoverRequest` in size) from an image
  next to the book, the EPUB cover declarations, cover pages and usual paths, or the FB2
  `<coverpage>`; `book_thumbnail` reduces it to `thumb.bmp` (at most 320 x 440);
  `book_metadata` reads the title and author.
- Every parser is resumable: the same pages come out whatever the batch size, and
  `should_abort` is polled during the work.

## Limits and security

Every buffer that depends on the input has a limit; damage or a hostile book ends in an error or
a shortened book, never in a panic or unbounded memory.

| Where | Limit |
|---|---|
| Archive entry unpacked by `open` | 64 MiB (`MAX_UNPACKED_BYTES`) |
| Zip directory | 10 000 entries (`MAX_ENTRIES`), 4 MiB (`MAX_DIRECTORY_SIZE`) |
| XML parsers | 10 000 open elements (`MAX_OPEN_ELEMENTS`) or 64 KiB of their names (`MAX_OPEN_NAME_BYTES`); 128 KiB per event in FB2 and HTML (`MAX_EVENT_BYTES`) |
| Nesting | 100 levels in FB2 and HTML (`MAX_DEPTH`) and in NCX (`MAX_NCX_DEPTH`) |
| Words | 200 bytes in FB2, HTML and Markdown (`MAX_WORD_BYTES`) |
| Markdown | 64 KiB per line (`MAX_LINE_BYTES`) |
| HTML normalizer | 32 KiB per run of text (`TEXT_RUN_BYTES`) |
| CSS | 64 KiB per style sheet (`MAX_STYLE_SHEET_BYTES`), 512 rules (`MAX_RULES`), 16 KiB of declarations per rule |
| EPUB package | 4 MiB package file, 10 000 manifest and 10 000 spine items, 1 KiB per `href` |
| Pictures | 16 MiB per image file (`MAX_IMAGE_FILE_BYTES`); after 3 failures in a row a document stops trying |
| Covers | 512 KiB EPUB cover image, 64 KiB cover page, 16 MiB decoded FB2 cover |
| Chapters | 1000 (`MAX_SECTIONS`); also the most FB2 binaries indexed |

- `tests/hostile.rs` opens every file of `testdata/books/hostile` as the library does and reads
  it to the end in batches of 5 pages, on its own thread, within 60 s and 50 000 pages.
- Ten fuzz targets cover the archive reader and every parser (see [Fuzzing](#fuzzing)).
- No `unsafe` code (`unsafe_code = "forbid"` in `[workspace.lints.rust]`), and no `unwrap`,
  `expect` or `panic!` outside tests.

## Usage

```rust,ignore
use std::path::Path;

use paperust_builtin_fonts as builtin; // the fonts of the Paperust firmware, or any FontFamily
use paperust_formats::BookSource;
use paperust_formats::cover::{CoverOutcome, CoverRequest, book_cover};
use paperust_layout::{BlockStyle, FontMeasure, RenderConfig};

let config = RenderConfig {
    font_id: builtin::READER_SMALL,
    line_compression: 1.0,
    indent_level: 2,
    spacing_level: 1,
    paragraph_alignment: BlockStyle::Justified,
    hyphenation: true,
    show_images: true,
    viewport_width: 464,
    viewport_height: 765,
};
let family = &builtin::families().iter().find(|(id, _)| *id == builtin::READER_SMALL).unwrap().1;
let measure = FontMeasure::new(family);

// The working folder of the book: converted pictures and unpacked entries.
let work_dir = Path::new("cache/sample");
let source = BookSource::zip_entry("books/sample.fb2.zip", "sample.fb2");
let mut parser = paperust_formats::open(&source, config.clone(), work_dir)?;
// A cache of the pages keys on this layout and this parser version.
let key = config.cache_key() ^ u64::from(paperust_formats::PARSER_VERSION);
let mut pages = Vec::new();
while parser.has_more_content() {
    if !parser.parse_pages(&measure, &mut |page| pages.push(page), 5, &mut || false) {
        break; // the book cannot be read
    }
}
println!("{} pages, layout key {key:016x}", pages.len());
for section in parser.sections() {
    println!("{:>4}  {}", section.page + 1, section.title);
}

let request = CoverRequest { max_width: 480, max_height: 800 };
if let CoverOutcome::Ready(path) = book_cover(&source, work_dir, request, &mut || false) {
    println!("cover: {}", path.display());
}
```

## Building and testing

All tools come from the Nix dev shell (`flake.nix`).

```sh
nix develop -c just check      # cargo fmt --check, clippy -D warnings, tests
nix develop -c just test       # tests only
nix develop -c just bless      # rewrite the page snapshots in testdata/golden/pages
nix develop -c just books      # regenerate testdata/books
nix develop -c just fuzz 60    # fuzz every target for 60 s
```

The other Paperust libraries are git dependencies on `github.com/paperust/*`. To build this
crate, check out every library repository next to this one (Cargo loads every patch, so all of
them must be present) and run `nix develop -c just siblings` once in the
[paperust](https://github.com/paperust/paperust) checkout. It installs the shared Cargo
configuration as `.cargo/config.toml` in the parent directory, which patches the git
dependencies to the sibling checkouts and sets the test-data directories that tests read from
other repositories. See [Development setup](https://github.com/paperust/paperust#development-setup)
and [Library repositories](https://paperust-site.paperust.workers.dev/developers/building/#library-repositories).

The tests of this crate read only its own `testdata`; they read no `PAPERUST_*_DIR` variable.
paperust-app reads the books of this repository through `PAPERUST_FORMATS_DIR`.

CI (`.github/workflows/check.yaml`) checks out every library repository and the `tools/siblings`
folder of the firmware repository next to this one, with `SIBLINGS_TOKEN`, installs the shared
configuration and runs `nix develop -c just check`.

## Test data

- `testdata/books`: the reference books (`reference.epub`, `.fb2`, `.html`, `.md`, `.txt`, the
  same text in every format), `features.md`, `scripts.fb2` (Thai, Arabic, CJK, Hebrew, Hindi and
  other scripts), `images.epub` and `images.fb2` with pictures, and zipped variants. They come
  from `tools/gen_books.py` (`just books`, byte-stable). Their text is lorem ipsum from
  `tools/lorem.py` and `tools/prose.py` of the paperust-hyphen checkout next to this one (or
  `PAPERUST_HYPHEN_DIR`).
- `testdata/books/hostile`: damaged and malicious files from the same generator: truncated,
  empty and garbage books, zip bombs with honest and lying sizes, a zip with a false entry count,
  deep nesting, a "billion laughs" FB2, huge and many-rule style sheets, spine loops, long words
  and names, UTF-16 files. `tests/hostile.rs` reads them.
- `testdata/images`: copies of five test images of paperust-image; `images.epub` and
  `images.fb2` embed them and `tests/cover.rs` reads them.
- `testdata/fonts`: the small reader face of the Paperust firmware (Roboto, 2 bits per pixel)
  in regular, bold and italic, copied from
  [paperust-builtin-fonts](https://github.com/paperust/paperust/tree/main/crates/paperust-builtin-fonts).
  The tests and the fuzz targets measure with it (`tests/common/mod.rs`); the page snapshots
  depend on its metrics.
- `testdata/golden/pages/*.txt`: page snapshots of the reference books, one line per text line
  and a marker per page, laid out with the reader font, hyphenation on and words measured as the
  renderer draws them. `tests/epub.rs`, `fb2.rs`, `html.rs` and `markdown.rs` compare their pages
  line by line (`assert_snapshot` in `tests/common/mod.rs`), and check that batch sizes do not
  change them; `tests/txt.rs` compares `reference.txt.txt`.
- `tests/txt.rs` also lays out every text file of the test books (also those inside archives)
  and 45 generated texts (paragraphs around the 512-word window, Arabic, CJK, legacy encodings,
  long runs, broken UTF-8, random mixtures) in five layouts and four batch sizes, and compares a
  digest of every batch (the pages byte for byte in their debug form, the result and the
  progress) per file with the digests that `PlainTextParser`, the plain text parser of
  paperust-layout before the paginator, gave. The two were compared batch by batch when plain
  text moved onto the document events; a change of these pages fails here on purpose.
- `tests/markdown.rs` does the same for every Markdown file of the test books (also inside
  archives, the 4 MB hostile one too) and 64 generated texts (headings, lists, quotes, code,
  rules, pictures, emphasis glued to words, paragraphs around the 512-word window, long words and
  lines, broken UTF-8, CRLF, random mixtures); its digests also cover the chapters. They are those
  of `MarkdownSource` and the paginator when they replaced `MarkdownParser`, the old Markdown
  filler, after a differential test of 1400 runs: without a page limit the two agreed byte for
  byte on every batch. With one they agreed too, except where the old pages depended on the
  batch size (a batch that ended at a header, a quote line, a code fence or a rule kept the
  words of the next lines, which are dropped otherwise), which the paginator does not copy.
- `tests/fb2.rs` does the same for every FB2 book of the test books (also inside archives) and
  75 generated books (every element, sections and titles in every arrangement, paragraphs around
  the 512-word window, pictures in and between paragraphs, references, CDATA, broken markup,
  Windows-1251, Arabic, 40 random mixtures; five of them also from an archive), in six layouts
  (three with pictures) and four batch sizes; its digests cover the chapters and the pictures.
  They are those of `Fb2Source` and the paginator when they replaced `Fb2Parser`, the old FB2
  filler, after a differential test of 2256 runs (92733 pages, 11664 pictures): without a page
  limit the two agreed byte for byte on every batch. With one they agreed too, except where the
  old pages depended on the batch size (after the limit it ignored the start of a title or a
  subtitle in the same markup, placed the empty line after a title before its last lines, and
  let a section take the rest of the last paragraph) or the old filler gave a batch more pages
  than asked for, which the paginator does not copy. The digest tests of plain text, Markdown and
  FB2 also check that the positions of the events of every input never go back.
- `tests/html_digests.rs` does the same for every HTML file and EPUB book of the test books (HTML
  also inside archives) and generated documents (every element, paragraphs around the 512-word
  window, long words and lines, pictures, CSS insets, right-to-left text, broken markup, random
  mixtures), each also as a one-document EPUB, and books of many documents (missing documents,
  table of contents fragments, footnotes, style sheets, pictures of every kind, random books), in six layouts (three with pictures) and two batch sizes, the pages of
  which must agree; its digests cover the chapters and the pictures. They are those of
  `HtmlSource` and the paginator when they replaced `HtmlChapterParser` and the `EpubParser`
  around it, the old HTML/EPUB filler, after a differential test of 3984 runs (383891 pages, 8832
  pictures) in four batch sizes: without a page limit the two agreed byte for byte on every
  batch. With one they agreed too, except where the old pages depended on the batch size (after
  the limit it broke the rest of a block anew, and a word its line breaking had split went back
  together) and in the progress after some batches, as the source reads ahead in other steps.
  The digest tests also check that the positions of the events of every input never go back, and
  this one that runs and markers are at most `MAX_RUN_BYTES`.

There are no snapshots of the zipped books; the tests compare them with the plain ones. The
snapshots are the project's own (architecture review, D2: no parity with PapyriX). A change that
alters the pages rewrites them on purpose with `just bless` (`PAPERUST_BLESS=1 cargo test`);
review the diff before committing it. The plain text, Markdown, FB2 and HTML/EPUB digests are not
blessed: a change that alters them updates them by hand, with the reason.

## Fuzzing

`fuzz/` is a separate cargo-fuzz workspace with ten targets: `zip`, `fb2`, `markdown`, `txt`,
`html_normalizer`, `html_chapter`, `opf`, `toc`, `css` and `epub`. The book targets open the
input as a file of their format and read it in batches, as the reader does.

```sh
nix develop -c just fuzz            # every target for 300 s, in parallel
nix develop -c just fuzz 60 zip css # the named targets for 60 s
```

The recipe runs `cargo fuzz` on the stable `rustc` of the dev shell (`RUSTC_BOOTSTRAP=1`),
without a sanitizer, with `-rss_limit_mb=256` and `-timeout=10`. The test books (with
`hostile/`), the test images and the test fonts seed every target; new
inputs go to `fuzz/corpus/<target>`, findings to `fuzz/artifacts/<target>`, logs to `fuzz/logs`.

## Paperust dependencies

Depends on (normal dependencies):
[paperust-doc](https://github.com/paperust/paperust-doc),
[paperust-text](https://github.com/paperust/paperust-text),
[paperust-fonts](https://github.com/paperust/paperust-fonts),
[paperust-hyphen](https://github.com/paperust/paperust-hyphen),
[paperust-layout](https://github.com/paperust/paperust-layout),
[paperust-image](https://github.com/paperust/paperust-image).
The fuzz workspace also uses paperust-fonts and paperust-layout.

Used by [paperust-app](https://github.com/paperust/paperust/tree/main/crates/paperust-app) and
[paperust-net](https://github.com/paperust/paperust-net).

## Documentation

- [Architecture: repositories](https://paperust-site.paperust.workers.dev/developers/architecture/#repositories)
- [Architecture: the reading pipeline](https://paperust-site.paperust.workers.dev/developers/architecture/#the-reading-pipeline)
- [Features: reading](https://paperust-site.paperust.workers.dev/features/#reading)
- [Compared with other firmwares: book formats and layout](https://paperust-site.paperust.workers.dev/differences/#book-formats-and-layout)
- [Verification: snapshots](https://paperust-site.paperust.workers.dev/developers/verification/#snapshots),
  [hostile books](https://paperust-site.paperust.workers.dev/developers/verification/#hostile-books)
  and [fuzzing](https://paperust-site.paperust.workers.dev/developers/verification/#fuzzing)
- [Building: library repositories](https://paperust-site.paperust.workers.dev/developers/building/#library-repositories)

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. It contains code derived from PapyriX
(https://github.com/bigbag/papyrix-reader, MIT, Copyright (c) 2026 Pavel Liashkov); see
[NOTICE](NOTICE).
