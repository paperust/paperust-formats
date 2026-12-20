//! The package of an EPUB book: where its parts are, in what order, and what it is called.
//!
//! Port of the container lookup of `Epub.cpp` and of `ContentOpfParser.cpp` of the C++
//! firmware. Differences: a `href` that is not in the archive is looked up again with its
//! `%XX` escapes decoded, and `.` path segments are dropped; of several `dc:title` elements the
//! first is the title, where the C++ parser joins them.

use std::io::{self, Read};

use paperust_text::normalize_nfc;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::html::{attribute_text, reference_text};
use crate::source::{OpenElements, is_damage};
use crate::zip::{Lookups, ZipArchive, ZipEntry};

/// Largest container, package or table of contents file read.
pub(crate) const MAX_PACKAGE_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CONTAINER_BYTES: u64 = 64 * 1024;
const MAX_MANIFEST_ITEMS: usize = 10_000;
const MAX_SPINE_ITEMS: usize = 10_000;
const MAX_TITLE_BYTES: usize = 256;
const MAX_AUTHOR_BYTES: usize = 128;
const MAX_LANGUAGE_BYTES: usize = 32;
pub(crate) const MAX_HREF_BYTES: usize = 1024;
const NCX_MEDIA_TYPE: &[u8] = b"application/x-dtbncx+xml";

/// What the package file says about the book.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EpubPackage {
    pub title: String,
    pub author: String,
    pub language: String,
    /// Paths in the archive of the documents, in reading order.
    pub spine: Vec<String>,
    /// Path of the EPUB 2 table of contents.
    pub toc_ncx: Option<String>,
    /// Path of the EPUB 3 navigation document.
    pub toc_nav: Option<String>,
    /// The references to the cover, in the terms of the C++ firmware's `ContentOpfParser`, as
    /// paths in the archive: the item with the `cover-image` property (`coverImageHref`), the
    /// item named by `<meta name="cover">` or else the `cover-image` one (`coverItemHref`), the
    /// first item with the id `cover`, `cover-image` or `cover_image` (`coverIdHref`) and the
    /// cover page of the guide (`guideCoverPageHref`). Any of them may be an image or a page
    /// that shows one.
    pub cover_image: Option<String>,
    pub cover_item: Option<String>,
    pub cover_id_item: Option<String>,
    pub guide_cover: Option<String>,
    /// Paths of the style sheets.
    pub style_sheets: Vec<String>,
}

pub(crate) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

/// The entry at `path`, or at `path` with its `%XX` escapes decoded.
pub(crate) fn find_entry(archive: &ZipArchive, path: &str) -> io::Result<Option<ZipEntry>> {
    find_entry_in(&mut archive.lookups(), path)
}

/// [`find_entry`] among lookups that share the file.
pub(crate) fn find_entry_in(lookups: &mut Lookups, path: &str) -> io::Result<Option<ZipEntry>> {
    match lookups.find(path)? {
        Some(entry) => Ok(Some(entry)),
        None => percent_decode(path).map_or(Ok(None), |decoded| lookups.find(&decoded)),
    }
}

pub(crate) fn percent_decode(text: &str) -> Option<String> {
    if !text.contains('%') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes.get(index + 1..index + 3).and_then(|pair| std::str::from_utf8(pair).ok());
        match (bytes[index], hex.and_then(|pair| u8::from_str_radix(pair, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                index += 3;
            }
            (byte, _) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// A file of the archive the book can do without, read whole: `None` if it is missing, damaged or
/// larger than `limit`. Other errors are the card's, and the caller tries again later rather
/// than go on without the file.
pub(crate) fn read_optional(archive: &ZipArchive, path: &str, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let skip_damage = |error: io::Error| if is_damage(error.kind()) { Ok(None) } else { Err(error) };
    let entry = match find_entry(archive, path) {
        Ok(Some(entry)) if entry.uncompressed_size <= limit => entry,
        Ok(_) => return Ok(None),
        Err(error) => return skip_damage(error),
    };
    let mut data = Vec::with_capacity(entry.uncompressed_size as usize);
    match archive.read(&entry).and_then(|input| input.take(limit).read_to_end(&mut data)) {
        Ok(_) => Ok(Some(data)),
        Err(error) => skip_damage(error),
    }
}

/// Reads a file of the archive whole, refusing one larger than `limit`.
pub(crate) fn read_entry(archive: &ZipArchive, path: &str, limit: u64) -> io::Result<Vec<u8>> {
    let entry =
        find_entry(archive, path)?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no {path}")))?;
    if entry.uncompressed_size > limit {
        return Err(invalid("a file of the book is too large"));
    }
    let mut data = Vec::with_capacity(entry.uncompressed_size as usize);
    archive.read(&entry)?.take(limit).read_to_end(&mut data)?;
    Ok(data)
}

/// `href` relative to the folder `base` (empty, or ending with `/`), as a path in the archive:
/// `..` goes up, `.` and empty segments are dropped, a fragment is cut off.
pub(crate) fn resolve(base: &str, href: &str) -> String {
    let href = href.split('#').next().unwrap_or(href);
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(href.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

/// The folder of a path in the archive, with its trailing `/`; empty at the top.
pub(crate) fn folder_of(path: &str) -> &str {
    path.rfind('/').map_or("", |slash| &path[..=slash])
}

pub(crate) fn local_name(name: &[u8]) -> &[u8] {
    name.rsplit(|byte| *byte == b':').next().unwrap_or(name)
}

/// The value of an attribute, references expanded, as text of at most `limit` bytes.
pub(crate) fn attribute(element: &BytesStart, key: &[u8], limit: usize) -> Option<String> {
    element
        .attributes()
        .with_checks(false)
        .flatten()
        .find(|attribute| attribute.key.as_ref().as_bytes() == key)
        .map(|attribute| String::from_utf8_lossy(&attribute_text(attribute.value.as_bytes(), limit)).into_owned())
}

/// An XML reader over a file held in memory, tolerant of the errors real books have.
pub(crate) fn xml_reader(data: &[u8]) -> Reader<&[u8]> {
    let mut reader = Reader::from_reader(data);
    let config = reader.config_mut();
    config.expand_empty_elements = true;
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    reader
}

/// Appends text to `out` up to `limit` bytes, not cutting a character.
pub(crate) fn append_bounded(out: &mut String, text: &str, limit: usize) {
    for ch in text.chars() {
        if out.len() + ch.len_utf8() > limit {
            return;
        }
        out.push(ch);
    }
}

/// Collapses runs of ASCII white space (line breaks of a pretty-printed file) to one space and
/// trims, then normalizes to NFC. No-break spaces stay.
pub(crate) fn clean_text(text: &str) -> String {
    let words: Vec<&str> = text.split(|ch: char| ch.is_ascii_whitespace()).filter(|word| !word.is_empty()).collect();
    let mut bytes = words.join(" ").into_bytes();
    normalize_nfc(&mut bytes);
    String::from_utf8(bytes).unwrap_or_default()
}

/// Path of the package file, from `META-INF/container.xml`.
fn package_path(archive: &ZipArchive) -> io::Result<String> {
    let container = read_entry(archive, "META-INF/container.xml", MAX_CONTAINER_BYTES)?;
    let mut reader = xml_reader(&container);
    let mut buffer = Vec::new();
    let mut open_elements = OpenElements::default();
    loop {
        let event = reader.read_event_into(&mut buffer);
        if event.as_ref().is_ok_and(|event| !open_elements.track(event)) {
            return Err(invalid("container.xml names no package file"));
        }
        match event {
            Ok(Event::Start(element)) if local_name(element.name().as_ref().as_bytes()) == b"rootfile" => {
                if let Some(path) = attribute(&element, b"full-path", MAX_HREF_BYTES).filter(|path| !path.is_empty()) {
                    return Ok(resolve("", &path));
                }
            }
            Ok(Event::Eof) | Err(_) => return Err(invalid("container.xml names no package file")),
            Ok(_) => {}
        }
        buffer.clear();
    }
}

/// Reads the package of an EPUB archive.
pub fn read_package(archive: &ZipArchive) -> io::Result<EpubPackage> {
    let path = package_path(archive)?;
    let data = read_entry(archive, &path, MAX_PACKAGE_FILE_BYTES)?;
    Ok(parse_package(&data, folder_of(&path)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    None,
    Title,
    Author,
    Language,
}

/// Parses a package file whose folder in the archive is `base`.
fn parse_package(data: &[u8], base: &str) -> EpubPackage {
    let mut package = EpubPackage::default();
    let mut manifest: Vec<(String, String)> = Vec::new();
    let mut spine_ids: Vec<String> = Vec::new();
    let (mut cover_id, mut cover_by_id, mut cover_by_meta) = (None::<String>, None::<String>, None::<String>);
    let (mut in_metadata, mut in_guide, mut field) = (false, false, Field::None);
    let (mut title_done, mut author_done, mut language_done) = (false, false, false);

    let mut reader = xml_reader(data);
    let mut buffer = Vec::new();
    let mut open_elements = OpenElements::default();
    loop {
        let event = match reader.read_event_into(&mut buffer) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(event) if open_elements.track(&event) => event,
            Ok(_) => break,
        };
        match event {
            Event::Start(element) => {
                let name = element.name();
                let name = local_name(name.as_ref().as_bytes());
                match name {
                    b"metadata" => in_metadata = true,
                    b"guide" => in_guide = true,
                    b"reference" if in_guide && package.guide_cover.is_none() => {
                        let kind = attribute(&element, b"type", 64).unwrap_or_default();
                        if (kind == "cover" || kind == "cover-page")
                            && let Some(href) = attribute(&element, b"href", MAX_HREF_BYTES)
                        {
                            package.guide_cover = Some(resolve(base, &href));
                        }
                    }
                    b"title" if in_metadata && !title_done => field = Field::Title,
                    b"creator" if in_metadata && !author_done => field = Field::Author,
                    b"language" if in_metadata && !language_done => field = Field::Language,
                    b"meta" if in_metadata => {
                        if attribute(&element, b"name", 64).as_deref() == Some("cover") {
                            cover_id = attribute(&element, b"content", MAX_HREF_BYTES);
                        }
                    }
                    b"item" if manifest.len() < MAX_MANIFEST_ITEMS => {
                        let id = attribute(&element, b"id", MAX_HREF_BYTES).unwrap_or_default();
                        let Some(href) = attribute(&element, b"href", MAX_HREF_BYTES) else { continue };
                        let href = resolve(base, &href);
                        let media_type = attribute(&element, b"media-type", 128).unwrap_or_default();
                        let properties = attribute(&element, b"properties", 256).unwrap_or_default();
                        let has_property = |token: &str| properties.split_whitespace().any(|known| known == token);
                        if media_type.as_bytes() == NCX_MEDIA_TYPE && package.toc_ncx.is_none() {
                            package.toc_ncx = Some(href.clone());
                        }
                        if has_property("nav") && package.toc_nav.is_none() {
                            package.toc_nav = Some(href.clone());
                        }
                        if has_property("cover-image") && package.cover_image.is_none() {
                            package.cover_image = Some(href.clone());
                        }
                        if matches!(id.as_str(), "cover" | "cover-image" | "cover_image") && cover_by_id.is_none() {
                            cover_by_id = Some(href.clone());
                        }
                        if cover_id.as_deref() == Some(id.as_str()) {
                            cover_by_meta = Some(href.clone());
                        }
                        if media_type.contains("css") {
                            package.style_sheets.push(href.clone());
                        }
                        manifest.push((id, href));
                    }
                    b"itemref" if spine_ids.len() < MAX_SPINE_ITEMS => {
                        if let Some(id) = attribute(&element, b"idref", MAX_HREF_BYTES) {
                            spine_ids.push(id);
                        }
                    }
                    _ => {}
                }
            }
            Event::End(element) => {
                let name = element.name();
                match local_name(name.as_ref().as_bytes()) {
                    b"metadata" => in_metadata = false,
                    b"guide" => in_guide = false,
                    b"title" if field == Field::Title => {
                        title_done = true;
                        field = Field::None;
                    }
                    b"creator" if field == Field::Author => {
                        author_done = true;
                        field = Field::None;
                    }
                    b"language" if field == Field::Language => {
                        language_done = true;
                        field = Field::None;
                    }
                    _ => {}
                }
            }
            Event::Text(_) | Event::GeneralRef(_) | Event::CData(_) if field != Field::None => {
                let text = match &event {
                    Event::Text(text) => text.as_bytes().to_vec(),
                    Event::CData(text) => text.as_bytes().to_vec(),
                    Event::GeneralRef(reference) => {
                        reference_text(reference.as_bytes()).map(String::into_bytes).unwrap_or_default()
                    }
                    _ => Vec::new(),
                };
                let text = String::from_utf8_lossy(&text);
                let (target, limit) = match field {
                    Field::Title => (&mut package.title, MAX_TITLE_BYTES),
                    Field::Author => (&mut package.author, MAX_AUTHOR_BYTES),
                    _ => (&mut package.language, MAX_LANGUAGE_BYTES),
                };
                append_bounded(target, &text, limit);
            }
            _ => {}
        }
        buffer.clear();
    }

    // The manifest may come after the spine; ids are looked up at the end.
    for id in spine_ids {
        if let Some((_, href)) = manifest.iter().find(|(known, _)| *known == id) {
            package.spine.push(href.clone());
        }
    }
    package.title = clean_text(&package.title);
    package.author = clean_text(&package.author);
    package.language = package.language.trim().to_string();
    package.cover_item = cover_by_meta.or_else(|| package.cover_image.clone());
    package.cover_id_item = cover_by_id;
    package
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zip::tests::build_zip;

    const OPF: &str = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>
      Лорем и&#160;ипсум
    </dc:title>
    <dc:title>Second title</dc:title>
    <dc:creator>Долор &amp; Сит</dc:creator>
    <dc:language> ru </dc:language>
    <meta name="cover" content="img1"/>
  </metadata>
  <spine toc="ncx"><itemref idref="c1"/><itemref idref="missing"/><itemref idref="c2" linear="no"/></spine>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav scripted"/>
    <item id="css" href="../styles/main.css" media-type="text/css"/>
    <item id="img1" href="images/cover%20art.jpg" media-type="image/jpeg"/>
    <item id="c1" href="text/./part%201.xhtml" media-type="application/xhtml+xml"/>
    <item id="c2" href="text/part2.xhtml#start" media-type="application/xhtml+xml"/>
  </manifest>
  <guide><reference type="text" href="text/part2.xhtml"/><reference type="cover" href="text/cover.xhtml#c"/></guide>
</package>"#;

    #[test]
    fn the_package_file_is_read() {
        let package = parse_package(OPF.as_bytes(), "OEBPS/");
        assert_eq!(package.title, "Лорем и\u{A0}ипсум");
        assert_eq!(package.author, "Долор & Сит");
        assert_eq!(package.language, "ru");
        // The spine before the manifest still resolves; an unknown id is skipped.
        assert_eq!(package.spine, ["OEBPS/text/part%201.xhtml", "OEBPS/text/part2.xhtml"]);
        assert_eq!(package.toc_ncx.as_deref(), Some("OEBPS/toc.ncx"));
        assert_eq!(package.toc_nav.as_deref(), Some("OEBPS/nav.xhtml"));
        assert_eq!(package.cover_image, None);
        assert_eq!(package.cover_item.as_deref(), Some("OEBPS/images/cover%20art.jpg"));
        assert_eq!(package.cover_id_item, None);
        assert_eq!(package.guide_cover.as_deref(), Some("OEBPS/text/cover.xhtml"));
        assert_eq!(package.style_sheets, ["styles/main.css"]);
    }

    #[test]
    fn paths_resolve_and_decode() {
        assert_eq!(resolve("OEBPS/", "../a/./b//c.xhtml#x"), "a/b/c.xhtml");
        assert_eq!(resolve("", "../../x"), "x");
        assert_eq!(folder_of("OEBPS/content.opf"), "OEBPS/");
        assert_eq!(folder_of("content.opf"), "");
        let zip = build_zip(&[("OEBPS/part 1.xhtml", b"x", false)]);
        let dir = std::env::temp_dir().join(format!("paperust-epub-find-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.epub"), zip).unwrap();
        let archive = ZipArchive::open(&dir.join("b.epub")).unwrap();
        assert!(find_entry(&archive, "OEBPS/part%201.xhtml").unwrap().is_some());
        assert!(find_entry(&archive, "OEBPS/part 1.xhtml").unwrap().is_some());
        assert!(find_entry(&archive, "OEBPS/part%2").unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn archive_with(files: &[(&str, &[u8])]) -> (std::path::PathBuf, ZipArchive) {
        let entries: Vec<(&str, &[u8], bool)> = files.iter().map(|(name, data)| (*name, *data, true)).collect();
        let dir = std::env::temp_dir().join(format!("paperust-epub-pkg-{}-{}", std::process::id(), files.len()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("book.epub");
        std::fs::write(&path, build_zip(&entries)).unwrap();
        let archive = ZipArchive::open(&path).unwrap();
        (dir, archive)
    }

    #[test]
    fn packages_are_found_through_the_container() {
        let container = br#"<container><rootfiles><rootfile full-path="./OEBPS/content.opf"/></rootfiles></container>"#;
        let (dir, archive) =
            archive_with(&[("META-INF/container.xml", container), ("OEBPS/content.opf", OPF.as_bytes())]);
        assert_eq!(read_package(&archive).unwrap().spine.len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();

        // No container, a container without a root file, a missing package: errors, no panic.
        let (dir, archive) = archive_with(&[("content.opf", OPF.as_bytes())]);
        assert!(read_package(&archive).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        let (dir, archive) = archive_with(&[("META-INF/container.xml", b"<container/>"), ("x", b"")]);
        assert!(read_package(&archive).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        let empty_root: &[u8] = br#"<container><rootfile full-path="nothing.opf"/></container>"#;
        let (dir, archive) = archive_with(&[("META-INF/container.xml", empty_root), ("a", b""), ("b", b"")]);
        assert!(read_package(&archive).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_package_files_give_what_they_have() {
        for data in ["", "<package>", "<package><spine><itemref idref='a'/>", "\u{0}\u{1}<<>>", "<a b='"] {
            let package = parse_package(data.as_bytes(), "");
            assert!(package.spine.is_empty());
        }
    }
}
