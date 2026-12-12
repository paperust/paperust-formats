#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

use std::io::Read;

use paperust_formats::html::Html5Normalizer;

// The normalizer alone, read in uneven pieces: its output must stay bounded by its input.
fuzz_target!(|data: &[u8]| {
    let mut normalizer = Html5Normalizer::new(data);
    let mut out = Vec::new();
    let mut piece = [0u8; 7];
    loop {
        match normalizer.read(&mut piece) {
            Ok(0) | Err(_) => break,
            Ok(count) => out.extend_from_slice(&piece[..count]),
        }
        assert!(out.len() <= 64 + data.len() * 16, "{} bytes out of {}", out.len(), data.len());
    }
});
