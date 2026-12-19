#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

use std::io::Read;

use paperust_formats::{BookSource, FileKind, ZipArchive, ZipLimits};

/// Bytes read from one entry; enough to reach the checksum of any small entry.
const READ_LIMIT: u64 = 1 << 20;

// The directory, every entry's data, its lookup by name, and a book opened from inside the
// archive; and the directory within small limits.
fuzz_target!(|data: &[u8]| {
    let path = common::scratch("archive.zip");
    std::fs::write(&path, data).expect("scratch file");
    let small = ZipLimits { max_entries: 8, max_directory_bytes: 1024 };
    if let Ok(archive) = ZipArchive::open_with(&path, small) {
        assert!(archive.len() <= small.max_entries);
    }
    let Ok(archive) = ZipArchive::open(&path) else { return };
    for entry in archive.entries() {
        let entry = entry.expect("the records of an indexed directory read again");
        let found = archive.find(&entry.name).expect("a lookup reads the directory").expect("a listed name is found");
        assert_eq!(found.name, entry.name);
        if let Ok(reader) = archive.read(&entry) {
            let _ = std::io::copy(&mut reader.take(READ_LIMIT), &mut std::io::sink());
        }
        if let Some(FileKind::Book(_)) = FileKind::of_name(&entry.name) {
            let work = common::scratch("work");
            std::fs::create_dir_all(&work).expect("work folder");
            common::read_source(&BookSource::zip_entry(&path, entry.name.clone()), &work);
        }
    }
});
