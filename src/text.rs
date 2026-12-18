//! Plain text files (`.txt`) as document events.
//!
//! A blank line ends a paragraph; a single line break inside a paragraph is a space. The
//! encoding (UTF-8 with or without a byte order mark, Windows-1251, KOI8-R, Windows-1252) and
//! the language of the hyphenation patterns are guessed from the first 4 KiB. The first Arabic
//! word turns the rest of the file right-to-left. A run of more than [`MAX_WORD_BYTES`] bytes
//! without white space is cut into separate words at a character boundary.
//!
//! [`TextSource`] reads the file in chunks of 4 KiB and keeps its place between batches: it
//! closes the file and frees the chunk when paused, and seeks back on the next pull.
//!
//! The positions of its events are offsets in the decoded text: the file transcoded to UTF-8,
//! without its byte order mark and carriage returns, each word in NFC as its run gives it. For a
//! file in UTF-8 without a byte order mark and carriage returns, whose words are NFC already,
//! they are the offsets in the file. Its progress counts the bytes of the file.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;

use paperust_doc::{Block, Direction, Event, EventSource, InlineStyle, Located, MAX_RUN_BYTES, Progress, SourcePos};
use paperust_hyphen::Hyphenator;
use paperust_layout::RenderConfig;
use paperust_text::{Codepoints, LANGUAGE_SAMPLE_BYTES, detect_language, normalize_nfc};

use crate::encoding::{Encoding, detect_encoding};

const READ_CHUNK_SIZE: usize = 4096;
/// A run of this many bytes without white space is cut into separate words.
pub const MAX_WORD_BYTES: usize = 100;
// A word is cut once it is longer, after a character of up to four bytes; NFC never lengthens it.
const _: () = assert!(MAX_WORD_BYTES + 4 <= MAX_RUN_BYTES);

/// True if the first non-ASCII character of the word is Arabic.
fn is_arabic_word(word: &[u8]) -> bool {
    Codepoints::new(word)
        .find(|cp| *cp >= 0x80)
        .is_some_and(|cp| matches!(cp, 0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFE))
}

/// The language of a file without markup, guessed from the letters at its start.
///
/// `sample` is the start of the file after any byte order mark, in `encoding`; at most
/// [`LANGUAGE_SAMPLE_BYTES`] of it are read.
pub(crate) fn sample_language(encoding: Encoding, sample: &[u8]) -> Option<&'static str> {
    let sample = &sample[..sample.len().min(LANGUAGE_SAMPLE_BYTES)];
    if encoding == Encoding::Utf8 {
        return detect_language(sample);
    }
    // A decoded byte takes at most three UTF-8 bytes.
    let mut utf8 = Vec::with_capacity(sample.len() * 3);
    for byte in sample {
        match encoding.decode_high(*byte) {
            Some(ch) => utf8.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes()),
            None if *byte < 0x80 => utf8.push(*byte),
            None => {}
        }
    }
    detect_language(&utf8)
}

/// The hyphenator for a file without markup: the patterns of the language guessed from
/// `sample` (see [`sample_language`]) when `hyphenation` is on in the config, else only
/// explicit hyphens.
pub(crate) fn text_hyphenator(config: &RenderConfig, encoding: Encoding, sample: &[u8]) -> Hyphenator {
    if !config.hyphenation {
        return Hyphenator::new();
    }
    sample_language(encoding, sample).map_or_else(Hyphenator::new, Hyphenator::for_language)
}

/// An event waiting to be pulled; a run's text is the word of `TextSource`.
#[derive(Debug, Clone, Copy)]
enum Ready {
    Language,
    Rtl,
    BlockStart,
    Run,
    BlockEnd,
}

/// The events one byte makes, at most four (the end of the file: a paragraph opens, turns
/// right-to-left, gets its last word and closes), in a ring that needs no heap.
/// Positions are kept as the `u32` of [`SourcePos`], which saturates.
#[derive(Debug, Clone, Copy)]
struct Queue {
    items: [(Ready, u32); 4],
    head: u8,
    len: u8,
}

impl Queue {
    const EMPTY: Self = Self { items: [(Ready::BlockEnd, 0); 4], head: 0, len: 0 };

    fn push(&mut self, ready: Ready, at: u64) {
        let size = self.items.len() as u8;
        debug_assert!(self.len < size, "more events for one byte than the queue holds");
        self.items[usize::from((self.head + self.len) % size)] = (ready, u32::try_from(at).unwrap_or(u32::MAX));
        self.len = (self.len + 1).min(size);
    }

    fn pop(&mut self) -> Option<(Ready, u32)> {
        if self.len == 0 {
            return None;
        }
        let item = self.items[usize::from(self.head)];
        self.head = (self.head + 1) % self.items.len() as u8;
        self.len -= 1;
        Some(item)
    }
}

/// The events of one plain text file. Positions are offsets in the file.
pub struct TextSource {
    path: PathBuf,
    file: Option<File>,
    /// The current chunk; empty while paused.
    chunk: Vec<u8>,
    /// Bytes in the chunk, and the next one to look at.
    filled: usize,
    cursor: usize,
    /// The file offset of the next byte to look at.
    offset: u64,
    size: u64,
    /// The encoding and the language are known.
    started: bool,
    ended: bool,
    encoding: Encoding,
    language: Option<&'static str>,
    rtl: bool,
    /// The last line break was not followed by anything but white space yet.
    saw_newline: bool,
    /// A paragraph is open.
    in_block: bool,
    /// The offset in the decoded text of everything before the word being read.
    decoded: u64,
    /// The word being read, decoded to UTF-8, and its offset in the decoded text. A complete
    /// word stays here while its run is lent, and is cleared at the next pull.
    word: Vec<u8>,
    word_start: u64,
    /// The bytes at the start of `word` that make the queued run; the rest of a cut word follows
    /// them and goes on once the run is lent.
    run_len: usize,
    /// The run is lent.
    lent: bool,
    ready: Queue,
}

impl TextSource {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            file: None,
            chunk: Vec::new(),
            filled: 0,
            cursor: 0,
            offset: 0,
            size: 0,
            started: false,
            ended: false,
            encoding: Encoding::Utf8,
            language: None,
            rtl: false,
            saw_newline: false,
            in_block: false,
            decoded: 0,
            word: Vec::new(),
            word_start: 0,
            run_len: 0,
            lent: false,
            ready: Queue::EMPTY,
        }
    }

    /// Opens the file at the current offset; the first time, guesses the encoding and the
    /// language from its first chunk.
    fn open(&mut self) -> io::Result<()> {
        let mut file = File::open(&self.path)?;
        self.size = file.metadata().map_or(0, |meta| meta.len());
        self.chunk.resize(READ_CHUNK_SIZE, 0);
        if !self.started {
            let peeked = file.read(&mut self.chunk).unwrap_or(0);
            let (encoding, bom_bytes) = detect_encoding(&self.chunk[..peeked]);
            self.encoding = encoding;
            self.offset = bom_bytes as u64;
            self.language = sample_language(encoding, &self.chunk[bom_bytes.min(peeked)..peeked]);
            if self.language.is_some() {
                self.ready.push(Ready::Language, 0);
            }
            self.started = true;
        }
        file.seek(SeekFrom::Start(self.offset))?;
        self.file = Some(file);
        (self.filled, self.cursor) = (0, 0);
        Ok(())
    }

    /// Reads the next chunk; false at the end of the file. A read error ends the file too: the
    /// text read so far is the book.
    fn refill(&mut self) -> bool {
        if self.offset >= self.size {
            return false;
        }
        let Some(file) = self.file.as_mut() else { return false };
        match file.read(&mut self.chunk) {
            Ok(0) | Err(_) => false,
            Ok(count) => {
                (self.filled, self.cursor) = (count, 0);
                true
            }
        }
    }

    /// Queues the word read so far as a run, opening a paragraph first if none is open.
    fn complete_word(&mut self) {
        normalize_nfc(&mut self.word);
        if !self.in_block {
            self.in_block = true;
            self.ready.push(Ready::BlockStart, self.word_start);
        }
        if !self.rtl && is_arabic_word(&self.word) {
            self.rtl = true;
            self.ready.push(Ready::Rtl, self.word_start);
        }
        self.ready.push(Ready::Run, self.word_start);
        self.run_len = self.word.len();
        self.decoded = self.word_start + self.word.len() as u64;
    }

    /// After a run was lent: the next word starts, with the rest of a cut word if there is one,
    /// right after the piece.
    fn release(&mut self) {
        self.lent = false;
        self.word.drain(..self.run_len);
        self.run_len = 0;
        self.word_start = self.decoded;
    }

    /// Reads one byte of the file.
    fn byte(&mut self, byte: u8) {
        match byte {
            b'\r' => return,
            b'\n' => {
                if !self.word.is_empty() {
                    self.complete_word();
                }
                if !self.saw_newline {
                    self.saw_newline = true;
                } else if self.in_block {
                    // A blank line: the paragraph ends.
                    self.in_block = false;
                    self.ready.push(Ready::BlockEnd, self.decoded);
                }
                self.decoded += 1;
                return;
            }
            b' ' | b'\t' => {
                if !self.word.is_empty() {
                    self.complete_word();
                }
                self.decoded += 1;
                return;
            }
            _ => {}
        }

        self.saw_newline = false;
        if self.word.is_empty() {
            self.word_start = self.decoded;
        }
        match (self.encoding, byte) {
            (Encoding::Utf8, _) | (_, ..0x80) => self.word.push(byte),
            (encoding, _) => {
                if let Some(ch) = encoding.decode_high(byte) {
                    self.word.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
            }
        }

        if self.word.len() > MAX_WORD_BYTES {
            // Cut at a character boundary: drop trailing continuation bytes and their lead byte
            // from the first piece.
            let mut safe_len = self.word.len();
            while safe_len > 0 && self.word[safe_len - 1] & 0xC0 == 0x80 {
                safe_len -= 1;
            }
            if safe_len > 0 && self.word[safe_len - 1] >= 0xC0 {
                safe_len -= 1;
            }
            // The piece is normalized on its own; the rest waits behind it.
            let rest = if safe_len > 0 { self.word.split_off(safe_len) } else { Vec::new() };
            self.complete_word();
            self.word.extend_from_slice(&rest);
        }
    }

    fn end_of_file(&mut self) {
        if !self.word.is_empty() {
            self.complete_word();
        }
        if self.in_block {
            self.in_block = false;
            self.ready.push(Ready::BlockEnd, self.decoded);
        }
        self.offset = self.size;
        self.ended = true;
    }

    fn lend(&self, ready: Ready, at: u32) -> Located<'_> {
        let event = match ready {
            Ready::Language => Event::Language(self.language.unwrap_or_default()),
            Ready::Rtl => Event::Direction(Direction::Rtl),
            Ready::BlockStart => Event::BlockStart(Block::PARAGRAPH),
            Ready::Run => Event::Run { text: &self.word[..self.run_len], style: InlineStyle::REGULAR, glue: false },
            Ready::BlockEnd => Event::BlockEnd,
        };
        Located { pos: SourcePos::new(0, at), event }
    }
}

impl EventSource for TextSource {
    fn next_event(&mut self) -> io::Result<Option<Located<'_>>> {
        if self.lent {
            self.release();
        }
        loop {
            if let Some((ready, at)) = self.ready.pop() {
                self.lent = matches!(ready, Ready::Run);
                return Ok(Some(self.lend(ready, at)));
            }
            if self.ended {
                return Ok(None);
            }
            if self.file.is_none() {
                self.open()?;
            }
            if self.cursor == self.filled && !self.refill() {
                self.end_of_file();
                continue;
            }
            let byte = self.chunk[self.cursor];
            self.cursor += 1;
            self.offset += 1;
            self.byte(byte);
        }
    }

    fn pause(&mut self) {
        if self.lent {
            self.release();
        }
        self.file = None;
        self.chunk = Vec::new();
        (self.filled, self.cursor) = (0, 0);
        // Between batches the word buffer is empty, unless a cut word waits.
        self.word.shrink_to_fit();
    }

    fn progress(&self) -> Progress {
        Progress { done: self.offset, total: self.size }
    }
}

#[cfg(test)]
mod tests {
    use paperust_layout::BlockStyle;

    use super::*;

    fn config(hyphenation: bool) -> RenderConfig {
        RenderConfig {
            font_id: 0,
            line_compression: 1.0,
            indent_level: 0,
            spacing_level: 1,
            paragraph_alignment: BlockStyle::Justified,
            hyphenation,
            show_images: false,
            viewport_width: 464,
            viewport_height: 765,
        }
    }

    #[test]
    fn the_language_comes_from_the_decoded_sample() {
        let on = config(true);
        assert_eq!(
            text_hyphenator(&on, Encoding::Utf8, "Лорем-ипсум долор сит амет".as_bytes()).language(),
            Some("ru")
        );
        assert_eq!(text_hyphenator(&on, Encoding::Utf8, b"Lorem ipsum dolor").language(), Some("en"));
        // "Лорем-ипсум" in Windows-1251 and KOI8-R: not UTF-8, so only decoding reveals the letters.
        let cp1251 = [0xCB, 0xEE, 0xF0, 0xE5, 0xEC, b'-', 0xE8, 0xEF, 0xF1, 0xF3, 0xEC];
        assert_eq!(text_hyphenator(&on, Encoding::Windows1251, &cp1251).language(), Some("ru"));
        let koi8 = [0xEC, 0xCF, 0xD2, 0xC5, 0xCD, b'-', 0xC9, 0xD0, 0xD3, 0xD5, 0xCD];
        assert_eq!(text_hyphenator(&on, Encoding::Koi8R, &koi8).language(), Some("ru"));
        assert_eq!(text_hyphenator(&on, Encoding::Utf8, "1234".as_bytes()).language(), None);
    }

    #[test]
    fn the_hyphenation_setting_turns_patterns_off() {
        let text = "Лорем-ипсум долор сит амет".as_bytes();
        assert_eq!(text_hyphenator(&config(false), Encoding::Utf8, text).language(), None);
    }

    /// The events of a file as text: one item per event, with its position.
    fn events(name: &str, bytes: &[u8], pause_every: usize) -> Vec<String> {
        let dir = std::env::temp_dir().join(format!("paperust-text-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("book.txt");
        std::fs::write(&path, bytes).unwrap();
        let mut source = TextSource::new(&path);
        let mut out = Vec::new();
        let mut pulls = 0usize;
        while let Some(Located { pos, event }) = source.next_event().unwrap() {
            let shown = match event {
                Event::Language(tag) => format!("lang {tag}"),
                Event::Direction(direction) => format!("{direction:?}"),
                Event::BlockStart(_) => "<p>".to_string(),
                Event::Run { text, .. } => String::from_utf8_lossy(text).into_owned(),
                Event::BlockEnd => "</p>".to_string(),
                other => format!("{other:?}"),
            };
            out.push(format!("{}:{shown}", pos.byte));
            pulls += 1;
            if pulls.is_multiple_of(pause_every) {
                source.pause();
            }
        }
        assert_eq!(source.progress(), Progress { done: bytes.len() as u64, total: bytes.len() as u64 });
        std::fs::remove_dir_all(&dir).unwrap();
        out
    }

    #[test]
    fn paragraphs_words_and_positions() {
        let text = b"\xEF\xBB\xBFLorem ipsum\r\ndolor\n \n\nsit amet";
        // The blank line ends the paragraph at its line break; the file end closes the last.
        // Positions are in the decoded text, without the byte order mark and the carriage return.
        let expected = [
            "0:lang en",
            "0:<p>",
            "0:Lorem",
            "6:ipsum",
            "12:dolor",
            "19:</p>",
            "21:<p>",
            "21:sit",
            "25:amet",
            "29:</p>",
        ];
        assert_eq!(events("words", text, usize::MAX), expected);
        // Pausing after every event changes nothing.
        assert_eq!(events("paused", text, 1), expected);
    }

    #[test]
    fn legacy_encodings_are_decoded_and_long_runs_cut() {
        // "Лорем ипсум" in Windows-1251.
        let cp1251 = b"\xCB\xEE\xF0\xE5\xEC \xE8\xEF\xF1\xF3\xEC";
        // Positions count the decoded UTF-8: two bytes a letter.
        assert_eq!(events("cp1251", cp1251, 3), ["0:lang ru", "0:<p>", "0:Лорем", "11:ипсум", "21:</p>"]);
        // 60 two-byte letters: the cut keeps whole letters and places the rest right after them.
        let long = "ж".repeat(60);
        let cut = events("long", long.as_bytes(), usize::MAX);
        assert_eq!(cut[2], format!("0:{}", "ж".repeat(50)));
        assert_eq!(cut[3], format!("100:{}", "ж".repeat(10)));
    }

    #[test]
    fn the_first_arabic_word_turns_the_text() {
        let text = "a بب b\n\nc".as_bytes();
        let events = events("arabic", text, usize::MAX);
        assert_eq!(events[3..6], ["2:Rtl", "2:بب", "7:b"]);
        assert_eq!(events.iter().filter(|event| event.ends_with("Rtl")).count(), 1);
    }
}
