#!/usr/bin/env python3
"""Generates the deterministic reference books in testdata/books.

Also writes testdata/books/hostile: damaged and malicious files that every parser must turn into
an error or a book, without a panic, unbounded memory or unbounded time (tests/hostile.rs).

The same text is written as EPUB, FB2 (also zipped), HTML, Markdown and TXT, so the C++ oracle and the Rust
code lay out identical input. Output is byte-stable: fixed timestamps, no randomness.
"""
import hashlib
import io
import struct
import sys
import warnings
import zipfile
from pathlib import Path

EN = [
    "The reader opens a book and counts the words that fit on one line of the panel.",
    "Hyphenation divides extraordinarily long words, such as internationalization or "
    "counterrevolutionary, so that justification does not stretch the spaces uncomfortably.",
    "Short line.",
    "Numbers like 3.14159 and 2026-12-11, URLs like https://example.org/a/very/long/path, and "
    "punctuation — dashes, “quotes”, ellipses… — must stay attached to their words.",
]
RU = [
    "Читатель открывает книгу и считает слова, которые помещаются в одну строку экрана.",
    "Переносы разделяют чрезвычайно длинные слова, например "
    "достопримечательность или человеконенавистничество, чтобы выключка не растягивала пробелы.",
    "Короткая строка.",
    "«Кавычки», тире — и многоточие… должны оставаться рядом со своими словами; то же касается "
    "чисел вроде 3,14159 и дат вроде 11.12.2026.",
]
CHAPTERS = [
    ("Chapter One", EN, "en"),
    ("Глава вторая", RU, "ru"),
    ("Chapter Three", EN[::-1] + RU, "en"),
]
REPEAT = 12  # enough text for several pages per chapter
TITLE, AUTHOR = "PapyriX Reference Book", "Papyrix Tests"


def esc(text):
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def paragraphs(chapter):
    _, base, _ = chapter
    for round_index in range(REPEAT):
        for index, text in enumerate(base):
            yield f"{text} ({round_index + 1}.{index + 1})"


def xhtml(chapter):
    title, _, lang = chapter
    body = "".join(f"<p>{esc(p)}</p>\n" for p in paragraphs(chapter))
    emphasis = "<p>Styled: <b>bold</b>, <i>italic</i>, <b><i>both</i></b>.</p>\n"
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        f'<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="{lang}" lang="{lang}"><head><title>{esc(title)}</title>'
        '<link rel="stylesheet" type="text/css" href="style.css"/></head>\n'
        f"<body><h1>{esc(title)}</h1>\n{emphasis}{body}</body></html>\n"
    )


def write_epub(path):
    container = (
        '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
        '<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>'
        "</rootfiles></container>"
    )
    items = "".join(
        f'<item id="c{i}" href="c{i}.xhtml" media-type="application/xhtml+xml"/>' for i in range(len(CHAPTERS))
    )
    spine = "".join(f'<itemref idref="c{i}"/>' for i in range(len(CHAPTERS)))
    opf = (
        '<?xml version="1.0" encoding="utf-8"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" '
        'unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
        f'<dc:title>{TITLE}</dc:title><dc:creator>{AUTHOR}</dc:creator><dc:language>en</dc:language>'
        '<dc:identifier id="id">papyrix-reference-1</dc:identifier></metadata><manifest>'
        '<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>'
        f'<item id="css" href="style.css" media-type="text/css"/>{items}</manifest>'
        f'<spine toc="ncx">{spine}</spine></package>'
    )
    points = "".join(
        f'<navPoint id="n{i}" playOrder="{i + 1}"><navLabel><text>{esc(c[0])}</text></navLabel>'
        f'<content src="c{i}.xhtml"/></navPoint>'
        for i, c in enumerate(CHAPTERS)
    )
    ncx = (
        '<?xml version="1.0" encoding="utf-8"?><ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">'
        f'<head><meta name="dtb:uid" content="papyrix-reference-1"/></head><docTitle><text>{TITLE}</text></docTitle>'
        f"<navMap>{points}</navMap></ncx>"
    )
    css = "h1 { text-align: center; }\np { text-align: justify; margin: 0; }\n"
    files = [("mimetype", "application/epub+zip", zipfile.ZIP_STORED), ("META-INF/container.xml", container, None),
             ("OEBPS/content.opf", opf, None), ("OEBPS/toc.ncx", ncx, None), ("OEBPS/style.css", css, None)]
    files += [(f"OEBPS/c{i}.xhtml", xhtml(c), None) for i, c in enumerate(CHAPTERS)]
    with zipfile.ZipFile(path, "w") as archive:
        for name, content, method in files:
            info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED if method is None else method
            info.external_attr = 0o644 << 16
            archive.writestr(info, content)


def write_fb2(path):
    sections = "".join(
        f"<section><title><p>{esc(c[0])}</p></title>" + "".join(f"<p>{esc(p)}</p>" for p in paragraphs(c)) + "</section>\n"
        for c in CHAPTERS
    )
    path.write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">'
        f"<description><title-info><author><first-name>Papyrix</first-name><last-name>Tests</last-name></author>"
        f"<book-title>{TITLE}</book-title><lang>en</lang></title-info></description>\n<body>{sections}</body></FictionBook>\n",
        encoding="utf-8",
    )


def write_zip(path, entries):
    """A deflated zip archive of `(name, content)` entries with fixed timestamps."""
    with zipfile.ZipFile(path, "w") as archive:
        for name, content in entries:
            info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            archive.writestr(info, content)


def write_archives(out):
    """Archives for the reader: single-book archives and a library browsed like a folder."""
    fb2 = (out / "reference.fb2").read_bytes()
    txt = (out / "reference.txt").read_bytes()
    md = (out / "features.md").read_bytes()
    # One book of the named format; the other file is ignored.
    write_zip(out / "reference.fb2.zip", [("readme.txt", b"not the book"), ("reference.fb2", fb2)])
    write_zip(out / "reference.txt.zip", [("reference.txt", txt)])
    write_zip(out / "features.md.zip", [("docs/features.md", md), ("docs/cover.jpg", b"jpeg")])
    # Two text files: not a single book, so the reader shows the archive as a folder.
    write_zip(out / "two.txt.zip", [("first.txt", b"first text\n"), ("second.txt", b"second text\n")])
    write_zip(
        out / "library.zip",
        [
            ("reference.fb2", fb2),
            ("\u041f\u0440\u043e\u0437\u0430/reference.txt", txt),
            ("\u041f\u0440\u043e\u0437\u0430/\u0421\u0431\u043e\u0440\u043d\u0438\u043a/features.md", md),
            ("cover.jpg", b"jpeg"),
            ("__MACOSX/._reference.fb2", b"junk"),
        ],
    )


def write_html(path):
    body = "".join(f"<h1>{esc(c[0])}</h1>\n" + "".join(f"<p>{esc(p)}</p>\n" for p in paragraphs(c)) for c in CHAPTERS)
    path.write_text(f"<html><head><title>{TITLE}</title></head>\n<body>\n{body}</body></html>\n", encoding="utf-8")


def write_markdown(path):
    parts = [f"# {c[0]}\n\n" + "\n\n".join(paragraphs(c)) + "\n" for c in CHAPTERS]
    path.write_text("\n".join(parts), encoding="utf-8")


def write_markdown_features(path):
    """Markdown with every construct the reader handles.

    Paragraphs are single lines shorter than 508 bytes: the C++ parser reads longer lines in
    pieces and joins words across the pieces, which the Rust parser deliberately does not copy.
    """
    filler = " ".join(EN[1:2] * 2)
    parts = [
        "# Markdown Features",
        "Plain paragraph with **bold words**, *italic words*, __more bold__, _more italic_ and `inline code`. " + filler,
        "## Lists",
        "- first item with a long text that wraps over more than one line of the reading panel, to check alignment",
        "- second *item*",
        "* third item",
        "+ fourth item",
        "1. ordered one",
        "2. ordered two",
        "12. ordered twelve",
        "300. ordered three hundred",
        "### Quotes and rules",
        "> A quoted line that is long enough to wrap around the edge of the reading panel at least once.",
        "> Second quoted line.",
        "---",
        "***",
        "Text after the rules with a [link text](https://example.org/page) and an image ![alt text](cover.png) inside.",
        "#### Code",
        "```rust",
        "fn main() { println!(\"hello\"); }",
        "```",
        "Escapes: \\*not italic\\* \\_not italic\\_ \\# not a header, snake_case_name and 2*3*4, ~~struck~~ text.",
        "####### seven hashes are not a header",
        "#no space is not a header",
        "Смешанный абзац: **жирный текст**, *курсив* и `код`. " + RU[1],
    ]
    path.write_text("\n\n".join(parts) + "\n", encoding="utf-8")


def write_txt(path):
    parts = [c[0] + "\n\n" + "\n\n".join(paragraphs(c)) + "\n" for c in CHAPTERS]
    path.write_text("\n".join(parts), encoding="utf-8")


def noise(size, seed):
    """Deterministic pseudo-random bytes (stable across Python versions, unlike `random`)."""
    out = bytearray()
    counter = 0
    while len(out) < size:
        out += hashlib.sha256(f"{seed}:{counter}".encode()).digest()
        counter += 1
    return bytes(out[:size])


def zip_bytes(entries, method=zipfile.ZIP_DEFLATED):
    """A zip archive of `(name, content)` entries as bytes, with fixed timestamps. Duplicate names
    are allowed: hostile archives use them."""
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as archive, warnings.catch_warnings():
        warnings.simplefilter("ignore", UserWarning)
        for name, content in entries:
            info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = method
            info.external_attr = 0o644 << 16
            archive.writestr(
                info,
                content,
                compresslevel=9 if method == zipfile.ZIP_DEFLATED else None,
            )
    return buffer.getvalue()


def central_records(data):
    """Offsets of the central directory records of an archive."""
    offsets, at = [], data.find(b"PK\x01\x02")
    while at >= 0:
        offsets.append(at)
        at = data.find(b"PK\x01\x02", at + 4)
    return offsets


def epub_bytes(chapters, spine=None, css=None, ncx=None, container=None):
    """A small EPUB: `chapters` are `(name, xhtml)`; `spine` lists names in reading order."""
    container = container or (
        '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
        '<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>'
        "</rootfiles></container>"
    )
    names = [name for name, _ in chapters]
    items = "".join(
        f'<item id="i{i}" href="{n}" media-type="application/xhtml+xml"/>'
        for i, n in enumerate(names)
    )
    if css is not None:
        items += '<item id="css" href="style.css" media-type="text/css"/>'
    if ncx is not None:
        items += '<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>'
    refs = "".join(
        f'<itemref idref="i{names.index(n)}"/>'
        for n in (spine if spine is not None else names)
    )
    opf = (
        '<?xml version="1.0" encoding="utf-8"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0">'
        '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Hostile</dc:title></metadata>'
        f"<manifest>{items}</manifest><spine{' toc="ncx"' if ncx is not None else ''}>{refs}</spine></package>"
    )
    entries = [
        ("mimetype", "application/epub+zip"),
        ("META-INF/container.xml", container),
        ("OEBPS/content.opf", opf),
    ]
    entries += [(f"OEBPS/{name}", body) for name, body in chapters]
    if css is not None:
        entries.append(("OEBPS/style.css", css))
    if ncx is not None:
        entries.append(("OEBPS/toc.ncx", ncx))
    return zip_bytes(entries)


def xhtml_page(body):
    return f'<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>'


NESTING = 1_000_000  # elements opened and never closed, or closed only at the very end
# A table of contents is read whole and refused above 4 MiB, so its nesting must fit in that.
TOC_NESTING = 50_000


def write_hostile(out):
    """Damaged and malicious books. Large ones are zipped: they compress to a few kilobytes."""
    out.mkdir(parents=True, exist_ok=True)
    books = out.parent
    epub = (books / "reference.epub").read_bytes()
    fb2 = (books / "reference.fb2").read_bytes()
    text = (books / "reference.txt").read_text(encoding="utf-8")
    files = {}

    # Cut short: in the middle of the archive directory, of a tag, of a UTF-8 sequence.
    files["truncated.epub"] = epub[: len(epub) // 2]
    files["truncated-directory.epub"] = epub[:-30]
    files["truncated.fb2"] = fb2[: fb2.index("достопримечательность".encode()) + 7]
    files["truncated.fb2.zip"] = (books / "reference.fb2.zip").read_bytes()[:-40]
    files["empty.epub"] = b""
    files["empty.fb2"] = b""
    files["garbage.epub"] = noise(64 * 1024, "epub")
    files["garbage.fb2"] = noise(64 * 1024, "fb2")
    files["garbage.html"] = noise(64 * 1024, "html")

    # Compression bombs: 200 MiB of text in a small archive, and one whose directory lies about
    # the size (so the stated limit passes and only the data check can stop it).
    bomb = b"a " * (100 * 1024 * 1024)
    files["bomb.txt.zip"] = zip_bytes([("bomb.txt", bomb)])
    lying = bytearray(zip_bytes([("bomb.txt", bomb)]))
    for record in central_records(lying):
        lying[record + 24 : record + 28] = struct.pack("<I", 1000)
    files["bomb-lying-size.txt.zip"] = bytes(lying)
    # A chapter of 100 MiB of blanks: no page comes out until the parser has read all of it.
    files["bomb.epub"] = epub_bytes(
        [("c.xhtml", xhtml_page("<p>" + " " * (100 * 1024 * 1024) + "end</p>"))]
    )

    # A spine that repeats one document far more often than any book does.
    files["spine-loop.epub"] = epub_bytes(
        [("c.xhtml", xhtml_page("<p>Again.</p>"))], spine=["c.xhtml"] * 50_000
    )
    # A spine pointing at the package itself and out of the archive; the package name appears
    # twice in the archive.
    files["spine-self.epub"] = epub_bytes(
        [
            ("c.xhtml", xhtml_page("<p>Text.</p>")),
            ("content.opf", "x"),
            ("../META-INF/container.xml", "y"),
        ]
    )
    files["no-package.epub"] = zip_bytes(
        [("mimetype", "application/epub+zip"), ("META-INF/container.xml", "<c/>")]
    )

    # Deep nesting.
    files["nested.html.zip"] = zip_bytes(
        [
            (
                "nested.html",
                "<html><body>" + "<div>" * NESTING + "deep" + "</div>" * NESTING,
            )
        ]
    )
    files["nested.fb2.zip"] = zip_bytes(
        [
            (
                "nested.fb2",
                '<?xml version="1.0" encoding="utf-8"?><FictionBook><body>'
                + "<section>" * NESTING
                + "<p>deep</p>"
                + "</section>" * NESTING
                + "</body></FictionBook>",
            )
        ]
    )
    files["nested.epub"] = epub_bytes(
        [("c.xhtml", xhtml_page("<span>" * NESTING + "deep" + "</span>" * NESTING))]
    )
    files["nested-toc.epub"] = epub_bytes(
        [("c.xhtml", xhtml_page("<p>Text.</p>"))],
        ncx="<ncx><navMap>"
        + '<navPoint><navLabel><text>x</text></navLabel><content src="c.xhtml"/>'
        * TOC_NESTING
        + "</navMap></ncx>",
    )
    # Nesting with long element names: the names of open elements add up, not only their count.
    files["long-names.fb2.zip"] = zip_bytes(
        [("long-names.fb2", "<FictionBook><body>" + ("<" + "n" * 1000 + ">") * 5000 + "<p>deep</p></body></FictionBook>")]
    )
    files["nested.md.zip"] = zip_bytes(
        [("nested.md", "> " * NESTING + "deep\n" + "- " * NESTING + "list\n")]
    )

    # Words of 200 letters, the longest a parser keeps, each wider than a line: the costliest
    # text to lay out, since every piece of such a word is measured at every break point.
    files["long-words.html.zip"] = zip_bytes(
        [("long-words.html", "<html><body><p>" + " ".join(["a" * 200] * 300) + "</p></body></html>")]
    )

    # Byte order marks and UTF-16.
    files["bom.txt"] = b"\xef\xbb\xbf" + text.encode("utf-8")
    files["utf16le.txt"] = b"\xff\xfe" + text.encode("utf-16-le")
    files["utf16be.txt"] = b"\xfe\xff" + text.encode("utf-16-be")
    files["utf16le-no-bom.txt"] = text.encode("utf-16-le")
    files["utf16.fb2"] = (
        fb2.decode("utf-8")
        .replace('encoding="utf-8"', 'encoding="UTF-16"')
        .encode("utf-16")
    )
    files["utf16.html"] = ("<html><body><p>" + text + "</p></body></html>").encode(
        "utf-16"
    )
    files["bom.md"] = b"\xef\xbb\xbf# Title\n\nText.\n"

    # Markup that expands: entity definitions (billion laughs) and a huge style sheet.
    laughs = '<!DOCTYPE b [<!ENTITY l0 "ha">' + "".join(
        f'<!ENTITY l{i} "' + f"&l{i - 1};" * 10 + '">' for i in range(1, 10)
    )
    files["laughs.fb2"] = (
        f'<?xml version="1.0" encoding="utf-8"?>{laughs}]><FictionBook><body><section><p>&l9;</p></section></body></FictionBook>'
    ).encode()
    files["huge-css.epub"] = epub_bytes(
        [("c.xhtml", xhtml_page('<p class="a">Styled.</p>'))],
        css=".a { margin: 1em; }\n" * 200_000,
    )
    files["many-rules.epub"] = epub_bytes(
        [("c.xhtml", xhtml_page('<p class="r9">Styled.</p>'))],
        css="".join(f".r{i} {{ margin-left: {i}em; }}\n" for i in range(3000)),
    )

    # An archive whose directory claims far more entries than it holds.
    many = bytearray(zip_bytes([("a.txt", "text")]))
    end = many.rfind(b"PK\x05\x06")
    many[end + 8 : end + 12] = struct.pack("<HH", 65000, 65000)
    files["many-entries.zip"] = bytes(many)

    for name, data in sorted(files.items()):
        (out / name).write_bytes(data.encode("utf-8") if isinstance(data, str) else data)


def main():
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[1] / "testdata" / "books"
    out.mkdir(parents=True, exist_ok=True)
    write_epub(out / "reference.epub")
    write_fb2(out / "reference.fb2")
    write_html(out / "reference.html")
    write_markdown(out / "reference.md")
    write_markdown_features(out / "features.md")
    write_txt(out / "reference.txt")
    write_archives(out)
    write_hostile(out / "hostile")
    for path in sorted(p for p in out.iterdir() if p.is_file()):
        print(f"{path.name}: {path.stat().st_size} bytes")


if __name__ == "__main__":
    main()
