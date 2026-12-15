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

sys.dont_write_bytecode = True  # no __pycache__ next to the generators
import lorem  # noqa: E402

# Lorem ipsum in the place of prose (tools/lorem.py): the sentences keep what the layout tests
# need, long words for hyphenation, numbers, links and punctuation that must stay with their words.
EN = [
    lorem.sentence("la", "en.1", 15),
    lorem.fill("la", "en.2", "{W} {w} {w} {L}, {w} {w} {L} {w} {L}, {w} {w} {w} {w} {L} {w}."),
    "Lorem ipsum.",
    lorem.fill(
        "la",
        "en.4",
        "{W} {w} 3.14159 {w} 2026-12-11, {w} {w} https://example.org/a/very/long/path, {w} "
        "{w} — {w}, “{w}”, {w}… — {w} {w} {w} {w}.",
    ),
]
# The long Cyrillic word that hostile/truncated.fb2 is cut in.
RU_LONG = lorem.long_words("ru", 2, "ru.2")
RU = [
    lorem.sentence("ru", "ru.1", 13),
    lorem.fill("ru", "ru.2", "{W} {w} {L} {w}, {w} ") + f"{RU_LONG[0]} {lorem.words('ru', 1, 'ru.2.or')[0]} {RU_LONG[1]}, "
    + lorem.fill("ru", "ru.2.end", "{w} {w} {w} {w} {w}."),
    "Лорем ипсум.",
    lorem.fill("ru", "ru.4", "«{W}», {w} — {w} {w}… {w} {w} {w} {w}; {w} {w} {w} {w} 3,14159 {w} {w} {w} 11.12.2026."),
]
CHAPTERS = [
    ("Lorem Ipsum", EN, "en"),
    ("Лорем ипсум долор", RU, "ru"),
    ("Dolor Sit Amet", EN[::-1] + RU, "en"),
]
REPEAT = 12  # enough text for several pages per chapter
TITLE, AUTHOR = "Lorem Reference Book", "Lorem Ipsum"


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
    emphasis = "<p>Lorem: <b>ipsum</b>, <i>dolor</i>, <b><i>sit amet</i></b>.</p>\n"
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


def png_gray(width, height):
    """A deterministic 8-bit gray PNG: diagonal bands, so scaling and dithering show."""
    import zlib

    rows = b"".join(
        b"\0" + bytes(((x + 2 * y) // 7 * 37) & 0xFF for x in range(width)) for y in range(height)
    )

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def write_images_epub(path):
    """An EPUB with pictures of every kind the chapter parser places, skips or replaces."""
    images = Path(__file__).resolve().parents[1] / "testdata" / "images"
    pictures = {
        "OEBPS/images/photo.jpg": (images / "jpeg444.jpg").read_bytes(),  # 200 x 150
        "OEBPS/images/palette.png": (images / "png_palette.png").read_bytes(),  # 180 x 120
        "OEBPS/images/broken.png": (images / "png_truncated.png").read_bytes(),
        "OEBPS/images/rule.png": png_gray(300, 4),  # too thin to show
        "OEBPS/images/tall.png": png_gray(600, 1000),  # scaled to the page height
        "OEBPS/images/medium.png": png_gray(300, 500),  # taller than half a page
        "OEBPS/images/wide.png": png_gray(1200, 300),  # scaled to the page width
        "OEBPS/images/anim.gif": b"GIF89a",
    }
    text = [p for p in paragraphs(CHAPTERS[0])]
    one = (
        "<h1>Pictures</h1>\n"
        f"<p>{esc(text[0])}</p>\n<p>{esc(text[1])}</p>\n"
        '<p>Before the photo <img src="images/photo.jpg" alt="A photo"/> after the photo.</p>\n'
        f"<p>{esc(text[2])}</p>\n"
        '<div><img src="../OEBPS/images/rule.png" id="rule"/></div>\n'
        f"<p>{esc(text[3])}</p>\n"
        '<img src="images/tall.png"/>\n'
        f"<p>{esc(text[4])}</p>\n"
        '<p><img src="images/missing.jpg" alt="Lost &amp; found"/></p>\n'
        '<p><img src="images/anim.gif" alt="skipped"/><img src="data:image/png;base64,iVBORw0KGgo="/></p>\n'
        '<p><img src="images/broken.png"/></p>\n'
        + "".join(f"<p>{esc(p)}</p>\n" for p in text[5:16])
        + '<p><img src="images/wide.png"/></p>\n'
        + "".join(f"<p>{esc(p)}</p>\n" for p in text[16:30])
        + '<img src="images/palette.png" id="pic"/>\n'
        + "".join(f"<p>{esc(p)}</p>\n" for p in text[30:34])
    )
    two = (
        "<h1>More pictures</h1>\n"
        + "".join(f"<p>{esc(p)}</p>\n" for p in text[:6])
        + '<p><img src="images/medium.png"/></p>\n'
        + "".join(f"<p>{esc(p)}</p>\n" for p in text[6:9])
        + '<p><img src="images/photo.jpg"/><img src="images/palette.png"/><img src="images/wide.png"/></p>\n'
        + f"<p>{esc(text[9])}</p>\n"
    )
    ncx = (
        '<?xml version="1.0" encoding="utf-8"?><ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">'
        "<navMap>"
        '<navPoint id="a" playOrder="1"><navLabel><text>Pictures</text></navLabel><content src="one.xhtml"/></navPoint>'
        '<navPoint id="b" playOrder="2"><navLabel><text>Palette</text></navLabel><content src="one.xhtml#pic"/></navPoint>'
        '<navPoint id="c" playOrder="3"><navLabel><text>Rule</text></navLabel><content src="one.xhtml#rule"/></navPoint>'
        '<navPoint id="d" playOrder="4"><navLabel><text>More</text></navLabel><content src="two.xhtml"/></navPoint>'
        "</navMap></ncx>"
    )
    data = epub_bytes([("one.xhtml", xhtml_page(one)), ("two.xhtml", xhtml_page(two))], ncx=ncx)
    # Add the pictures to the archive, stored as a book would have them.
    buffer = io.BytesIO(data)
    with zipfile.ZipFile(buffer, "a") as archive:
        for name, content in pictures.items():
            info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_STORED if name.endswith(".jpg") else zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            archive.writestr(info, content)
    path.write_bytes(buffer.getvalue())


def write_fb2(path):
    sections = "".join(
        f"<section><title><p>{esc(c[0])}</p></title>" + "".join(f"<p>{esc(p)}</p>" for p in paragraphs(c)) + "</section>\n"
        for c in CHAPTERS
    )
    path.write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">'
        f"<description><title-info><author><first-name>Lorem</first-name><last-name>Ipsum</last-name></author>"
        f"<book-title>{TITLE}</book-title><lang>en</lang></title-info></description>\n<body>{sections}</body></FictionBook>\n",
        encoding="utf-8",
    )


TH = [
    lorem.sentence("th", "th.1", 12) + " " + lorem.sentence("th", "th.1b", 8),
    lorem.sentence("th", "th.2", 5) + " " + lorem.sentence("th", "th.2b", 3) + " ๑๒๓ " + lorem.words("th", 1, "th.2c")[0],
    lorem.words("th", 1, "th.3")[0],
]
AR = [
    lorem.sentence("ar", "ar.1", 12),
    lorem.fill("ar", "ar.2", "{w} {w} {w} (Lorem Ipsum) «{w} {w}» {w} ١٨٦٥."),
    lorem.sentence("ar", "ar.3", 2),
]
# Scripts the reader has no glyphs or shaping for: their pages must still come out like those of C++.
OTHER_SCRIPTS = [
    (lorem.title("zh", "zh"), [lorem.paragraph("zh", "zh.1", 3), lorem.sentence("zh", "zh.2", 3)]),
    (lorem.title("ja", "ja"), [lorem.paragraph("ja", "ja.1", 3), lorem.sentence("ja", "ja.2", 3)]),
    (lorem.title("ko", "ko"), [lorem.paragraph("ko", "ko.1", 3), lorem.sentence("ko", "ko.2", 2)]),
    (lorem.title("he", "he"), [lorem.paragraph("he", "he.1", 3), lorem.fill("he", "he.2", "{w} {w} (Lorem) {w} 42.")]),
    (lorem.title("hi", "hi"), [lorem.paragraph("hi", "hi.1", 3), lorem.sentence("hi", "hi.2", 2)]),
    (lorem.title("pseudo", "pseudo"), [lorem.paragraph("pseudo", "pseudo.1", 3), lorem.sentence("pseudo", "pseudo.2", 2)]),
    (lorem.title("emoji", "emoji"), [lorem.paragraph("emoji", "emoji.1", 3), lorem.sentence("emoji", "emoji.2", 2)]),
]
SCRIPT_SECTIONS = [(lorem.title("th", "th"), TH), (lorem.title("ar", "ar"), AR)] + OTHER_SCRIPTS


def write_scripts_fb2(path):
    """An FB2 book in many scripts: Thai text without spaces between words, right-to-left Arabic
    and Hebrew, Chinese, Japanese, Korean, Devanagari, pseudo-localised Latin and emoji."""
    sections = "".join(
        f"<section><title><p>{esc(title)}</p></title>"
        + "".join(f"<p>{esc(text)}</p>" for _ in range(4) for text in texts)
        + "</section>\n"
        for title, texts in SCRIPT_SECTIONS
    )
    path.write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">'
        "<description><title-info><book-title>Lorem Scripts</book-title><lang>th</lang></title-info></description>\n"
        f"<body>{sections}</body></FictionBook>\n",
        encoding="utf-8",
    )


# The Cyrillic title of the windows-1251 book.
IMAGES_TITLE = lorem.title("ru", "images")


def write_images_fb2(path):
    """An FB2 book in windows-1251 with pictures of every kind the parser places, skips or replaces.

    C++ skips FB2 pictures, so its pages match only up to the first picture."""
    import base64

    images = Path(__file__).resolve().parents[1] / "testdata" / "images"

    def binary(ident, content, kind="image/png"):
        data = base64.encodebytes(content).decode("ascii")
        return f'<binary id="{ident}" content-type="{kind}">\n{data}</binary>\n'

    text = [p for p in paragraphs(CHAPTERS[0])]
    para = lambda items: "".join(f"<p>{esc(p)}</p>" for p in items)
    body = (
        f"<section><title><p>{IMAGES_TITLE}</p></title>"
        + para(text[:6])
        + '<image l:href="#лорем.jpg"/>'
        + para(text[6:8])
        + '<p>Before the palette <image l:href="#palette.png" alt="Лорем ипсум"/> after the palette.</p>'
        + '<image l:href="#rule.png"/>'
        + para(text[8:10])
        + '<image l:href="#tall.png"/>'
        + para(text[10:12])
        + '<image l:href="#nope.png" alt="Lost &amp; found"/>'
        + '<image l:href="#bad.png"/><image l:href="#anim.gif"/><image l:href="http://example.org/a.png"/>'
        + para(text[12:30])
        + "</section>\n<section><title><p>More</p></title>"
        + para(text[:6])
        + '<image l:href="#medium.png"/>'
        + para(text[6:9])
        + '<image l:href="#лорем.jpg"/><image l:href="#wide.png"/>'
        + para(text[9:12])
        + "</section>"
    )
    binaries = (
        binary("лорем.jpg", (images / "jpeg444.jpg").read_bytes(), "image/jpeg")
        + binary("palette.png", (images / "png_palette.png").read_bytes())
        + binary("rule.png", png_gray(300, 4))
        + binary("tall.png", png_gray(600, 1000))
        + binary("medium.png", png_gray(300, 500))
        + binary("wide.png", png_gray(1200, 300))
        + '<binary id="bad.png" content-type="image/png">iVBORw0KG*oAAAANSUhEUgAA</binary>\n'
        + binary("anim.gif", b"GIF89a\x01\x00\x01\x00\x00\x00\x00;", "image/gif")
    )
    document = (
        '<?xml version="1.0" encoding="windows-1251"?>\n'
        '<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">'
        f"<description><title-info><book-title>{IMAGES_TITLE}</book-title><lang>en</lang>"
        '<coverpage><image l:href="#лорем.jpg"/></coverpage></title-info></description>\n'
        f"<body>{body}</body>\n{binaries}</FictionBook>\n"
    )
    path.write_bytes(document.encode("windows-1251"))


def write_zip(path, entries):
    """A deflated zip archive of `(name, content)` entries with fixed timestamps."""
    with zipfile.ZipFile(path, "w") as archive:
        for name, content in entries:
            info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            archive.writestr(info, content)


# Cyrillic folder names inside library.zip.
LIBRARY = ("Лорем", "Ипсум")


def write_archives(out):
    """Archives for the reader: single-book archives and a library browsed like a folder."""
    fb2 = (out / "reference.fb2").read_bytes()
    txt = (out / "reference.txt").read_bytes()
    md = (out / "features.md").read_bytes()
    # One book of the named format; the other file is ignored.
    write_zip(out / "reference.fb2.zip", [("readme.txt", b"not the book"), ("reference.fb2", fb2)])
    write_zip(out / "reference.txt.zip", [("reference.txt", txt)])
    write_zip(out / "images.fb2.zip", [("images.fb2", (out / "images.fb2").read_bytes())])
    write_zip(out / "features.md.zip", [("docs/features.md", md), ("docs/cover.jpg", b"jpeg")])
    # Two text files: not a single book, so the reader shows the archive as a folder.
    write_zip(out / "two.txt.zip", [("first.txt", b"first text\n"), ("second.txt", b"second text\n")])
    write_zip(
        out / "library.zip",
        [
            ("reference.fb2", fb2),
            (f"{LIBRARY[0]}/reference.txt", txt),
            (f"{LIBRARY[0]}/{LIBRARY[1]}/features.md", md),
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
    f = lambda seed, template: lorem.fill("la", f"md.{seed}", template)  # noqa: E731
    parts = [
        "# Lorem Markdown",
        f(1, "{W} {w} {w} **{w} {w}**, *{w} {w}*, __{w} {w}__, _{w} {w}_ {w} `{w} {w}`. ") + filler,
        "## " + f(2, "{W}"),
        "- " + f(3, "{w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w}, {w} {w} {w}"),
        "- " + f(4, "{w} *{w}*"),
        "* " + f(5, "{w} {w}"),
        "+ " + f(6, "{w} {w}"),
        "1. " + f(7, "{w} {w}"),
        "2. " + f(8, "{w} {w}"),
        "12. " + f(9, "{w} {w}"),
        "300. " + f(10, "{w} {w} {w}"),
        "### " + f(11, "{W} {w} {w}"),
        "> " + f(12, "{W} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w} {w}."),
        "> " + f(13, "{W} {w} {w}."),
        "---",
        "***",
        f(14, "{W} {w} {w} {w} {w} [{w} {w}](https://example.org/page) {w} {w} {w} ![{w} {w}](cover.png) {w}."),
        "#### " + f(15, "{W}"),
        "```rust",
        "fn main() { println!(\"lorem\"); }",
        "```",
        f(16, "{W}: \\*{w} {w}\\* \\_{w} {w}\\_ \\# {w} {w} {w}, {w}_{w}_{w} {w} 2*3*4, ~~{w}~~ {w}."),
        "####### " + f(17, "{w} {w} {w} {w} {w} {w}"),
        "#" + f(18, "{w} {w} {w} {w} {w}"),
        lorem.fill("ru", "md.19", "{W} {w}: **{w} {w}**, *{w}* {w} `{w}`. ") + RU[1],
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
    files["truncated.fb2"] = fb2[: fb2.index(RU_LONG[0].encode()) + 7]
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
    write_images_epub(out / "images.epub")
    write_fb2(out / "reference.fb2")
    write_images_fb2(out / "images.fb2")
    write_scripts_fb2(out / "scripts.fb2")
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
