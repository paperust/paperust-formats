//! Shared by the fuzz targets: a book on disk, its events pulled to the end, and a zip builder.

#![allow(dead_code)]

use std::path::PathBuf;

use paperust_doc::{
    Event, EventSource, Image, ImageHandle, ImageSink, Link, MAX_RUN_BYTES, Picture, PictureBytes, SourcePos,
};
use paperust_formats::{BookSource, ZipLimits};

/// Events pulled from one input. A seed of a hundred kilobytes can unpack to a hundred megabytes
/// of text, a legitimate book of millions of events; this many stay well inside `-timeout`,
/// which then catches work per event that grows without bound.
const MAX_EVENTS: usize = 200_000;

/// A sink that reads every picture to its end and shows it, so that the sources go through their
/// picture paths.
struct Reading;

impl ImageSink for Reading {
    fn picture(
        &mut self,
        _key: &[u8],
        bytes: &mut dyn PictureBytes,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Picture {
        let mut length = 0u64;
        let mut count = |piece: &[u8]| {
            length += piece.len() as u64;
            Ok(())
        };
        match bytes.write_to(&mut count, should_abort) {
            Ok(()) => Picture::Shown(Image { handle: ImageHandle(length), width: 100, height: 100 }),
            Err(_) => Picture::Missing,
        }
    }
}

/// A file of this process under the temporary folder; the same path for every input.
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperust-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch folder");
    dir.join(name)
}

/// Writes the input as a book file named `name` and pulls its events to the end.
pub fn read_book(name: &str, data: &[u8]) {
    let path = scratch(name);
    std::fs::write(&path, data).expect("scratch file");
    let work = scratch("work");
    std::fs::create_dir_all(&work).expect("work folder");
    read_source(&BookSource::file(&path), &work);
}

/// Opens the book with a sink for its pictures and pulls its events, pausing the source now and
/// then as the paginator does between batches: the positions never go back and the runs stay
/// within `MAX_RUN_BYTES`.
pub fn read_source(source: &BookSource, work: &std::path::Path) {
    let Ok(mut book) = paperust_formats::open(source, work, Some(Box::new(Reading)), ZipLimits::DEFAULT) else { return };
    book.events.set_em(20, 464);
    let mut last = SourcePos::default();
    for events in 1..=MAX_EVENTS {
        let Ok(Some(located)) = book.events.next_event() else { break };
        assert!(located.pos >= last, "{:?} at {:?} after {last:?}", located.event, located.pos);
        if let Event::Run { text, .. } | Event::Marker { text, .. } = located.event {
            assert!(text.len() <= MAX_RUN_BYTES, "a run of {} bytes", text.len());
        }
        // Links and targets name their ids and URLs within the bound of a run.
        if let Event::Target(text)
        | Event::LinkStart(Link::Internal { id: text, .. } | Link::External(text)) = located.event
        {
            assert!(text.len() <= MAX_RUN_BYTES, "a link or target of {} bytes", text.len());
        }
        last = located.pos;
        if events % 97 == 0 {
            book.events.pause();
        }
    }
    let _ = book.events.progress();
    let _ = book.events.chapters();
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
