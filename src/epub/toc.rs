//! The table of contents of an EPUB book: the EPUB 2 NCX file or the EPUB 3 navigation document.
//!
//! Port of `TocNcxParser.cpp`, `TocNavParser.cpp` and the choice between them in `Epub.cpp` of
//! the C++ firmware: the navigation document is used when it reaches every document of the
//! spine; otherwise the NCX file is used if it reaches more of them.

use quick_xml::events::Event;

use super::package::{
    EpubPackage, MAX_HREF_BYTES, MAX_PACKAGE_FILE_BYTES, append_bounded, attribute, clean_text, folder_of, local_name,
    read_optional, resolve, xml_reader,
};
use crate::html::reference_text;
use crate::source::OpenElements;
use crate::zip::ZipArchive;

/// Longest label read, as in the C++ parsers.
const MAX_LABEL_BYTES: usize = 512;
/// Deepest nesting of the NCX file followed, as in the C++ parser.
const MAX_NCX_DEPTH: usize = 100;
/// Most entries kept; later ones are left out. A book with more is not one whose table of
/// contents can be used on the reader.
pub const MAX_TOC_ENTRIES: usize = 1000;

/// One entry of the table of contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocEntry {
    pub title: String,
    /// Path of the document in the archive.
    pub href: String,
    /// Element id inside the document, if the entry points into it.
    pub fragment: Option<String>,
    /// Nesting level, 1 for the top.
    pub depth: u8,
}

fn entry(label: &str, base: &str, href: &str, depth: usize) -> Option<TocEntry> {
    let title = clean_text(label);
    if title.is_empty() || href.is_empty() {
        return None;
    }
    let fragment = href.split_once('#').map(|(_, fragment)| fragment.to_string()).filter(|id| !id.is_empty());
    Some(TocEntry { title, href: resolve(base, href), fragment, depth: depth.min(u8::MAX as usize) as u8 })
}

/// Text of a text, character data or reference event.
fn event_text(event: &Event) -> Option<String> {
    match event {
        Event::Text(text) => Some(String::from_utf8_lossy(text.as_bytes()).into_owned()),
        Event::CData(text) => Some(String::from_utf8_lossy(text.as_bytes()).into_owned()),
        Event::GeneralRef(reference) => reference_text(reference.as_bytes()),
        _ => None,
    }
}

/// Entries of an NCX file whose folder in the archive is `base`. `None` if it is not readable.
fn parse_ncx(data: &[u8], base: &str) -> Option<Vec<TocEntry>> {
    let mut entries = Vec::new();
    let (mut depth, mut in_nav_map, mut in_label, mut in_text) = (0usize, false, false, false);
    let (mut label, mut src) = (String::new(), String::new());
    let mut reader = xml_reader(data);
    let mut buffer = Vec::new();
    let mut seen_ncx = false;
    let mut open_elements = OpenElements::default();
    loop {
        let event = match reader.read_event_into(&mut buffer) {
            Ok(Event::Eof) => break,
            Ok(event) if open_elements.track(&event) => event,
            Ok(_) | Err(_) => return (!entries.is_empty()).then_some(entries),
        };
        match &event {
            Event::Start(element) => match local_name(element.name().as_ref().as_bytes()) {
                b"ncx" => seen_ncx = true,
                b"navMap" => in_nav_map = true,
                b"navPoint" if in_nav_map => {
                    if depth >= MAX_NCX_DEPTH {
                        break;
                    }
                    depth += 1;
                    label.clear();
                    src.clear();
                }
                b"navLabel" if depth > 0 => in_label = true,
                b"text" if in_label => in_text = true,
                b"content" if depth > 0 => {
                    src = attribute(element, b"src", MAX_HREF_BYTES).unwrap_or_default();
                }
                _ => {}
            },
            Event::End(element) => match local_name(element.name().as_ref().as_bytes()) {
                b"text" => in_text = false,
                b"navLabel" => in_label = false,
                b"navPoint" => depth = depth.saturating_sub(1),
                b"navMap" => in_nav_map = false,
                // The entry is complete at the end of its content element, as in the C++ parser.
                b"content" if depth > 0 => {
                    if let Some(found) = entry(&label, base, &src, depth)
                        && entries.len() < MAX_TOC_ENTRIES
                    {
                        entries.push(found);
                    }
                    label.clear();
                    src.clear();
                }
                _ => {}
            },
            other if in_text => {
                if let Some(text) = event_text(other) {
                    append_bounded(&mut label, &text, MAX_LABEL_BYTES);
                }
            }
            _ => {}
        }
        buffer.clear();
    }
    seen_ncx.then_some(entries)
}

/// Entries of a navigation document whose folder in the archive is `base`. `None` if it has no
/// table of contents.
fn parse_nav(data: &[u8], base: &str) -> Option<Vec<TocEntry>> {
    let mut entries = Vec::new();
    let (mut in_toc, mut list_depth, mut in_anchor) = (false, 0usize, false);
    let (mut label, mut href) = (String::new(), String::new());
    let mut found_toc = false;
    let mut reader = xml_reader(data);
    let mut buffer = Vec::new();
    let mut open_elements = OpenElements::default();
    loop {
        let event = match reader.read_event_into(&mut buffer) {
            Ok(Event::Eof) => break,
            Ok(event) if open_elements.track(&event) => event,
            Ok(_) | Err(_) => break,
        };
        match &event {
            Event::Start(element) => match local_name(element.name().as_ref().as_bytes()) {
                b"nav" if !in_toc => {
                    let is_toc = [b"epub:type" as &[u8], b"type"].iter().any(|key| {
                        attribute(element, key, 64).is_some_and(|value| value.split_whitespace().any(|t| t == "toc"))
                    });
                    if is_toc {
                        in_toc = true;
                        found_toc = true;
                    }
                }
                b"ol" if in_toc => list_depth += 1,
                b"a" if in_toc && list_depth > 0 => {
                    in_anchor = true;
                    label.clear();
                    href = attribute(element, b"href", MAX_HREF_BYTES).unwrap_or_default();
                }
                _ => {}
            },
            Event::End(element) => match local_name(element.name().as_ref().as_bytes()) {
                b"a" if in_anchor => {
                    in_anchor = false;
                    if let Some(found) = entry(&label, base, &href, list_depth)
                        && entries.len() < MAX_TOC_ENTRIES
                    {
                        entries.push(found);
                    }
                }
                b"ol" if in_toc => list_depth = list_depth.saturating_sub(1),
                b"nav" if in_toc => in_toc = false,
                _ => {}
            },
            other if in_anchor => {
                if let Some(text) = event_text(other) {
                    append_bounded(&mut label, &text, MAX_LABEL_BYTES);
                }
            }
            _ => {}
        }
        buffer.clear();
    }
    found_toc.then_some(entries)
}

/// How many entries point at documents of the spine.
fn coverage(entries: &[TocEntry], spine: &[String]) -> usize {
    entries.iter().filter(|entry| spine.contains(&entry.href)).count()
}

/// The table of contents of a book; empty if it has none, or if its files are missing or
/// damaged. An error is the card's: the table is to be read again.
pub fn read_toc(archive: &ZipArchive, package: &EpubPackage) -> std::io::Result<Vec<TocEntry>> {
    let read = |path: Option<&str>, parse: fn(&[u8], &str) -> Option<Vec<TocEntry>>| -> std::io::Result<_> {
        let Some(path) = path else { return Ok(None) };
        Ok(read_optional(archive, path, MAX_PACKAGE_FILE_BYTES)?.and_then(|data| parse(&data, folder_of(path))))
    };
    let nav = read(package.toc_nav.as_deref(), parse_nav)?;
    let nav_coverage = nav.as_deref().map_or(0, |entries| coverage(entries, &package.spine));
    if let Some(nav) = &nav
        && (package.toc_ncx.is_none() || (!package.spine.is_empty() && nav_coverage >= package.spine.len()))
    {
        return Ok(nav.clone());
    }
    let ncx = read(package.toc_ncx.as_deref(), parse_ncx)?;
    Ok(match (nav, ncx) {
        (Some(nav), Some(ncx)) if !nav.is_empty() && coverage(&ncx, &package.spine) <= nav_coverage => nav,
        (_, Some(ncx)) => ncx,
        (Some(nav), None) => nav,
        (None, None) => Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ncx_entries_with_nesting_and_fragments() {
        let ncx = r#"<?xml version="1.0"?><ncx><navMap>
            <navPoint><navLabel><text>
               Part   One </text></navLabel><content src="text/p1.xhtml"/>
              <navPoint><navLabel><text>Chapter &amp; one</text></navLabel><content src="text/p1.xhtml#c1"/></navPoint>
            </navPoint>
            <navPoint><navLabel><text></text></navLabel><content src="empty.xhtml"/></navPoint>
            <navPoint><navLabel><text>Two</text></navLabel><content src="../p2.xhtml"/></navPoint>
        </navMap></ncx>"#;
        let entries = parse_ncx(ncx.as_bytes(), "OEBPS/").unwrap();
        let summary: Vec<(&str, &str, Option<&str>, u8)> =
            entries.iter().map(|e| (e.title.as_str(), e.href.as_str(), e.fragment.as_deref(), e.depth)).collect();
        assert_eq!(
            summary,
            [
                ("Part One", "OEBPS/text/p1.xhtml", None, 1),
                ("Chapter & one", "OEBPS/text/p1.xhtml", Some("c1"), 2),
                ("Two", "p2.xhtml", None, 1),
            ]
        );
        assert_eq!(parse_ncx(b"<html/>", ""), None, "not an NCX file");
    }

    #[test]
    fn nav_entries_only_from_the_toc() {
        let nav = r#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body>
            <nav epub:type="landmarks"><ol><li><a href="cover.xhtml">Cover</a></li></ol></nav>
            <nav epub:type="toc"><h1>Contents</h1><ol>
              <li><a href="c1.xhtml"><span>One</span> <em>first</em></a>
                <ol><li><a href="c1.xhtml#s2">Section</a></li></ol></li>
              <li><a href="c2.xhtml">Two</a></li>
            </ol></nav></body></html>"#;
        let entries = parse_nav(nav.as_bytes(), "text/").unwrap();
        let summary: Vec<(&str, &str, u8)> =
            entries.iter().map(|e| (e.title.as_str(), e.href.as_str(), e.depth)).collect();
        assert_eq!(
            summary,
            [("One first", "text/c1.xhtml", 1), ("Section", "text/c1.xhtml", 2), ("Two", "text/c2.xhtml", 1)]
        );
        assert_eq!(parse_nav(b"<html><body><nav/></body></html>", ""), None);
    }

    #[test]
    fn hostile_tables_of_contents_are_bounded() {
        let many = format!(
            "<ncx><navMap>{}</navMap></ncx>",
            "<navPoint><navLabel><text>x</text></navLabel><content src='a'/></navPoint>".repeat(5000)
        );
        assert_eq!(parse_ncx(many.as_bytes(), "").unwrap().len(), MAX_TOC_ENTRIES);
        let deep = format!(
            "<ncx><navMap>{}</navMap></ncx>",
            "<navPoint><navLabel><text>x</text></navLabel><content src='a'/>".repeat(1000)
        );
        assert_eq!(parse_ncx(deep.as_bytes(), "").unwrap().len(), MAX_NCX_DEPTH);
        let long = format!(
            "<ncx><navMap><navPoint><navLabel><text>{}</text></navLabel><content src='a'/></navPoint></navMap></ncx>",
            "слово ".repeat(1000)
        );
        assert!(parse_ncx(long.as_bytes(), "").unwrap()[0].title.len() <= MAX_LABEL_BYTES);
    }
}
