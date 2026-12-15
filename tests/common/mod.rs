//! Helpers shared by the integration tests.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::OnceLock;

use paperust_fonts::{EpdFont, FontFamily};

/// The reader font of the tests: Roboto with 2 bits per pixel at the small reader size of the
/// Paperust firmware, with bold and italic (bold stands in for bold-italic). The faces are copies
/// in `testdata/fonts/`; the layout and the goldens depend on their metrics.
pub fn reader_family() -> &'static FontFamily<'static> {
    static FAMILY: OnceLock<FontFamily<'static>> = OnceLock::new();
    FAMILY.get_or_init(|| {
        let face = |bytes: &'static [u8]| EpdFont::parse(bytes).expect("test font");
        let bold =
            face(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/fonts/reader_small_bold.epdfont")));
        FontFamily {
            regular: face(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/fonts/reader_small.epdfont"))),
            italic: Some(face(include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/testdata/fonts/reader_small_italic.epdfont"
            )))),
            bold_italic: Some(bold.clone()),
            bold: Some(bold),
        }
    })
}

/// The identifier of that font in the firmware; the layout records it in the cache key only.
pub const READER_SMALL: i32 = -1_039_698_260;

/// Compares a page dump with its snapshot `testdata/golden/pages/<name>`. With the environment
/// variable `PAPERUST_BLESS` set to `1` (`just bless`), writes the dump over the snapshot
/// instead.
pub fn assert_snapshot(name: &str, actual: &str) {
    let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/golden/pages")).join(name);
    if std::env::var_os("PAPERUST_BLESS").is_some_and(|bless| bless == "1") {
        std::fs::write(&path, actual).unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
        return;
    }
    let expected =
        std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let mismatch = actual.lines().zip(expected.lines()).enumerate().find(|(_, (a, e))| a != e);
    if let Some((line, (ours, snapshot))) = mismatch {
        panic!(
            "{name}: line {} differs (`just bless` rewrites the snapshot)\n  actual:   {ours:?}\n  snapshot: {snapshot:?}",
            line + 1
        );
    }
    assert_eq!(actual.lines().count(), expected.lines().count(), "{name}: number of lines");
    assert!(actual == expected, "{name}: line endings differ (`just bless` rewrites the snapshot)");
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
