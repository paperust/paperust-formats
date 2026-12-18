//! Compares HTML pagination with its snapshot (`testdata/golden/pages/reference.html.txt`) and
//! checks the element handling ported from `ChapterHtmlSlimParser.cpp`.

mod common;

use std::path::{Path, PathBuf};

use paperust_fonts::Style;
use paperust_formats::html::HtmlBook;
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, Page, RenderConfig, TextMeasure};
use paperust_text::Codepoints;

fn testdata(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata")).join(path)
}

/// The configuration of the snapshots: the X4 portrait viewport with a status bar.
fn config() -> RenderConfig {
    RenderConfig {
        font_id: common::READER_SMALL,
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

fn parser(path: &Path) -> HtmlBook {
    HtmlBook::html(path, None, config())
}

fn paginate_with(mut parser: HtmlBook, first_batch: u32) -> (Vec<Page>, HtmlBook) {
    let measure = FontMeasure::new(common::reader_family());
    let mut pages = Vec::new();
    let mut batch = first_batch;
    while parser.has_more_content() {
        let before = pages.len();
        assert!(parser.parse_pages(&measure, &mut |page| pages.push(page), batch, &mut || false), "parse failed");
        assert!(pages.len() > before || !parser.has_more_content(), "no progress after {} pages", pages.len());
        if batch != 0 {
            batch = if pages.len() >= 30 { 50 } else { 5 };
        }
    }
    (pages, parser)
}

fn paginate(path: &Path, first_batch: u32) -> (Vec<Page>, HtmlBook) {
    paginate_with(parser(path), first_batch)
}

/// One line per text line, every word followed by a space, pages separated by a marker.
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

/// Lays out an HTML text and returns its lines as words joined by spaces, with the style of
/// each word marked: `*bold*`, `_italic_`.
fn lines_of(html: &str) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("paperust-html-{}-{}", std::process::id(), html.len()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("doc.html");
    std::fs::write(&path, html).unwrap();
    let (pages, _) = paginate(&path, 0);
    std::fs::remove_dir_all(&dir).unwrap();
    let mut lines = Vec::new();
    for page in &pages {
        for (line, ..) in page.lines() {
            let words: Vec<String> = line
                .words
                .iter()
                .map(|word| {
                    let text = String::from_utf8_lossy(&word.text).into_owned();
                    match word.style {
                        Style::Bold => format!("*{text}*"),
                        Style::Italic => format!("_{text}_"),
                        Style::BoldItalic => format!("*_{text}_*"),
                        Style::Regular => text,
                    }
                })
                .collect();
            lines.push(words.join(" "));
        }
    }
    lines
}

#[test]
fn html_pages_match_the_snapshot() {
    let (pages, parser) = paginate(&testdata("books/reference.html"), 5);
    common::assert_snapshot("reference.html.txt", &dump(&pages));
    let titles: Vec<&str> = parser.sections().iter().map(|section| section.title.as_str()).collect();
    assert_eq!(titles, ["Lorem Ipsum", "Лорем ипсум долор", "Dolor Sit Amet"]);
    let pages_of: Vec<u32> = parser.sections().iter().map(|section| section.page).collect();
    assert_eq!(pages_of[0], 0);
    assert!(pages_of.windows(2).all(|pair| pair[0] < pair[1]), "{pages_of:?}");
    assert_eq!(parser.progress().0, parser.progress().1, "the whole file was read");
}

#[test]
fn batch_size_does_not_change_pages() {
    let path = testdata("books/reference.html");
    let (unlimited, whole) = paginate(&path, 0);
    for batch in [1, 2, 5] {
        let (batched, parser) = paginate(&path, batch);
        assert!(batched == unlimited, "batch size {batch} gives different pages");
        assert_eq!(parser.sections(), whole.sections(), "batch size {batch}");
    }
}

#[test]
fn blocks_emphasis_and_lists() {
    let lines = lines_of(
        "<html><head><title>Not shown</title></head><body>\
         <h2>Head <em>line</em></h2>\
         <p>One <b>bold</b> and <i>italic</i> and <code>code</code>.</p>\
         <ul><li>first</li><li>second</li></ul>\
         <ol><li>one</li><li>two</li></ol>\
         <p>line<br/>break</p>\
         </body></html>",
    );
    assert_eq!(
        lines,
        [
            "*Head* *_line_*",
            // The style changes inside "code.": two words, as in the C++ firmware.
            "One *bold* and _italic_ and _code_ .",
            "\u{2022} first",
            "\u{2022} second",
            "1. one",
            "2. two",
            "line",
            "break",
        ]
    );
}

#[test]
fn skipped_and_replaced_elements() {
    let lines = lines_of(
        "<body><p>before</p>\
         <p hidden=\"\">hidden text</p>\
         <div role=\"doc-pagebreak\">12</div>\
         <a href=\"#x\" aria-hidden=\"true\">anchor</a>\
         <table><tr><td>cell</td></tr></table>\
         <img src=\"a.gif\"/>\
         <img src=\"pic.jpg\" alt=\"A &amp; B\"/>\
         <img src=\"pic.png\"/>\
         <p>after</p></body>",
    );
    assert_eq!(lines, ["before", "_[Table omitted]_", "_[Image: A & B]_", "_[Image]_", "after"]);
}

#[test]
fn entities_and_whitespace() {
    let lines = lines_of("<body><p>a&nbsp;b &mdash; &#1046;&#x416; &unknown; \u{FEFF}c   \n d</p></body>");
    assert_eq!(lines, ["a\u{A0}b \u{2014} ЖЖ c d"]);
}

#[test]
fn preformatted_text_keeps_lines_and_spaces() {
    let lines = lines_of("<body><pre>first  line\n\tindented\n</pre><p>after</p></body>");
    assert_eq!(lines, ["first \u{A0}line", "\u{A0}\u{A0}\u{A0}\u{A0}indented", "after"]);
}

#[test]
fn text_after_a_closed_paragraph_joins_it() {
    // As in the C++ firmware: a block is laid out when the next one starts.
    assert_eq!(lines_of("<body><p>one</p>two<p>three</p></body>"), ["one two", "three"]);
}

#[test]
fn hostile_documents_are_bounded() {
    // Deep nesting; a word of 20 000 letters, cut into parts of 200 bytes; a paragraph of 30 000
    // words, longer than the largest XML event the reader accepts, so it must arrive in pieces.
    let deep = format!("<body>{}text{}</body>", "<div>".repeat(5000), "</div>".repeat(5000));
    assert_eq!(lines_of(&deep), ["text"]);
    let long_word = format!("<body><p>{}</p></body>", "x".repeat(20_000));
    assert!(lines_of(&long_word).iter().all(|line| line.len() <= 200));
    let long_paragraph = format!("<body><p>{}</p></body>", "word ".repeat(30_000));
    let lines = lines_of(&long_paragraph);
    assert_eq!(lines.iter().map(|line| line.split(' ').count()).sum::<usize>(), 30_000);
    // A million spaces in `pre` make at most one line of no-break spaces before the word.
    let spaces = format!("<body><pre>{}x</pre></body>", " ".repeat(1_000_000));
    let lines = lines_of(&spaces);
    assert_eq!(lines.last().map(|line| line.ends_with('x')), Some(true));
    assert!(lines.iter().map(String::len).sum::<usize>() < 1000, "{} lines", lines.len());
    // Mismatched closing tags do not keep blocks open: alignment comes back to the document's.
    let mismatched = format!("<body>{}<p>text</p></body>", "<h1></span>".repeat(10_000));
    assert_eq!(lines_of(&mismatched), ["text"]);
    // Closing tags before anything opens do not lift the nesting limit.
    let underflow =
        format!("<body>{}{}x{}<p>text</p></body>", "</b>".repeat(5000), "<div>".repeat(5000), "</div>".repeat(5000));
    assert_eq!(lines_of(&underflow), ["x", "text"]);
    // Broken markup ends the document with what was read; nothing panics.
    for broken in ["<body><p>a & b</p></body>", "<body><p>unclosed", "<<<>>>", "", "<p attr=\"x</p>"] {
        let _ = lines_of(broken);
    }
}

#[test]
fn html_books_open_from_files_and_archives() {
    use paperust_formats::{BookSource, open};
    let dir = std::env::temp_dir().join(format!("paperust-html-open-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let html = std::fs::read(testdata("books/reference.html")).unwrap();
    std::fs::write(dir.join("book.htm"), &html).unwrap();
    let zip = common::zip_stored(&[("book.html", &html)]);
    std::fs::write(dir.join("book.html.zip"), zip).unwrap();

    let measure = FontMeasure::new(common::reader_family());
    let mut results = Vec::new();
    for source in
        [BookSource::file(dir.join("book.htm")), BookSource::zip_entry(dir.join("book.html.zip"), "book.html")]
    {
        let mut parser = open(&source, config(), &dir.join("work")).unwrap();
        let mut pages = Vec::new();
        while parser.has_more_content() {
            assert!(parser.parse_pages(&measure, &mut |page| pages.push(page), 5, &mut || false));
        }
        assert_eq!(parser.sections().len(), 3);
        results.push(pages);
    }
    assert!(results[0] == results[1], "the archive must not change the pages");
    // The same pages as the parser opened directly, which the snapshot test checks.
    let (direct, _) = paginate(&testdata("books/reference.html"), 5);
    assert!(dump(&results[0]) == dump(&direct), "opening the book must not change the pages");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An EPUB book of the documents `<name>.xhtml` in this order, with a table of contents of
/// `toc`; documents named `gone*` are in the spine only.
fn epub_book(path: &Path, docs: &[(&str, &str)], toc: &[&str]) {
    let manifest: String = docs
        .iter()
        .map(|(name, _)| format!("<item id=\"{name}\" href=\"{name}.xhtml\" media-type=\"application/xhtml+xml\"/>"))
        .collect();
    let spine: String = docs.iter().map(|(name, _)| format!("<itemref idref=\"{name}\"/>")).collect();
    let nav: String = toc.iter().map(|href| format!("<li><a href=\"{href}\">{href}</a></li>")).collect();
    let mut files: Vec<(String, String)> = vec![
        ("mimetype".into(), "application/epub+zip".into()),
        (
            "META-INF/container.xml".into(),
            r#"<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#.into(),
        ),
        (
            "content.opf".into(),
            format!(
                "<package><metadata><dc:language>en</dc:language></metadata><manifest>{manifest}<item \
                 id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\
                 </manifest><spine>{spine}</spine></package>"
            ),
        ),
        ("nav.xhtml".into(), format!("<html><body><nav epub:type=\"toc\"><ol>{nav}</ol></nav></body></html>")),
    ];
    for (name, body) in docs.iter().filter(|(name, _)| !name.starts_with("gone")) {
        files.push((format!("{name}.xhtml"), format!("<html><body>{body}</body></html>")));
    }
    let stored: Vec<(&str, &[u8])> = files.iter().map(|(name, text)| (name.as_str(), text.as_bytes())).collect();
    std::fs::write(path, common::zip_stored(&stored)).unwrap();
}

/// The chapters of an EPUB book as `(title, page)`, and its page count.
fn chapters(path: &Path, first_batch: u32) -> (Vec<(String, u32)>, usize) {
    let (pages, parser) = paginate_with(HtmlBook::epub(path, config(), None), first_batch);
    (parser.sections().iter().map(|section| (section.title.clone(), section.page)).collect(), pages.len())
}

#[test]
fn table_of_contents_fragments_take_the_page_of_their_first_content() {
    let dir = std::env::temp_dir().join(format!("paperust-html-anchors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let paragraph = "<p>Text of the paragraph, long enough to fill a few lines of the page when repeated.</p>";
    let html = format!(
        "<h1 id=\"top\">Top</h1>{}<div id=\"middle\"></div>{}<h2 id=\"end\">End</h2><span id=\"last\"></span>",
        paragraph.repeat(40),
        paragraph.repeat(40)
    );
    let toc = ["doc.xhtml#top", "doc.xhtml#middle", "doc.xhtml#end", "doc.xhtml#last", "doc.xhtml#absent"];
    epub_book(&dir.join("book.epub"), &[("doc", &html)], &toc);
    let (pages, _) = paginate_with(HtmlBook::epub(dir.join("book.epub"), config(), None), 2);
    let page_of = |text: &str| {
        pages.iter().position(|page| {
            page.lines().any(|(line, ..)| line.words.iter().any(|word| String::from_utf8_lossy(&word.text) == text))
        })
    };
    let (sections, count) = chapters(&dir.join("book.epub"), 2);
    let middle = sections[1].1;
    assert!(middle > 0 && middle < count as u32 - 1, "{middle} of {count}");
    let end = page_of("End").unwrap() as u32;
    let expected = [
        ("doc.xhtml#top", 0),
        ("doc.xhtml#middle", middle),
        ("doc.xhtml#end", end),
        // An id with nothing after it takes the last page of its document.
        ("doc.xhtml#last", count as u32 - 1),
        // One that is not in the document takes its first page.
        ("doc.xhtml#absent", 0),
    ];
    assert_eq!(sections, expected.map(|(title, page)| (title.to_string(), page)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn chapters_of_missing_documents_take_the_next_start_and_never_pass_the_last_page() {
    let dir = std::env::temp_dir().join(format!("paperust-html-gone-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("book.epub");
    let long = "<p>Text of the paragraph, long enough to fill a few lines of the page when repeated.</p>".repeat(60);
    let docs = [("a", long.as_str()), ("gone", ""), ("b", "<p id=\"x\">b</p>"), ("gone2", "")];
    // A fragment into a missing document holds back no chapter after it; it starts where the
    // next document does. A chapter of a missing last document is on the last page, not past it.
    let toc = ["a.xhtml", "gone.xhtml#z", "b.xhtml#x", "gone2.xhtml", "gone2.xhtml#y"];
    epub_book(&path, &docs, &toc);
    for batch in [0, 1, 5] {
        let (sections, count) = chapters(&path, batch);
        let (b, last) = (count as u32 - 1, count as u32 - 1);
        let expected =
            [("a.xhtml", 0), ("gone.xhtml#z", b), ("b.xhtml#x", b), ("gone2.xhtml", last), ("gone2.xhtml#y", last)];
        assert_eq!(sections, expected.map(|(title, page)| (title.to_string(), page)), "batch {batch}");
        assert!(count > 2, "{count} pages");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Lays out an HTML text and returns, for every line, its horizontal offset, its alignment and
/// its text.
fn placed_lines(html: &str) -> Vec<(i16, BlockStyle, String)> {
    let dir = std::env::temp_dir().join(format!("paperust-html-placed-{}-{}", std::process::id(), html.len()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("doc.html"), html).unwrap();
    let (pages, _) = paginate(&dir.join("doc.html"), 0);
    std::fs::remove_dir_all(&dir).unwrap();
    let mut lines = Vec::new();
    for page in &pages {
        for (line, x, _) in page.lines() {
            let words: Vec<String> =
                line.words.iter().map(|word| String::from_utf8_lossy(&word.text).into_owned()).collect();
            lines.push((x, line.style, words.join(" ")));
        }
    }
    lines
}

#[test]
fn style_attributes_indent_align_and_hide() {
    let lines = placed_lines(
        "<body><p style=\"margin-left: 20px; text-align: center\">indented</p>\
         <div style=\"padding-left: 10px\"><p style=\"margin-left: 5px\">nested</p></div>\
         <p style=\"margin-left: 100em\">capped</p>\
         <p style=\"display: none\">hidden</p>\
         <p style=\"font-weight: bold\">heavy <b style=\"font-weight: normal\">light</b></p>\
         <h2 style=\"text-align: left\">Heading</h2>\
         <p>plain</p></body>",
    );
    let summary: Vec<(i16, BlockStyle, &str)> =
        lines.iter().map(|(x, style, text)| (*x, *style, text.as_str())).collect();
    // A horizontal inset is at most two line heights.
    let cap = summary[2].0;
    let line_height = FontMeasure::new(common::reader_family()).line_height();
    assert_eq!(i32::from(cap), 2 * line_height);
    assert_eq!(
        summary,
        [
            (20, BlockStyle::Center, "indented"),
            (15, BlockStyle::Justified, "nested"),
            (cap, BlockStyle::Justified, "capped"),
            (0, BlockStyle::Justified, "heavy light"),
            (0, BlockStyle::Left, "Heading"),
            (0, BlockStyle::Justified, "plain"),
        ]
    );
    let styled =
        lines_of("<body><p style=\"font-weight: bold\">heavy <b style=\"font-weight: normal\">light</b></p></body>");
    assert_eq!(styled, ["*heavy* light"]);
}

#[test]
fn vertical_margins_move_the_next_lines_down() {
    let y_of = |html: &str| {
        let dir = std::env::temp_dir().join(format!("paperust-html-y-{}-{}", std::process::id(), html.len()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("doc.html"), html).unwrap();
        let (pages, _) = paginate(&dir.join("doc.html"), 0);
        std::fs::remove_dir_all(&dir).unwrap();
        pages[0].lines().map(|(.., y)| y).collect::<Vec<_>>()
    };
    let plain = y_of("<body><p>one</p><p>two</p></body>");
    let spaced = y_of("<body><p style=\"margin-bottom: 30px\">one</p><p style=\"margin-top: 10px\">two</p></body>");
    assert_eq!(spaced[0], plain[0]);
    assert_eq!(spaced[1], plain[1] + 40, "the bottom of one and the top of the next add up");
}

#[test]
fn unclosed_paragraphs_do_not_end_a_long_book() {
    // Old HTML leaves `<p>` and `<dd>` unclosed, so every paragraph stays open in the XML
    // reader: more of them than the reader may keep open must still be read to the end.
    let body: String = (0..12_000).map(|i| format!("<dd>p{i}\n")).collect();
    let lines = lines_of(&format!("<html><body>{body}<p>LAST</body></html>"));
    let words: Vec<&str> = lines.iter().flat_map(|line| line.split(' ')).collect();
    assert_eq!(words.len(), 12_001, "every paragraph is read");
    assert_eq!((words[0], words[11_999], words[12_000]), ("p0", "p11999", "LAST"));
}
