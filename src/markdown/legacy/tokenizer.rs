//! Markdown tokenizer for one line of text.
//!
//! Port of the `md_parser` C library of the C++ firmware, as the firmware drives it: every line
//! is tokenized on its own, so inline styles end at the end of the line. Supported: headers,
//! bold, italic, strikethrough, inline code, code fences, links, images, lists, block quotes
//! and horizontal rules.

/// A piece of a Markdown line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token<'a> {
    Text(&'a [u8]),
    /// Start of a header of the given level, 1 to 6.
    HeaderStart(u8),
    HeaderEnd,
    BoldStart,
    BoldEnd,
    ItalicStart,
    ItalicEnd,
    StrikeStart,
    StrikeEnd,
    CodeInline(&'a [u8]),
    /// A code fence line.
    CodeBlockStart,
    CodeBlockEnd,
    LinkTextStart,
    LinkTextEnd,
    LinkUrl(&'a [u8]),
    ImageAltStart,
    ImageAltEnd,
    ImageUrl(&'a [u8]),
    /// A list item; the number of an ordered item, 0 for a bullet.
    ListItemStart(u8),
    BlockquoteStart,
    BlockquoteEnd,
    HorizontalRule,
}

/// Characters a backslash can escape.
const ESCAPABLE: &[u8] = b"*_`[]()#~!\\";

fn is_space(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// Remembers the last search for a byte, so that repeated searches along a line cost one pass
/// in total. Without it a line of `[[[[…` would be scanned once per bracket.
#[derive(Default)]
struct NextByte {
    searched_from: usize,
    found: Option<usize>,
    searched: bool,
}

impl NextByte {
    /// Position of the first `byte` at or after `from`. Searches must not go backwards.
    fn find(&mut self, line: &[u8], from: usize, byte: u8) -> Option<usize> {
        let reusable = self.searched && from >= self.searched_from && self.found.is_none_or(|found| found >= from);
        if !reusable {
            self.searched = true;
            self.searched_from = from;
            self.found = line.get(from..).and_then(|tail| tail.iter().position(|b| *b == byte)).map(|i| from + i);
        }
        self.found
    }
}

struct Tokenizer<'a, F: FnMut(Token<'a>)> {
    emit: F,
    line: &'a [u8],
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
}

impl<'a, F: FnMut(Token<'a>)> Tokenizer<'a, F> {
    fn flush_span(&mut self, end: usize) {
        if let Some(start) = self.span_start.take()
            && end > start
        {
            (self.emit)(Token::Text(&self.line[start..end]));
        }
    }

    /// Handles what only the start of a line can hold. Returns how many bytes it consumed.
    fn line_start(&mut self) -> usize {
        let spaces = self.line.iter().take_while(|byte| is_space(**byte)).count();
        let rest = &self.line[spaces..];
        let Some(&first) = rest.first() else { return spaces };

        if rest.starts_with(b"```") {
            (self.emit)(Token::CodeBlockStart);
            self.in_code_block = true;
            return self.line.len();
        }

        if first == b'#' {
            let level = rest.iter().take_while(|byte| **byte == b'#').count();
            if level <= 6 && rest.get(level).is_some_and(|byte| is_space(*byte)) {
                self.header_level = level as u8;
                (self.emit)(Token::HeaderStart(level as u8));
                return spaces + level + 1;
            }
        }

        if rest.len() >= 3 && matches!(first, b'-' | b'*' | b'_') {
            let marks = rest.iter().filter(|byte| **byte == first).count();
            if marks >= 3 && rest.iter().all(|byte| *byte == first || is_space(*byte)) {
                (self.emit)(Token::HorizontalRule);
                return self.line.len();
            }
        }

        if first == b'>' {
            (self.emit)(Token::BlockquoteStart);
            self.in_blockquote = true;
            let after = spaces + 1;
            return if self.line.get(after) == Some(&b' ') { after + 1 } else { after };
        }

        if rest.len() >= 2 && matches!(first, b'-' | b'*' | b'+') && rest[1] == b' ' {
            (self.emit)(Token::ListItemStart(0));
            return spaces + 2;
        }

        if first.is_ascii_digit() {
            let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
            // The C library stops accumulating once the number exceeds 25, so "300." is item 30.
            let number = rest[..digits]
                .iter()
                .fold(0u32, |number, digit| if number <= 25 { number * 10 + u32::from(digit - b'0') } else { number });
            if rest.get(digits) == Some(&b'.') && rest.get(digits + 1) == Some(&b' ') {
                (self.emit)(Token::ListItemStart(number.min(255) as u8));
                return spaces + digits + 2;
            }
        }
        spaces
    }

    /// Handles inline markup at `pos`. Returns how many bytes it consumed.
    fn inline(&mut self, pos: usize) -> usize {
        let line = self.line;
        let first = line[pos];
        let next = line.get(pos + 1).copied();

        if first == b'\\' && next.is_some_and(|next| ESCAPABLE.contains(&next)) {
            self.flush_span(pos);
            (self.emit)(Token::Text(&line[pos + 1..pos + 2]));
            return 2;
        }

        if first == b'`'
            && let Some(end) = self.next_backtick.find(line, pos + 1, b'`')
        {
            self.flush_span(pos);
            (self.emit)(Token::CodeInline(&line[pos + 1..end]));
            return end + 1 - pos;
        }

        let doubled = next == Some(first);
        if doubled && matches!(first, b'*' | b'_') {
            self.flush_span(pos);
            (self.emit)(if self.in_bold { Token::BoldEnd } else { Token::BoldStart });
            self.in_bold = !self.in_bold;
            return 2;
        }
        if doubled && first == b'~' {
            self.flush_span(pos);
            (self.emit)(if self.in_strike { Token::StrikeEnd } else { Token::StrikeStart });
            self.in_strike = !self.in_strike;
            return 2;
        }
        if matches!(first, b'*' | b'_') {
            self.flush_span(pos);
            (self.emit)(if self.in_italic { Token::ItalicEnd } else { Token::ItalicStart });
            self.in_italic = !self.in_italic;
            return 1;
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
                let text = &line[text_start..text_end];
                let url = &line[text_end + 2..url_end];
                if image {
                    (self.emit)(Token::ImageAltStart);
                    (self.emit)(Token::Text(text));
                    (self.emit)(Token::ImageAltEnd);
                    (self.emit)(Token::ImageUrl(url));
                } else {
                    (self.emit)(Token::LinkTextStart);
                    (self.emit)(Token::Text(text));
                    (self.emit)(Token::LinkTextEnd);
                    (self.emit)(Token::LinkUrl(url));
                }
                return url_end + 1 - pos;
            }
        }

        if self.span_start.is_none() {
            self.span_start = Some(pos);
        }
        1
    }

    fn run(mut self) {
        let mut pos = self.line_start();
        while pos < self.line.len() {
            pos += self.inline(pos);
        }
        self.flush_span(self.line.len());
        // Whatever is still open ends with the line.
        if self.header_level > 0 {
            (self.emit)(Token::HeaderEnd);
        }
        if self.in_bold {
            (self.emit)(Token::BoldEnd);
        }
        if self.in_italic {
            (self.emit)(Token::ItalicEnd);
        }
        if self.in_strike {
            (self.emit)(Token::StrikeEnd);
        }
        if self.in_code_block {
            (self.emit)(Token::CodeBlockEnd);
        }
        if self.in_blockquote {
            (self.emit)(Token::BlockquoteEnd);
        }
    }
}

/// Tokenizes one line (without its line break) and hands every token to `emit`.
pub fn tokenize_line<'a>(line: &'a [u8], emit: impl FnMut(Token<'a>)) {
    Tokenizer {
        emit,
        line,
        next_backtick: NextByte::default(),
        next_bracket: NextByte::default(),
        next_paren: NextByte::default(),
        span_start: None,
        header_level: 0,
        in_bold: false,
        in_italic: false,
        in_strike: false,
        in_code_block: false,
        in_blockquote: false,
    }
    .run();
}

#[cfg(test)]
mod tests {
    use super::Token::*;
    use super::*;

    fn tokens(line: &str) -> Vec<Token<'_>> {
        let mut out = Vec::new();
        tokenize_line(line.as_bytes(), |token| out.push(token));
        out
    }

    #[test]
    fn headers_need_a_space_and_at_most_six_hashes() {
        assert_eq!(tokens("## Title"), [HeaderStart(2), Text(b"Title"), HeaderEnd]);
        assert_eq!(tokens("#Title"), [Text(b"#Title")]);
        assert_eq!(tokens("####### x"), [Text(b"####### x")]);
    }

    #[test]
    fn inline_styles_toggle_and_close_at_the_line_end() {
        assert_eq!(
            tokens("a **b** *c* `d e`"),
            [
                Text(b"a "),
                BoldStart,
                Text(b"b"),
                BoldEnd,
                Text(b" "),
                ItalicStart,
                Text(b"c"),
                ItalicEnd,
                Text(b" "),
                CodeInline(b"d e")
            ]
        );
        assert_eq!(tokens("**open"), [BoldStart, Text(b"open"), BoldEnd]);
        assert_eq!(tokens("~~x~~"), [StrikeStart, Text(b"x"), StrikeEnd]);
        // A lone backtick is text.
        assert_eq!(tokens("a ` b"), [Text(b"a ` b")]);
    }

    #[test]
    fn escapes_give_literal_characters() {
        assert_eq!(tokens(r"\*x\*"), [Text(b"*"), Text(b"x"), Text(b"*")]);
        assert_eq!(tokens(r"a\qb"), [Text(br"a\qb")]);
    }

    #[test]
    fn lists_quotes_rules_and_fences() {
        assert_eq!(tokens("- item"), [ListItemStart(0), Text(b"item")]);
        assert_eq!(tokens("  + item"), [ListItemStart(0), Text(b"item")]);
        assert_eq!(tokens("12. item"), [ListItemStart(12), Text(b"item")]);
        assert_eq!(tokens("300. item"), [ListItemStart(30), Text(b"item")]);
        assert_eq!(tokens("12.item"), [Text(b"12.item")]);
        assert_eq!(tokens("> quote"), [BlockquoteStart, Text(b"quote"), BlockquoteEnd]);
        assert_eq!(tokens("---"), [HorizontalRule]);
        assert_eq!(tokens("* * *"), [HorizontalRule]);
        assert_eq!(tokens("--"), [Text(b"--")]);
        assert_eq!(tokens("```rust"), [CodeBlockStart, CodeBlockEnd]);
    }

    #[test]
    fn links_and_images() {
        assert_eq!(
            tokens("see [text](url) and ![alt](img.png)"),
            [
                Text(b"see "),
                LinkTextStart,
                Text(b"text"),
                LinkTextEnd,
                LinkUrl(b"url"),
                Text(b" and "),
                ImageAltStart,
                Text(b"alt"),
                ImageAltEnd,
                ImageUrl(b"img.png"),
            ]
        );
        // Without a URL the brackets are text.
        assert_eq!(tokens("[text] (url)"), [Text(b"[text] (url)")]);
    }

    #[test]
    fn pathological_lines_take_linear_time() {
        // Each of these would cost a scan to the end of the line per character without the
        // search cache: 300 000 characters squared.
        for line in ["[".repeat(300_000) + "]", "`a".repeat(150_000), "[x](".repeat(75_000), "![".repeat(150_000) + "]"]
        {
            let started = std::time::Instant::now();
            let mut count = 0usize;
            tokenize_line(line.as_bytes(), |_| count += 1);
            assert!(count > 0);
            assert!(started.elapsed() < std::time::Duration::from_secs(2), "took {:?}", started.elapsed());
        }
    }

    #[test]
    fn searches_are_not_confused_by_the_cache() {
        assert_eq!(
            tokens("[a] [b](u) `c` [d](v) ` [e]"),
            [
                Text(b"[a] "),
                LinkTextStart,
                Text(b"b"),
                LinkTextEnd,
                LinkUrl(b"u"),
                Text(b" "),
                CodeInline(b"c"),
                Text(b" "),
                LinkTextStart,
                Text(b"d"),
                LinkTextEnd,
                LinkUrl(b"v"),
                Text(b" ` [e]"),
            ]
        );
    }

    #[test]
    fn leading_spaces_are_dropped() {
        assert_eq!(tokens("   text"), [Text(b"text")]);
        assert_eq!(tokens("   "), []);
    }
}
