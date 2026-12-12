//! Named HTML entities, as `htmlEntities.cpp` of the C++ firmware knows them.

use super::entity_table::ENTITIES;

/// The text of a named HTML entity, given without `&` and `;`. Names are case-sensitive:
/// `Mu` and `mu` are different letters. The five entities built into XML (`amp`, `lt`, `gt`,
/// `quot`, `apos`) are not in the table; the XML parser handles them.
pub fn lookup_entity(name: &str) -> Option<&'static str> {
    ENTITIES.binary_search_by(|(known, _)| known.as_bytes().cmp(name.as_bytes())).ok().map(|index| ENTITIES[index].1)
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
}
