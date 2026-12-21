//! Style sheets: the CSS the reader uses, compiled once per book so that styling an element
//! allocates nothing.
//!
//! A selector is one compound selector, or two with a descendant (`div.poem p`) or a child
//! combinator (`ol > li`) between them. A compound is a tag or `*`, at most two classes
//! (`p.note.small`) and an id (`#title`). Each selector is compiled to the hashes of its tags,
//! ids and classes, its specificity and its order, and kept in a bucket by the first class of
//! its subject, else its id, else its tag, else in the universal bucket, so that an element looks
//! only at the rules that can match it. Anything else leaves the selector out, so that no rule
//! applies more widely than it is written: attribute selectors, pseudo-classes and
//! pseudo-elements, the sibling combinators, escapes, a third compound. `@` rules are skipped.
//!
//! The cascade: the rules that match an element by specificity, then by order; then its `style`
//! attribute; then the declarations marked `!important`, in the same order. Tags match in any
//! case, classes and ids as written.
//!
//! Properties: `text-align`, `font-style`, `font-weight`, `direction`, `margin*`, `padding*`,
//! `display` (`none`, and whether the element is a block or inline), `text-indent`,
//! `white-space`, `break-before` and `break-after` with their `page-break-*` forms. Lengths
//! are pixels, `em` and `rem` (the size of 1em that the source is given), `pt` and `%` (of the
//! page width). Parser version 3 reads `font-size` and `line-height` (lengths of their own: see
//! [`CssRules::font_size`] and [`CssRules::line_height`]) and `font-variant`; the `font`
//! shorthand is not read.
//!
//! [`CssRules`] turns each of these parts off; with all of them off the styles are those of
//! parser version 1: a tag, a class or both, applied in that order for
//! each class of the element, with the properties of the first line only, a behaviour modelled
//! on the CSS parser of PapyriX (attributed in `NOTICE`). That holds for style sheets within the
//! caps below; past them version 2 keeps what fits differently (the bounds of the declarations
//! and of a selector list cut short).
//!
//! Memory: at most [`MAX_SELECTORS`] selectors of 28 bytes (and 16 bytes more for one with an
//! ancestor) and [`MAX_DECLARATIONS`] declarations of 8 bytes for all style sheets of a book,
//! whatever they hold: 38 KiB at most, a few KiB for a book's usual style sheet.

/// Largest style sheet read; the C++ firmware refuses larger ones.
pub const MAX_STYLE_SHEET_BYTES: usize = 64 * 1024;
/// Longest selector list kept; the rest is cut.
const MAX_SELECTOR_BYTES: usize = 256;
/// Longest declaration block kept for one rule.
const MAX_DECLARATIONS_BYTES: usize = 16 * 1024;
/// Most selectors kept from all style sheets of a book: each selector of a list counts, and a
/// rule with `!important` declarations counts twice. Later ones are left out.
pub const MAX_SELECTORS: usize = 512;
/// Most declarations kept from all style sheets of a book, a shorthand counting once per side.
/// A rule whose declarations do not fit any more is left out.
pub const MAX_DECLARATIONS: usize = 2048;
/// Most classes in one compound selector; a selector with more is left out.
const MAX_SELECTOR_CLASSES: usize = 2;
/// Most classes of an element that selectors look at; later ones match nothing.
pub const MAX_ELEMENT_CLASSES: usize = 8;
/// Most classes of an open element that the ancestor of a selector looks at.
const MAX_ANCESTOR_CLASSES: usize = 4;
/// Most rules applied to one element; past them, those that would apply first are left out.
const MAX_MATCHES: usize = 64;

// The order of a selector fits the low bits of its priority.
const _: () = assert!(MAX_SELECTORS < 1 << 12);

/// The parts of the style sheet support that came with parser version 2, each of which can be
/// turned off, so that a test shows which pages each one changes. With all of them off the
/// events are those of version 1 (no longer kept as a baseline: the tests of layout version 4
/// compare with version 3 of the layout); the reader has all of them on ([`CssRules::CURRENT`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CssRules {
    /// Selectors with ids, `*`, two classes or an ancestor, ordered by specificity, `!important`,
    /// and tags in any case. Off: a tag, a class or both, applied in that order for each class
    /// of the element, and `!important` ignored, as in version 1.
    pub cascade: bool,
    /// `text-indent` gives the first-line indent of a block ([`paperust_doc::Block::indent`]);
    /// a line after `<br>` in such a block is not indented. Off, every block takes the reader's
    /// setting, as in version 1.
    pub text_indent: bool,
    /// `break-before`, `break-after` and `page-break-*` start a page before or after a block
    /// ([`paperust_doc::Block::break_before`]). Off, only documents start pages, as in version 1.
    pub page_breaks: bool,
    /// `white-space`: `pre`, `pre-wrap` and `break-spaces` keep spaces and line breaks as `<pre>`
    /// does, `pre-line` keeps line breaks, `nowrap` joins the words with no-break spaces. Off,
    /// only `<pre>` keeps them, as in version 1.
    pub white_space: bool,
    /// `display: block` makes an element a block and `display: inline` keeps it in the line of
    /// the block around it. Off, the tag decides, as in version 1. `display: none` hides either
    /// way.
    pub display: bool,
    /// `font-size` gives the size of a block ([`paperust_doc::Block::size`]) and of the runs
    /// in it ([`paperust_doc::InlineStyle::size`]), inherited: keywords, `em`, `%` and
    /// `smaller` and `larger` relative to the parent, `rem` to the size of `html`, `px` against
    /// 16 to the body text and `pt` against 12, within half and three times the body text; other
    /// units and bare numbers are left out. The sizes of `html` and `body` leave the body text
    /// at the reader's size. `small`, `sub` and `sup` are smaller and `big` larger by default,
    /// `sup` raised and `sub` lowered ([`paperust_doc::InlineStyle::baseline`]). Off, every size
    /// is the body text's (headings take theirs in the layout), as in version 2.
    pub font_size: bool,
    /// `line-height`, inherited, as [`paperust_doc::Block::line_height`] in percent of the
    /// font size: a number (`1.5`), inherited as a factor; a percentage, `em` or pixels,
    /// inherited as the length they compute to where they are set; other units are left out,
    /// and `normal` is the font's. That of `html` and `body` gives way to the reader's line
    /// spacing. Off, as in version 2.
    pub line_height: bool,
    /// `font-variant: small-caps` and `font-variant-caps` (`small-caps`, `all-small-caps`,
    /// `petite-caps`, as one of the words of the value), inherited, as
    /// [`paperust_doc::InlineStyle::small_caps`]. The `font` shorthand is not read. Off, as in
    /// version 2.
    pub small_caps: bool,
    /// A word cut by markup only (a change of style inside it, `note<sup>12</sup>`,
    /// `<b>bold</b>er`) goes on with `glue`, as one word. Off, its parts are words of their
    /// own, as in version 2.
    pub glue: bool,
    /// Notes, in every format that has them, not only HTML (parser version 4): a reference to
    /// a note is followed by [`paperust_doc::Event::NoteRef`] (an EPUB `noteref`, a link whose
    /// text is a number or a mark such as `*` in `sup`, an FB2 link of `type="note"`, a
    /// Markdown `[^label]`), and the bodies of notes are left out of the flow, each as a
    /// [`paperust_doc::Event::NoteStart`] right before its `NoteEnd` (an EPUB `footnote`,
    /// `endnote` or `rearnote`, an FB2 section with an id in a body after the first, a
    /// Markdown `[^label]:` definition). Off, the events of version 3.
    pub notes: bool,
    /// Links (parser version 5): the words of a link that is not a reference to a note between
    /// [`paperust_doc::Event::LinkStart`] and `LinkEnd` (an HTML or EPUB `<a href>`, an FB2 `<a
    /// l:href>` without `type="note"`, a Markdown `[text](url)`), and a
    /// [`paperust_doc::Event::Target`] for every element of the flow with an id (with the `name`
    /// of an HTML `<a>`) and every Markdown heading, by the anchor GitHub gives it. Off, the
    /// events of version 4.
    pub links: bool,
    /// Tables (parser version 6): the rows and cells of a table between
    /// [`paperust_doc::Event::TableStart`] and `TableEnd` (HTML and EPUB `table`, `tr`, `td`,
    /// `th`, a cell of `thead` a header, `colspan` and `rowspan`; FB2 `table`), blocks inside a
    /// cell lines of it, a table inside a cell its lines and words, a caption before the rows a
    /// centred block. Off, the events of version 5: an HTML table is `[Table omitted]`, an FB2
    /// table its text.
    pub tables: bool,
}

impl CssRules {
    /// Every rule on: what the reader uses.
    pub const CURRENT: Self = Self::VERSION_6;

    /// Every part on: the events of version 6, with tables.
    pub const VERSION_6: Self = Self { tables: true, ..Self::VERSION_5 };

    /// Every part on but tables: the events of version 5, with links.
    pub const VERSION_5: Self = Self { links: true, ..Self::VERSION_4 };

    /// Every part on but links: the events of version 4, with notes.
    pub const VERSION_4: Self = Self { notes: true, ..Self::VERSION_3 };

    /// Every part on: the events of version 3.
    pub const VERSION_3: Self =
        Self { font_size: true, line_height: true, small_caps: true, glue: true, ..Self::VERSION_2 };

    /// Every part off: the events of version 1, for style sheets within the caps.
    pub const NONE: Self = Self {
        cascade: false,
        text_indent: false,
        page_breaks: false,
        white_space: false,
        display: false,
        font_size: false,
        line_height: false,
        small_caps: false,
        glue: false,
        notes: false,
        links: false,
        tables: false,
    };

    /// The parts of parser version 2, without the sizes of version 3.
    pub const VERSION_2: Self = Self {
        cascade: true,
        text_indent: true,
        page_breaks: true,
        white_space: true,
        display: true,
        font_size: false,
        line_height: false,
        small_caps: false,
        glue: false,
        notes: false,
        links: false,
        tables: false,
    };

    /// The switches as bits, for a cache key.
    pub fn bits(&self) -> u32 {
        let Self {
            cascade,
            text_indent,
            page_breaks,
            white_space,
            display,
            font_size,
            line_height,
            small_caps,
            glue,
            notes,
            links,
            tables,
        } = *self;
        u32::from(cascade)
            | u32::from(text_indent) << 1
            | u32::from(page_breaks) << 2
            | u32::from(white_space) << 3
            | u32::from(display) << 4
            | u32::from(font_size) << 5
            | u32::from(line_height) << 6
            | u32::from(small_caps) << 7
            | u32::from(glue) << 8
            | u32::from(notes) << 9
            | u32::from(links) << 10
            | u32::from(tables) << 11
    }
}

impl Default for CssRules {
    fn default() -> Self {
        Self::CURRENT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum CssUnit {
    #[default]
    Pixels,
    Em,
    Rem,
    Points,
    Percent,
}

/// A `line-height`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    /// `normal`: the font's own.
    Normal,
    /// A number: the factor of the font size, which the descendants inherit as a factor.
    Factor(f32),
    /// A length (`em`, `%` of the font size, pixels), which the descendants inherit as the
    /// length it computes to.
    Length(CssLength),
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

    fn parse(value: &[u8]) -> Self {
        let value = value.trim_ascii();
        if value.is_empty() || is(value, "auto") || is(value, "inherit") || is(value, "initial") {
            return Self::default();
        }
        // The longest prefix that is a number, as `strtof` reads it: sign, digits, point,
        // exponent.
        let mut number_end = usize::from(matches!(value.first(), Some(b'-' | b'+')));
        while number_end < value.len() && (value[number_end].is_ascii_digit() || value[number_end] == b'.') {
            number_end += 1;
        }
        if matches!(value.get(number_end), Some(b'e' | b'E')) {
            let mut exponent_end = number_end + 1;
            if matches!(value.get(exponent_end), Some(b'-' | b'+')) {
                exponent_end += 1;
            }
            let digits_start = exponent_end;
            while exponent_end < value.len() && value[exponent_end].is_ascii_digit() {
                exponent_end += 1;
            }
            if exponent_end > digits_start {
                number_end = exponent_end;
            }
        }
        // The prefix is ASCII.
        let number = std::str::from_utf8(&value[..number_end]).ok().and_then(|number| number.parse::<f32>().ok());
        let Some(number) = number.filter(|number| number.is_finite()) else {
            return Self::default();
        };
        let unit = value[number_end..].trim_ascii();
        let unit = if is(unit, "em") {
            CssUnit::Em
        } else if is(unit, "rem") {
            CssUnit::Rem
        } else if is(unit, "pt") {
            CssUnit::Points
        } else if unit == b"%" {
            CssUnit::Percent
        } else {
            CssUnit::Pixels
        };
        Self { value: number, unit }
    }
}

/// A keyword, in any case.
fn is(value: &[u8], keyword: &str) -> bool {
    value.eq_ignore_ascii_case(keyword.as_bytes())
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

/// `display`, as far as the reader tells its values apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// `none`: the element and what it holds are not shown.
    Hidden,
    /// `inline` and its kin: the element stays in the line of the block around it.
    Inline,
    /// `block`, `list-item` and the other values of boxes that start on a line of their own.
    Block,
    /// Any other value, and every value but `none` with [`CssRules::display`] off: the
    /// element's tag decides.
    Default,
}

/// `white-space`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    /// `pre`, `pre-wrap` and `break-spaces`: spaces and line breaks are kept, as in `<pre>`.
    Pre,
    /// `pre-line`: line breaks are kept, spaces collapse.
    PreLine,
    /// `nowrap`: spaces collapse into no-break spaces.
    NoWrap,
}

/// The properties a rule or a `style` attribute sets; `None` for those it leaves alone.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CssStyle {
    pub text_align: Option<TextAlign>,
    pub italic: Option<Emphasis>,
    pub bold: Option<Emphasis>,
    pub rtl: Option<bool>,
    pub display: Option<Display>,
    pub margin_top: Option<CssLength>,
    pub margin_bottom: Option<CssLength>,
    pub margin_left: Option<CssLength>,
    pub margin_right: Option<CssLength>,
    pub padding_top: Option<CssLength>,
    pub padding_bottom: Option<CssLength>,
    pub padding_left: Option<CssLength>,
    pub padding_right: Option<CssLength>,
    pub text_indent: Option<CssLength>,
    pub white_space: Option<WhiteSpace>,
    /// A page starts before the element (`break-before: page` and the like), or not (`auto`,
    /// `avoid`).
    pub break_before: Option<bool>,
    /// A page starts after the element.
    pub break_after: Option<bool>,
    /// `font-size`: absolute keywords as `rem`, `smaller` and `larger` as `em`.
    pub font_size: Option<CssLength>,
    /// `line-height`.
    pub line_height: Option<LineHeight>,
    /// `font-variant` small capitals, or not.
    pub small_caps: Option<bool>,
}

impl CssStyle {
    /// Parses the declarations of a `style` attribute (`text-align: center; margin: 1em`) that
    /// `rules` read; those with `!important` come last.
    pub fn parse_inline(declarations: &[u8], rules: CssRules) -> Self {
        let mut style = Self::default();
        style.apply_inline(declarations, rules, false);
        if rules.cascade {
            style.apply_inline(declarations, rules, true);
        }
        style
    }

    /// Applies the declarations of a `style` attribute: with the cascade, those of `important`
    /// only; without it, all of them.
    fn apply_inline(&mut self, declarations: &[u8], rules: CssRules, important: bool) {
        parse_declarations(declarations, rules, &mut |declaration, marked| {
            if !rules.cascade || marked == important {
                self.apply(declaration);
            }
        });
    }

    fn apply(&mut self, declaration: Declaration) {
        match declaration {
            Declaration::TextAlign(align) => self.text_align = Some(align),
            Declaration::Italic(italic) => self.italic = Some(italic),
            Declaration::Bold(bold) => self.bold = Some(bold),
            Declaration::Rtl(rtl) => self.rtl = Some(rtl),
            Declaration::Display(display) => self.display = Some(display),
            Declaration::WhiteSpace(white_space) => self.white_space = Some(white_space),
            Declaration::BreakBefore(page) => self.break_before = Some(page),
            Declaration::BreakAfter(page) => self.break_after = Some(page),
            Declaration::SmallCaps(on) => self.small_caps = Some(on),
            Declaration::Length { property, value, unit } => {
                let field = match property {
                    LengthProperty::MarginTop => &mut self.margin_top,
                    LengthProperty::MarginRight => &mut self.margin_right,
                    LengthProperty::MarginBottom => &mut self.margin_bottom,
                    LengthProperty::MarginLeft => &mut self.margin_left,
                    LengthProperty::PaddingTop => &mut self.padding_top,
                    LengthProperty::PaddingRight => &mut self.padding_right,
                    LengthProperty::PaddingBottom => &mut self.padding_bottom,
                    LengthProperty::PaddingLeft => &mut self.padding_left,
                    LengthProperty::TextIndent => &mut self.text_indent,
                    LengthProperty::FontSize => &mut self.font_size,
                    LengthProperty::LineHeight => {
                        self.line_height = Some(LineHeight::Length(CssLength { value, unit }));
                        return;
                    }
                    LengthProperty::LineHeightFactor => {
                        self.line_height =
                            Some(if value > 0.0 { LineHeight::Factor(value) } else { LineHeight::Normal });
                        return;
                    }
                };
                *field = Some(CssLength { value, unit });
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LengthProperty {
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    TextIndent,
    FontSize,
    /// `line-height` as a length: `em`, `%` or pixels.
    LineHeight,
    /// `line-height` as a number, a factor of the font size; 0 for `normal`.
    LineHeightFactor,
}

const MARGINS: [LengthProperty; 4] =
    [LengthProperty::MarginTop, LengthProperty::MarginRight, LengthProperty::MarginBottom, LengthProperty::MarginLeft];
const PADDINGS: [LengthProperty; 4] = [
    LengthProperty::PaddingTop,
    LengthProperty::PaddingRight,
    LengthProperty::PaddingBottom,
    LengthProperty::PaddingLeft,
];

/// One property set to one value, as a rule keeps it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Declaration {
    TextAlign(TextAlign),
    Italic(Emphasis),
    Bold(Emphasis),
    Rtl(bool),
    Display(Display),
    /// A length, kept flat so that the declaration takes 8 bytes.
    Length {
        property: LengthProperty,
        unit: CssUnit,
        value: f32,
    },
    WhiteSpace(WhiteSpace),
    BreakBefore(bool),
    BreakAfter(bool),
    SmallCaps(bool),
}

impl Declaration {
    fn length(property: LengthProperty, length: CssLength) -> Self {
        Self::Length { property, unit: length.unit, value: length.value }
    }
}

const _: () = assert!(std::mem::size_of::<Declaration>() <= 8);
const _: () = assert!(std::mem::size_of::<Selector>() <= 28);

/// Calls `out` with each declaration of a block (`text-align: center; margin: 1em`) that `rules`
/// read, and whether it is marked `!important`.
fn parse_declarations(block: &[u8], rules: CssRules, out: &mut dyn FnMut(Declaration, bool)) {
    for declaration in block.split(|byte| *byte == b';') {
        let Some(colon) = declaration.iter().position(|byte| *byte == b':') else {
            continue;
        };
        let name = declaration[..colon].trim_ascii();
        if name.is_empty() {
            continue;
        }
        let mut value = declaration[colon + 1..].trim_ascii();
        let mut important = false;
        if let Some(at) = value.windows(10).position(|window| is(window, "!important")) {
            value = value[..at].trim_ascii();
            important = true;
        }
        parse_property(name, value, rules, &mut |declaration| out(declaration, important));
    }
}

fn parse_property(name: &[u8], value: &[u8], rules: CssRules, out: &mut dyn FnMut(Declaration)) {
    // Property names are ASCII and short; a longer one is none the reader knows.
    let mut lower = [0u8; 20];
    let Some(lower) = lower.get_mut(..name.len()) else {
        return;
    };
    lower.copy_from_slice(name);
    lower.make_ascii_lowercase();
    let emphasis = |on: &[&str]| {
        if is(value, "inherit") {
            Some(Emphasis::Inherit)
        } else if is(value, "initial") || is(value, "normal") {
            Some(Emphasis::Off)
        } else {
            on.iter().any(|keyword| is(value, keyword)).then_some(Emphasis::On)
        }
    };
    let length = |property| Declaration::length(property, CssLength::parse(value));
    match &*lower {
        b"text-align" if !is(value, "inherit") => {
            let align = if is(value, "right") || is(value, "end") {
                TextAlign::Right
            } else if is(value, "center") {
                TextAlign::Center
            } else if is(value, "justify") {
                TextAlign::Justify
            } else {
                TextAlign::Left
            };
            out(Declaration::TextAlign(align));
        }
        b"font-style" => {
            if let Some(italic) = emphasis(&["italic", "oblique"]) {
                out(Declaration::Italic(italic));
            }
        }
        b"font-weight" => {
            let numeric = std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse::<u32>().ok())
                .filter(|weight| (100..=900).contains(weight));
            let keyword = ["normal", "bold", "bolder", "lighter", "inherit", "initial"].iter().any(|k| is(value, k));
            if numeric.is_some() || keyword {
                let bold = emphasis(&["bold", "bolder", "700", "800", "900"]).unwrap_or(Emphasis::Off);
                out(Declaration::Bold(bold));
            }
        }
        b"direction" => {
            if is(value, "rtl") {
                out(Declaration::Rtl(true));
            } else if is(value, "ltr") {
                out(Declaration::Rtl(false));
            }
        }
        b"display" => out(Declaration::Display(display(value, rules))),
        b"margin-top" => out(length(LengthProperty::MarginTop)),
        b"margin-bottom" => out(length(LengthProperty::MarginBottom)),
        b"margin-left" => out(length(LengthProperty::MarginLeft)),
        b"margin-right" => out(length(LengthProperty::MarginRight)),
        b"padding-top" => out(length(LengthProperty::PaddingTop)),
        b"padding-bottom" => out(length(LengthProperty::PaddingBottom)),
        b"padding-left" => out(length(LengthProperty::PaddingLeft)),
        b"padding-right" => out(length(LengthProperty::PaddingRight)),
        b"margin" | b"padding" => {
            let mut parts = [CssLength::default(); 4];
            let mut count = 0;
            for part in value.split(u8::is_ascii_whitespace).filter(|part| !part.is_empty()).take(4) {
                parts[count] = CssLength::parse(part);
                count += 1;
            }
            // One value for all sides; two: vertical, horizontal; three: top, horizontal, bottom.
            let [top, right, bottom, left] = match (count, parts) {
                (0, _) => return,
                (1, [all, ..]) => [all; 4],
                (2, [vertical, horizontal, ..]) => [vertical, horizontal, vertical, horizontal],
                (3, [top, horizontal, bottom, _]) => [top, horizontal, bottom, horizontal],
                (_, sides) => sides,
            };
            let properties = if &*lower == b"margin" { MARGINS } else { PADDINGS };
            for (property, length) in properties.into_iter().zip([top, right, bottom, left]) {
                out(Declaration::length(property, length));
            }
        }
        b"text-indent" if rules.text_indent && !is(value, "inherit") => out(length(LengthProperty::TextIndent)),
        b"white-space" if rules.white_space => {
            let white_space = if is(value, "normal") {
                WhiteSpace::Normal
            } else if is(value, "pre") || is(value, "pre-wrap") || is(value, "break-spaces") {
                WhiteSpace::Pre
            } else if is(value, "pre-line") {
                WhiteSpace::PreLine
            } else if is(value, "nowrap") {
                WhiteSpace::NoWrap
            } else {
                return;
            };
            out(Declaration::WhiteSpace(white_space));
        }
        b"font-size" if rules.font_size => {
            if let Some(size) = font_size(value) {
                out(Declaration::length(LengthProperty::FontSize, size));
            }
        }
        b"line-height" if rules.line_height && !is(value, "inherit") => {
            if is(value, "normal") || is(value, "initial") {
                out(Declaration::length(LengthProperty::LineHeightFactor, CssLength { value: 0.0, unit: CssUnit::Em }));
                return;
            }
            let length = CssLength::parse(value);
            if length.value <= 0.0 {
                return;
            }
            // A number is a factor of the font size; `%`, `em` and pixels are lengths; other
            // units are left out.
            if unit_of(value).is_empty() {
                out(Declaration::length(LengthProperty::LineHeightFactor, length));
            } else if known_unit(value, length)
                && matches!(length.unit, CssUnit::Percent | CssUnit::Em | CssUnit::Pixels)
            {
                out(Declaration::length(LengthProperty::LineHeight, length));
            }
        }
        b"font-variant" | b"font-variant-caps" if rules.small_caps => {
            let caps = ["small-caps", "all-small-caps", "petite-caps", "all-petite-caps"];
            if value.split(u8::is_ascii_whitespace).any(|word| caps.iter().any(|caps| is(word, caps))) {
                out(Declaration::SmallCaps(true));
            } else if is(value, "normal") || is(value, "initial") {
                out(Declaration::SmallCaps(false));
            }
        }
        b"break-before" | b"page-break-before" if rules.page_breaks => {
            if let Some(page) = page_break(value) {
                out(Declaration::BreakBefore(page));
            }
        }
        b"break-after" | b"page-break-after" if rules.page_breaks => {
            if let Some(page) = page_break(value) {
                out(Declaration::BreakAfter(page));
            }
        }
        _ => {}
    }
}

/// A `font-size`: the absolute keywords as `rem` (`medium` the body text), `smaller` and
/// `larger` as `em`, a length as it is; `None` for `inherit` and what is no size.
fn font_size(value: &[u8]) -> Option<CssLength> {
    const KEYWORDS: [(&str, f32); 9] = [
        ("xx-small", 0.6),
        ("x-small", 0.75),
        ("small", 0.89),
        ("medium", 1.0),
        ("initial", 1.0),
        ("large", 1.2),
        ("x-large", 1.5),
        ("xx-large", 2.0),
        ("xxx-large", 3.0),
    ];
    if let Some((_, rem)) = KEYWORDS.iter().find(|(keyword, _)| is(value, keyword)) {
        return Some(CssLength { value: *rem, unit: CssUnit::Rem });
    }
    if is(value, "smaller") || is(value, "larger") {
        let factor = if is(value, "smaller") { SMALLER } else { 1.2 };
        return Some(CssLength { value: factor, unit: CssUnit::Em });
    }
    // A number without a unit, or a unit not read, is no size.
    let length = CssLength::parse(value);
    (known_unit(value, length) && length.value > 0.0).then_some(length)
}

/// Whether `length`, parsed from `value`, has a unit that [`CssLength::parse`] reads (which
/// takes an unknown unit, or none, for pixels).
fn known_unit(value: &[u8], length: CssLength) -> bool {
    let unit = unit_of(value);
    !unit.is_empty() && (length.unit != CssUnit::Pixels || unit.eq_ignore_ascii_case(b"px"))
}

/// The unit of a length (`em` of `1.5em`, `%` of `150%`), empty for a number.
fn unit_of(value: &[u8]) -> &[u8] {
    let value = value.trim_ascii();
    let start = value.iter().rposition(|byte| !(byte.is_ascii_alphabetic() || *byte == b'%')).map_or(0, |at| at + 1);
    &value[start..]
}

/// `font-size: smaller`, and the size of `small`, `sub` and `sup`.
pub const SMALLER: f32 = 0.83;

fn display(value: &[u8], rules: CssRules) -> Display {
    const INLINE: [&str; 6] = ["inline", "inline-block", "inline-flex", "inline-grid", "inline-table", "contents"];
    const BLOCK: [&str; 9] =
        ["block", "list-item", "flex", "grid", "flow-root", "table", "table-row", "table-cell", "table-caption"];
    if is(value, "none") {
        Display::Hidden
    } else if !rules.display {
        Display::Default
    } else if INLINE.iter().any(|keyword| is(value, keyword)) {
        Display::Inline
    } else if BLOCK.iter().any(|keyword| is(value, keyword)) {
        Display::Block
    } else {
        Display::Default
    }
}

/// Whether a value of `break-before` or `break-after` starts a page.
fn page_break(value: &[u8]) -> Option<bool> {
    if ["always", "page", "left", "right", "recto", "verso"].iter().any(|keyword| is(value, keyword)) {
        Some(true)
    } else if ["auto", "avoid", "avoid-page", "avoid-column", "column"].iter().any(|keyword| is(value, keyword)) {
        Some(false)
    } else {
        None
    }
}

/// A tag, class or id as selectors compare them: 32-bit FNV-1a, never 0 (which stands for none).
fn name_hash(name: &[u8], lowercase: bool) -> u32 {
    let hash = name.iter().fold(0x811c_9dc5u32, |hash, byte| {
        let byte = if lowercase { byte.to_ascii_lowercase() } else { *byte };
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    hash.max(1)
}

/// A compound selector: a tag, an id and classes, each 0 for any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Compound {
    tag: u32,
    id: u32,
    classes: [u32; MAX_SELECTOR_CLASSES],
}

impl Compound {
    fn matches(&self, tag: u32, id: u32, classes: &[u32]) -> bool {
        (self.tag == 0 || self.tag == tag)
            && (self.id == 0 || self.id == id)
            && self.classes.iter().all(|class| *class == 0 || classes.contains(class))
    }

    /// The bucket of a selector with this subject: its first class, else its id, else its tag;
    /// 0 for `*`.
    fn key(&self) -> u32 {
        [self.classes[0], self.id, self.tag].into_iter().find(|hash| *hash != 0).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    None,
    Descendant,
    Child,
}

/// A selector of a rule, compiled. It is kept in the bucket of [`Compound::key`] of its subject.
#[derive(Debug, Clone, Copy)]
struct Selector {
    subject: Compound,
    /// The order the cascade applies it in: `!important` in the top bit, the specificity, then
    /// the order of the rule in the style sheets.
    priority: u32,
    /// Its declarations: `StyleSheet::declarations[start..end]`.
    start: u16,
    end: u16,
    /// The compound before the combinator, if there is one: `StyleSheet::ancestors[ancestor]`.
    ancestor: u16,
    combinator: Combinator,
}

impl Selector {
    fn key(&self) -> u32 {
        self.subject.key()
    }

    fn important(&self) -> bool {
        self.priority >> 31 != 0
    }
}

/// An element as selectors see it: the hashes of its tag, its id and its first classes.
#[derive(Debug, Clone, Copy)]
pub struct Element<'a> {
    tag: u32,
    id: u32,
    classes: [u32; MAX_ELEMENT_CLASSES],
    count: usize,
    /// The `class` attribute, for version 1, which looked at every class in its order.
    class: &'a [u8],
}

impl<'a> Element<'a> {
    /// The element of tag `tag` with the `id` and `class` attributes given (empty if it has
    /// none), as `rules` match it.
    pub fn new(rules: CssRules, tag: &[u8], id: &[u8], class: &'a [u8]) -> Self {
        let mut element = Self {
            tag: name_hash(tag, rules.cascade),
            id: if id.is_empty() { 0 } else { name_hash(id, false) },
            classes: [0; MAX_ELEMENT_CLASSES],
            count: 0,
            class,
        };
        for class in class.split(u8::is_ascii_whitespace).filter(|class| !class.is_empty()).take(MAX_ELEMENT_CLASSES) {
            element.classes[element.count] = name_hash(class, false);
            element.count += 1;
        }
        element
    }

    fn classes(&self) -> &[u32] {
        &self.classes[..self.count]
    }
}

/// Pushes `item` if `items` holds fewer than `cap`, growing it at most to `cap` (doubling would
/// go past it); whether it did.
fn push_within<T>(items: &mut Vec<T>, item: T, cap: usize) -> bool {
    if items.len() >= cap {
        return false;
    }
    if items.len() == items.capacity() {
        let grown = (items.capacity() * 2).clamp(4, cap);
        items.reserve_exact(grown - items.len());
    }
    items.push(item);
    true
}

/// Sorts `items` by `key`, in place, keeping the order of equal keys. An insertion sort: the
/// matches of an element are at most [`MAX_MATCHES`], and the selectors, at most
/// [`MAX_SELECTORS`], are sorted once per style sheet, at worst some 130,000 moves of 28 bytes;
/// each instance of the sort of the standard library costs about 4 KiB of code on the C3.
fn sort_by_key<T: Copy, K: Ord>(items: &mut [T], key: impl Fn(&T) -> K) {
    for next in 1..items.len() {
        let item = items[next];
        let item_key = key(&item);
        let mut at = next;
        while at > 0 && key(&items[at - 1]) > item_key {
            items[at] = items[at - 1];
            at -= 1;
        }
        items[at] = item;
    }
}

/// An open element, as the ancestor of a selector sees it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ancestor {
    tag: u32,
    id: u32,
    classes: [u32; MAX_ANCESTOR_CLASSES],
}

impl Ancestor {
    /// An element that matches no selector but `*`: one whose own entry was not kept.
    pub const NONE: Self = Self { tag: 0, id: 0, classes: [0; MAX_ANCESTOR_CLASSES] };
}

impl From<&Element<'_>> for Ancestor {
    fn from(element: &Element) -> Self {
        let mut classes = [0; MAX_ANCESTOR_CLASSES];
        let count = element.count.min(MAX_ANCESTOR_CLASSES);
        classes[..count].copy_from_slice(&element.classes[..count]);
        Self { tag: element.tag, id: element.id, classes }
    }
}

/// The rules of the style sheets of a book, compiled.
#[derive(Debug, Clone, Default)]
pub struct StyleSheet {
    rules: CssRules,
    /// Sorted by bucket, then by priority.
    selectors: Vec<Selector>,
    declarations: Vec<Declaration>,
    /// The compounds before the combinators of the selectors that have one.
    ancestors: Vec<Compound>,
    /// Version 1 only: the hashes of the selectors met, which it capped at [`MAX_SELECTORS`]
    /// whether or not they could match.
    seen: Vec<u64>,
    /// The order of the next selector.
    order: u32,
}

impl StyleSheet {
    /// An empty sheet that reads style sheets as `rules` say.
    pub fn new(rules: CssRules) -> Self {
        Self { rules, ..Self::default() }
    }

    /// The rules it reads by.
    pub fn rules(&self) -> CssRules {
        self.rules
    }

    pub fn is_empty(&self) -> bool {
        self.selectors.is_empty()
    }

    /// The number of selectors kept.
    pub fn len(&self) -> usize {
        self.selectors.len()
    }

    /// The number of declarations kept.
    pub fn declarations(&self) -> usize {
        self.declarations.len()
    }

    /// Some selector has an ancestor, so the open elements matter.
    pub fn has_ancestors(&self) -> bool {
        !self.ancestors.is_empty()
    }

    /// Adds the rules of a style sheet; a sheet larger than [`MAX_STYLE_SHEET_BYTES`] is refused.
    pub fn add(&mut self, css: &[u8]) -> bool {
        if css.len() > MAX_STYLE_SHEET_BYTES {
            return false;
        }
        let (mut selector, mut declarations) = (Vec::new(), Vec::new());
        // The selector list is longer than MAX_SELECTOR_BYTES: its last selector is cut short.
        let mut selector_cut = false;
        let (mut in_comment, mut in_at_rule, mut in_rule) = (false, false, false);
        let mut quote: Option<u8> = None;
        let mut braces = 0usize;
        let mut index = 0;
        while let Some(&byte) = css.get(index) {
            index += 1;
            if !in_comment && byte == b'/' && css.get(index) == Some(&b'*') {
                index += 1;
                in_comment = true;
                continue;
            }
            if in_comment {
                if byte == b'*' && css.get(index) == Some(&b'/') {
                    index += 1;
                    in_comment = false;
                }
                continue;
            }
            if byte == b'\r' {
                continue;
            }
            if !in_rule {
                if in_at_rule {
                    match byte {
                        b'{' => braces += 1,
                        b'}' if braces > 0 => {
                            braces -= 1;
                            in_at_rule = braces > 0;
                        }
                        b';' if braces == 0 => in_at_rule = false,
                        _ => {}
                    }
                } else if byte == b'@' {
                    in_at_rule = true;
                    braces = 0;
                } else if byte == b'{' {
                    in_rule = true;
                    braces = 1;
                    declarations.clear();
                } else if selector.len() < MAX_SELECTOR_BYTES {
                    selector.push(byte);
                } else {
                    selector_cut = true;
                }
                continue;
            }
            match quote {
                Some(open) if byte == open => quote = None,
                None if byte == b'"' || byte == b'\'' => quote = Some(byte),
                None if byte == b'{' => braces += 1,
                None if byte == b'}' => {
                    braces -= 1;
                    if braces == 0 {
                        self.add_rule(selector.trim_ascii(), std::mem::take(&mut selector_cut), &declarations);
                        selector.clear();
                        declarations.clear();
                        in_rule = false;
                        continue;
                    }
                }
                _ => {}
            }
            if declarations.len() < MAX_DECLARATIONS_BYTES {
                declarations.push(byte);
            }
        }
        // A rule cut off by the end of the file still counts.
        if in_rule {
            self.add_rule(selector.trim_ascii(), selector_cut, &declarations);
        }
        sort_by_key(&mut self.selectors, |selector| (selector.key(), selector.priority));
        self.selectors.shrink_to_fit();
        self.declarations.shrink_to_fit();
        self.ancestors.shrink_to_fit();
        true
    }

    /// Keeps the declarations of a rule that `important` says (all of them without the
    /// cascade): their range, empty if there are none or they do not fit.
    fn keep_declarations(&mut self, block: &[u8], important: bool) -> (u16, u16) {
        let start = self.declarations.len();
        let (cascade, rules) = (self.rules.cascade, self.rules);
        let declarations = &mut self.declarations;
        let mut overflow = false;
        parse_declarations(block, rules, &mut |declaration, marked| {
            if !cascade || marked == important {
                overflow |= !push_within(declarations, declaration, MAX_DECLARATIONS);
            }
        });
        if overflow {
            self.declarations.truncate(start);
        }
        // Both fit: MAX_DECLARATIONS is below u16::MAX.
        (start as u16, self.declarations.len() as u16)
    }

    /// Adds a rule; `cut`: its selector list was cut short, so that the cascade leaves out its
    /// last selector, which a cut could make match more than written (`div p` cut to `div`).
    /// Version 1 kept it.
    fn add_rule(&mut self, selectors: &[u8], cut: bool, block: &[u8]) {
        let selectors = match selectors.iter().rposition(|byte| *byte == b',') {
            _ if !cut || !self.rules.cascade => selectors,
            Some(comma) => &selectors[..comma],
            None => &[],
        };
        if selectors.is_empty() || block.is_empty() {
            return;
        }
        let normal = self.keep_declarations(block, false);
        let important = if self.rules.cascade { self.keep_declarations(block, true) } else { (0, 0) };
        if normal.0 == normal.1 && important.0 == important.1 {
            return;
        }
        for selector in selectors.split(|byte| *byte == b',').map(<[u8]>::trim_ascii) {
            if selector.is_empty() {
                continue;
            }
            let compiled = if self.rules.cascade {
                parse_selector(selector)
            } else {
                self.parse_selector_version_1(selector)
                    .map(|subject| (subject, Compound::default(), Combinator::None, 0))
            };
            let Some((subject, ancestor, combinator, specificity)) = compiled else {
                continue;
            };
            for ((start, end), important) in [(normal, false), (important, true)] {
                if start == end || self.selectors.len() >= MAX_SELECTORS {
                    continue;
                }
                // Fits: there are at most MAX_SELECTORS ancestors.
                let index = self.ancestors.len() as u16;
                if combinator != Combinator::None {
                    push_within(&mut self.ancestors, ancestor, MAX_SELECTORS);
                }
                let selector = Selector {
                    subject,
                    priority: u32::from(important) << 31 | specificity << 12 | self.order,
                    start,
                    end,
                    ancestor: index,
                    combinator,
                };
                push_within(&mut self.selectors, selector, MAX_SELECTORS);
                self.order += 1;
            }
        }
    }

    /// A selector as version 1 kept it: a tag, a class (`.note`) or both (`p.note`), as written.
    /// It counted every selector without combinators, ids, attributes or pseudo-classes toward
    /// its cap, also those that it could not match.
    fn parse_selector_version_1(&mut self, selector: &[u8]) -> Option<Compound> {
        if selector.iter().any(|byte| b"+>[:#~* \t\n".contains(byte)) {
            return None;
        }
        let hash = selector
            .iter()
            .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3));
        if !self.seen.contains(&hash) {
            if self.seen.len() >= MAX_SELECTORS {
                return None;
            }
            self.seen.push(hash);
        }
        let mut parts = selector.split(|byte| *byte == b'.');
        let tag = parts.next().unwrap_or_default();
        match (parts.next(), parts.next()) {
            (None, None) => Some(Compound { tag: name_hash(tag, false), ..Compound::default() }),
            (Some(class), None) if !class.is_empty() => Some(Compound {
                tag: if tag.is_empty() { 0 } else { name_hash(tag, false) },
                classes: [name_hash(class, false), 0],
                ..Compound::default()
            }),
            _ => None,
        }
    }

    fn matches(&self, selector: &Selector, element: &Element, ancestors: &[Ancestor]) -> bool {
        if !selector.subject.matches(element.tag, element.id, element.classes()) {
            return false;
        }
        let Some(compound) = self.ancestors.get(usize::from(selector.ancestor)) else {
            return selector.combinator == Combinator::None;
        };
        let ancestor = |open: &Ancestor| compound.matches(open.tag, open.id, &open.classes);
        match selector.combinator {
            Combinator::None => true,
            Combinator::Child => ancestors.last().is_some_and(ancestor),
            Combinator::Descendant => ancestors.iter().any(ancestor),
        }
    }

    /// The selectors of the bucket `key`.
    fn bucket(&self, key: u32) -> &[Selector] {
        let start = self.selectors.partition_point(|selector| selector.key() < key);
        let length = self.selectors[start..].partition_point(|selector| selector.key() == key);
        &self.selectors[start..start + length]
    }

    fn apply_declarations(&self, selector: &Selector, style: &mut CssStyle) {
        let declarations = self.declarations.get(usize::from(selector.start)..usize::from(selector.end));
        for declaration in declarations.unwrap_or_default() {
            style.apply(*declaration);
        }
    }

    /// The rules that match an element, in the order of the cascade: their indexes in
    /// `matched`, and how many.
    fn matching(&self, element: &Element, ancestors: &[Ancestor], matched: &mut [u16; MAX_MATCHES]) -> usize {
        let mut keys = [0u32; MAX_ELEMENT_CLASSES + 3];
        keys[..element.count].copy_from_slice(element.classes());
        let mut count = element.count;
        for key in [element.id, element.tag, 0] {
            keys[count] = key;
            count += 1;
        }
        let keys = &mut keys[..count];
        sort_by_key(keys, |key| *key);
        let mut found = 0;
        for (index, key) in keys.iter().enumerate() {
            // An id of 0 is none; a key met before has its bucket looked at already.
            if (*key == 0 && index > 0) || (index > 0 && keys[index - 1] == *key) {
                continue;
            }
            let start = self.selectors.partition_point(|selector| selector.key() < *key);
            for (offset, selector) in self.bucket(*key).iter().enumerate() {
                if !self.matches(selector, element, ancestors) {
                    continue;
                }
                // Fits: there are at most MAX_SELECTORS selectors.
                let index = (start + offset) as u16;
                if found < MAX_MATCHES {
                    matched[found] = index;
                    found += 1;
                    continue;
                }
                // Full: the match that would apply first, if it applies before this one, is
                // left out instead, so the rules that win are kept.
                let priority = |index: u16| self.selectors[usize::from(index)].priority;
                if let Some(lowest) = matched.iter_mut().min_by_key(|kept| priority(**kept))
                    && priority(*lowest) < selector.priority
                {
                    *lowest = index;
                }
            }
        }
        sort_by_key(&mut matched[..found], |index| self.selectors[usize::from(*index)].priority);
        found
    }

    /// The styles of version 1: the tag's rules, then for each class the class's rules and
    /// the tag-and-class rules, each in their order.
    fn apply_version_1(&self, element: &Element, style: &mut CssStyle) {
        let tag = element.tag;
        for selector in self.bucket(tag) {
            if selector.subject.tag == tag && selector.subject.classes[0] == 0 {
                self.apply_declarations(selector, style);
            }
        }
        for class in element.class.split(u8::is_ascii_whitespace).filter(|class| !class.is_empty()) {
            let class = name_hash(class, false);
            for wanted_tag in [0, tag] {
                for selector in self.bucket(class) {
                    if selector.subject.tag == wanted_tag && selector.subject.classes[0] == class {
                        self.apply_declarations(selector, style);
                    }
                }
            }
        }
    }
}

/// The style of an element: the rules of `sheet` that match it, inside the open elements
/// `ancestors` (outermost first), and its `style` attribute `inline`, in the order of the
/// cascade. Allocates nothing.
pub fn style_of(
    sheet: Option<&StyleSheet>,
    rules: CssRules,
    element: &Element,
    ancestors: &[Ancestor],
    inline: &[u8],
) -> CssStyle {
    let mut style = CssStyle::default();
    if !rules.cascade {
        if let Some(sheet) = sheet {
            sheet.apply_version_1(element, &mut style);
        }
        style.apply_inline(inline, rules, false);
        return style;
    }
    let mut matched = [0u16; MAX_MATCHES];
    let (sheet, found) = match sheet {
        Some(sheet) => (sheet, sheet.matching(element, ancestors, &mut matched)),
        None => return CssStyle::parse_inline(inline, rules),
    };
    let selector = |index: &u16| &sheet.selectors[usize::from(*index)];
    let important = matched[..found].partition_point(|index| !selector(index).important());
    for index in &matched[..important] {
        sheet.apply_declarations(selector(index), &mut style);
    }
    style.apply_inline(inline, rules, false);
    for index in &matched[important..found] {
        sheet.apply_declarations(selector(index), &mut style);
    }
    style.apply_inline(inline, rules, true);
    style
}

/// A selector of the cascade: its subject, the ancestor and the combinator before it, and its
/// specificity (ids, classes and tags in groups of four bits); `None` for what the reader does
/// not match.
fn parse_selector(selector: &[u8]) -> Option<(Compound, Compound, Combinator, u32)> {
    let mut compounds = [Compound::default(); 2];
    let mut count = 0;
    let mut specificity = 0;
    let mut combinator = Combinator::None;
    // The combinator after the last compound, if one came.
    let mut pending: Option<Combinator> = None;
    let mut index = 0;
    loop {
        let start = index;
        while selector.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        if index > start && count > 0 && pending.is_none() {
            pending = Some(Combinator::Descendant);
        }
        let Some(&byte) = selector.get(index) else {
            break;
        };
        if byte == b'>' {
            if count == 0 || pending == Some(Combinator::Child) {
                return None;
            }
            pending = Some(Combinator::Child);
            index += 1;
            continue;
        }
        if count == 2 {
            return None;
        }
        if count == 1 {
            combinator = pending.take()?;
        }
        let (compound, weight) = parse_compound(selector, &mut index)?;
        compounds[count] = compound;
        count += 1;
        specificity += weight;
    }
    if count == 0 || pending == Some(Combinator::Child) {
        return None;
    }
    if count == 1 {
        return Some((compounds[0], Compound::default(), Combinator::None, specificity));
    }
    Some((compounds[1], compounds[0], combinator, specificity))
}

/// A compound selector at `index`, which it moves past it, and its specificity.
fn parse_compound(selector: &[u8], index: &mut usize) -> Option<(Compound, u32)> {
    let is_name = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') || *byte >= 0x80;
    let name = |index: &mut usize| {
        let start = *index;
        while selector.get(*index).is_some_and(is_name) {
            *index += 1;
        }
        (*index > start).then(|| &selector[start..*index])
    };
    let start = *index;
    let mut compound = Compound::default();
    let mut specificity = 0;
    if selector.get(*index) == Some(&b'*') {
        *index += 1;
    } else if let Some(tag) = name(index) {
        compound.tag = name_hash(tag, true);
        specificity += 1;
    }
    let mut classes = 0;
    while let Some(&byte) = selector.get(*index) {
        match byte {
            b'.' => {
                *index += 1;
                let class = name(index)?;
                *compound.classes.get_mut(classes)? = name_hash(class, false);
                classes += 1;
                specificity += 1 << 4;
            }
            b'#' if compound.id == 0 => {
                *index += 1;
                compound.id = name_hash(name(index)?, false);
                specificity += 1 << 8;
            }
            b'>' => break,
            _ if byte.is_ascii_whitespace() => break,
            _ => return None,
        }
    }
    (*index > start).then_some((compound, specificity))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every rule off: the styles of parser version 1.
    const RULES_OFF: CssRules = CssRules::NONE;

    fn px(value: f32) -> Option<CssLength> {
        Some(CssLength { value, unit: CssUnit::Pixels })
    }

    fn em(value: f32) -> Option<CssLength> {
        Some(CssLength { value, unit: CssUnit::Em })
    }

    fn sheet(rules: CssRules, css: &str) -> StyleSheet {
        let mut sheet = StyleSheet::new(rules);
        assert!(sheet.add(css.as_bytes()));
        sheet
    }

    /// The style of an element `tag` with `classes` and `id`, inside `open` elements given as
    /// `(tag, id, classes)`.
    fn style(sheet: &StyleSheet, open: &[(&str, &str, &str)], tag: &str, id: &str, classes: &str) -> CssStyle {
        let rules = sheet.rules();
        let ancestors: Vec<Ancestor> = open
            .iter()
            .map(|(tag, id, classes)| {
                Ancestor::from(&Element::new(rules, tag.as_bytes(), id.as_bytes(), classes.as_bytes()))
            })
            .collect();
        let element = Element::new(rules, tag.as_bytes(), id.as_bytes(), classes.as_bytes());
        style_of(Some(sheet), rules, &element, &ancestors, b"")
    }

    #[test]
    fn rules_by_tag_class_and_both_in_version_1() {
        let sheet = sheet(
            RULES_OFF,
            "/* comment { */ @import url(x.css); @media print { p { display: none } }
              p, .note { text-align: justify; margin: 0 }
              p.note { font-style: italic !important; }
              .center{text-align:center}
              div > p, a:hover, #id, * { font-weight: bold }
              h1 { font-weight: 700; padding: 1em 2px 3pt }
              .empty { color: red }
              p { text-indent: 2em; white-space: pre; page-break-before: always }",
        );
        assert_eq!(sheet.len(), 5, "p, .note, p.note, .center, h1; the rest is unsupported");
        let style = style(&sheet, &[], "p", "", "note  center");
        assert_eq!(style.text_align, Some(TextAlign::Center), "later classes win");
        assert_eq!(style.italic, Some(Emphasis::On));
        assert_eq!(style.margin_left, px(0.0));
        assert_eq!((style.text_indent, style.white_space, style.break_before), (None, None, None), "not read");
        assert_eq!(self::style(&sheet, &[], "div", "", "").text_align, None);
        let h1 = self::style(&sheet, &[], "h1", "", "");
        assert_eq!(h1.bold, Some(Emphasis::On));
        assert_eq!((h1.padding_top, h1.padding_left), (em(1.0), px(2.0)));
        assert_eq!(h1.padding_bottom, Some(CssLength { value: 3.0, unit: CssUnit::Points }));
        assert_eq!(self::style(&sheet, &[], "p", "", "").display, None, "rules inside @media are skipped");
        assert_eq!(self::style(&sheet, &[], "P", "", "").text_align, None, "tags as written");
    }

    #[test]
    fn version_1_applies_each_class_in_its_order() {
        let sheet = sheet(RULES_OFF, "p.b { text-align: right } .a { text-align: center } p { text-align: left }");
        // The tag first, then for each class its rule and the tag's: `.a` comes after `p.b`.
        assert_eq!(style(&sheet, &[], "p", "", "b a").text_align, Some(TextAlign::Center));
        assert_eq!(style(&sheet, &[], "p", "", "a b").text_align, Some(TextAlign::Right));
    }

    #[test]
    fn the_cascade_orders_rules_by_specificity_then_order() {
        let sheet = sheet(
            CssRules::CURRENT,
            "p.b { text-align: right } .a { text-align: center } P { text-align: left; font-style: italic }
             #x { font-weight: bold } p#x.a.b { direction: rtl } * { margin-top: 1px } .a.b.c { margin: 9px }",
        );
        assert_eq!(sheet.len(), 6, "three classes are left out");
        let p = style(&sheet, &[], "p", "x", "b a");
        assert_eq!(p.text_align, Some(TextAlign::Right), "a tag and a class beat a class");
        assert_eq!(p.italic, Some(Emphasis::On), "tags in any case");
        assert_eq!((p.bold, p.rtl, p.margin_top), (Some(Emphasis::On), Some(true), px(1.0)));
        assert_eq!(style(&sheet, &[], "p", "", "a").text_align, Some(TextAlign::Center));
        assert_eq!(style(&sheet, &[], "div", "", "").margin_top, px(1.0), "`*` matches every element");
        assert_eq!(style(&sheet, &[], "p", "y", "a b").rtl, None, "the id is part of the selector");
    }

    #[test]
    fn descendants_and_children() {
        let sheet = sheet(
            CssRules::CURRENT,
            "div.poem p { text-align: center } ol > li { font-style: italic } .x .y .z { margin: 1px }
             body > { margin: 2px } > p { margin: 3px } a + b, a ~ b, p::first-line, p[x] { margin: 4px }",
        );
        assert_eq!(sheet.len(), 2);
        assert!(sheet.has_ancestors());
        let poem = [("body", "", ""), ("div", "", "poem"), ("blockquote", "", "")];
        assert_eq!(style(&sheet, &poem, "p", "", "").text_align, Some(TextAlign::Center), "any ancestor");
        assert_eq!(style(&sheet, &poem[..1], "p", "", "").text_align, None);
        let list = [("ol", "", ""), ("li", "", "")];
        assert_eq!(style(&sheet, &list[..1], "li", "", "").italic, Some(Emphasis::On));
        assert_eq!(style(&sheet, &list, "li", "", "").italic, None, "only the parent");
    }

    #[test]
    fn important_declarations_come_last() {
        let sheet = sheet(CssRules::CURRENT, "p.a { text-align: right } p { text-align: center !IMPORTANT; }");
        assert_eq!(sheet.len(), 2);
        let element = Element::new(CssRules::CURRENT, b"p", b"", b"a");
        let styled = |inline: &[u8]| style_of(Some(&sheet), CssRules::CURRENT, &element, &[], inline);
        assert_eq!(styled(b"").text_align, Some(TextAlign::Center));
        assert_eq!(styled(b"text-align: left").text_align, Some(TextAlign::Center));
        assert_eq!(styled(b"text-align: left !important").text_align, Some(TextAlign::Left));
        let version_1 = StyleSheet::new(RULES_OFF);
        let styled = style_of(Some(&version_1), RULES_OFF, &element, &[], b"margin: 1px !important; margin-top: 2px");
        assert_eq!((styled.margin_top, styled.margin_left), (px(2.0), px(1.0)), "in their order");
    }

    #[test]
    fn values() {
        let style = CssStyle::parse_inline(
            b"TEXT-ALIGN: End; font-weight: 400; font-style: oblique; direction: rtl; margin: 1em 2em; display:block",
            RULES_OFF,
        );
        assert_eq!(style.text_align, Some(TextAlign::Right));
        assert_eq!(style.bold, Some(Emphasis::Off));
        assert_eq!(style.italic, Some(Emphasis::On));
        assert_eq!(style.rtl, Some(true));
        assert_eq!((style.margin_top, style.margin_right, style.margin_bottom), (em(1.0), em(2.0), em(1.0)));
        assert_eq!(style.display, Some(Display::Default));
        let style = CssStyle::parse_inline(
            b"font-weight: heavy; font-style: wavy; margin-left: 50%; text-align: inherit",
            CssRules::CURRENT,
        );
        assert_eq!((style.bold, style.italic, style.text_align), (None, None, None));
        assert_eq!(style.margin_left, Some(CssLength { value: 50.0, unit: CssUnit::Percent }));
        assert_eq!(CssLength::parse(b"-1.5rem"), CssLength { value: -1.5, unit: CssUnit::Rem });
        assert_eq!(CssLength::parse(b"auto"), CssLength::default());
        assert_eq!(CssLength::parse(b"1e999px"), CssLength::default(), "not finite");
        assert_eq!(CssLength::parse(b"12").to_pixels_i16(10.0, 0.0), 12);
        assert_eq!(CssLength::parse(b"2EM").to_pixels_i16(10.0, 0.0), 20);
        assert_eq!(CssLength::parse(b"1e30").to_pixels_i16(10.0, 0.0), i16::MAX, "saturates");
        assert_eq!(CssLength::parse(b"2.5e1em"), CssLength { value: 25.0, unit: CssUnit::Em });
        assert_eq!(CssLength::parse(b"3em").unit, CssUnit::Em, "an e that starts the unit is not an exponent");
    }

    #[test]
    fn the_properties_of_version_2() {
        let parse = |css: &str| CssStyle::parse_inline(css.as_bytes(), CssRules::CURRENT);
        let style = parse("text-indent: 1.5em; white-space: pre-wrap; page-break-before: always; break-after: page");
        assert_eq!(style.text_indent, Some(CssLength { value: 1.5, unit: CssUnit::Em }));
        assert_eq!(
            (style.white_space, style.break_before, style.break_after),
            (Some(WhiteSpace::Pre), Some(true), Some(true))
        );
        let style = parse("text-indent: inherit; white-space: pre-line; break-before: avoid; page-break-after: x");
        assert_eq!((style.text_indent, style.white_space), (None, Some(WhiteSpace::PreLine)));
        assert_eq!((style.break_before, style.break_after), (Some(false), None));
        assert_eq!(parse("white-space: nowrap").white_space, Some(WhiteSpace::NoWrap));
        assert_eq!(parse("text-indent: 0").text_indent, px(0.0));
        for (value, display) in [
            ("none", Display::Hidden),
            ("inline-block", Display::Inline),
            ("list-item", Display::Block),
            ("run-in", Display::Default),
        ] {
            assert_eq!(parse(&format!("display: {value}")).display, Some(display), "{value}");
        }
        let mut rules = CssRules::CURRENT;
        rules.display = false;
        assert_eq!(CssStyle::parse_inline(b"display: inline", rules).display, Some(Display::Default));
        assert_eq!(CssStyle::parse_inline(b"display: NONE", rules).display, Some(Display::Hidden));
    }

    #[test]
    fn the_sizes_of_version_3() {
        let all = CssRules::VERSION_3;
        let parse = |css: &str| CssStyle::parse_inline(css.as_bytes(), all);
        let length = |value, unit| Some(CssLength { value, unit });
        assert_eq!(parse("font-size: 1.2em").font_size, length(1.2, CssUnit::Em));
        assert_eq!(parse("font-size: X-Large").font_size, length(1.5, CssUnit::Rem));
        assert_eq!(parse("font-size: smaller").font_size, length(SMALLER, CssUnit::Em));
        assert_eq!(parse("font-size: 10pt").font_size, length(10.0, CssUnit::Points));
        for nothing in ["inherit", "0", "-1em", "big"] {
            assert_eq!(parse(&format!("font-size: {nothing}")).font_size, None, "{nothing}");
        }
        // Unknown units and bare numbers are no sizes.
        for nothing in ["12", "2ch", "1.5vw", "3x"] {
            assert_eq!(parse(&format!("font-size: {nothing}")).font_size, None, "{nothing}");
        }
        assert_eq!(parse("font-size: 1.5REM").font_size, length(1.5, CssUnit::Rem));
        let lengths = |value: f32, unit| Some(LineHeight::Length(CssLength { value, unit }));
        assert_eq!(parse("line-height: 1.5").line_height, Some(LineHeight::Factor(1.5)));
        assert_eq!(parse("line-height: 150%").line_height, lengths(150.0, CssUnit::Percent));
        assert_eq!(parse("line-height: 1.5em").line_height, lengths(1.5, CssUnit::Em));
        assert_eq!(parse("line-height: 24px").line_height, lengths(24.0, CssUnit::Pixels));
        assert_eq!(parse("line-height: normal").line_height, Some(LineHeight::Normal));
        // Only numbers, `%`, `em` and pixels.
        for nothing in ["inherit", "2rem", "18pt", "3ch", "-1", "0"] {
            assert_eq!(parse(&format!("line-height: {nothing}")).line_height, None, "{nothing}");
        }
        assert_eq!(parse("font-variant: small-caps").small_caps, Some(true));
        assert_eq!(parse("font-variant-caps: all-small-caps").small_caps, Some(true));
        assert_eq!(parse("font-variant: normal").small_caps, Some(false));
        assert_eq!(parse("font-variant: oldstyle-nums").small_caps, None);
        // A word of the value; the `font` shorthand is not read.
        assert_eq!(parse("font-variant: small-caps oldstyle-nums").small_caps, Some(true));
        assert_eq!(parse("font-variant: not-small-caps").small_caps, None);
        assert_eq!(parse("font: small-caps 1em serif").small_caps, None);
        // Version 2 read none of them, and a rule of them only is not kept.
        let old =
            CssStyle::parse_inline(b"font-size: 2em; line-height: 2; font-variant: small-caps", CssRules::VERSION_2);
        assert_eq!((old.font_size, old.line_height, old.small_caps), (None, None, None));
        assert!(sheet(CssRules::VERSION_2, "p { font-size: 2em }").is_empty());
        assert!(!sheet(all, "p { font-size: 2em }").is_empty());
    }

    #[test]
    fn a_rule_of_unread_properties_is_not_kept() {
        let sheet = sheet(RULES_OFF, "p { text-indent: 1em } .a { color: red }");
        assert!(sheet.is_empty());
        let sheet = self::sheet(CssRules::CURRENT, "p { text-indent: 1em } .a { color: red }");
        assert_eq!(sheet.len(), 1);
    }

    #[test]
    fn the_sort_orders_by_key_and_keeps_equal_keys_in_order() {
        let mut items = [(3, 'a'), (1, 'b'), (3, 'c'), (0, 'd'), (1, 'e')];
        sort_by_key(&mut items, |item| item.0);
        assert_eq!(items, [(0, 'd'), (1, 'b'), (1, 'e'), (3, 'a'), (3, 'c')]);
        let mut many: Vec<u32> = (0..MAX_SELECTORS as u32).rev().collect();
        sort_by_key(&mut many, |item| *item);
        assert!(many.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn hostile_style_sheets_are_bounded() {
        for rules in [CssRules::CURRENT, RULES_OFF] {
            let mut sheet = StyleSheet::new(rules);
            assert!(!sheet.add(&vec![b'a'; MAX_STYLE_SHEET_BYTES + 1]), "too large");
            let many: String = (0..2000).map(|n| format!(".c{n} {{ margin: 1px }}")).collect();
            let mut sheet = StyleSheet::new(rules);
            sheet.add(&many.as_bytes()[..many.len().min(MAX_STYLE_SHEET_BYTES)]);
            assert_eq!(sheet.len(), MAX_SELECTORS);
            let wide: String = (0..300).map(|n| format!(".w{n} {{ margin: 1px 2px; padding: 3px }}")).collect();
            let mut sheet = StyleSheet::new(rules);
            sheet.add(wide.as_bytes());
            assert!(sheet.declarations() <= MAX_DECLARATIONS);
            assert_eq!(sheet.len(), MAX_DECLARATIONS / 8, "a rule that does not fit is left out");
            for garbage in
                ["{{{{}}}}}}}", "p { margin: ", "\"'{", "/* never closed", "@media {", "}}}} p{x:y}", "> > {a:b}"]
            {
                let mut sheet = StyleSheet::new(rules);
                sheet.add(garbage.as_bytes());
            }
        }
        // An element that more than MAX_MATCHES rules match keeps those that win: the last.
        let many: String = (0..100).map(|n| format!("p.a, p.a {{ margin-top: {n}px }}")).collect();
        let mut matched =
            sheet(CssRules::CURRENT, &format!("p {{ margin-left: 7px }} {many} .a {{ padding-top: 1px }}"));
        assert_eq!(matched.len(), 202);
        let styled = style(&matched, &[], "p", "", "a");
        // `p` and `.a` apply before every `p.a`, so they are the ones left out.
        assert_eq!((styled.margin_top, styled.margin_left, styled.padding_top), (px(99.0), None, None));
        // A second style sheet grows the declarations up to the cap, never past it.
        let wide: String = (0..1000).map(|n| format!(".v{n} {{ margin: 1px 2px }}")).collect();
        matched.add(wide.as_bytes());
        assert!(matched.declarations.capacity() <= MAX_DECLARATIONS);
        assert!(matched.selectors.capacity() <= MAX_SELECTORS);
    }

    #[test]
    fn a_vector_grows_to_its_cap_and_no_further() {
        let mut items = Vec::new();
        for item in 0..3000 {
            assert_eq!(push_within(&mut items, item, MAX_DECLARATIONS), item < MAX_DECLARATIONS);
            assert!(items.capacity() <= MAX_DECLARATIONS);
        }
        let mut odd = Vec::new();
        (0..100).for_each(|item| _ = push_within(&mut odd, item, 37));
        assert_eq!((odd.len(), odd.capacity()), (37, 37));
    }

    #[test]
    fn a_selector_list_cut_short_loses_its_last_selector() {
        let css = format!("h1, div{}p {{ margin-top: 5px }}", " ".repeat(MAX_SELECTOR_BYTES));
        let cut = sheet(CssRules::CURRENT, &css);
        assert_eq!(style(&cut, &[], "h1", "", "").margin_top, px(5.0));
        assert_eq!(style(&cut, &[], "div", "", "").margin_top, None, "`div p` cut to `div` is left out");
        let alone = sheet(CssRules::CURRENT, &format!("div{}p {{ margin-top: 5px }}", " ".repeat(MAX_SELECTOR_BYTES)));
        assert!(alone.is_empty());
        // Version 1 kept what was left.
        let version_1 = sheet(RULES_OFF, &css);
        assert_eq!(style(&version_1, &[], "div", "", "").margin_top, px(5.0));
    }

    #[test]
    fn version_1_caps_the_selectors_it_met() {
        let many: String = (0..600).map(|n| format!("p.a.c{n} {{ margin: 1px }}")).collect();
        let capped = sheet(RULES_OFF, &format!("{many} p {{ margin: 2px }}"));
        assert!(capped.is_empty(), "p.a.b selectors count toward the cap but never match");
        let merged = sheet(RULES_OFF, "p { margin: 1px } p { margin-top: 2px }");
        let p = style(&merged, &[], "p", "", "");
        assert_eq!((p.margin_top, p.margin_left), (px(2.0), px(1.0)));
    }
}
