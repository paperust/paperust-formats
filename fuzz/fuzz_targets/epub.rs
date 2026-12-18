#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

// The reading path of a book file: open by name, then its events to the end.
fuzz_target!(|data: &[u8]| common::read_book("book.epub", data));
