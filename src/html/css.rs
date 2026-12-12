//! Style sheets: the few CSS properties the reader uses, for simple selectors.
//!
//! Port of `CssParser.cpp` and `CssStyle.h` of the C++ firmware. Selectors are a tag (`p`), a
//! class (`.note`) or both (`p.note`); several may share a rule. Anything else (descendants,
//! ids, attributes, pseudo-classes) is ignored, and so are `@` rules. Properties:
//! `text-align`, `font-style`, `font-weight`, `direction`, `margin*`, `padding*`, `display`.

use std::collections::HashMap;

/// Most rules kept from all style sheets of a book.
const MAX_RULES: usize = 512;
/// Longest selector kept; the rest is cut.
const MAX_SELECTOR_BYTES: usize = 256;
/// Largest style sheet read; the C++ firmware refuses larger ones.
pub const MAX_STYLE_SHEET_BYTES: usize = 64 * 1024;
/// Longest declaration block kept for one rule.
const MAX_DECLARATIONS_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum CssUnit {
    #[default]
    Pixels,
    Em,
    Rem,
    Points,
    Percent,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CssLength {
    pub value: f32,
    pub unit: CssUnit,
}

impl CssLength {
    pub fn to_pixels(self, em_size: f32, container_width: f32) -> f32 {
        match self.unit {
            CssUnit::Em | CssUnit::Rem => self.value * em_size,
            CssUnit::Points => self.value * 1.33,
            CssUnit::Percent => self.value * container_width / 100.0,
            CssUnit::Pixels => self.value,
        }
    }

    /// Rounded to whole pixels; out-of-range values saturate.
    pub fn to_pixels_i16(self, em_size: f32, container_width: f32) -> i16 {
        self.to_pixels(em_size, container_width).round() as i16
    }

    fn parse(value: &str) -> Self {
        let value = value.trim().to_ascii_lowercase();
        if value.is_empty() || value == "auto" || value == "inherit" || value == "initial" {
            return Self::default();
        }
        // The longest prefix that is a number, as `strtof` reads it: sign, digits, point,
        // exponent.
        let bytes = value.as_bytes();
        let mut number_end = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
        while number_end < bytes.len() && (bytes[number_end].is_ascii_digit() || bytes[number_end] == b'.') {
            number_end += 1;
        }
        if matches!(bytes.get(number_end), Some(b'e' | b'E')) {
            let mut exponent_end = number_end + 1;
            if matches!(bytes.get(exponent_end), Some(b'-' | b'+')) {
                exponent_end += 1;
            }
            let digits_start = exponent_end;
            while exponent_end < bytes.len() && bytes[exponent_end].is_ascii_digit() {
                exponent_end += 1;
            }
            if exponent_end > digits_start {
                number_end = exponent_end;
            }
        }
        let Ok(number) = value[..number_end].parse::<f32>() else { return Self::default() };
        if !number.is_finite() {
            return Self::default();
        }
        let unit = match value[number_end..].trim() {
            "em" => CssUnit::Em,
            "rem" => CssUnit::Rem,
            "pt" => CssUnit::Points,
            "%" => CssUnit::Percent,
            _ => CssUnit::Pixels,
        };
        Self { value: number, unit }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Right,
    Center,
    Justify,
}

/// `font-style` and `font-weight` values: on, off, or as the parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Emphasis {
    On,
    Off,
    Inherit,
}

/// The properties a rule or a `style` attribute sets; `None` for those it leaves alone.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CssStyle {
    pub text_align: Option<TextAlign>,
    pub italic: Option<Emphasis>,
    pub bold: Option<Emphasis>,
    pub rtl: Option<bool>,
    pub display_none: Option<bool>,
    pub margin_top: Option<CssLength>,
    pub margin_bottom: Option<CssLength>,
    pub margin_left: Option<CssLength>,
    pub margin_right: Option<CssLength>,
    pub padding_top: Option<CssLength>,
    pub padding_bottom: Option<CssLength>,
    pub padding_left: Option<CssLength>,
    pub padding_right: Option<CssLength>,
}

impl CssStyle {
    fn any_set(&self) -> bool {
        *self != Self::default()
    }

    /// Takes every property that `other` sets.
    pub fn apply_over(&mut self, other: &CssStyle) {
        macro_rules! take {
            ($($field:ident),*) => { $( if other.$field.is_some() { self.$field = other.$field; } )* };
        }
        take!(
            text_align,
            italic,
            bold,
            rtl,
            display_none,
            margin_top,
            margin_bottom,
            margin_left,
            margin_right,
            padding_top,
            padding_bottom,
            padding_left,
            padding_right
        );
    }

    /// Parses the declarations of a `style` attribute: `text-align: center; margin: 1em`.
    pub fn parse_inline(declarations: &str) -> Self {
        let mut style = Self::default();
        for declaration in declarations.split(';') {
            if let Some((name, value)) = declaration.split_once(':') {
                let name = name.trim();
                if !name.is_empty() {
                    style.set_property(&name.to_ascii_lowercase(), value);
                }
            }
        }
        style
    }

    fn set_property(&mut self, name: &str, raw_value: &str) {
        let mut value = raw_value.trim().to_ascii_lowercase();
        if let Some(important) = value.find("!important") {
            value = value[..important].trim().to_string();
        }
        let value = value.as_str();
        let emphasis = |on: &[&str]| match value {
            "inherit" => Some(Emphasis::Inherit),
            "initial" | "normal" => Some(Emphasis::Off),
            _ if on.contains(&value) => Some(Emphasis::On),
            _ => None,
        };
        match name {
            "text-align" if value != "inherit" => {
                self.text_align = Some(match value {
                    "right" | "end" => TextAlign::Right,
                    "center" => TextAlign::Center,
                    "justify" => TextAlign::Justify,
                    _ => TextAlign::Left,
                });
            }
            "font-style" => {
                if let Some(italic) = emphasis(&["italic", "oblique"]) {
                    self.italic = Some(italic);
                }
            }
            "font-weight" => {
                let numeric = value.parse::<u32>().ok().filter(|weight| (100..=900).contains(weight));
                let keyword = ["normal", "bold", "bolder", "lighter", "inherit", "initial"].contains(&value);
                if numeric.is_some() || keyword {
                    self.bold = emphasis(&["bold", "bolder", "700", "800", "900"]).or(Some(Emphasis::Off));
                }
            }
            "direction" => match value {
                "rtl" => self.rtl = Some(true),
                "ltr" => self.rtl = Some(false),
                _ => {}
            },
            "display" => self.display_none = Some(value == "none"),
            "margin-top" => self.margin_top = Some(CssLength::parse(value)),
            "margin-bottom" => self.margin_bottom = Some(CssLength::parse(value)),
            "margin-left" => self.margin_left = Some(CssLength::parse(value)),
            "margin-right" => self.margin_right = Some(CssLength::parse(value)),
            "padding-top" => self.padding_top = Some(CssLength::parse(value)),
            "padding-bottom" => self.padding_bottom = Some(CssLength::parse(value)),
            "padding-left" => self.padding_left = Some(CssLength::parse(value)),
            "padding-right" => self.padding_right = Some(CssLength::parse(value)),
            "margin" | "padding" => {
                let parts: Vec<CssLength> = value.split_ascii_whitespace().take(4).map(CssLength::parse).collect();
                // One value for all sides; two: vertical, horizontal; three: top, horizontal, bottom.
                let (top, right, bottom, left) = match parts.as_slice() {
                    [] => return,
                    [all] => (*all, *all, *all, *all),
                    [vertical, horizontal] => (*vertical, *horizontal, *vertical, *horizontal),
                    [top, horizontal, bottom] => (*top, *horizontal, *bottom, *horizontal),
                    [top, right, bottom, left, ..] => (*top, *right, *bottom, *left),
                };
                let sides = if name == "margin" {
                    [&mut self.margin_top, &mut self.margin_right, &mut self.margin_bottom, &mut self.margin_left]
                } else {
                    [&mut self.padding_top, &mut self.padding_right, &mut self.padding_bottom, &mut self.padding_left]
                };
                for (side, length) in sides.into_iter().zip([top, right, bottom, left]) {
                    *side = Some(length);
                }
            }
            _ => {}
        }
    }
}

/// The rules of the style sheets of a book, by selector.
#[derive(Debug, Clone, Default)]
pub struct StyleSheet {
    rules: HashMap<String, CssStyle>,
}

impl StyleSheet {
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Adds the rules of a style sheet; a sheet larger than [`MAX_STYLE_SHEET_BYTES`] is refused.
    pub fn add(&mut self, css: &[u8]) -> bool {
        if css.len() > MAX_STYLE_SHEET_BYTES {
            return false;
        }
        let css = String::from_utf8_lossy(css);
        let (mut selector, mut declarations) = (String::new(), String::new());
        let (mut in_comment, mut in_at_rule, mut in_rule) = (false, false, false);
        let mut quote: Option<char> = None;
        let mut braces = 0usize;
        let mut chars = css.chars().peekable();
        while let Some(ch) = chars.next() {
            if !in_comment && ch == '/' && chars.peek() == Some(&'*') {
                chars.next();
                in_comment = true;
                continue;
            }
            if in_comment {
                if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    in_comment = false;
                }
                continue;
            }
            if ch == '\r' {
                continue;
            }
            if !in_rule {
                if in_at_rule {
                    match ch {
                        '{' => braces += 1,
                        '}' if braces > 0 => {
                            braces -= 1;
                            in_at_rule = braces > 0;
                        }
                        ';' if braces == 0 => in_at_rule = false,
                        _ => {}
                    }
                } else if ch == '@' {
                    in_at_rule = true;
                    braces = 0;
                } else if ch == '{' {
                    in_rule = true;
                    braces = 1;
                    declarations.clear();
                } else if selector.len() < MAX_SELECTOR_BYTES {
                    selector.push(ch);
                }
                continue;
            }
            match quote {
                Some(open) if ch == open => quote = None,
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                None if ch == '{' => braces += 1,
                None if ch == '}' => {
                    braces -= 1;
                    if braces == 0 {
                        self.add_rule(selector.trim(), &declarations);
                        selector.clear();
                        declarations.clear();
                        in_rule = false;
                        continue;
                    }
                }
                _ => {}
            }
            if declarations.len() < MAX_DECLARATIONS_BYTES {
                declarations.push(ch);
            }
        }
        // A rule cut off by the end of the file still counts.
        if in_rule {
            self.add_rule(selector.trim(), &declarations);
        }
        true
    }

    fn add_rule(&mut self, selectors: &str, declarations: &str) {
        if selectors.is_empty() || declarations.is_empty() {
            return;
        }
        let style = CssStyle::parse_inline(declarations);
        if !style.any_set() {
            return;
        }
        for selector in selectors.split(',').map(str::trim) {
            // Only what the lookup can match: a tag, a class, or both.
            if selector.is_empty() || selector.contains(['+', '>', '[', ':', '#', '~', '*', ' ', '\t', '\n']) {
                continue;
            }
            if let Some(existing) = self.rules.get_mut(selector) {
                existing.apply_over(&style);
            } else if self.rules.len() < MAX_RULES {
                self.rules.insert(selector.to_string(), style);
            }
        }
    }

    /// The style of an element: its tag's rule, then for each class the class rule and the
    /// tag-and-class rule.
    pub fn style_of(&self, tag: &str, classes: &str) -> CssStyle {
        let mut style = CssStyle::default();
        if let Some(rule) = self.rules.get(tag) {
            style.apply_over(rule);
        }
        for class in classes.split_ascii_whitespace() {
            if let Some(rule) = self.rules.get(&format!(".{class}")) {
                style.apply_over(rule);
            }
            if let Some(rule) = self.rules.get(&format!("{tag}.{class}")) {
                style.apply_over(rule);
            }
        }
        style
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(value: f32) -> Option<CssLength> {
        Some(CssLength { value, unit: CssUnit::Pixels })
    }

    fn em(value: f32) -> Option<CssLength> {
        Some(CssLength { value, unit: CssUnit::Em })
    }

    #[test]
    fn rules_by_tag_class_and_both() {
        let mut sheet = StyleSheet::default();
        assert!(sheet.add(
            b"/* comment { */ @import url(x.css); @media print { p { display: none } }
              p, .note { text-align: justify; margin: 0 }
              p.note { font-style: italic !important; }
              .center{text-align:center}
              div > p, a:hover, #id, * { font-weight: bold }
              h1 { font-weight: 700; padding: 1em 2px 3pt }
              .empty { color: red }"
        ));
        assert_eq!(sheet.len(), 5, "p, .note, p.note, .center, h1; the rest is unsupported");
        let style = sheet.style_of("p", "note  center");
        assert_eq!(style.text_align, Some(TextAlign::Center), "later classes win");
        assert_eq!(style.italic, Some(Emphasis::On));
        assert_eq!(style.margin_left, px(0.0));
        assert_eq!(sheet.style_of("div", "").text_align, None);
        let h1 = sheet.style_of("h1", "");
        assert_eq!(h1.bold, Some(Emphasis::On));
        assert_eq!((h1.padding_top, h1.padding_left), (em(1.0), px(2.0)));
        assert_eq!(h1.padding_bottom, Some(CssLength { value: 3.0, unit: CssUnit::Points }));
        assert_eq!(sheet.style_of("p", "").display_none, None, "rules inside @media are skipped");
    }

    #[test]
    fn values() {
        let style = CssStyle::parse_inline(
            "TEXT-ALIGN: End; font-weight: 400; font-style: oblique; direction: rtl; margin: 1em 2em; display:block",
        );
        assert_eq!(style.text_align, Some(TextAlign::Right));
        assert_eq!(style.bold, Some(Emphasis::Off));
        assert_eq!(style.italic, Some(Emphasis::On));
        assert_eq!(style.rtl, Some(true));
        assert_eq!((style.margin_top, style.margin_right, style.margin_bottom), (em(1.0), em(2.0), em(1.0)));
        assert_eq!(style.display_none, Some(false));
        let style =
            CssStyle::parse_inline("font-weight: heavy; font-style: wavy; margin-left: 50%; text-align: inherit");
        assert_eq!((style.bold, style.italic, style.text_align), (None, None, None));
        assert_eq!(style.margin_left, Some(CssLength { value: 50.0, unit: CssUnit::Percent }));
        assert_eq!(CssLength::parse("-1.5rem"), CssLength { value: -1.5, unit: CssUnit::Rem });
        assert_eq!(CssLength::parse("auto"), CssLength::default());
        assert_eq!(CssLength::parse("1e999px"), CssLength::default(), "not finite");
        assert_eq!(CssLength::parse("12").to_pixels_i16(10.0, 0.0), 12);
        assert_eq!(CssLength::parse("2em").to_pixels_i16(10.0, 0.0), 20);
        assert_eq!(CssLength::parse("1e30").to_pixels_i16(10.0, 0.0), i16::MAX, "saturates");
        assert_eq!(CssLength::parse("2.5e1em"), CssLength { value: 25.0, unit: CssUnit::Em });
        assert_eq!(CssLength::parse("3em").unit, CssUnit::Em, "an e that starts the unit is not an exponent");
    }

    #[test]
    fn hostile_style_sheets_are_bounded() {
        let mut sheet = StyleSheet::default();
        assert!(!sheet.add(&vec![b'a'; MAX_STYLE_SHEET_BYTES + 1]), "too large");
        let many: String = (0..2000).map(|n| format!(".c{n} {{ margin: 1px }}")).collect();
        let mut sheet = StyleSheet::default();
        sheet.add(&many.as_bytes()[..many.len().min(MAX_STYLE_SHEET_BYTES)]);
        assert_eq!(sheet.len(), MAX_RULES);
        for garbage in ["{{{{}}}}}}}", "p { margin: ", "\"'{", "/* never closed", "@media {", "}}}} p{x:y}"] {
            let mut sheet = StyleSheet::default();
            sheet.add(garbage.as_bytes());
        }
    }
}
