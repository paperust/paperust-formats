//! Named HTML entities, as `htmlEntities.cpp` of the C++ firmware knows them, and the text of
//! references in markup.

use super::entity_table::ENTITIES;

/// The text of a named HTML entity, given without `&` and `;`. Names are case-sensitive:
/// `Mu` and `mu` are different letters. The five entities built into XML (`amp`, `lt`, `gt`,
/// `quot`, `apos`) are not in the table; the XML parser handles them.
pub fn lookup_entity(name: &str) -> Option<&'static str> {
    ENTITIES.binary_search_by(|(known, _)| known.as_bytes().cmp(name.as_bytes())).ok().map(|index| ENTITIES[index].1)
}

/// The text of an entity or character reference (`amp`, `#1040`, `nbsp`), if it is known.
pub(crate) fn reference_text(name: &[u8]) -> Option<String> {
    let simple = match name {
        b"lt" => Some('<'),
        b"gt" => Some('>'),
        b"amp" => Some('&'),
        b"apos" => Some('\''),
        b"quot" => Some('"'),
        _ => None,
    };
    if let Some(ch) = simple {
        return Some(ch.to_string());
    }
    if let Some(number) = name.strip_prefix(b"#") {
        let number = std::str::from_utf8(number).ok()?;
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).map(String::from);
    }
    lookup_entity(std::str::from_utf8(name).ok()?).map(str::to_string)
}

/// An id, of an element or in a link's fragment, as ids are compared: its references expanded
/// and its `%XX` escapes decoded; none if that is empty, longer than `limit` bytes or not UTF-8.
/// Shared by the parsers of every format, so that a link finds the id it names in each.
pub(crate) fn decoded_id(raw: &[u8], limit: usize) -> Option<Vec<u8>> {
    let id = percent_decoded(attribute_text(raw, limit.saturating_add(1)));
    (!id.is_empty() && id.len() <= limit && std::str::from_utf8(&id).is_ok()).then_some(id)
}

/// An attribute value with its references expanded, cut to `limit` bytes.
/// `text` with its `%XX` escapes decoded, as a link's path and fragment and an id are compared:
/// an escape that is not two hex digits stays as it is.
pub(crate) fn percent_decoded(text: Vec<u8>) -> Vec<u8> {
    if !text.contains(&b'%') {
        return text;
    }
    let mut out = Vec::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        let hex = text.get(index + 1..index + 3).and_then(|pair| std::str::from_utf8(pair).ok());
        match (text[index], hex.and_then(|pair| u8::from_str_radix(pair, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                index += 3;
            }
            (byte, _) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    out
}

pub(crate) fn attribute_text(raw: &[u8], limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some(&byte) = rest.first() {
        if out.len() >= limit {
            break;
        }
        if byte == b'&'
            && let Some(end) = rest.iter().take(34).position(|byte| *byte == b';')
            && let Some(text) = reference_text(&rest[1..end])
        {
            out.extend_from_slice(text.as_bytes());
            rest = &rest[end + 1..];
            continue;
        }
        out.push(byte);
        rest = &rest[1..];
    }
    // Cut at the start of a character that the limit would split.
    let mut cut = out.len().min(limit);
    let continues = |cut: usize, out: &[u8]| {
        out.get(cut).or(if cut == out.len() { rest.first() } else { None }).is_some_and(|byte| byte & 0xC0 == 0x80)
    };
    while cut > 0 && continues(cut, &out) {
        cut -= 1;
    }
    out.truncate(cut);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sorted_for_the_binary_search() {
        assert!(ENTITIES.windows(2).all(|pair| pair[0].0.as_bytes() < pair[1].0.as_bytes()));
    }

    // The cases of HtmlEntitiesTest.cpp.
    #[test]
    fn known_entities_are_found() {
        assert_eq!(lookup_entity("AElig"), Some("\u{C6}"), "the first entry");
        assert_eq!(lookup_entity("zwnj"), Some("\u{200C}"), "the last entry");
        assert_eq!(lookup_entity("nbsp"), Some("\u{A0}"));
        assert_eq!(lookup_entity("mdash"), Some("\u{2014}"));
        assert_eq!(lookup_entity("ndash"), Some("\u{2013}"));
        assert_eq!(lookup_entity("sup1"), Some("\u{B9}"));
        assert_eq!(lookup_entity("euro"), Some("\u{20AC}"));
        assert_eq!(lookup_entity("trade"), Some("\u{2122}"));
        assert_eq!((lookup_entity("ldquo"), lookup_entity("rdquo")), (Some("\u{201C}"), Some("\u{201D}")));
        assert_eq!((lookup_entity("lsquo"), lookup_entity("rsquo")), (Some("\u{2018}"), Some("\u{2019}")));
    }

    #[test]
    fn names_are_case_sensitive() {
        assert_eq!(lookup_entity("Mu"), Some("\u{39C}"));
        assert_eq!(lookup_entity("mu"), Some("\u{3BC}"));
        assert_ne!(lookup_entity("ETH"), lookup_entity("eth"));
        assert!(lookup_entity("ETH").is_some() && lookup_entity("eth").is_some());
    }

    #[test]
    fn unknown_names_prefixes_and_longer_names_are_not_found() {
        for name in ["foobar", "", "z", "a", "nbs", "sup", "nbspx", "NBSP", "amp", "lt"] {
            assert_eq!(lookup_entity(name), None, "{name:?}");
        }
    }

    #[test]
    fn attribute_text_keeps_whole_characters() {
        assert_eq!(attribute_text("Палитра".as_bytes(), 100), "Палитра".as_bytes());
        assert_eq!(attribute_text("abт&amp;".as_bytes(), 100), "abт&".as_bytes());
        assert_eq!(attribute_text("abcтz".as_bytes(), 4), b"abc");
        assert_eq!(attribute_text("abтz".as_bytes(), 4), "abт".as_bytes());
        assert_eq!(attribute_text("aт&amp;".as_bytes(), 3), "aт".as_bytes());
        assert_eq!(attribute_text("ab&#1090;".as_bytes(), 3), b"ab");
    }
}
