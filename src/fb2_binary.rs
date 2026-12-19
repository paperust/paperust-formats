//! The embedded pictures of an FB2 book: `<binary id="…">` elements holding base64.
//!
//! The binaries follow the body, so a picture is met long before its data. The first picture of
//! a book makes an index: one pass over the raw file that notes where the content of every
//! `<binary>` starts. A picture is then decoded from there, the file seeked to (an archive entry
//! is read up to it again). The pass reads raw bytes, not the converted text: every encoding the
//! reader supports keeps ASCII as it is, and tags and base64 are ASCII; the ids, which may not
//! be, are converted with the book's encoding.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::base64::Base64;
use crate::encoding::Encoding;
use crate::html::{Failure, MAX_IMAGE_FILE_BYTES, fnv1a64};
use crate::zip::{ZipArchive, ZipLimits};

/// Binaries noted in the index; later ones are not found.
const MAX_BINARIES: usize = 1000;
/// Longest tag read for its id, as the C++ cover search reads it.
const MAX_TAG_BYTES: u64 = 512;
/// Longest id kept.
const MAX_ID_BYTES: usize = 256;
/// `should_abort` is polled once per this many bytes read.
const ABORT_CHECK_BYTES: u64 = 64 * 1024;
const BUFFER_BYTES: usize = 4096;

/// Where the binaries of a book start, in bytes of the raw file.
#[derive(Debug, Default)]
pub(crate) struct BinaryIndex {
    /// The hash of each id ([`fnv1a64`]) and where its content starts: 16 bytes a binary, whatever
    /// the length of its id.
    entries: Vec<(u64, u64)>,
}

/// The book as raw bytes: the file, or the entry of the archive.
fn open_raw(path: &Path, entry: Option<&str>, zip: ZipLimits) -> io::Result<Box<dyn Read>> {
    let Some(name) = entry else { return Ok(Box::new(File::open(path)?)) };
    let archive = ZipArchive::open_with(path, zip)?;
    let entry = archive.find(name)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    Ok(Box::new(archive.read(&entry)?))
}

fn aborted() -> io::Error {
    io::Error::from(io::ErrorKind::Interrupted)
}

/// The value of the attribute `id` of a tag's text (after its name), if any.
fn id_attribute(tag: &[u8]) -> Option<&[u8]> {
    let mut rest = tag;
    loop {
        rest = rest.trim_ascii_start();
        let name_end = rest.iter().position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'=' | b'>' | b'/'))?;
        if name_end == 0 {
            return None;
        }
        let name = &rest[..name_end];
        rest = rest[name_end..].trim_ascii_start();
        rest = rest.strip_prefix(b"=")?.trim_ascii_start();
        let quote = *rest.first()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let value_end = rest[1..].iter().position(|byte| *byte == quote)?;
        let value = &rest[1..1 + value_end];
        if name == b"id" {
            return Some(value);
        }
        rest = &rest[value_end + 2..];
    }
}

fn decode_id(raw: &[u8], encoding: Encoding) -> String {
    if encoding == Encoding::Utf8 || raw.is_ascii() {
        return String::from_utf8_lossy(raw).into_owned();
    }
    raw.iter()
        .filter_map(|&byte| if byte < 0x80 { Some(char::from(byte)) } else { encoding.decode_high(byte) })
        .collect()
}

impl BinaryIndex {
    /// Reads the whole book once. Fails when the book cannot be read or `should_abort` asks to
    /// stop.
    pub fn build(
        path: &Path,
        entry: Option<&str>,
        zip: ZipLimits,
        encoding: Encoding,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> io::Result<Self> {
        let mut input = BufReader::with_capacity(BUFFER_BYTES, open_raw(path, entry, zip)?);
        let mut index = Self::default();
        let (mut position, mut checked) = (0u64, 0u64);
        let mut tag = Vec::new();
        loop {
            if position - checked >= ABORT_CHECK_BYTES {
                checked = position;
                if should_abort() {
                    return Err(aborted());
                }
            }
            // To the next tag, without buffering what lies between.
            let chunk = input.fill_buf()?;
            if chunk.is_empty() {
                return Ok(index);
            }
            let Some(at) = chunk.iter().position(|byte| *byte == b'<') else {
                let length = chunk.len();
                input.consume(length);
                position += length as u64;
                continue;
            };
            input.consume(at + 1);
            position += at as u64 + 1;
            tag.clear();
            let read = (&mut input).take(MAX_TAG_BYTES).read_until(b'>', &mut tag)?;
            position += read as u64;
            if tag.last() != Some(&b'>') {
                continue;
            }
            let name_end = tag.iter().position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'>' | b'/'));
            let name = &tag[..name_end.unwrap_or(tag.len())];
            if crate::epub::local_name(name) != b"binary" {
                continue;
            }
            if let Some(id) = id_attribute(&tag[name.len()..])
                && !id.is_empty()
                && id.len() <= MAX_ID_BYTES
                && index.entries.len() < MAX_BINARIES
            {
                // References in the id are expanded, as they are in the picture's `href`.
                let id = decode_id(id, encoding);
                let id = crate::html::attribute_text(id.as_bytes(), MAX_ID_BYTES * 4);
                index.entries.push((fnv1a64(&id), position));
            }
        }
    }

    /// Where the content of the binary `id` starts; the last of equal ids, as in C++.
    pub fn offset(&self, id: &str) -> Option<u64> {
        let hash = fnv1a64(id.as_bytes());
        self.entries.iter().rev().find(|(known, _)| *known == hash).map(|(_, offset)| *offset)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The book read for its binaries. The entry of an archive cannot be sought in: it stays open
/// between pictures, so pictures in the order of their binaries inflate it once in all.
#[derive(Default)]
pub(crate) struct BinaryReader {
    /// The open entry and the bytes of it read so far.
    entry: Option<(Box<dyn Read>, u64)>,
}

/// Reads from the entry, counting the bytes.
struct Counted<'a> {
    input: &'a mut Box<dyn Read>,
    position: &'a mut u64,
}

impl Read for Counted<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(out)?;
        *self.position += count as u64;
        Ok(count)
    }
}

impl BinaryReader {
    /// Decodes the binary whose content starts at `offset` of the book into the file `target`.
    #[cfg(test)]
    pub fn extract_to_file(
        &mut self,
        path: &Path,
        entry: Option<&str>,
        zip: ZipLimits,
        offset: u64,
        target: &Path,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<(), Failure> {
        use std::io::Write as _;
        let mut output = io::BufWriter::new(File::create(target).map_err(|_| Failure::Transient)?);
        self.extract(path, entry, zip, offset, &mut |piece| output.write_all(piece), should_abort)?;
        output.flush().map_err(|_| Failure::Transient)
    }

    /// Decodes the binary whose content starts at `offset` of the book into `output`.
    pub fn extract(
        &mut self,
        path: &Path,
        entry: Option<&str>,
        zip: ZipLimits,
        offset: u64,
        output: &mut dyn FnMut(&[u8]) -> io::Result<()>,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<(), Failure> {
        let result = self.extract_inner(path, entry, zip, offset, output, should_abort);
        if result.is_err() {
            // After a failure the position is not to be trusted.
            self.entry = None;
        }
        result
    }

    fn extract_inner(
        &mut self,
        path: &Path,
        entry: Option<&str>,
        zip: ZipLimits,
        offset: u64,
        output: &mut dyn FnMut(&[u8]) -> io::Result<()>,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<(), Failure> {
        let transient = |_| Failure::Transient;
        let mut file;
        let mut counted;
        let raw: &mut dyn Read = match entry {
            None => {
                file = File::open(path).map_err(transient)?;
                file.seek(SeekFrom::Start(offset)).map_err(transient)?;
                &mut file
            }
            Some(_) => {
                if self.entry.as_ref().is_none_or(|(_, position)| *position > offset) {
                    self.entry = Some((open_raw(path, entry, zip).map_err(transient)?, 0));
                }
                let Some((input, position)) = self.entry.as_mut() else { return Err(Failure::Transient) };
                let mut buffer = vec![0; BUFFER_BYTES];
                let mut checked = *position;
                while *position < offset {
                    if *position - checked >= ABORT_CHECK_BYTES {
                        checked = *position;
                        if should_abort() {
                            return Err(Failure::Transient);
                        }
                    }
                    let wanted = (offset - *position).min(BUFFER_BYTES as u64) as usize;
                    match input.read(&mut buffer[..wanted]) {
                        Ok(0) => return Err(Failure::Permanent),
                        Ok(count) => *position += count as u64,
                        Err(error) if error.kind() == io::ErrorKind::InvalidData => return Err(Failure::Permanent),
                        Err(_) => return Err(Failure::Transient),
                    }
                }
                counted = Counted { input, position };
                &mut counted
            }
        };
        let mut decoder = Base64::default();
        let mut decoded = Vec::new();
        let mut buffer = vec![0; BUFFER_BYTES];
        let mut total = 0u64;
        loop {
            if should_abort() {
                return Err(Failure::Transient);
            }
            let count = match raw.read(&mut buffer) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::InvalidData => return Err(Failure::Permanent),
                Err(_) => return Err(Failure::Transient),
            };
            // The content ends at the next tag; a file that ends first is cut off.
            if count == 0 {
                return Err(Failure::Permanent);
            }
            let end = buffer[..count].iter().position(|byte| *byte == b'<');
            decoded.clear();
            decoder.feed(&buffer[..end.unwrap_or(count)], &mut decoded);
            total += decoded.len() as u64;
            if decoder.failed || total > MAX_IMAGE_FILE_BYTES {
                return Err(Failure::Permanent);
            }
            output(&decoded).map_err(transient)?;
            if end.is_some() {
                if !decoder.finish() || total == 0 {
                    return Err(Failure::Permanent);
                }
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_read_from_tags() {
        assert_eq!(id_attribute(br#" content-type="image/png" id="a.png">"#), Some(&b"a.png"[..]));
        assert_eq!(id_attribute(b" id = 'b' >"), Some(&b"b"[..]));
        assert_eq!(id_attribute(br#" xid="c" id="d">"#), Some(&b"d"[..]));
        assert_eq!(id_attribute(br#" xid="c">"#), None);
        assert_eq!(id_attribute(br#" id=c>"#), None);
    }

    #[test]
    fn the_index_notes_where_binaries_start() {
        let dir = std::env::temp_dir().join(format!("paperust-fb2-binary-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("book.fb2");
        let book = "<?xml version=\"1.0\" encoding=\"windows-1251\"?><FictionBook><body><p>a &lt; b</p></body>\
                    <binary id=\"one\">QUJD</binary><fb:binary content-type=\"x\" id=\"\u{442}\">REVG</fb:binary>\
                    <binary id=\"o&#110;e\">R0hJ\n</binary></FictionBook>";
        let raw: Vec<u8> = book.chars().map(|ch| if ch == '\u{442}' { 0xF2 } else { ch as u8 }).collect();
        std::fs::write(&path, &raw).unwrap();
        let index = BinaryIndex::build(&path, None, ZipLimits::DEFAULT, Encoding::Windows1251, &mut || false).unwrap();
        assert_eq!(index.len(), 3);
        // Of equal ids, the last counts.
        assert!(index.offset("т") < index.offset("one"));
        let decode = |id: &str| {
            let target = dir.join("out");
            BinaryReader::default()
                .extract_to_file(&path, None, ZipLimits::DEFAULT, index.offset(id).unwrap(), &target, &mut || false)
                .ok()?;
            std::fs::read(&target).ok()
        };
        assert_eq!(decode("one").as_deref(), Some(&b"GHI"[..]));
        assert_eq!(decode("т").as_deref(), Some(&b"DEF"[..]));
        assert_eq!(index.offset("none"), None);

        // The same from an archive.
        let zipped = dir.join("book.fb2.zip");
        std::fs::write(&zipped, crate::zip::tests::build_zip(&[("b.fb2", &raw, true)])).unwrap();
        let index =
            BinaryIndex::build(&zipped, Some("b.fb2"), ZipLimits::DEFAULT, Encoding::Windows1251, &mut || false)
                .unwrap();
        // One open entry serves pictures in order, and one before the last after it.
        let mut reader = BinaryReader::default();
        let target = dir.join("out-zip");
        for (id, content) in [("т", b"DEF"), ("one", b"GHI"), ("т", b"DEF")] {
            reader
                .extract_to_file(
                    &zipped,
                    Some("b.fb2"),
                    ZipLimits::DEFAULT,
                    index.offset(id).unwrap(),
                    &target,
                    &mut || false,
                )
                .ok()
                .unwrap();
            assert_eq!(std::fs::read(&target).unwrap(), content);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
