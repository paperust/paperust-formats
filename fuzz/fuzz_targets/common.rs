//! Shared by the fuzz targets: a book on disk, the reader's layout and a zip builder.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::OnceLock;

use paperust_fonts::{EpdFont, FontFamily};
use paperust_formats::BookSource;
use paperust_layout::{BlockStyle, ContentParser, FontMeasure, RenderConfig, WidthMode};

/// Pages read from one input. A seed of a hundred kilobytes can unpack to a hundred megabytes of
/// text, a legitimate book of many thousand pages. The costliest page (words of 200 letters,
/// each wider than a line) takes about 3 ms in this instrumented build, so a thousand pages stay
/// well inside `-timeout`, which then catches work per page that grows without bound.
const MAX_PAGES: usize = 1_000;
/// Batches one input may take; a parser that never finishes is a bug.
const MAX_BATCHES: usize = 20_000;

/// The reader font of the tests: Roboto with 2 bits per pixel at the small reader size of the
/// Paperust firmware, with bold and italic (bold stands in for bold-italic). The faces are copies
/// in `testdata/fonts/`; the layout and the goldens depend on their metrics.
pub fn family() -> &'static FontFamily<'static> {
    static FAMILY: OnceLock<FontFamily<'static>> = OnceLock::new();
    FAMILY.get_or_init(|| {
        let face = |bytes: &'static [u8]| EpdFont::parse(bytes).expect("test font");
        let bold = face(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/fonts/reader_small_bold.epdfont")));
        FontFamily {
            regular: face(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/fonts/reader_small.epdfont"))),
            italic: Some(face(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../testdata/fonts/reader_small_italic.epdfont")))),
            bold_italic: Some(bold.clone()),
            bold: Some(bold),
        }
    })
}

/// The identifier of that font in the firmware; the layout records it in the cache key only.
pub const READER_SMALL: i32 = -1_039_698_260;

/// The reader's layout with every feature that changes the parse turned on.
pub fn config() -> RenderConfig {
    RenderConfig {
        font_id: READER_SMALL,
        line_compression: 1.0,
        indent_level: 2,
        spacing_level: 1,
        paragraph_alignment: BlockStyle::Justified,
        hyphenation: true,
        plain_text_hyphenation: true,
        show_images: false,
        viewport_width: 464,
        viewport_height: 765,
    }
}

/// A file of this process under the temporary folder; the same path for every input.
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch folder");
    dir.join(name)
}

/// Writes the input as a book file named `name` and reads it to the end in batches of five
/// pages, as the page cache does.
pub fn read_book(name: &str, data: &[u8]) {
    let path = scratch(name);
    std::fs::write(&path, data).expect("scratch file");
    let work = scratch("work");
    std::fs::create_dir_all(&work).expect("work folder");
    read_source(&BookSource::file(&path), &work);
}

pub fn read_source(source: &BookSource, work: &std::path::Path) {
    let Ok(mut parser) = paperust_formats::open(source, config(), work) else { return };
    paginate(parser.as_mut());
}

pub fn paginate(parser: &mut dyn ContentParser) {
    let measure = FontMeasure::new(family(), WidthMode::AdvanceSum);
    let mut pages = 0usize;
    let mut batches = 0usize;
    while parser.has_more_content() {
        if !parser.parse_pages(&measure, &mut |_| pages += 1, 5, &mut || false) {
            return;
        }
        batches += 1;
        if pages >= MAX_PAGES {
            break;
        }
        assert!(batches <= MAX_BATCHES, "the parser makes no progress");
    }
    let _ = parser.sections();
    let _ = parser.progress();
}

fn crc32(data: &[u8]) -> u32 {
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

pub const CONTAINER: &[u8] = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
