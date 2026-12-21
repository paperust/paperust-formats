# paperust-formats

Book formats: EPUB 2/3 with CSS, FB2, HTML, Markdown, plain text with its encodings, ZIP, pictures, covers and metadata.

The book parsers of [Paperust](https://github.com/paperust/paperust), an independent project for
[Xteink](https://www.xteink.com) e-paper readers. Each format is a streaming parser that turns a
book into the document events of [paperust-doc](https://github.com/paperust/paperust-doc), in
bounded memory and resumable at any event; it knows nothing of fonts, pages or layout
(`docs/DOC_IR.md` of the paperust repository). The pictures of a book go to the `ImageSink` the
caller gives. [paperust-app](https://github.com/paperust/paperust/tree/main/crates/paperust-app)
lays the events out with the `Paginator` of
[paperust-layout](https://github.com/paperust/paperust-layout) and converts the pictures and
covers with [paperust-image](https://github.com/paperust/paperust-image). The crate also reads
zip archives, finds the cover of a book and reads its title and author, and
[paperust-web](https://github.com/paperust/paperust/tree/main/crates/paperust-web) uses `FileKind` to tell which uploaded files are books.

## Features

- `open(source, work_dir, images, zip)` opens a `BookSource` (a file, or an entry of a zip archive)
  by the file extension (`Format`) and returns an `OpenBook`: its events, a
  `Box<dyn BookEvents>` (an `EventSource` that also takes the size of 1em for CSS, says where the
  chapters come from, `Chapters::Events` or the EPUB table of contents `Chapters::Toc`, and
  whether the book cannot be read at all), and the `Rules` of the page filling its format needs
  to keep its pages (the `LongBlocks` rule for paragraphs longer than 512 words, and the HTML
  rules). The pictures of FB2 and EPUB books (`Format::has_pictures`) go to the `images` sink;
  the other formats drop it. Text and Markdown entries of an archive, and an EPUB inside another
  archive, are first unpacked into `work_dir`. An archive beyond `zip` (`ZipLimits`, below) does
  not open. `open_again` opens a book a second time while it is open (a note read beside the
  page): it reads an unpacked entry from `work_dir` as it is, rather than rewrite the file the
  first source reads.
- `FileKind::of_name` classifies a file for the library: a book, a zipped book (`.fb2.zip`,
  `.fbz`, `.md.zip`, `.txt.zip`, `.html.zip`, `.epub.zip`; a book when `single_book` finds
  exactly one file of that format in it), or any other zip, browsed as a folder.
- `PARSER_VERSION` changes whenever a parser gives different events (and so different pages)
  for the same book; a page cache keys on it together with the settings of its layout. Version 2
  brought the style sheet support below, version 3 its sizes (`font-size`, `line-height`, small
  capitals), version 4 notes, version 5 links, version 6 tables (below); the decoded streams,
  and so the positions, stayed.
- Notes (`CssRules::notes`, in every format that has them): a reference to a note is followed by
  `NoteRef` (spine and id of its target): an EPUB `epub:type="noteref"` (or `role="doc-noteref"`)
  link, any link within the book whose words are all raised (`sup`) marks of notes (`12`, `[3]`,
  `*`, `†`), an FB2 `<a type="note">`, a Markdown `[^label]` (its label raised). A link's path
  and fragment and the ids are compared with their `%XX` escapes decoded. A reference that
  a word runs into ends it, and the words go on glued. The bodies of notes are left out of the
  flow, each marked by a `NoteStart` right before its `NoteEnd` for an index: an EPUB element of
  `epub:type` `footnote` (or `doc-footnote`; its id that a table of contents points at goes to
  what comes next), an FB2 `<section id>` of a body after the first, a Markdown `[^label]:`
  definition to the blank line or the next definition. End notes and rear notes, and any other
  element a link points at, stay in the flow. `EventSource::select_note` reads one note alone
  (with `NoteEvents` of paperust-doc): the element of the id (or of an `<a name>`) in its
  document (an element of the text, often the number in front of a note, to the end of the block
  around it), the FB2 section (from the position of its `NoteStart` if given, the decoded text
  before it skipped unread: `Format::seeks_notes`), the Markdown definition. Footnotes at the bottom of a page are not laid out.
- Links (`CssRules::links`, parser version 5): the words of a link that is not a reference to a
  note come between `LinkStart` and `LinkEnd`: an HTML or EPUB `<a href>` (within the book to an
  id of a document of the spine, `#id` of its own, or the start of a document; anything else, a
  URL with a scheme or a file the book does not hold, is external, its text cut to 256 bytes), an
  FB2 `<a l:href>` without `type="note"` (`#id`, or external), a Markdown `[text](url)` (`#anchor`,
  or external; an empty URL is no link). A query (`b.xhtml?v=2#x`) names no other file. Ids are
  decoded alike in every format (entities, then `%XX` escapes). A link never cuts a word: it ends after the word it ends in, and a word cut by
  two links goes on glued into the second. A raised-mark link that turns out a reference to a
  note gets its `NoteRef` before its `LinkEnd`. Every element of the flow with an id (and the
  `name` of an HTML `<a>`) is a `Target`, whether or not anything links to it, and so is every
  Markdown heading, by the anchor GitHub gives it from the heading's text as it shows (no
  emphasis markers, a link's text without its URL; lower case, spaces as hyphens, punctuation
  left out; a second heading of the same anchor gets `-1`, a third `-2`). A note read alone has neither.
- Tables (`CssRules::tables`, parser version 6): a table is its rows of cells between
  `TableStart` and `TableEnd` (`RowStart`, `CellStart` with its `colspan`, `rowspan` and whether
  it is a header, `CellEnd`, `RowEnd`), in HTML and EPUB (`table`, `tr`, `td`, `th`; a cell of
  `thead` a header; `th` bold) and FB2 (`table`, `tr`, `td`, `th`; `colspan`, `rowspan`). Spans
  are numbers of at most 64 columns and 1000 rows; a cell outside a row starts one. A cell holds
  runs, markers, links and references to notes only: a paragraph, a heading (bold, no chapter) or a `<br>` inside it starts a
  line of the cell (`LineBreak`), a picture is its `[Image]` placeholder in HTML and left out in
  FB2, a table inside a cell is lines (its rows) and words (its cells) of that cell, and words
  between the cells of a row go to the next cell. An HTML `caption` before the first row is a
  centred block before the table; a table without rows makes no events. The end tag of an HTML
  table ends the cells, rows and paragraphs left open in it; a table open at the end of its
  document ends there. The rows of `tfoot` stay where the source has them. Markdown pipe tables are not read (their lines stay text): telling
  a table from text needs the line after its header line, which the line reader does not keep.
  Off, the events of version 5: an HTML table is `[Table omitted]` and an FB2 table its text.
- EPUB 2 and 3 (`HtmlSource::epub`; `EpubBook` once the package is read): container, OPF package
  (`read_package`), spine, NCX and nav tables of contents (`read_toc`). Spine documents are read
  one after the other, each from a new page (`PageBreak` between them; every document is a part of
  the paginator's HTML rules and ends with a page of its own), with pages numbered through the
  book; the position of an event is its document's index in the spine and its offset in it. The
  source emits an `Anchor` for each id the table of contents points at, so that an entry with a
  fragment can start on the page the paginator binds it to. The book language selects the
  hyphenation patterns. Each document starts afresh (in a block of its own, left to right), so the
  source starts at any document of the spine (`EventSource::seek_part`, before the first pull): the
  book's language, then the events of the whole book from that document on, as a page cache that
  has the documents before it laid out needs them. The manifest's style sheets apply to every
  document; a book with a style sheet that is missing or larger than 64 KiB is read without any.
  The archive is opened once, for the package, and kept (its index, below) for every document and
  picture until the book ends; before it is used it is checked to be the same file by its size and
  time, and a changed one, or one whose lookup failed (the document or picture is then tried
  again), is opened again. The pictures go to the image sink of `open`, which reads the zip entry
  in 4 KiB pieces, polling `should_abort`. A picture that could not be converted for a reason that
  may pass (a failing card) is an error of the batch, not a placeholder: the next batch asks for it
  again. A document missing from the archive or damaged has no events; any other read error (also
  an archive that cannot be opened) leaves the source where it was, and the next batch opens the
  document again and skips to the last markup read.
- FB2 (`Fb2Source`), also from a zip archive, with the rule `LongBlocks::MovingMark` (a paragraph of
  more than 512 words is laid out by its complete lines as its words come). Read once, front to
  back, with continuous page numbers; every `<section>` starts a page and a chapter, named by its
  first `<title>`; titles and subtitles are centred and bold, `<emphasis>` italic, `<strong>` bold;
  `<empty-line/>`, titles, poems, stanzas, cites, epigraphs and annotations add empty lines;
  `<lang>` is the `Language` of the text, as the book gives it (`Fb2Source::language`); only the
  first `<body>` is read. The pictures go to the image sink of `open`: their `<binary>` is decoded
  only when a picture is not converted yet, and the paginator places them. Each event carries its
  offset in the decoded text (UTF-8 without the byte order mark, as the XML reader reads it); the
  source keeps the file open between batches (an archive entry cannot be sought in) and frees its
  markup buffer. A read error, or markup that cannot be read, leaves the source where it was: the
  next batch opens the book again and skips to the last markup read. `should_abort` is polled every
  256 elements and texts, and around each picture.
- HTML and XHTML (`HtmlSource`, also the source of the documents of EPUB), with the HTML rules and
  `LongBlocks::MarkAtSoftBreak`: block and inline elements, lists, `pre`, hidden elements left
  out (a picture that cannot be shown `[Image]`), tables as rows of cells (above; the `Marker`
  `[Table omitted]` with `CssRules::tables` off), pictures between blocks, margins and paddings as block `Insets` and `SpaceBelow`,
  `<br>` as `LineBreak`; a whole `.html` file takes its headings as chapters. `should_abort` is
  polled every 256 elements and texts, after each 4 KiB of skipped text, and around each picture.
  `Html5Normalizer` makes real-world HTML acceptable to the XML parser on the fly; `lookup_entity`
  holds the named entities, a table generated once from PapyriX and kept as code.
- CSS (`html::css`), compiled once per book so that styling an element allocates nothing.
  Selectors: a tag or `*`, up to two classes and an id, and one ancestor before the subject with a
  descendant (`div.poem p`) or child combinator (`ol > li`), ordered by specificity and then by
  order, the `style` attribute after them and `!important` declarations last; tags match in any
  case. Other selectors (attributes, pseudo-classes, sibling combinators, a third compound) are
  left out rather than matched too widely. Properties: `text-align`, `font-style`, `font-weight`,
  `direction` (with the `dir` attribute: `Direction::Ltr` or `Rtl` to the end of the element,
  then `Auto`), `margin*` and `padding*` (block `Insets`), `display` (`none` hides, `block` and
  `inline` make an element a block or keep it in the line), `text-indent` (`Block::indent`, also
  inherited; 0 after a line break; a hanging indent is none), `white-space` (`pre`, `pre-wrap`
  and `break-spaces` keep spaces and line breaks, `pre-line` line breaks, `nowrap` joins the words
  with no-break spaces) and `break-before`, `break-after` and `page-break-*` (`Block::break_before`).
  Parser version 3: `font-size` (`Block::size` in percent of the body text, `InlineStyle::size`
  in percent of the block's; keywords, `em`, `%`, `smaller` and `larger` relative to the parent,
  `rem` to the size of `html`, `px` against 16 and `pt` against 12 to the body text, within half
  and three times it, other units and bare numbers left out; the sizes of `html` and `body`
  leave the body text at the reader's size; `small`, `sub` and `sup` smaller and `big` larger by
  default, `sup` raised and `sub` lowered (`InlineStyle::baseline`); a heading only by a size of
  its own, else the layout gives it the size of its level), `line-height` (`Block::line_height`
  in percent of the font size: a number inherited as a factor, `%`, `em` and `px` as the length
  they compute to, other units left out, `normal` the font's; that of `html` and `body` gives way
  to the reader's line spacing), `font-variant: small-caps` (a word of the value;
  `InlineStyle::small_caps`; the `font` shorthand is not read), and `glue` for the part of a word
  after a change of style (`note<sup>12</sup>`, `<b>bold</b>er`), which goes on as one word.
  `CssRules` turns each part off (`BookEvents::set_css_rules`, also read by FB2 and Markdown for
  `notes`, `links` and `tables`; `CssRules::NONE` every part off, `VERSION_2` to `VERSION_5`
  the parts of those versions, `CURRENT` (`VERSION_6`) every part on).
- Markdown (`MarkdownSource`), with the rule `LongBlocks::KeepLastLine` (a paragraph of more than
  512 words is laid out by its complete lines at the end of each line of the file). Headers
  (centred, bold, and chapters with their words as titles), bold, italic, lists, block quotes and
  inline code (italic); code fences and images become markers, links are `LinkStart` and
  `LinkEnd` (above), headings `Target`s. As in the
  C++ firmware, every line is tokenized on its own, so styles end with the line, and the lines right
  after a header, a quote line, a code fence or a rule are dropped until a blank line or the next
  block opens. Every line ends with a soft break, also a dropped one, so the paginator polls for an
  abort as it goes. The encoding comes from the first 512 bytes and the language from the first 4
  KiB, the first Arabic word turns the rest right-to-left, a word is cut after `MAX_WORD_BYTES`
  (200) bytes, and a line of more than `MAX_LINE_BYTES` (64 KiB) at its last white space. Each event
  carries its offset in the decoded text (UTF-8, without the byte order mark and carriage returns);
  between batches the source closes the file and frees its line, and reads the line again if it
  stopped inside it (a line that is not the same then is an error). A read error leaves the source
  where it was, so a later batch goes on.
- Plain text (`TextSource`), with the rule `LongBlocks::Cut`. A blank line ends a paragraph, a line
  break inside one is a space; the encoding (`detect_encoding`: UTF-8 with or without a byte order
  mark, Windows-1251, KOI8-R or Windows-1252) and the language of the hyphenation patterns come from
  the first 4 KiB, the first Arabic word turns the rest right-to-left, and a run of more than
  `MAX_WORD_BYTES` (100) bytes without white space is cut at a character boundary. UTF-16 is not
  supported: such a file is read in one of the encodings above, as garbage. Each event carries the
  offset of its word in the decoded text (UTF-8, without the byte order mark and carriage returns,
  words in NFC); between batches the source closes the file and frees its 4 KiB chunk.
- `Utf8Source`: text or XML in UTF-8, Windows-1251, KOI8-R or Windows-1252, from the XML
  declaration, an HTML `<meta charset>` or byte statistics; UTF-16 is not supported.
- `ZipArchive`: stored and deflated entries (`miniz_oxide`), streamed with one 32 KiB inflate
  window; the CRC-32 of every entry read to the end is checked. No zip64, encryption or multi-disk
  archives. Opening reads the end record (searched backwards in 1 KiB pieces) and the central
  directory (in 2 KiB pieces) once, into an index of 8 bytes an entry: the 32-bit FNV-1a hash of
  its name and where its record is (a name longer than 1 KiB refuses the archive). `find` looks a
  name up by its hash and reads the records of the entries with that hash (one, but for a
  collision; at most four, a fifth makes the directory damaged; a record with a longer stored name
  is passed over unread) for the name, the sizes and where the data is (`entry` is the same, with
  an error for a missing name; `lookups` shares one opening of the file among many names);
  `entries` reads the directory again in order. Only the index stays: each lookup and each `read`
  opens the file again, so entries can be read side by side and an archive kept for a book holds no
  file; `is_current` tells whether the file changed (its size and time) since it was opened.
  `ZipLimits` caps the entries (8 bytes each, 10,000 by default) and the bytes of the directory (4
  MiB, which bound only the time to open it); `open_with` takes them, as do `open` (for the sources
  it makes), `find_cover` and `book_metadata`.
- Pictures in EPUB and FB2 books: the sources hand each picture to the `ImageSink` by its key
  (an EPUB path, an FB2 binary id) with a `PictureBytes` that reads it only when the sink asks
  (an EPUB entry of type JPEG, PNG or BMP by its extension, in 4 KiB pieces; a decoded FB2
  `<binary>`; at most 16 MiB of either). A picture the sink shows is an `Image` event, one it
  finds broken a `[Image]` or `[Image: alt text]` placeholder, one too small to see nothing.
- `cover`: `find_cover` looks for the cover in the order of the C++ firmware (an image next to
  the book, named after it or `cover`; the EPUB cover declarations, cover pages, whose largest
  picture comes first, the landmarks and the usual paths; the FB2 `<coverpage>`, decoded from
  its `<binary>`) and gives each image it finds to the caller's converter until one converts
  (`CoverStep`); images inside the book are copied into the working folder for it and removed
  after. `book_metadata` reads the title and author.
- Every source is resumable: a consumer may pause it after any event and go on later, and
  `should_abort` is polled during long work.

## Limits and security

Every buffer that depends on the input has a limit; damage or a hostile book ends in an error or
a shortened book, never in a panic or unbounded memory.

| Where | Limit |
|---|---|
| Archive entry unpacked by `open` | 64 MiB (`MAX_UNPACKED_BYTES`) |
| Zip directory | 10 000 entries and 4 MiB by default (`ZipLimits`, the caller's); an index of 8 bytes an entry, the directory read through 2 KiB |
| XML parsers | 10 000 open elements (`MAX_OPEN_ELEMENTS`) or 64 KiB of their names (`MAX_OPEN_NAME_BYTES`); 128 KiB per event in FB2 and HTML (`MAX_EVENT_BYTES`) |
| Nesting | 100 levels in FB2 and HTML (`MAX_DEPTH`) and in NCX (`MAX_NCX_DEPTH`) |
| Words | 200 bytes in FB2, HTML and Markdown (`MAX_WORD_BYTES`) |
| Notes | ids of 256 bytes in HTML and 128 in FB2, Markdown labels of 64 bytes; a longer one names no note; one link to a note open at a time |
| Links | one open at a time; ids as for notes (256 bytes in Markdown anchors), a longer one makes no link or target; external URLs and paths cut to 256 bytes; one `Target` per element |
| Markdown | 64 KiB per line (`MAX_LINE_BYTES`) |
| HTML normalizer | 32 KiB per run of text (`TEXT_RUN_BYTES`) |
| CSS | 64 KiB per style sheet (`MAX_STYLE_SHEET_BYTES`), 512 selectors (`MAX_SELECTORS`) and 2048 declarations (`MAX_DECLARATIONS`) per book, 38 KiB at most; 16 KiB of declarations per rule, 64 rules applied to one element |
| EPUB package | 4 MiB package file, 10 000 manifest and 10 000 spine items, 1 KiB per `href` |
| Pictures | 16 MiB per image file (`MAX_IMAGE_FILE_BYTES`) |
| Covers | 512 KiB EPUB cover image, 64 KiB cover page, 16 MiB decoded FB2 cover |
| Chapters | 1000 entries of an EPUB table of contents (`MAX_TOC_ENTRIES`), 1000 FB2 binaries indexed, 120 bytes of a Markdown chapter title (`MAX_MARKDOWN_TITLE_BYTES`) |

- `tests/hostile.rs` opens every file of `testdata/books/hostile` as the library does and pulls
  its events to the end, on its own thread, within 60 s and 50 million events.
- Eleven fuzz targets cover the archive reader and every parser (see [Fuzzing](#fuzzing)).
- No `unsafe` code (`unsafe_code = "forbid"` in `[workspace.lints.rust]`), and no `unwrap`,
  `expect` or `panic!` outside tests.

## Usage

```rust,ignore
use std::path::Path;

use paperust_doc::{Event, EventSource};
use paperust_formats::cover::{CoverStep, find_cover};
use paperust_formats::{BookSource, Chapters, ZipLimits};

// The working folder of the book: unpacked entries.
let work_dir = Path::new("cache/sample");
let source = BookSource::zip_entry("books/sample.fb2.zip", "sample.fb2");
// No image sink: the pictures are left out.
let mut book = paperust_formats::open(&source, work_dir, None, ZipLimits::DEFAULT)?;
// A layout keys a cache of its pages on the parser version and on its own settings, and
// follows the rules of the format: here `LongBlocks::MovingMark`.
println!("parser {}, rules {:?}", paperust_formats::PARSER_VERSION, book.rules);
let mut words = 0;
while let Some(located) = book.events.next_event()? {
    if let Event::Run { .. } = located.event {
        words += 1;
    }
}
assert!(matches!(book.events.chapters(), Chapters::Events));
println!("{words} runs, {:?}", book.events.progress());

// The cover: the first image the converter takes.
let step = find_cover(
    &source,
    work_dir,
    &mut |image, _should_abort| match std::fs::copy(image, work_dir.join("cover.img")) {
        Ok(_) => CoverStep::Done,
        Err(_) => CoverStep::NotFound,
    },
    &mut || false,
    ZipLimits::DEFAULT,
);
println!("cover: {step:?}");
```

## Building and testing

All tools come from the Nix dev shell (`flake.nix`).

```sh
nix develop -c just check      # cargo fmt --check, clippy -D warnings, tests
nix develop -c just test       # tests only
nix develop -c just books      # regenerate testdata/books
nix develop -c just fuzz 60    # fuzz every target for 60 s
```

The crate depends on two other Paperust libraries, paperust-doc and paperust-text, as git
dependencies on `github.com/paperust/*`. On its own, Cargo fetches them from their main branches
(the repositories are private: git needs access to them, as over SSH with
`url."git@github.com:".insteadOf`, and `CARGO_NET_GIT_FETCH_WITH_CLI=true` lets Cargo use it).
To work on them together, check out every library repository next to this one (Cargo loads every
patch, so all of them must be present) and run `nix develop -c just siblings` once in the
[paperust](https://github.com/paperust/paperust) checkout. It installs the shared Cargo
configuration as `.cargo/config.toml` in the parent directory, which patches the git
dependencies to the sibling checkouts and sets the test-data directories that tests read from
other repositories. See [Development setup](https://github.com/paperust/paperust#development-setup)
and [Library repositories](https://paperust-site.paperust.workers.dev/developers/building/#library-repositories).

The tests of this crate read only its own `testdata`; they read no `PAPERUST_*_DIR` variable and
need no fonts. paperust-app reads the books of this repository through `PAPERUST_FORMATS_DIR`,
and includes `tests/corpus/mod.rs` in its page and cover tests.

CI (`.github/workflows/check.yaml`) checks out this repository alone and fetches the
dependencies in a step of their own (`cargo fetch`, which records the current commits of
paperust-doc and paperust-text in the job's lock), the only one that gets `SIBLINGS_TOKEN`,
through git's environment variables; then `nix develop -c just check` runs offline
(`CARGO_NET_OFFLINE=true`) with no token.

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
  `images.fb2` embed them and `tests/cover.rs` finds them as covers.
- `tests/corpus/mod.rs`: the books of the tests: every book of each format in `testdata/books`
  (also inside archives), and generated ones that reach the corners of each format: 45 texts
  (paragraphs around the 512-word window, Arabic, CJK, legacy encodings, long runs, broken UTF-8,
  random mixtures), 66 Markdown texts (headings, lists, quotes, code, rules, pictures, emphasis
  glued to words, long words and lines, CRLF, footnotes, links to headings, random mixtures), 84
  FB2 books (every
  element, sections and titles in every arrangement, pictures in and between paragraphs,
  references, notes, links, tables of every kind and one past the bounds of the paginator, CDATA,
  broken markup, Windows-1251, Arabic, random mixtures; five also from an archive) and 69 HTML
  documents (the same tables among them), each also as a one-document EPUB, with thirteen EPUB
  books of many documents (missing documents, table of contents fragments, footnotes, notes in
  other documents, links within and between documents and out of the book, notes and links in
  the cells of a table, style sheets,
  pictures of every kind, random books, a style sheet with every selector and property read; four
  documents also from an archive).
- `tests/events.rs` keeps a digest of the events of each of these books: every event with its
  position in its debug form, the end of the events and the progress, with the source paused
  every 97 events; FB2 and EPUB books also with a sink that reads every picture. It checks that
  the positions never go back and that runs and markers are at most `MAX_RUN_BYTES`, and what
  `open` gives for each format. A change of the events fails here on purpose; the digests are
  not blessed, a change that alters them updates them by hand, with the reason. Each format is
  read with the current rules and with those of the version before (the tables of the changes of
  each version list the books it changed: version 4 those with notes, version 5 those with links,
  ids or headings, version 6 those with tables), HTML and EPUB also with those of version 2 and 3.

The pages of these books, laid out with the reader font, are kept by the page tests of
paperust-app (`crates/paperust-app/tests`): the page snapshots of the reference books and the
page digests of every book, in several layouts and batch sizes, which the parsers have kept
since the formats moved onto the events (architecture review, D2: no parity with PapyriX).

## Fuzzing

`fuzz/` is a separate cargo-fuzz workspace with eleven targets: `zip`, `fb2`, `markdown`, `txt`,
`html_normalizer`, `html`, `opf`, `toc`, `css`, `css_book` and `epub`. `css` reads a style sheet by
the current rules and by those of version 1, within its caps, and styles elements with it;
`css_book` puts a style sheet and a document into an EPUB book and reads it to its end. The book targets open the
input as a file of their format, with an image sink that reads every picture, and pull its
events to the end, pausing the source now and then; they check that positions never go back and
runs stay within `MAX_RUN_BYTES`. `zip` also looks every listed name up again and opens the
archive within small limits. They need no fonts and no layout.

```sh
nix develop -c just fuzz-all 120    # every target for 120 s, as the CI is to run them
nix develop -c just fuzz            # every target for 300 s, in parallel
nix develop -c just fuzz 60 zip css # the named targets for 60 s
```

The recipe runs `cargo fuzz` on the stable `rustc` of the dev shell (`RUSTC_BOOTSTRAP=1`),
without a sanitizer, with `-rss_limit_mb=256` and `-timeout=10`. The test books (with
`hostile/`), the books of tables of `fuzz/seeds` (spans, a caption, nesting, unclosed cells,
notes and links in cells) and the test images seed every target; new
inputs go to `fuzz/corpus/<target>`, findings to `fuzz/artifacts/<target>`, logs to `fuzz/logs`.

## Paperust dependencies

Depends on (normal dependencies):
[paperust-doc](https://github.com/paperust/paperust-doc),
[paperust-text](https://github.com/paperust/paperust-text).
Not on paperust-layout, paperust-fonts, paperust-hyphen or paperust-image: the layout and the
conversion of pictures and covers are the caller's. The fuzz workspace also uses paperust-doc.

Used by [paperust-app](https://github.com/paperust/paperust/tree/main/crates/paperust-app) and
[paperust-web](https://github.com/paperust/paperust/tree/main/crates/paperust-web).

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
