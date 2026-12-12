//! Reading files from zip archives.
//!
//! Supports what book archives use: stored and deflated entries, without zip64, encryption or
//! multi-disk archives. An entry is decompressed as a stream, so its size does not matter;
//! the working memory is one inflate window of 32 KiB plus small buffers.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

const END_OF_CENTRAL_DIRECTORY: u32 = 0x0605_4b50;
const CENTRAL_FILE_HEADER: u32 = 0x0201_4b50;
const LOCAL_FILE_HEADER: u32 = 0x0403_4b50;
/// Fixed part of the end record; a comment of up to 64 KiB may follow it.
const END_RECORD_SIZE: usize = 22;
const MAX_COMMENT_SIZE: usize = 0xFFFF;
/// Limits that keep a damaged or hostile archive from using much memory.
const MAX_ENTRIES: usize = 10_000;
const MAX_DIRECTORY_SIZE: u64 = 4 * 1024 * 1024;
const INPUT_CHUNK: usize = 4096;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;

/// CRC-32 (IEEE, reflected polynomial 0xEDB88320) lookup table, built at compile time.
const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

/// Continues a CRC-32 over `data`; `crc` is the running value before the final inversion.
fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for byte in data {
        crc = CRC_TABLE[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

/// A file inside an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// Name as stored; UTF-8, or the bytes read as Latin-1 when they are not valid UTF-8.
    pub name: String,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    /// CRC-32 of the uncompressed content, from the central directory.
    pub crc32: u32,
    method: u16,
    header_offset: u64,
}

/// The directory of a zip archive.
pub struct ZipArchive {
    path: PathBuf,
    entries: Vec<ZipEntry>,
}

impl ZipArchive {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        if size < END_RECORD_SIZE as u64 {
            return Err(invalid("not a zip archive"));
        }

        // The end record is at the very end, before an optional comment.
        let tail_size = (END_RECORD_SIZE + MAX_COMMENT_SIZE).min(size as usize);
        let mut tail = vec![0; tail_size];
        file.seek(SeekFrom::Start(size - tail_size as u64))?;
        file.read_exact(&mut tail)?;
        let end = (0..=tail.len().saturating_sub(END_RECORD_SIZE))
            .rev()
            .find(|offset| u32_at(&tail, *offset) == END_OF_CENTRAL_DIRECTORY)
            .ok_or_else(|| invalid("not a zip archive"))?;
        let record = &tail[end..];
        let entry_count = usize::from(u16_at(record, 10));
        let directory_size = u64::from(u32_at(record, 12));
        let directory_offset = u64::from(u32_at(record, 16));
        if entry_count == 0xFFFF || directory_offset == 0xFFFF_FFFF {
            return Err(invalid("zip64 archives are not supported"));
        }
        if entry_count > MAX_ENTRIES || directory_size > MAX_DIRECTORY_SIZE || directory_offset + directory_size > size
        {
            return Err(invalid("the zip directory is too large or damaged"));
        }

        let mut directory = vec![0; directory_size as usize];
        file.seek(SeekFrom::Start(directory_offset))?;
        file.read_exact(&mut directory)?;
        let mut entries = Vec::with_capacity(entry_count);
        let mut offset = 0;
        for _ in 0..entry_count {
            let header = directory.get(offset..offset + 46).ok_or_else(|| invalid("the zip directory is truncated"))?;
            if u32_at(header, 0) != CENTRAL_FILE_HEADER {
                return Err(invalid("the zip directory is damaged"));
            }
            let flags = u16_at(header, 8);
            let name_len = usize::from(u16_at(header, 28));
            let skip = usize::from(u16_at(header, 30)) + usize::from(u16_at(header, 32));
            let name_bytes = directory
                .get(offset + 46..offset + 46 + name_len)
                .ok_or_else(|| invalid("the zip directory is truncated"))?;
            let name = match std::str::from_utf8(name_bytes) {
                Ok(name) => name.to_string(),
                Err(_) => name_bytes.iter().map(|byte| char::from(*byte)).collect(),
            };
            // Bit 0 marks an encrypted entry; it stays listed but cannot be read.
            let method = if flags & 1 != 0 { u16::MAX } else { u16_at(header, 10) };
            entries.push(ZipEntry {
                name,
                compressed_size: u64::from(u32_at(header, 20)),
                uncompressed_size: u64::from(u32_at(header, 24)),
                crc32: u32_at(header, 16),
                method,
                header_offset: u64::from(u32_at(header, 42)),
            });
            offset += 46 + name_len + skip;
        }
        Ok(Self { path: path.to_path_buf(), entries })
    }

    pub fn entries(&self) -> &[ZipEntry] {
        &self.entries
    }

    /// Opens an entry for sequential reading of its uncompressed content.
    pub fn read(&self, entry: &ZipEntry) -> io::Result<ZipEntryReader> {
        let inflate_state = match entry.method {
            METHOD_STORED => None,
            METHOD_DEFLATED => Some(InflateState::new_boxed(DataFormat::Raw)),
            _ => return Err(invalid("unsupported zip compression or encryption")),
        };
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(entry.header_offset))?;
        let mut header = [0; 30];
        file.read_exact(&mut header)?;
        if u32_at(&header, 0) != LOCAL_FILE_HEADER {
            return Err(invalid("the zip entry header is damaged"));
        }
        // The local header repeats the name and has its own extra field.
        let skip = i64::from(u16_at(&header, 26)) + i64::from(u16_at(&header, 28));
        file.seek(SeekFrom::Current(skip))?;
        Ok(ZipEntryReader {
            file,
            compressed_left: entry.compressed_size,
            uncompressed_left: entry.uncompressed_size,
            inflate_state,
            input: vec![0; INPUT_CHUNK],
            input_pos: 0,
            input_len: 0,
            crc: 0xFFFF_FFFF,
            expected_crc: entry.crc32,
            verified: false,
        })
    }
}

/// Sequential reader of one archive entry.
///
/// The CRC-32 of the content is checked when the last byte has been produced; a reader dropped
/// before that is not checked.
pub struct ZipEntryReader {
    file: File,
    compressed_left: u64,
    uncompressed_left: u64,
    inflate_state: Option<Box<InflateState>>,
    input: Vec<u8>,
    input_pos: usize,
    input_len: usize,
    /// Running CRC-32 of the output so far, before the final inversion.
    crc: u32,
    expected_crc: u32,
    verified: bool,
}

impl ZipEntryReader {
    /// Adds `count` produced bytes to the checksum and, once the entry is complete, compares it.
    /// A mismatch fails this call and every later one, so the damage cannot be read past.
    fn finish_read(&mut self, out: &[u8], count: usize) -> io::Result<usize> {
        self.crc = crc32_update(self.crc, &out[..count]);
        if self.uncompressed_left > 0 || self.verified {
            return Ok(count);
        }
        if !self.crc != self.expected_crc {
            return Err(invalid("the zip entry checksum does not match"));
        }
        self.verified = true;
        Ok(count)
    }

    fn fill_input(&mut self) -> io::Result<()> {
        let want = (self.input.len() as u64).min(self.compressed_left) as usize;
        let count = self.file.read(&mut self.input[..want])?;
        if count == 0 && want > 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the zip entry is truncated"));
        }
        self.compressed_left -= count as u64;
        self.input_pos = 0;
        self.input_len = count;
        Ok(())
    }
}

impl Read for ZipEntryReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        // The directory states the uncompressed size; never produce more than that.
        let limit = (out.len() as u64).min(self.uncompressed_left) as usize;
        let out = &mut out[..limit];
        if out.is_empty() {
            // At the end this still checks the sum: an empty entry produces no byte at all.
            return if self.uncompressed_left == 0 { self.finish_read(out, 0) } else { Ok(0) };
        }
        loop {
            if self.input_pos == self.input_len && self.compressed_left > 0 {
                self.fill_input()?;
            }
            let input = &self.input[self.input_pos..self.input_len];
            let Some(state) = self.inflate_state.as_mut() else {
                // Stored entry: copy.
                let count = input.len().min(out.len());
                if count == 0 {
                    // The stored data ended before the stated size: the directory is damaged.
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the zip entry is truncated"));
                }
                out[..count].copy_from_slice(&input[..count]);
                self.input_pos += count;
                self.uncompressed_left -= count as u64;
                return self.finish_read(out, count);
            };
            let result = inflate(state, input, out, MZFlush::None);
            self.input_pos += result.bytes_consumed;
            self.uncompressed_left -= result.bytes_written as u64;
            match result.status {
                Ok(MZStatus::StreamEnd) => {
                    self.uncompressed_left = 0;
                    return self.finish_read(out, result.bytes_written);
                }
                Ok(_) if result.bytes_written > 0 => return self.finish_read(out, result.bytes_written),
                // No output yet: more input is needed, if there is any.
                Ok(_) if self.input_pos == self.input_len && self.compressed_left > 0 => continue,
                Ok(_) if result.bytes_consumed > 0 => continue,
                _ => return Err(invalid("the zip entry data is damaged")),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds an archive in memory: `(name, content, deflate)` per entry.
    pub(crate) fn build_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut directory = Vec::new();
        for (name, content, deflate) in entries {
            let data = if *deflate { miniz_oxide::deflate::compress_to_vec(content, 6) } else { content.to_vec() };
            let method: u16 = if *deflate { METHOD_DEFLATED } else { METHOD_STORED };
            let offset = out.len() as u32;
            let crc = !crc32_update(0xFFFF_FFFF, content);
            let common = |out: &mut Vec<u8>| {
                out.extend(20u16.to_le_bytes()); // version needed
                out.extend(0x0800u16.to_le_bytes()); // flags: UTF-8 names
                out.extend(method.to_le_bytes());
                out.extend([0; 4]); // time and date
                out.extend(crc.to_le_bytes());
                out.extend((data.len() as u32).to_le_bytes());
                out.extend((content.len() as u32).to_le_bytes());
                out.extend((name.len() as u16).to_le_bytes());
            };
            out.extend(LOCAL_FILE_HEADER.to_le_bytes());
            common(&mut out);
            out.extend(4u16.to_le_bytes()); // extra field length
            out.extend(name.as_bytes());
            out.extend([0xAA; 4]);
            out.extend(&data);

            directory.extend(CENTRAL_FILE_HEADER.to_le_bytes());
            directory.extend(20u16.to_le_bytes()); // version made by
            common(&mut directory);
            directory.extend([0; 12]); // extra, comment, disk, attributes
            directory.extend(offset.to_le_bytes());
            directory.extend(name.as_bytes());
        }
        let directory_offset = out.len() as u32;
        out.extend(&directory);
        out.extend(END_OF_CENTRAL_DIRECTORY.to_le_bytes());
        out.extend([0; 4]);
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((directory.len() as u32).to_le_bytes());
        out.extend(directory_offset.to_le_bytes());
        out.extend(7u16.to_le_bytes());
        out.extend(b"comment");
        out
    }

    fn temp_zip(name: &str, bytes: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("paperust-zip-{}-{name}.zip", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn reads_stored_and_deflated_entries() {
        let big: Vec<u8> = (0..200_000u32).flat_map(|i| (i % 251).to_le_bytes()).collect();
        let zip = build_zip(&[("a.txt", b"hello", false), ("папка/книга.fb2", &big, true), ("empty", b"", true)]);
        let path = temp_zip("read", &zip);
        let archive = ZipArchive::open(&path).unwrap();
        let names: Vec<&str> = archive.entries().iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["a.txt", "папка/книга.fb2", "empty"]);

        let read = |index: usize| {
            let mut content = Vec::new();
            archive.read(&archive.entries()[index]).unwrap().read_to_end(&mut content).unwrap();
            content
        };
        assert_eq!(read(0), b"hello");
        assert!(read(1) == big, "the deflated entry round-trips");
        assert_eq!(read(2), b"");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn reads_in_small_pieces() {
        let text = "строка текста\n".repeat(5000);
        let path = temp_zip("pieces", &build_zip(&[("t.txt", text.as_bytes(), true)]));
        let archive = ZipArchive::open(&path).unwrap();
        let mut reader = archive.read(&archive.entries()[0]).unwrap();
        let mut content = Vec::new();
        let mut piece = [0u8; 7];
        loop {
            let count = reader.read(&mut piece).unwrap();
            if count == 0 {
                break;
            }
            content.extend_from_slice(&piece[..count]);
        }
        assert!(content == text.as_bytes());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn rejects_files_too_short_for_an_archive() {
        for (index, length) in [0usize, 1, 3, 4, 21].into_iter().enumerate() {
            let path = temp_zip(&format!("short-{index}"), &vec![b'P'; length]);
            assert!(ZipArchive::open(&path).is_err(), "{length} bytes");
            std::fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn rejects_damaged_archives() {
        let path = temp_zip("garbage", b"this is not a zip archive at all, just some text");
        assert!(ZipArchive::open(&path).is_err());
        std::fs::remove_file(&path).unwrap();

        // Corrupt the compressed data of a valid archive.
        let text = "строка текста\n".repeat(500);
        let mut zip = build_zip(&[("t.txt", text.as_bytes(), true)]);
        for byte in &mut zip[60..90] {
            *byte ^= 0x55;
        }
        let path = temp_zip("corrupt", &zip);
        let archive = ZipArchive::open(&path).unwrap();
        let mut content = Vec::new();
        let result = archive.read(&archive.entries()[0]).unwrap().read_to_end(&mut content);
        assert!(result.is_err() || content != text.as_bytes(), "damaged data must not pass as the original");
        assert!(content.len() <= text.len(), "never more output than the directory states");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(!crc32_update(0xFFFF_FFFF, b"123456789"), 0xCBF4_3926);
        assert_eq!(!crc32_update(0xFFFF_FFFF, b""), 0);
    }

    /// Reads entry 0 in pieces of `piece` bytes; returns the content and the result of the
    /// first read call that failed.
    fn read_entry(zip: &[u8], name: &str, piece: usize) -> (Vec<u8>, io::Result<()>) {
        let path = temp_zip(name, zip);
        let archive = ZipArchive::open(&path).unwrap();
        let mut reader = archive.read(&archive.entries()[0]).unwrap();
        let mut content = Vec::new();
        let mut buffer = vec![0u8; piece];
        let result = loop {
            match reader.read(&mut buffer) {
                Ok(0) => break Ok(()),
                Ok(count) => content.extend_from_slice(&buffer[..count]),
                Err(error) => break Err(error),
            }
        };
        std::fs::remove_file(&path).unwrap();
        (content, result)
    }

    /// Offset of the central directory CRC field of the first entry.
    fn directory_crc_field(zip: &[u8]) -> usize {
        zip.windows(4).position(|window| window == CENTRAL_FILE_HEADER.to_le_bytes()).unwrap() + 16
    }

    #[test]
    fn intact_entries_pass_the_checksum() {
        let text = "строка текста\n".repeat(3000);
        for deflate in [false, true] {
            for piece in [1, 7, 4096, 1 << 20] {
                let zip = build_zip(&[("t.txt", text.as_bytes(), deflate)]);
                let (content, result) = read_entry(&zip, &format!("intact-{deflate}-{piece}"), piece);
                assert!(result.is_ok(), "deflate {deflate}, piece {piece}: {result:?}");
                assert!(content == text.as_bytes());
            }
        }
    }

    #[test]
    fn changed_data_fails_the_checksum() {
        let text = "строка текста\n".repeat(3000);
        for deflate in [false, true] {
            let mut zip = build_zip(&[("t.txt", text.as_bytes(), deflate)]);
            // Stored data starts after the 30-byte local header, the name and 4 extra bytes.
            let data = 30 + "t.txt".len() + 4;
            if deflate {
                // Flip one bit of a literal-heavy region; the stream may still decode.
                zip[data + 40] ^= 0x01;
            } else {
                zip[data + 100] ^= 0x01;
            }
            let (_, result) = read_entry(&zip, &format!("changed-{deflate}"), 4096);
            let error = result.expect_err("damaged data must not read as intact");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "deflate {deflate}");
        }
    }

    #[test]
    fn changed_crc_field_fails_the_checksum() {
        for (deflate, content) in [(false, b"hello".as_slice()), (true, b"hello hello hello".as_slice()), (false, b"")]
        {
            let mut zip = build_zip(&[("t.txt", content, deflate)]);
            let field = directory_crc_field(&zip);
            zip[field] ^= 0x80;
            let (_, result) = read_entry(&zip, &format!("field-{deflate}-{}", content.len()), 3);
            let error = result.expect_err("a wrong directory sum must be reported");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn a_stored_entry_shorter_than_stated_fails() {
        let text = "строка текста\n".repeat(300);
        let mut zip = build_zip(&[("t.txt", text.as_bytes(), false)]);
        // The directory's compressed size says 100 bytes; the content size stays as it is.
        let field = directory_crc_field(&zip) + 4;
        zip[field..field + 4].copy_from_slice(&100u32.to_le_bytes());
        let (content, result) = read_entry(&zip, "short-stored", 4096);
        assert!(result.is_err(), "a cut stored entry must not end like a whole one");
        assert!(content.len() <= 100);
    }

    #[test]
    fn a_failed_checksum_keeps_failing() {
        let mut zip = build_zip(&[("t.txt", b"hello", false)]);
        let field = directory_crc_field(&zip);
        zip[field] ^= 1;
        let path = temp_zip("keeps-failing", &zip);
        let archive = ZipArchive::open(&path).unwrap();
        let mut reader = archive.read(&archive.entries()[0]).unwrap();
        let mut buffer = [0u8; 16];
        assert!(reader.read(&mut buffer).is_err());
        assert!(reader.read(&mut buffer).is_err(), "the next call must not report a clean end");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_reader_stopped_early_is_not_checked() {
        let text = "строка текста\n".repeat(500);
        let mut zip = build_zip(&[("t.txt", text.as_bytes(), true)]);
        let field = directory_crc_field(&zip);
        zip[field] ^= 1;
        let path = temp_zip("early", &zip);
        let archive = ZipArchive::open(&path).unwrap();
        let mut buffer = [0u8; 100];
        let count = archive.read(&archive.entries()[0]).unwrap().read(&mut buffer).unwrap();
        assert_eq!(&buffer[..count], &text.as_bytes()[..count]);
        std::fs::remove_file(&path).unwrap();
    }
}
