//! Markdown tokenizer for one line of text.
//!
//! Port of the `md_parser` C library of the C++ firmware, as the firmware drives it: every line
//! is tokenized on its own, so inline styles end at the end of the line. Supported: headers,
//! bold, italic, strikethrough, inline code, code fences, links, images, lists, block quotes
//! and horizontal rules.
//!
//! The tokenizer is pulled: [`Tokenizer::next`] gives one token at a time, with its offset in
//! the line. It keeps only offsets, never the line itself, so the line may be read again into
//! another buffer between two pulls.

/// A range of bytes of the line. Offsets are kept in 32 bits, as the tokens wait in the source
/// between batches; a line longer than 4 GiB is not tokenized (`offset` saturates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    fn new(start: usize, end: usize) -> Self {
        Self { start: offset(start), end: offset(end) }
    }

    /// The bytes of `line` in the span.
    #[cfg(test)]
    pub fn of(self, line: &[u8]) -> &[u8] {
        &line[self.start as usize..self.end as usize]
    }
}

fn offset(at: usize) -> u32 {
    u32::try_from(at).unwrap_or(u32::MAX)
}

/// A piece of a Markdown line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Text(Span),
    /// Start of a header of the given level, 1 to 6.
    HeaderStart(u8),
    HeaderEnd,
    BoldStart,
    BoldEnd,
    ItalicStart,
    ItalicEnd,
    StrikeStart,
    StrikeEnd,
    CodeInline(Span),
    /// A code fence line.
    CodeBlockStart,
    CodeBlockEnd,
    /// The text of a link starts; the span is its URL, which [`Token::LinkUrl`] gives again after
    /// the text.
    LinkTextStart(Span),
    LinkTextEnd,
    LinkUrl(Span),
    ImageAltStart,
    ImageAltEnd,
    ImageUrl(Span),
    /// A list item; the number of an ordered item, 0 for a bullet.
    ListItemStart(u8),
    BlockquoteStart,
    BlockquoteEnd,
    HorizontalRule,
    /// A reference to a footnote, `[^label]`: the label (with notes on, [`Tokenizer::with_notes`]).
    FootnoteRef(Span),
    /// The definition of a footnote at the start of a line, `[^label]:`: the label; the text of
    /// the line follows.
    FootnoteDef(Span),
}

/// Longest label of a footnote.
pub const MAX_FOOTNOTE_LABEL_BYTES: usize = 64;

/// The end (the `]`) of the label of a footnote that starts at `start`: not empty, without
/// white space or brackets, at most [`MAX_FOOTNOTE_LABEL_BYTES`].
fn footnote_label(line: &[u8], start: usize) -> Option<usize> {
    let label = line.get(start..)?;
    let length = label.iter().take(MAX_FOOTNOTE_LABEL_BYTES + 1).position(|byte| *byte == b']')?;
    (length > 0 && label[..length].iter().all(|byte| !byte.is_ascii_whitespace() && *byte != b'[' && *byte != b'^'))
        .then_some(start + length)
}

/// Characters a backslash can escape.
const ESCAPABLE: &[u8] = b"*_`[]()#~!\\";

fn is_space(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// Remembers the last search for a byte, so that repeated searches along a line cost one pass
/// in total. Without it a line of `[[[[…` would be scanned once per bracket.
#[derive(Debug, Clone, Copy, Default)]
struct NextByte {
    searched_from: u32,
    found: Option<u32>,
    searched: bool,
}

impl NextByte {
    /// Position of the first `byte` at or after `from`. Searches must not go backwards.
    fn find(&mut self, line: &[u8], from: usize, byte: u8) -> Option<usize> {
        let reusable = self.searched
            && from >= self.searched_from as usize
            && self.found.is_none_or(|found| found as usize >= from);
        if !reusable {
            self.searched = true;
            self.searched_from = offset(from);
            self.found =
                line.get(from..).and_then(|tail| tail.iter().position(|b| *b == byte)).map(|i| offset(from + i));
        }
        self.found.map(|found| found as usize)
    }
}

/// The most tokens one step makes: the text before an image and the four tokens of the image,
/// or the text at the end of the line and the six that close what is open.
const QUEUE_SIZE: usize = 8;

/// Tokens made by a step and not pulled yet, with their offsets.
#[derive(Debug, Clone, Copy)]
struct Queue {
    items: [(Token, u32); QUEUE_SIZE],
    head: u8,
    len: u8,
}

impl Queue {
    const EMPTY: Self = Self { items: [(Token::HeaderEnd, 0); QUEUE_SIZE], head: 0, len: 0 };

    fn push(&mut self, token: Token, at: usize) {
        debug_assert!(usize::from(self.len) < QUEUE_SIZE, "more tokens for one step than the queue holds");
        self.items[usize::from(self.head + self.len) % QUEUE_SIZE] = (token, offset(at));
        self.len = (self.len + 1).min(QUEUE_SIZE as u8);
    }

    fn pop(&mut self) -> Option<(Token, usize)> {
        if self.len == 0 {
            return None;
        }
        let (token, at) = self.items[usize::from(self.head)];
        self.head = (self.head + 1) % QUEUE_SIZE as u8;
        self.len -= 1;
        Some((token, at as usize))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The start of the line is still to be looked at.
    Start,
    /// Inline markup, from `pos` on.
    Inline,
    /// Every token of the line is made.
    Done,
}

/// The tokenizer of one line, from its first token to its last.
#[derive(Debug, Clone, Copy)]
pub struct Tokenizer {
    phase: Phase,
    pos: usize,
    next_backtick: NextByte,
    next_bracket: NextByte,
    next_paren: NextByte,
    /// Start of the text run being collected.
    span_start: Option<usize>,
    header_level: u8,
    in_bold: bool,
    in_italic: bool,
    in_strike: bool,
    in_code_block: bool,
    in_blockquote: bool,
    notes: bool,
    queue: Queue,
}

impl Default for Tokenizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Tokenizer {
    /// A tokenizer at the start of a line.
    pub const fn new() -> Self {
        const NONE: NextByte = NextByte { searched_from: 0, found: None, searched: false };
        Self {
            phase: Phase::Start,
            pos: 0,
            next_backtick: NONE,
            next_bracket: NONE,
            next_paren: NONE,
            span_start: None,
            header_level: 0,
            in_bold: false,
            in_italic: false,
            in_strike: false,
            in_code_block: false,
            in_blockquote: false,
            notes: false,
            queue: Queue::EMPTY,
        }
    }

    /// A tokenizer at the start of a line that reads footnotes (`[^label]`, `[^label]:`).
    pub const fn with_notes(notes: bool) -> Self {
        Self { notes, ..Self::new() }
    }

    /// The next token of `line` (without its line break) and its offset in the line, or `None`
    /// after the last. Every call must pass the same line.
    pub fn next(&mut self, line: &[u8]) -> Option<(Token, usize)> {
        loop {
            if let Some(item) = self.queue.pop() {
                return Some(item);
            }
            match self.phase {
                Phase::Start => {
                    self.pos = self.line_start(line);
                    self.phase = Phase::Inline;
                }
                Phase::Inline if self.pos < line.len() => self.pos += self.inline(line, self.pos),
                Phase::Inline => {
                    self.close(line.len());
                    self.phase = Phase::Done;
                }
                Phase::Done => return None,
            }
        }
    }

    fn emit(&mut self, token: Token, at: usize) {
        self.queue.push(token, at);
    }

    fn flush_span(&mut self, end: usize) {
        if let Some(start) = self.span_start.take()
            && end > start
        {
            self.emit(Token::Text(Span::new(start, end)), start);
        }
    }

    /// Handles what only the start of a line can hold. Returns how many bytes it consumed.
    fn line_start(&mut self, line: &[u8]) -> usize {
        let spaces = line.iter().take_while(|byte| is_space(**byte)).count();
        let rest = &line[spaces..];
        let Some(&first) = rest.first() else { return spaces };

        if self.notes
            && rest.starts_with(b"[^")
            && let Some(label) = footnote_label(rest, 2)
            && rest.get(label + 1) == Some(&b':')
        {
            self.emit(Token::FootnoteDef(Span::new(spaces + 2, spaces + label)), spaces);
            let after = spaces + label + 2;
            return if line.get(after) == Some(&b' ') { after + 1 } else { after };
        }

        if rest.starts_with(b"```") {
            self.emit(Token::CodeBlockStart, spaces);
            self.in_code_block = true;
            return line.len();
        }

        if first == b'#' {
            let level = rest.iter().take_while(|byte| **byte == b'#').count();
            if level <= 6 && rest.get(level).is_some_and(|byte| is_space(*byte)) {
                self.header_level = level as u8;
                self.emit(Token::HeaderStart(level as u8), spaces);
                return spaces + level + 1;
            }
        }

        if rest.len() >= 3 && matches!(first, b'-' | b'*' | b'_') {
            let marks = rest.iter().filter(|byte| **byte == first).count();
            if marks >= 3 && rest.iter().all(|byte| *byte == first || is_space(*byte)) {
                self.emit(Token::HorizontalRule, spaces);
                return line.len();
            }
        }

        if first == b'>' {
            self.emit(Token::BlockquoteStart, spaces);
            self.in_blockquote = true;
            let after = spaces + 1;
            return if line.get(after) == Some(&b' ') { after + 1 } else { after };
        }

        if rest.len() >= 2 && matches!(first, b'-' | b'*' | b'+') && rest[1] == b' ' {
            self.emit(Token::ListItemStart(0), spaces);
            return spaces + 2;
        }

        if first.is_ascii_digit() {
            let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
            // The C library stops accumulating once the number exceeds 25, so "300." is item 30.
            let number = rest[..digits]
                .iter()
                .fold(0u32, |number, digit| if number <= 25 { number * 10 + u32::from(digit - b'0') } else { number });
            if rest.get(digits) == Some(&b'.') && rest.get(digits + 1) == Some(&b' ') {
                self.emit(Token::ListItemStart(number.min(255) as u8), spaces);
                return spaces + digits + 2;
            }
        }
        spaces
    }

    /// Handles inline markup at `pos`. Returns how many bytes it consumed.
    fn inline(&mut self, line: &[u8], pos: usize) -> usize {
        let first = line[pos];
        let next = line.get(pos + 1).copied();

        if first == b'\\' && next.is_some_and(|next| ESCAPABLE.contains(&next)) {
            self.flush_span(pos);
            self.emit(Token::Text(Span::new(pos + 1, pos + 2)), pos + 1);
            return 2;
        }

        if first == b'`'
            && let Some(end) = self.next_backtick.find(line, pos + 1, b'`')
        {
            self.flush_span(pos);
            self.emit(Token::CodeInline(Span::new(pos + 1, end)), pos + 1);
            return end + 1 - pos;
        }

        let doubled = next == Some(first);
        if doubled && matches!(first, b'*' | b'_') {
            self.flush_span(pos);
            self.emit(if self.in_bold { Token::BoldEnd } else { Token::BoldStart }, pos);
            self.in_bold = !self.in_bold;
            return 2;
        }
        if doubled && first == b'~' {
            self.flush_span(pos);
            self.emit(if self.in_strike { Token::StrikeEnd } else { Token::StrikeStart }, pos);
            self.in_strike = !self.in_strike;
            return 2;
        }
        if matches!(first, b'*' | b'_') {
            self.flush_span(pos);
            self.emit(if self.in_italic { Token::ItalicEnd } else { Token::ItalicStart }, pos);
            self.in_italic = !self.in_italic;
            return 1;
        }

        // A footnote `[^label]`.
        if self.notes
            && first == b'['
            && next == Some(b'^')
            && let Some(end) = footnote_label(line, pos + 2)
        {
            self.flush_span(pos);
            self.emit(Token::FootnoteRef(Span::new(pos + 2, end)), pos);
            return end + 1 - pos;
        }

        // Image `![alt](url)` and link `[text](url)`.
        let image = first == b'!' && next == Some(b'[');
        if image || first == b'[' {
            let text_start = pos + if image { 2 } else { 1 };
            if let Some(text_end) = self.next_bracket.find(line, text_start, b']')
                && line.get(text_end + 1) == Some(&b'(')
                && let Some(url_end) = self.next_paren.find(line, text_end + 2, b')')
            {
                self.flush_span(pos);
                let text = Span::new(text_start, text_end);
                let url = Span::new(text_end + 2, url_end);
                if image {
                    self.emit(Token::ImageAltStart, pos);
                    self.emit(Token::Text(text), text_start);
                    self.emit(Token::ImageAltEnd, text_end);
                    self.emit(Token::ImageUrl(url), text_end + 2);
                } else {
                    self.emit(Token::LinkTextStart(url), pos);
                    self.emit(Token::Text(text), text_start);
                    self.emit(Token::LinkTextEnd, text_end);
                    self.emit(Token::LinkUrl(url), text_end + 2);
                }
                return url_end + 1 - pos;
            }
        }

        if self.span_start.is_none() {
            self.span_start = Some(pos);
        }
        1
    }

    /// The text at the end of the line, and whatever is still open, which ends with the line.
    fn close(&mut self, end: usize) {
        self.flush_span(end);
        if self.header_level > 0 {
            self.emit(Token::HeaderEnd, end);
        }
        if self.in_bold {
            self.emit(Token::BoldEnd, end);
        }
        if self.in_italic {
            self.emit(Token::ItalicEnd, end);
        }
        if self.in_strike {
            self.emit(Token::StrikeEnd, end);
        }
        if self.in_code_block {
            self.emit(Token::CodeBlockEnd, end);
        }
        if self.in_blockquote {
            self.emit(Token::BlockquoteEnd, end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tokens of a line, text shown as strings.
    fn tokens(line: &str) -> Vec<String> {
        let line = line.as_bytes();
        let mut tokenizer = Tokenizer::new();
        let mut out = Vec::new();
        let mut last = 0;
        while let Some((token, at)) = tokenizer.next(line) {
            assert!(at >= last && at <= line.len(), "offsets go forward");
            last = at;
            let text = |span: Span| String::from_utf8_lossy(span.of(line)).into_owned();
            out.push(match token {
                Token::Text(span) => format!("Text({})", text(span)),
                Token::CodeInline(span) => format!("Code({})", text(span)),
                Token::LinkUrl(span) => format!("LinkUrl({})", text(span)),
                Token::LinkTextStart(_) => "LinkTextStart".to_string(),
                Token::ImageUrl(span) => format!("ImageUrl({})", text(span)),
                other => format!("{other:?}"),
            });
        }
        out
    }

    #[test]
    fn headers_need_a_space_and_at_most_six_hashes() {
        assert_eq!(tokens("## Title"), ["HeaderStart(2)", "Text(Title)", "HeaderEnd"]);
        assert_eq!(tokens("#Title"), ["Text(#Title)"]);
        assert_eq!(tokens("####### x"), ["Text(####### x)"]);
    }

    #[test]
    fn inline_styles_toggle_and_close_at_the_line_end() {
        assert_eq!(
            tokens("a **b** *c* `d e`"),
            [
                "Text(a )",
                "BoldStart",
                "Text(b)",
                "BoldEnd",
                "Text( )",
                "ItalicStart",
                "Text(c)",
                "ItalicEnd",
                "Text( )",
                "Code(d e)"
            ]
        );
        assert_eq!(tokens("**open"), ["BoldStart", "Text(open)", "BoldEnd"]);
        assert_eq!(tokens("~~x~~"), ["StrikeStart", "Text(x)", "StrikeEnd"]);
        // A lone backtick is text.
        assert_eq!(tokens("a ` b"), ["Text(a ` b)"]);
    }

    #[test]
    fn escapes_give_literal_characters() {
        assert_eq!(tokens(r"\*x\*"), ["Text(*)", "Text(x)", "Text(*)"]);
        assert_eq!(tokens(r"a\qb"), [r"Text(a\qb)"]);
    }

    #[test]
    fn lists_quotes_rules_and_fences() {
        assert_eq!(tokens("- item"), ["ListItemStart(0)", "Text(item)"]);
        assert_eq!(tokens("  + item"), ["ListItemStart(0)", "Text(item)"]);
        assert_eq!(tokens("12. item"), ["ListItemStart(12)", "Text(item)"]);
        assert_eq!(tokens("300. item"), ["ListItemStart(30)", "Text(item)"]);
        assert_eq!(tokens("12.item"), ["Text(12.item)"]);
        assert_eq!(tokens("> quote"), ["BlockquoteStart", "Text(quote)", "BlockquoteEnd"]);
        assert_eq!(tokens("---"), ["HorizontalRule"]);
        assert_eq!(tokens("* * *"), ["HorizontalRule"]);
        assert_eq!(tokens("--"), ["Text(--)"]);
        assert_eq!(tokens("```rust"), ["CodeBlockStart", "CodeBlockEnd"]);
    }

    #[test]
    fn links_and_images() {
        assert_eq!(
            tokens("see [text](url) and ![alt](img.png)"),
            [
                "Text(see )",
                "LinkTextStart",
                "Text(text)",
                "LinkTextEnd",
                "LinkUrl(url)",
                "Text( and )",
                "ImageAltStart",
                "Text(alt)",
                "ImageAltEnd",
                "ImageUrl(img.png)",
            ]
        );
        // Without a URL the brackets are text.
        assert_eq!(tokens("[text] (url)"), ["Text([text] (url))"]);
    }

    #[test]
    fn everything_open_closes_at_the_end_of_the_line() {
        // The largest steps: an image after text, and text before six closing tokens.
        assert_eq!(
            tokens("# **_~~a"),
            [
                "HeaderStart(1)",
                "BoldStart",
                "ItalicStart",
                "StrikeStart",
                "Text(a)",
                "HeaderEnd",
                "BoldEnd",
                "ItalicEnd",
                "StrikeEnd"
            ]
        );
        assert_eq!(tokens("> x"), ["BlockquoteStart", "Text(x)", "BlockquoteEnd"]);
    }

    #[test]
    fn pathological_lines_take_linear_time() {
        // Each of these would cost a scan to the end of the line per character without the
        // search cache: 300 000 characters squared.
        for line in ["[".repeat(300_000) + "]", "`a".repeat(150_000), "[x](".repeat(75_000), "![".repeat(150_000) + "]"]
        {
            let started = std::time::Instant::now();
            let mut count = 0usize;
            let mut tokenizer = Tokenizer::new();
            while tokenizer.next(line.as_bytes()).is_some() {
                count += 1;
            }
            assert!(count > 0);
            assert!(started.elapsed() < std::time::Duration::from_secs(2), "took {:?}", started.elapsed());
        }
    }

    #[test]
    fn searches_are_not_confused_by_the_cache() {
        assert_eq!(
            tokens("[a] [b](u) `c` [d](v) ` [e]"),
            [
                "Text([a] )",
                "LinkTextStart",
                "Text(b)",
                "LinkTextEnd",
                "LinkUrl(u)",
                "Text( )",
                "Code(c)",
                "Text( )",
                "LinkTextStart",
                "Text(d)",
                "LinkTextEnd",
                "LinkUrl(v)",
                "Text( ` [e])",
            ]
        );
    }

    #[test]
    fn leading_spaces_are_dropped() {
        assert_eq!(tokens("   text"), ["Text(text)"]);
        assert!(tokens("   ").is_empty());
    }

    #[test]
    fn the_line_may_move_between_pulls() {
        // Only offsets are kept: a copy of the line serves the next pull.
        let line = b"a **b** [c](d)".to_vec();
        let mut tokenizer = Tokenizer::new();
        let mut all = Vec::new();
        while let Some(token) = tokenizer.next(&line.clone()) {
            all.push(token);
        }
        let mut whole = Tokenizer::new();
        assert!(all.iter().all(|token| whole.next(&line) == Some(*token)));
        assert_eq!(whole.next(&line), None);
    }
}
