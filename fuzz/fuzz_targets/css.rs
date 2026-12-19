#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;

use paperust_formats::html::css::{self, Ancestor, CssRules, CssStyle, Element, MAX_DECLARATIONS, MAX_SELECTORS, StyleSheet};

// A style sheet read by the current rules and with every rule off, within its caps, and the
// styles of elements inside open elements, with the input as their `style` attribute too.
fuzz_target!(|data: &[u8]| {
    let off = CssRules { cascade: false, text_indent: false, page_breaks: false, white_space: false, display: false };
    for rules in [CssRules::CURRENT, off] {
        let mut sheet = StyleSheet::new(rules);
        sheet.add(data);
        sheet.add(data);
        assert!(sheet.len() <= MAX_SELECTORS && sheet.declarations() <= MAX_DECLARATIONS);
        // Elements named by the words of the input, so that its selectors can match them.
        let mut words = data.split(|byte| !byte.is_ascii_alphanumeric() && *byte != b'-').filter(|w| !w.is_empty());
        let mut next = || words.next().unwrap_or(b"p");
        let mut ancestors = Vec::new();
        for (tag, id, classes) in [(&b"div"[..], &b""[..], &b"a b"[..]), (next(), next(), next()), (next(), b"", next())] {
            let element = Element::new(rules, tag, id, classes);
            let _ = css::style_of(Some(&sheet), rules, &element, &ancestors, data);
            ancestors.push(Ancestor::from(&element));
        }
        let _ = CssStyle::parse_inline(data, rules);
    }
});
