#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

// The whole reading path of a book file: open by name, then pages in batches.
fuzz_target!(|data: &[u8]| common::read_book("book.html", data));
