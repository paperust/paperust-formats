#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

use std::io::Read;

use paperust_formats::{BookSource, FileKind, ZipArchive};

/// Bytes read from one entry; enough to reach the checksum of any small entry.
const READ_LIMIT: u64 = 1 << 20;

// The directory, every entry's data, and a book opened from inside the archive.
fuzz_target!(|data: &[u8]| {
    let path = common::scratch("archive.zip");
    std::fs::write(&path, data).expect("scratch file");
    let Ok(archive) = ZipArchive::open(&path) else { return };
    for entry in archive.entries() {
        if let Ok(reader) = archive.read(entry) {
            let _ = std::io::copy(&mut reader.take(READ_LIMIT), &mut std::io::sink());
        }
        if let Some(FileKind::Book(_)) = FileKind::of_name(&entry.name) {
            let work = common::scratch("work");
            std::fs::create_dir_all(&work).expect("work folder");
            common::read_source(&BookSource::zip_entry(&path, entry.name.clone()), &work);
        }
    }
});
