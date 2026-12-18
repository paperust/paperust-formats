//! Covers of books and their thumbnails, kept in the book's working folder.
//!
//! Port of the cover search of the C++ firmware (`Epub::generateCoverBmp`, `Fb2::prepareCoverSource`,
//! `Txt::generateCoverBmp`, `CoverHelpers`, `CoverLinkParser`, `home_thumbnail`). The cover is
//! looked for, in order:
//!
//! - an image next to the book: `<name>.jpg` (`.jpeg`, `.png`, `.bmp`), then `cover.jpg` and so
//!   on, where the name is the file name without its extension, or for FB2 the book title;
//! - EPUB: the package's `cover-image` item, the item of `<meta name="cover">`, the guide's cover
//!   page, the cover link of the navigation document's landmarks, the item with the id `cover`,
//!   and then the usual paths (`cover.jpg`, `OEBPS/images/cover.jpg` …). A page instead of an
//!   image gives its largest picture (`<img>` or SVG `<image>`);
//! - FB2: the `<coverpage>` image, decoded from its `<binary>` element.
//!
//! The cover is converted to `cover.bmp`, at most the size of the screen; the thumbnail of the
//! home screen, `thumb.bmp`, is reduced from a black-and-white cover to fit 320 × 440.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

use paperust_image::{
    BmpReader, ConvertConfig, ConvertError, THUMBNAIL_MAX_HEIGHT, THUMBNAIL_MAX_WIDTH, convert_image, detect_format,
    is_packed_cover, reduce_packed_cover, thumbnail_size,
};
use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;

use crate::base64::Base64;
use crate::epub::attribute;
use crate::epub::{EpubPackage, find_entry, read_package, resolve};
use crate::html::attribute_text;
use crate::source::{EventLimit, OpenElements, document_reader, open_book_source, skip_text};
use crate::zip::ZipArchive;
use crate::{BookSource, Format};

pub const COVER_FILE: &str = "cover.bmp";
pub const THUMBNAIL_FILE: &str = "thumb.bmp";
/// Left by a book without a cover image next to it (text, Markdown, HTML), so the search is not
/// repeated; by a cover that gives no thumbnail.
const COVER_FAILED: &str = ".cover.failed";
const THUMBNAIL_FAILED: &str = ".thumb.failed";
const SOURCE_FILE: &str = ".cover-source.tmp";

/// Largest cover image taken from an EPUB book, as in C++.
const MAX_COVER_IMAGE_BYTES: u64 = 512 * 1024;
/// Largest page or navigation document searched for a cover image, as in C++.
const MAX_COVER_PAGE_BYTES: u64 = 64 * 1024;
/// Pictures of a cover page considered, and the longest reference kept, as in C++.
const MAX_COVER_LINKS: usize = 32;
const MAX_COVER_LINK_BYTES: usize = 512;
/// Elements nested deeper than this end the search of a cover page, as in C++.
const MAX_COVER_DEPTH: usize = 50;
/// Largest decoded FB2 cover. C++ sets none; the limit keeps a damaged file from filling the card.
const MAX_FB2_COVER_BYTES: u64 = 16 * 1024 * 1024;
/// XML events of an FB2 description read for the title and the cover reference.
const MAX_DESCRIPTION_EVENTS: u32 = 100_000;
const MAX_EVENT_BYTES: usize = 64 * 1024;
/// Longest FB2 book title used for the name of a cover image next to the book.
const MAX_TITLE_BYTES: usize = 256;

const SIDECAR_EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "png", "bmp"];
/// Where EPUB books without a declared cover usually keep it, in the C++ firmware's order.
const COMMON_COVER_FOLDERS: [&str; 12] = [
    "",
    "images/",
    "Images/",
    "OEBPS/",
    "OEBPS/images/",
    "OEBPS/Images/",
    "OPS/",
    "OPS/images/",
    "OPS/Images/",
    "EPUB/",
    "EPUB/images/",
    "EPUB/Images/",
];

/// What became of a request for a cover or a thumbnail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverOutcome {
    Ready(PathBuf),
    /// The book has no usable cover.
    Unavailable,
    /// `should_abort` asked to stop; the next request starts again.
    Cancelled,
}

/// The size of a cover: the screen in its reading orientation (480 × 800 on the X4), as
/// `CoverHelpers::convertImageToBmp` takes it. Covers are always black and white: C++ accepts
/// only a 1-bit cover (`validateCover`), so a 2-bit one never counts there either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverRequest {
    pub max_width: i32,
    pub max_height: i32,
}

struct Search<'a> {
    work_dir: &'a Path,
    request: CoverRequest,
    should_abort: &'a mut dyn FnMut() -> bool,
}

enum Step {
    Done,
    NotFound,
    Cancelled,
}

impl Search<'_> {
    fn aborted(&mut self) -> bool {
        (self.should_abort)()
    }

    fn cover_path(&self) -> PathBuf {
        self.work_dir.join(COVER_FILE)
    }

    fn source_path(&self) -> PathBuf {
        self.work_dir.join(SOURCE_FILE)
    }

    /// Converts the image at `input` into the cover.
    fn convert(&mut self, input: &Path) -> Step {
        let cover = self.cover_path();
        let part = self.work_dir.join(format!("{COVER_FILE}.part"));
        let config = ConvertConfig {
            max_width: self.request.max_width,
            max_height: self.request.max_height,
            one_bit: true,
            progressive_jpeg: true,
        };
        let should_abort = &mut *self.should_abort;
        let converted = (|| -> Result<(), ConvertError> {
            let input = BufReader::new(File::open(input)?);
            let mut output = BufWriter::new(File::create(&part)?);
            convert_image(input, &mut output, &config, should_abort)?;
            output.into_inner().map_err(|error| error.into_error())?.sync_all()?;
            Ok(())
        })();
        let valid = converted.is_ok() && cover_is_valid(&part, 0, 0);
        if !valid || fs::rename(&part, &cover).is_err() {
            let _ = fs::remove_file(&part);
            return if self.aborted() { Step::Cancelled } else { Step::NotFound };
        }
        Step::Done
    }
}

/// `validateBmp`: whether the file is a complete 1-bit top-down BMP within the size (0: any).
fn cover_is_valid(path: &Path, max_width: i32, max_height: i32) -> bool {
    let Ok(file) = File::open(path) else { return false };
    let Ok(bitmap) = BmpReader::new(BufReader::new(file), false) else { return false };
    is_packed_cover(&bitmap, max_width, max_height)
}

fn is_image_file(path: &Path) -> bool {
    let mut head = [0u8; 8];
    let Ok(mut file) = File::open(path) else { return false };
    let count = file.read(&mut head).unwrap_or(0);
    detect_format(&head[..count]).is_some()
}

/// `CoverHelpers::findCoverImage`: an image named after the book, or `cover`, next to it.
fn sidecar_image(folder: &Path, name: &str, search: &mut Search) -> Option<PathBuf> {
    for base in [name, "cover"] {
        // C++ would follow a title with a `/` into another folder; the port does not.
        if base.contains('/') {
            continue;
        }
        for extension in SIDECAR_EXTENSIONS {
            if search.aborted() {
                return None;
            }
            let path = folder.join(format!("{base}.{extension}"));
            if path.is_file() && is_image_file(&path) {
                return Some(path);
            }
        }
    }
    None
}

/// `coverHref`: a reference from the document at `document` as a path in the archive; none for
/// a reference to another site or one too long.
fn cover_href(document: &str, reference: &str) -> Option<String> {
    if reference.len() > MAX_COVER_LINK_BYTES || reference.contains(':') || reference.starts_with("//") {
        return None;
    }
    let path = reference.split(['?', '#']).next().unwrap_or("");
    if path.is_empty() {
        return (!reference.is_empty()).then(|| document.to_string());
    }
    if let Some(absolute) = path.strip_prefix('/') {
        return Some(resolve("", absolute));
    }
    let folder = document.rfind('/').map_or("", |slash| &document[..=slash]);
    Some(resolve(folder, path))
}

/// `coverImageArea`: width × height of a JPEG, PNG or BMP of a plausible cover size, else 0.
fn image_area(path: &Path, search: &mut Search) -> u32 {
    let Ok(file) = File::open(path) else { return 0 };
    let mut input = BufReader::new(file);
    let mut header = [0u8; 26];
    if input.read_exact(&mut header).is_err() {
        return 0;
    }
    let be32 = |bytes: &[u8]| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let le32 = |bytes: &[u8]| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let (mut width, mut height) = (0u32, 0u32);
    if header.starts_with(b"\x89PNG\r\n\x1a\n") && &header[12..16] == b"IHDR" {
        (width, height) = (be32(&header[16..]), be32(&header[20..]));
    } else if header.starts_with(b"BM") && le32(&header[14..]) >= 40 {
        width = le32(&header[18..]);
        let raw = le32(&header[22..]);
        height = if raw & 0x8000_0000 != 0 { 0u32.wrapping_sub(raw) } else { raw };
    } else if header.starts_with(&[0xFF, 0xD8]) {
        // Walk the markers to the frame header.
        if input.seek(io::SeekFrom::Start(2)).is_err() {
            return 0;
        }
        let mut byte = || {
            let mut one = [0u8; 1];
            input.read_exact(&mut one).ok().map(|()| one[0])
        };
        loop {
            if search.aborted() || byte() != Some(0xFF) {
                return 0;
            }
            let mut marker = byte();
            while marker == Some(0xFF) {
                marker = byte();
            }
            let Some(marker) = marker else { return 0 };
            if marker == 0xDA || marker == 0xD9 {
                return 0;
            }
            let (Some(high), Some(low)) = (byte(), byte()) else { return 0 };
            let size = u16::from_be_bytes([high, low]);
            if size < 2 {
                return 0;
            }
            if matches!(marker, 0xC0..=0xC2) {
                let frame: Vec<Option<u8>> = (0..5).map(|_| byte()).collect();
                let Some(frame) = frame.into_iter().collect::<Option<Vec<u8>>>() else { return 0 };
                if size < 7 || frame[0] != 8 {
                    return 0;
                }
                height = u32::from(u16::from_be_bytes([frame[1], frame[2]]));
                width = u32::from(u16::from_be_bytes([frame[3], frame[4]]));
                break;
            }
            for _ in 0..size - 2 {
                if byte().is_none() {
                    return 0;
                }
            }
        }
    }
    if (20..=2048).contains(&width) && (20..=3072).contains(&height) { width * height } else { 0 }
}

const XHTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const EPUB_NAMESPACE: &str = "http://www.idpf.org/2007/ops";
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// The pictures of a cover page (XHTML `<img src>`, SVG `<image href>`), or with `landmarks`
/// the cover links of an EPUB 3 navigation document: `CoverLinkParser`. Names are matched with
/// their namespaces, as expat gives them. Like expat, a document that is not well formed (a
/// mismatched or unclosed element, an undefined entity, an internal DTD subset) or nests more
/// than [`MAX_COVER_DEPTH`] elements gives no links at all.
fn cover_links(data: &[u8], landmarks: bool) -> Vec<String> {
    let mut links: Vec<String> = Vec::new();
    let mut reader = NsReader::from_reader(data);
    let config = reader.config_mut();
    config.expand_empty_elements = true;
    config.check_end_names = true;
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut landmarks_depth = None;
    let mut root_seen = false;
    loop {
        buffer.clear();
        let (namespace, event) = match reader.read_resolved_event_into(&mut buffer) {
            Ok((_, Event::Eof)) => return if depth == 0 && root_seen { links } else { Vec::new() },
            Err(_) => return Vec::new(),
            Ok((ResolveResult::Bound(namespace), event)) => (Some(namespace.as_ref().to_string()), event),
            Ok((ResolveResult::Unbound, event)) => (None, event),
            Ok((ResolveResult::Unknown(_), _)) => return Vec::new(),
        };
        match event {
            Event::Start(element) => {
                if depth >= MAX_COVER_DEPTH || (depth == 0 && root_seen) {
                    return Vec::new();
                }
                root_seen = true;
                depth += 1;
                // The value of the attribute `local` in `namespace` (none: unprefixed).
                let resolver = reader.resolver();
                let attribute = |wanted: Option<&str>, local: &str| -> Result<Option<String>, ()> {
                    for attribute in element.attributes() {
                        let attribute = attribute.map_err(|_| ())?;
                        let (bound, name) = resolver.resolve_attribute(attribute.key);
                        let matches = match &bound {
                            ResolveResult::Bound(namespace) => wanted == Some(namespace.as_ref()),
                            ResolveResult::Unbound => wanted.is_none(),
                            ResolveResult::Unknown(_) => return Err(()),
                        };
                        if matches && name.as_ref() == local {
                            let value = attribute_text(attribute.value.as_bytes(), MAX_COVER_LINK_BYTES + 1);
                            return Ok(Some(String::from_utf8_lossy(&value).into_owned()));
                        }
                    }
                    Ok(None)
                };
                let local = element.local_name();
                let local = local.as_ref();
                let xhtml = matches!(namespace.as_deref(), None | Some(XHTML_NAMESPACE));
                let has_token = |value: &Option<String>, token: &str| {
                    value.as_deref().is_some_and(|value| value.split([' ', '\t', '\n', '\r']).any(|t| t == token))
                };
                let link = if landmarks {
                    if xhtml && local == "nav" {
                        let Ok(kind) = attribute(Some(EPUB_NAMESPACE), "type") else { return Vec::new() };
                        if landmarks_depth.is_none() && has_token(&kind, "landmarks") {
                            landmarks_depth = Some(depth);
                        }
                        None
                    } else if landmarks_depth.is_some() && xhtml && local == "a" {
                        let Ok(kind) = attribute(Some(EPUB_NAMESPACE), "type") else { return Vec::new() };
                        if has_token(&kind, "cover") {
                            match (attribute(None, "href"), attribute(Some(XLINK_NAMESPACE), "href")) {
                                (Ok(Some(href)), _) | (Ok(None), Ok(Some(href))) => Some(href),
                                (Err(()), _) | (_, Err(())) => return Vec::new(),
                                _ => None,
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else if xhtml && local == "img" {
                    match attribute(None, "src") {
                        Ok(src) => src,
                        Err(()) => return Vec::new(),
                    }
                } else if namespace.as_deref() == Some(SVG_NAMESPACE) && local == "image" {
                    match (attribute(None, "href"), attribute(Some(XLINK_NAMESPACE), "href")) {
                        (Ok(Some(href)), _) | (Ok(None), Ok(Some(href))) => Some(href),
                        (Err(()), _) | (_, Err(())) => return Vec::new(),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(link) = link
                    && !link.is_empty()
                    && link.len() <= MAX_COVER_LINK_BYTES
                    && links.len() < MAX_COVER_LINKS
                    && !links.contains(&link)
                {
                    links.push(link);
                }
            }
            Event::End(_) => {
                if landmarks_depth == Some(depth) {
                    landmarks_depth = None;
                }
                depth = depth.saturating_sub(1);
            }
            Event::GeneralRef(reference) => {
                // Without a DTD only the predefined entities and character references exist.
                let name = reference.as_bytes();
                if !matches!(name, b"lt" | b"gt" | b"amp" | b"apos" | b"quot")
                    && !(name.starts_with(b"#") && crate::fb2::reference_char(name).is_some())
                {
                    return Vec::new();
                }
            }
            Event::DocType(doctype) if doctype.as_bytes().contains(&b'[') => return Vec::new(),
            Event::Text(text) if depth == 0 && !text.as_bytes().iter().all(u8::is_ascii_whitespace) => {
                return Vec::new();
            }
            _ => {}
        }
    }
}

/// The cover of an EPUB book: `Epub::generateCoverBmp` after the image next to the book.
struct EpubCovers<'s, 'a> {
    archive: ZipArchive,
    search: &'s mut Search<'a>,
}

impl EpubCovers<'_, '_> {
    /// `extractCoverSource`: copies an image of the archive to the source file.
    fn extract(&mut self, path: &str) -> Step {
        if self.search.aborted() {
            return Step::Cancelled;
        }
        let Some(entry) = find_entry(&self.archive, path) else { return Step::NotFound };
        if entry.uncompressed_size == 0 || entry.uncompressed_size > MAX_COVER_IMAGE_BYTES {
            return Step::NotFound;
        }
        let source = self.search.source_path();
        let copied = self.archive.read(entry).and_then(|mut input| {
            let mut output = File::create(&source)?;
            io::copy(&mut input, &mut output)?;
            output.sync_all()
        });
        if self.search.aborted() {
            let _ = fs::remove_file(&source);
            return Step::Cancelled;
        }
        if copied.is_err() || !is_image_file(&source) {
            let _ = fs::remove_file(&source);
            return Step::NotFound;
        }
        Step::Done
    }

    fn convert_entry(&mut self, path: &str) -> Step {
        let step = match self.extract(path) {
            Step::Done => self.search.convert(&self.search.source_path()),
            other => other,
        };
        let _ = fs::remove_file(self.search.source_path());
        step
    }

    /// `generateCoverFromItem`: the item as an image, or else the largest picture of the page.
    fn try_item(&mut self, item: &str) -> Step {
        let Some(href) = cover_href("", item) else { return Step::NotFound };
        if href.is_empty() || self.search.aborted() {
            return if self.search.aborted() { Step::Cancelled } else { Step::NotFound };
        }
        match self.convert_entry(&href) {
            Step::NotFound => {}
            other => return other,
        }
        if self.search.aborted() {
            return Step::Cancelled;
        }
        let Some(page) = find_entry(&self.archive, &href) else { return Step::NotFound };
        if page.uncompressed_size == 0 || page.uncompressed_size > MAX_COVER_PAGE_BYTES {
            return Step::NotFound;
        }
        let Ok(data) = crate::epub::read_entry(&self.archive, &href, MAX_COVER_PAGE_BYTES) else {
            return Step::NotFound;
        };
        let mut candidates = Vec::new();
        for (index, link) in cover_links(&data, false).iter().enumerate() {
            let Some(candidate) = cover_href(&href, link) else { continue };
            match self.extract(&candidate) {
                Step::Cancelled => return Step::Cancelled,
                Step::NotFound => continue,
                Step::Done => {}
            }
            let area = image_area(&self.search.source_path(), self.search);
            let _ = fs::remove_file(self.search.source_path());
            if area > 0 {
                candidates.push((index, area, candidate));
            }
        }
        // The largest first; the first of equal ones.
        candidates.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        for (_, _, candidate) in candidates {
            if self.search.aborted() {
                return Step::Cancelled;
            }
            if let Step::Done = self.convert_entry(&candidate) {
                return Step::Done;
            }
        }
        Step::NotFound
    }

    fn find(&mut self, package: Option<&EpubPackage>) -> Step {
        if let Some(package) = package {
            let explicit = [&package.cover_image, &package.cover_item, &package.guide_cover];
            for (index, target) in explicit.iter().enumerate() {
                let Some(target) = target else { continue };
                if explicit[..index].iter().any(|earlier| earlier.as_ref() == Some(target)) {
                    continue;
                }
                match self.try_item(target) {
                    Step::NotFound => {}
                    other => return other,
                }
            }
            if let Some(nav) = package.toc_nav.as_deref().and_then(|nav| cover_href("", nav))
                && let Some(entry) = find_entry(&self.archive, &nav)
                && entry.uncompressed_size <= MAX_COVER_PAGE_BYTES
                && let Ok(data) = crate::epub::read_entry(&self.archive, &nav, MAX_COVER_PAGE_BYTES)
            {
                for link in cover_links(&data, true) {
                    let Some(target) = cover_href(&nav, &link) else { continue };
                    match self.try_item(&target) {
                        Step::NotFound => {}
                        other => return other,
                    }
                }
            }
            if let Some(by_id) = &package.cover_id_item
                && explicit.iter().all(|target| target.as_ref() != Some(by_id))
            {
                match self.try_item(by_id) {
                    Step::NotFound => {}
                    other => return other,
                }
            }
        }
        if self.search.aborted() {
            return Step::Cancelled;
        }
        for folder in COMMON_COVER_FOLDERS {
            for extension in SIDECAR_EXTENSIONS {
                let path = format!("{folder}cover.{extension}");
                if self.archive.entries().iter().any(|entry| entry.name == path) {
                    match self.try_item(&path) {
                        Step::NotFound => {}
                        other => return other,
                    }
                }
            }
        }
        Step::NotFound
    }
}

/// What the FB2 description says that matters for the cover, as `Fb2::parseXml` keeps it.
#[derive(Default)]
struct Fb2Description {
    /// The last `<book-title>` of `<title-info>`, references expanded, if there is one.
    title: Option<String>,
    /// The last `<coverpage>` image reference, without its `#`.
    cover_id: Option<String>,
    /// The authors of `<title-info>`, "first last", joined with ", " (`Fb2::endElement`).
    author: String,
}

/// Bytes of the authors of an FB2 book kept.
const MAX_AUTHOR_BYTES: usize = 256;

/// The title and author of a book, as the home screen shows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BookMetadata {
    pub title: String,
    pub author: String,
}

/// `loadMetadataOnly` of `Epub` and `Fb2`; the other formats, and an EPUB book inside an
/// archive, are named by their file, as `Txt` names a book. Reads only the description.
pub fn book_metadata(source: &BookSource) -> BookMetadata {
    let name = source.name();
    let stem = file_stem(&name).to_string();
    let by_name = BookMetadata { title: stem.clone(), author: String::new() };
    match source.format() {
        Some(Format::Epub) if source.entry.is_none() => {
            match ZipArchive::open(&source.path).ok().and_then(|archive| read_package(&archive).ok()) {
                Some(package) => BookMetadata { title: package.title, author: package.author },
                None => by_name,
            }
        }
        Some(Format::Fb2) => {
            let mut never = || false;
            let mut search = Search {
                work_dir: Path::new(""),
                request: CoverRequest { max_width: 0, max_height: 0 },
                should_abort: &mut never,
            };
            let (description, _) = read_fb2(source, None, None, true, &mut search);
            // C++ names the book by its file until a `<book-title>` says otherwise, then trims
            // it (`isspace`, with the vertical tab) and turns line breaks into spaces. Unknown
            // entities are dropped where expat would fail the whole description.
            let title = description.title.map_or(stem, |title| {
                title.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\u{b}').replace(['\n', '\r'], " ")
            });
            BookMetadata { title, author: description.author }
        }
        _ => by_name,
    }
}

/// The value of the attribute with this local name (any prefix), references expanded.
fn attribute_by_local_name(element: &BytesStart, local: &[u8], limit: usize) -> Option<String> {
    element.attributes().with_checks(false).flatten().find_map(|attribute| {
        let key = attribute.key.as_ref().as_bytes();
        (crate::epub::local_name(key) == local)
            .then(|| String::from_utf8_lossy(&attribute_text(attribute.value.as_bytes(), limit)).into_owned())
    })
}

/// Reads the FB2 document as `Fb2::parseXml` does, but only for the cover. The description, up
/// to the first `<body>`, gives the title and the cover reference. With `binary_target`, the
/// whole document is read and every `<binary>` with the cover's id is decoded into the target
/// file, the last one staying, as C++ keeps the last offset; other binaries are skipped without
/// being buffered. With `metadata_only` the reading stops at the end of `<title-info>`, as
/// `loadMetadataOnly` stops the parser there.
fn read_fb2(
    source: &BookSource,
    cover_id: Option<&str>,
    binary_target: Option<&Path>,
    metadata_only: bool,
    search: &mut Search,
) -> (Fb2Description, Step) {
    let mut found = Fb2Description::default();
    let Ok(input) = open_book_source(&source.path, source.entry.as_deref()) else { return (found, Step::NotFound) };
    let mut reader = document_reader(EventLimit::new(BufReader::new(input), MAX_EVENT_BYTES));
    let mut open = OpenElements::default();
    let mut buffer = Vec::new();
    let (mut in_title_info, mut in_title, mut in_coverpage, mut skip_text_next) = (false, false, false, false);
    // `<author>` of `<title-info>`, and the name part being read in it.
    let mut author: Option<(String, String)> = None;
    let mut name_part: Option<bool> = None;
    let mut decoded = Step::NotFound;
    let mut events = 0u32;
    const EVENTS_PER_ABORT_CHECK: u32 = 256;
    'events: loop {
        events = events.wrapping_add(1);
        if events.is_multiple_of(EVENTS_PER_ABORT_CHECK) && search.aborted() {
            return (found, Step::Cancelled);
        }
        if binary_target.is_none() && events > MAX_DESCRIPTION_EVENTS {
            break;
        }
        buffer.clear();
        if skip_text_next {
            skip_text_next = false;
            loop {
                match skip_text(reader.get_mut().inner_mut()) {
                    Ok((_, true)) => break,
                    Ok((_, false)) if search.aborted() => return (found, Step::Cancelled),
                    Ok((_, false)) => {}
                    Err(_) => break 'events,
                }
            }
        }
        reader.get_mut().refill(MAX_EVENT_BYTES);
        let event = match reader.read_event_into(&mut buffer) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(event) => event,
        };
        if !open.track(&event) {
            break;
        }
        // An empty element is its own end: it opens nothing that text could fall into.
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(element) | Event::Empty(element) => {
                let name = element.name();
                match crate::epub::local_name(name.as_ref().as_bytes()) {
                    b"body" if binary_target.is_none() => break,
                    b"binary" => {
                        let wanted = binary_target
                            .zip(cover_id)
                            .filter(|_| attribute(&element, b"id", MAX_COVER_LINK_BYTES).as_deref() == cover_id);
                        match wanted {
                            Some((target, _)) => {
                                decoded = decode_fb2_binary(reader.get_mut().inner_mut(), target, search);
                                if let Step::Cancelled = decoded {
                                    return (found, Step::Cancelled);
                                }
                            }
                            None => skip_text_next = true,
                        }
                    }
                    b"title-info" if empty && metadata_only => break,
                    b"title-info" => in_title_info = !empty,
                    b"book-title" if in_title_info => {
                        in_title = !empty;
                        found.title = Some(String::new());
                    }
                    // An empty `<author/>` names no one.
                    b"author" if in_title_info && !empty => author = Some(Default::default()),
                    b"first-name" if author.is_some() && !empty => name_part = Some(true),
                    b"last-name" if author.is_some() && !empty => name_part = Some(false),
                    b"coverpage" => in_coverpage = !empty,
                    b"image" if in_coverpage => {
                        if let Some(href) = attribute_by_local_name(&element, b"href", MAX_COVER_LINK_BYTES) {
                            found.cover_id = Some(href.strip_prefix('#').unwrap_or(&href).to_string());
                        }
                    }
                    _ => {}
                }
            }
            Event::End(element) => match crate::epub::local_name(element.name().as_ref().as_bytes()) {
                b"title-info" if metadata_only => break,
                b"title-info" => in_title_info = false,
                b"book-title" => in_title = false,
                b"first-name" | b"last-name" => name_part = None,
                b"author" => {
                    if let Some((first, last)) = author.take() {
                        let mut full = first;
                        if !full.is_empty() && !last.is_empty() {
                            full.push(' ');
                        }
                        full.push_str(&last);
                        if !full.is_empty() {
                            if !found.author.is_empty() {
                                crate::epub::append_bounded(&mut found.author, ", ", MAX_AUTHOR_BYTES);
                            }
                            crate::epub::append_bounded(&mut found.author, &full, MAX_AUTHOR_BYTES);
                        }
                    }
                    name_part = None;
                }
                b"coverpage" => in_coverpage = false,
                _ => {}
            },
            Event::Text(text) if name_part.is_some() && author.is_some() => {
                if let (Some(first), Some((first_name, last_name))) = (name_part, author.as_mut()) {
                    let part = if first { first_name } else { last_name };
                    crate::epub::append_bounded(part, &String::from_utf8_lossy(text.as_bytes()), MAX_AUTHOR_BYTES);
                }
            }
            Event::CData(text) if name_part.is_some() && author.is_some() => {
                if let (Some(first), Some((first_name, last_name))) = (name_part, author.as_mut()) {
                    let part = if first { first_name } else { last_name };
                    crate::epub::append_bounded(part, &String::from_utf8_lossy(text.as_bytes()), MAX_AUTHOR_BYTES);
                }
            }
            Event::GeneralRef(reference) if name_part.is_some() && author.is_some() => {
                if let (Some(first), Some((first_name, last_name)), Some(ch)) =
                    (name_part, author.as_mut(), crate::fb2::reference_char(reference.as_bytes()))
                {
                    let part = if first { first_name } else { last_name };
                    crate::epub::append_bounded(part, ch.encode_utf8(&mut [0; 4]), MAX_AUTHOR_BYTES);
                }
            }
            Event::Text(text) if in_title => {
                crate::epub::append_bounded(
                    found.title.get_or_insert_default(),
                    &String::from_utf8_lossy(text.as_bytes()),
                    MAX_TITLE_BYTES,
                );
            }
            Event::CData(text) if in_title => {
                crate::epub::append_bounded(
                    found.title.get_or_insert_default(),
                    &String::from_utf8_lossy(text.as_bytes()),
                    MAX_TITLE_BYTES,
                );
            }
            Event::GeneralRef(reference) if in_title => {
                if let Some(ch) = crate::fb2::reference_char(reference.as_bytes()) {
                    crate::epub::append_bounded(
                        found.title.get_or_insert_default(),
                        ch.encode_utf8(&mut [0; 4]),
                        MAX_TITLE_BYTES,
                    );
                }
            }
            _ => {}
        }
    }
    (found, decoded)
}

/// `extractEmbeddedCover`: decodes the text after a `<binary>` start tag, up to the next `<`,
/// into `target`.
fn decode_fb2_binary(input: &mut impl BufRead, target: &Path, search: &mut Search) -> Step {
    let written = (|| -> io::Result<Option<bool>> {
        let mut output = BufWriter::new(File::create(target)?);
        let mut decoder = Base64::default();
        let mut decoded = Vec::new();
        let mut total = 0u64;
        loop {
            if search.aborted() {
                return Ok(None);
            }
            let chunk = input.fill_buf()?;
            let end = chunk.iter().position(|byte| *byte == b'<');
            let data = &chunk[..end.unwrap_or(chunk.len())];
            decoded.clear();
            decoder.feed(data, &mut decoded);
            let (used, at_end) = (data.len(), end.is_some() || chunk.is_empty());
            input.consume(used);
            total += decoded.len() as u64;
            if decoder.failed || total > MAX_FB2_COVER_BYTES {
                return Ok(Some(false));
            }
            output.write_all(&decoded)?;
            if at_end {
                let complete = decoder.finish();
                output.into_inner().map_err(|error| error.into_error())?.sync_all()?;
                return Ok(Some(complete));
            }
        }
    })();
    match written {
        Ok(Some(true)) => Step::Done,
        Ok(None) => {
            let _ = fs::remove_file(target);
            Step::Cancelled
        }
        _ => {
            let _ = fs::remove_file(target);
            Step::NotFound
        }
    }
}

fn file_stem(name: &str) -> &str {
    let name = name.rsplit('/').next().unwrap_or(name);
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

/// Makes the cover of the book, `cover.bmp` in `work_dir`, or finds the one made before.
///
/// As in C++, an EPUB book searches again on every request until it has a cover, while the
/// other formats leave `.cover.failed` after a search that found nothing usable and do not
/// search again while it is there.
pub fn book_cover(
    source: &BookSource,
    work_dir: &Path,
    request: CoverRequest,
    should_abort: &mut dyn FnMut() -> bool,
) -> CoverOutcome {
    let Some(format) = source.format() else { return CoverOutcome::Unavailable };
    let mut search = Search { work_dir, request, should_abort };
    if format == Format::Epub {
        epub_book_cover(source, &mut search)
    } else {
        marked_book_cover(source, format, &mut search)
    }
}

/// `finish` of `Epub::generateCoverBmp`, and the end of the others: a cover made while a stop
/// was asked for is thrown away.
fn finish(search: &mut Search, step: Step) -> Step {
    let cover = search.cover_path();
    if search.aborted() {
        let _ = fs::remove_file(&cover);
        return Step::Cancelled;
    }
    match step {
        Step::Done if cover_is_valid(&cover, 0, 0) => Step::Done,
        Step::Cancelled => Step::Cancelled,
        _ => Step::NotFound,
    }
}

fn outcome(search: &Search, step: Step) -> CoverOutcome {
    match step {
        Step::Done => CoverOutcome::Ready(search.cover_path()),
        Step::NotFound => CoverOutcome::Unavailable,
        Step::Cancelled => CoverOutcome::Cancelled,
    }
}

/// `Epub::generateCoverBmp`.
fn epub_book_cover(source: &BookSource, search: &mut Search) -> CoverOutcome {
    if search.aborted() {
        return CoverOutcome::Cancelled;
    }
    if fs::create_dir_all(search.work_dir).is_err() {
        return CoverOutcome::Unavailable;
    }
    let cover = search.cover_path();
    if cover_is_valid(&cover, 0, 0) {
        return CoverOutcome::Ready(cover);
    }
    let _ = fs::remove_file(&cover);
    let folder = source.path.parent().unwrap_or(Path::new("/")).to_path_buf();
    let name = source.name();
    let step = if let Some(image) = sidecar_image(&folder, file_stem(&name), search) {
        search.convert(&image)
    } else if search.aborted() {
        Step::Cancelled
    } else {
        epub_cover(source, search)
    };
    let step = finish(search, step);
    if let Step::Done = step {
        // A new cover may give the thumbnail that failed before.
        let _ = fs::remove_file(search.work_dir.join(THUMBNAIL_FAILED));
    }
    outcome(search, step)
}

/// `Fb2::generateCoverBmp`, `Txt::generateCoverBmp` and the like.
fn marked_book_cover(source: &BookSource, format: Format, search: &mut Search) -> CoverOutcome {
    let cover = search.cover_path();
    let marker = search.work_dir.join(COVER_FAILED);
    if cover_is_valid(&cover, 0, 0) {
        let _ = fs::remove_file(&marker);
        return CoverOutcome::Ready(cover);
    }
    let _ = fs::remove_file(&cover);
    if marker.exists() {
        return CoverOutcome::Unavailable;
    }
    if fs::create_dir_all(search.work_dir).is_err() {
        return CoverOutcome::Unavailable;
    }
    let folder = source.path.parent().unwrap_or(Path::new("/")).to_path_buf();
    let name = source.name();
    let mut stem = file_stem(&name).to_string();
    let mut cover_id = None;
    if format == Format::Fb2 {
        // The title names the image next to the book; as in C++, the file name stands in for
        // a book without a `<book-title>`, while an empty one stays empty.
        let (description, _) = read_fb2(source, None, None, false, search);
        if let Some(title) = description.title {
            stem = title;
        }
        cover_id = description.cover_id.filter(|id| !id.is_empty());
    }
    let mut temporary = None;
    let step = if let Some(image) = sidecar_image(&folder, &stem, search) {
        search.convert(&image)
    } else if search.aborted() {
        Step::Cancelled
    } else if let Some(id) = cover_id {
        let target = search.source_path();
        let _ = fs::remove_file(&target);
        temporary = Some(target.clone());
        match read_fb2(source, Some(&id), Some(&target), false, search) {
            (_, Step::Done) if is_image_file(&target) => search.convert(&target),
            (_, Step::Cancelled) => Step::Cancelled,
            _ => Step::NotFound,
        }
    } else {
        Step::NotFound
    };
    if let Some(temporary) = temporary {
        let _ = fs::remove_file(temporary);
    }
    let step = finish(search, step);
    match step {
        Step::Done => {
            let _ = fs::remove_file(&marker);
        }
        Step::NotFound => {
            let _ = File::create(&marker);
        }
        Step::Cancelled => {}
    }
    outcome(search, step)
}

fn epub_cover(source: &BookSource, search: &mut Search) -> Step {
    // An EPUB book inside an archive (C++ has none) is unpacked to a file of its own for the
    // search, not to the copy that `open` makes and may be rewriting. The copy is not
    // interruptible and is made again on every search, as EPUB books keep no failure mark.
    let unpacked = search.work_dir.join(".cover-book.tmp");
    let path = match &source.entry {
        None => source.path.clone(),
        Some(entry) => {
            if crate::extract(source, entry, &unpacked).is_err() {
                return Step::NotFound;
            }
            unpacked.clone()
        }
    };
    let step = match ZipArchive::open(&path) {
        Ok(archive) => {
            let package = read_package(&archive).ok();
            let mut covers = EpubCovers { archive, search: &mut *search };
            covers.find(package.as_ref())
        }
        Err(_) => Step::NotFound,
    };
    let _ = fs::remove_file(search.source_path());
    let _ = fs::remove_file(&unpacked);
    step
}

/// Makes the home-screen thumbnail of the book, `thumb.bmp` in `work_dir`, from its cover, or
/// finds the one made before: `home_thumbnail::generateFromCover` after the cover.
pub fn book_thumbnail(
    source: &BookSource,
    work_dir: &Path,
    request: CoverRequest,
    should_abort: &mut dyn FnMut() -> bool,
) -> CoverOutcome {
    let thumbnail = work_dir.join(THUMBNAIL_FILE);
    let marker = work_dir.join(THUMBNAIL_FAILED);
    if cover_is_valid(&thumbnail, THUMBNAIL_MAX_WIDTH, THUMBNAIL_MAX_HEIGHT) {
        let _ = fs::remove_file(&marker);
        return CoverOutcome::Ready(thumbnail);
    }
    let cover = match book_cover(source, work_dir, request, should_abort) {
        CoverOutcome::Ready(cover) => cover,
        other => return other,
    };
    if marker.exists() {
        return CoverOutcome::Unavailable;
    }
    if should_abort() {
        return CoverOutcome::Cancelled;
    }
    let part = work_dir.join(format!("{THUMBNAIL_FILE}.part"));
    let reduced = (|| -> Result<(), ConvertError> {
        let mut bitmap = BmpReader::new(BufReader::new(File::open(&cover)?), false)?;
        if !is_packed_cover(&bitmap, 0, 0) {
            return Err(ConvertError::Unsupported);
        }
        let (width, height) = thumbnail_size(bitmap.width(), bitmap.height());
        if (width, height) == (bitmap.width(), bitmap.height()) {
            fs::copy(&cover, &part)?;
            return Ok(());
        }
        let mut output = BufWriter::new(File::create(&part)?);
        reduce_packed_cover(&mut bitmap, &mut output, width, height, should_abort)?;
        output.into_inner().map_err(|error| error.into_error())?.sync_all()?;
        Ok(())
    })();
    if matches!(reduced, Err(ConvertError::Aborted)) || should_abort() {
        let _ = fs::remove_file(&part);
        return CoverOutcome::Cancelled;
    }
    if reduced.is_ok()
        && cover_is_valid(&part, THUMBNAIL_MAX_WIDTH, THUMBNAIL_MAX_HEIGHT)
        && fs::rename(&part, &thumbnail).is_ok()
    {
        let _ = fs::remove_file(&marker);
        return CoverOutcome::Ready(thumbnail);
    }
    let _ = fs::remove_file(&part);
    let _ = File::create(&marker);
    CoverOutcome::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_references_resolve_like_cpp() {
        assert_eq!(cover_href("", "OEBPS/images/c.jpg").as_deref(), Some("OEBPS/images/c.jpg"));
        assert_eq!(cover_href("OEBPS/text/cover.xhtml", "../images/c.jpg?x#y").as_deref(), Some("OEBPS/images/c.jpg"));
        assert_eq!(cover_href("OEBPS/text/cover.xhtml", "/c.png").as_deref(), Some("c.png"));
        assert_eq!(cover_href("OEBPS/a.xhtml", "#frag").as_deref(), Some("OEBPS/a.xhtml"));
        assert_eq!(cover_href("OEBPS/a.xhtml", "http://example.org/c.jpg"), None);
        assert_eq!(cover_href("OEBPS/a.xhtml", "//example.org/c.jpg"), None);
        assert_eq!(cover_href("", ""), None);
    }

    #[test]
    fn cover_pages_give_their_pictures() {
        let page = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><div><img src="a.jpg"/>
            <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="b.png"/>
            <image href="c&amp;.png"/></svg><svg><image href="no.png"/></svg>
            <img src="a.jpg"/><img src=""/></div></body></html>"#;
        assert_eq!(cover_links(page, false), ["a.jpg", "b.png", "c&.png"]);
        let nav = br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
            <nav epub:type="toc"><a epub:type="cover" href="no.xhtml"/></nav>
            <nav epub:type="landmarks"><ol><li><a epub:type="bodymatter" href="t.xhtml"/></li>
            <li><a type="cover" href="untyped.xhtml"/></li>
            <li><a epub:type="cover" href="cover.xhtml"/></li></ol></nav>
            <a epub:type="cover" href="after.xhtml"/></body></html>"#;
        assert_eq!(cover_links(nav, true), ["cover.xhtml"]);
    }

    #[test]
    fn a_page_that_is_not_well_formed_gives_nothing() {
        for page in [
            &br#"<html><body><img src="a.jpg"/></body>"#[..],
            br#"<html><body><img src="a.jpg"/></div></html>"#,
            br#"<html><body><img src="a.jpg"/>&nbsp;</body></html>"#,
            br#"<!DOCTYPE html [<!ENTITY x "y">]><html><img src="a.jpg"/></html>"#,
            br#"<html><x:img src="a.jpg"/></html>"#,
            br#"<html><img src="a.jpg"/></html><html/>"#,
        ] {
            assert!(cover_links(page, false).is_empty(), "{}", String::from_utf8_lossy(page));
        }
        assert_eq!(cover_links(br#"<html><p>&#160;&amp;</p><img src="a.jpg"/></html>"#, false), ["a.jpg"]);
        let deep = format!("<html>{}<img src=\"a.jpg\"/>{}</html>", "<div>".repeat(48), "</div>".repeat(48));
        assert_eq!(cover_links(deep.as_bytes(), false), ["a.jpg"]);
        let too_deep = format!("<html>{}<img src=\"a.jpg\"/>{}</html>", "<div>".repeat(49), "</div>".repeat(49));
        assert!(cover_links(too_deep.as_bytes(), false).is_empty());
    }

    #[test]
    fn base64_decodes_like_cpp() {
        let decode = |pieces: &[&[u8]]| {
            let (mut decoder, mut out) = (Base64::default(), Vec::new());
            for piece in pieces {
                decoder.feed(piece, &mut out);
            }
            decoder.finish().then_some(out)
        };
        assert_eq!(decode(&[b"SGVs\nbG8s", b" IQ=", b"=\n"]).as_deref(), Some(&b"Hello,!"[..]));
        // A padded group may be followed by more.
        assert_eq!(decode(&[b"QQ==QUI="]).as_deref(), Some(&b"AAB"[..]));
        assert_eq!(decode(&[b"SG*s"]), None);
        assert_eq!(decode(&[b"QUI"]), None);
        assert_eq!(decode(&[b"Q=Q="]), None);
    }
}
