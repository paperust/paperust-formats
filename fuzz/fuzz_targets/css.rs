#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

use paperust_formats::html::css::{CssStyle, StyleSheet};

// A style sheet, the same text as a style attribute, and lookups of its rules.
fuzz_target!(|data: &[u8]| {
    let mut sheet = StyleSheet::default();
    sheet.add(data);
    sheet.add(data);
    for (tag, classes) in [("p", ""), ("h1", "title"), ("div", "a b c"), ("span", "x")] {
        let style = sheet.style_of(tag, classes);
        let mut inline = CssStyle::parse_inline(&String::from_utf8_lossy(data));
        inline.apply_over(&style);
    }
});
