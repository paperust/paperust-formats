//! Reading files from zip archives.
//!
//! Supports what book archives use: stored and deflated entries, without zip64, encryption or
//! multi-disk archives. Opening an archive reads its central directory once, through a small
//! buffer, into a compact index: 8 bytes an entry, the hash of its name and where its record
//! is. A name is looked up by its hash and checked against the record, read again from the
//! directory; the records give the sizes and where the data is. Only the index stays in memory:
//! the file is opened again for each lookup and each entry read. An entry is decompressed as a
//! stream, so its size does not matter; the working memory is one inflate window of 32 KiB plus
//! small buffers. How many entries an archive may have is the caller's ([`ZipLimits`]).

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

const END_OF_CENTRAL_DIRECTORY: u32 = 0x0605_4b50;
const CENTRAL_FILE_HEADER: u32 = 0x0201_4b50;
const LOCAL_FILE_HEADER: u32 = 0x0403_4b50;
/// Fixed part of the end record; a comment of up to 64 KiB may follow it.
const END_RECORD_SIZE: usize = 22;
const MAX_COMMENT_SIZE: usize = 0xFFFF;
/// Fixed part of a record of the central directory; the name, an extra field and a comment
/// follow it.
const RECORD_SIZE: usize = 46;
/// The pieces in which the end of the file is searched for the end record, the directory is
/// read, and a record is read for a lookup (most names are shorter than its rest).
const TAIL_CHUNK: usize = 1024;
const DIRECTORY_CHUNK: usize = 2048;
const RECORD_CHUNK: usize = 256;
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

/// The error of a central directory that is not what its end record or the index says.
const DAMAGED: &str = "the zip directory is damaged";
/// The longest name an archive may have: names of books are far shorter, and a lookup reads a
/// record with its name at once, so the buffer of the directory stays within a few KiB.
const MAX_NAME_BYTES: usize = 1024;
/// The most records of names with one hash that a lookup reads. Real names collide by chance,
/// one pair in a few million; an archive made to collide would make every lookup read them all.
const MAX_SAME_HASH: usize = 4;

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

/// How large an archive may be. An archive beyond them does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipLimits {
    /// Entries of the directory; the index takes 8 bytes each, at once.
    pub max_entries: usize,
    /// Bytes of the central directory, which opening reads whole (but not into memory): it
    /// bounds the time to open an archive.
    pub max_directory_bytes: u64,
}

impl ZipLimits {
    /// 10,000 entries, an index of 80 KB, and a directory of 4 MiB: enough for any book.
    pub const DEFAULT: Self = Self { max_entries: 10_000, max_directory_bytes: 4 * 1024 * 1024 };
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// FNV-1a over the bytes of a name, 32 bits: the index has a few thousand names, and a lookup
/// checks the name of every entry with its hash, so a collision costs a read, never a wrong
/// entry.
fn name_hash(name: &[u8]) -> u32 {
    finish(name.iter().fold(0x811c_9dc5, |hash, byte| hash_step(hash, *byte)))
}

/// The hash as the index keeps it; the tests can make every name collide.
fn finish(hash: u32) -> u32 {
    #[cfg(test)]
    return hash & HASH_MASK.with(std::cell::Cell::get);
    #[cfg(not(test))]
    hash
}

fn hash_step(hash: u32, byte: u8) -> u32 {
    (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
}

/// The hash of a name as stored, as [`decode_name`] gives it, without making the string: a byte
/// of a Latin-1 name from 0x80 on is two bytes of UTF-8.
fn stored_name_hash(raw: &[u8]) -> u32 {
    if std::str::from_utf8(raw).is_ok() {
        return name_hash(raw);
    }
    finish(raw.iter().fold(0x811c_9dc5, |hash, byte| match *byte {
        ascii @ ..0x80 => hash_step(hash, ascii),
        high => hash_step(hash_step(hash, 0xC0 | high >> 6), 0x80 | (high & 0x3F)),
    }))
}

/// A stored name: UTF-8, or the bytes read as Latin-1 when they are not valid UTF-8.
fn decode_name(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(name) => name.to_string(),
        Err(_) => raw.iter().map(|byte| char::from(*byte)).collect(),
    }
}

/// Reads `buffer.len()` bytes at `offset` of the file.
fn read_at(mut file: &File, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
    #[cfg(test)]
    READS.with(|reads| reads.set(reads.get() + 1));
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buffer)
}

/// A region of a file read through a buffer.
struct Window {
    file: File,
    buffer: Vec<u8>,
    /// What a refill reads at least.
    chunk: usize,
    /// The offset in the file of the buffer's first byte, and the bytes it holds.
    start: u64,
    filled: usize,
    /// The end of the region: nothing past it is read.
    end: u64,
}

impl Window {
    fn new(file: File, chunk: usize, end: u64) -> Self {
        Self { file, buffer: Vec::new(), chunk, start: 0, filled: 0, end }
    }

    /// The `count` bytes at `offset`; an error if they go past the end of the region.
    #[inline(never)]
    fn get(&mut self, offset: u64, count: usize) -> io::Result<&[u8]> {
        let wanted_end = offset.checked_add(count as u64).filter(|end| *end <= self.end);
        let Some(wanted_end) = wanted_end else { return Err(invalid(DAMAGED)) };
        if offset < self.start || wanted_end > self.start + self.filled as u64 {
            let size = (count.max(self.chunk) as u64).min(self.end - offset) as usize;
            if self.buffer.len() < size {
                self.buffer.resize(size, 0);
            }
            read_at(&self.file, offset, &mut self.buffer[..size])?;
            (self.start, self.filled) = (offset, size);
        }
        let from = (offset - self.start) as usize;
        Ok(&self.buffer[from..from + count])
    }
}

/// Where the end record of a file of `size` bytes starts: the last place, at most a comment's
/// length before the end, that holds its signature. The end is searched backwards in pieces.
fn find_end_record(file: &File, size: u64) -> io::Result<u64> {
    let lowest = size - (END_RECORD_SIZE + MAX_COMMENT_SIZE).min(size as usize) as u64;
    // The signature at the last place the record can start at ends here.
    let mut piece_end = size - END_RECORD_SIZE as u64 + 4;
    let mut buffer = vec![0; TAIL_CHUNK];
    loop {
        let piece_start = piece_end.saturating_sub(TAIL_CHUNK as u64).max(lowest);
        let piece = &mut buffer[..(piece_end - piece_start) as usize];
        read_at(file, piece_start, piece)?;
        if let Some(at) = (0..=piece.len() - 4).rev().find(|at| u32_at(piece, *at) == END_OF_CENTRAL_DIRECTORY) {
            return Ok(piece_start + at as u64);
        }
        if piece_start == lowest {
            return Err(invalid("not a zip archive"));
        }
        // The next piece overlaps this one by three bytes, a signature that straddles both.
        piece_end = piece_start + 3;
    }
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

/// An entry of the index: the hash of its name and where its record starts in the directory.
#[derive(Debug, Clone, Copy)]
struct Slot {
    hash: u32,
    record: u32,
}

#[cfg(test)]
thread_local! {
    /// Archives opened by this thread, for the tests that check how often a source opens one.
    pub(crate) static OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Reads of the file by this thread's archives.
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The bits of a name's hash the index keeps; fewer make names collide.
    static HASH_MASK: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
}

/// An open zip archive: its path and the index of its directory.
///
/// No file stays open: each lookup and each entry read opens the file, so that entries can be
/// read side by side and an archive kept for a book holds no file of the card.
pub struct ZipArchive {
    path: PathBuf,
    /// The size and the time of the file when it was opened.
    size: u64,
    modified: Option<SystemTime>,
    directory_offset: u64,
    directory_size: u64,
    /// One slot an entry, in the order of the directory.
    slots: Box<[Slot]>,
}

impl ZipArchive {
    /// Opens the archive at `path` within [`ZipLimits::DEFAULT`].
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_with(path, ZipLimits::DEFAULT)
    }

    /// Opens the archive at `path`, refusing one beyond `limits`.
    pub fn open_with(path: &Path, limits: ZipLimits) -> io::Result<Self> {
        #[cfg(test)]
        OPENED.with(|opened| opened.set(opened.get() + 1));
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        let (size, modified) = (metadata.len(), metadata.modified().ok());
        if size < END_RECORD_SIZE as u64 {
            return Err(invalid("not a zip archive"));
        }

        // The end record is at the very end, before an optional comment.
        let mut record = [0; END_RECORD_SIZE];
        read_at(&file, find_end_record(&file, size)?, &mut record)?;
        let entry_count = usize::from(u16_at(&record, 10));
        let directory_size = u64::from(u32_at(&record, 12));
        let directory_offset = u64::from(u32_at(&record, 16));
        if entry_count == 0xFFFF || directory_offset == 0xFFFF_FFFF {
            return Err(invalid("zip64 archives are not supported"));
        }
        if entry_count > limits.max_entries
            || directory_size > limits.max_directory_bytes
            || directory_offset + directory_size > size
        {
            return Err(invalid(DAMAGED));
        }

        // Every record takes at least its fixed part: a count beyond that is damage, and is
        // not allocated for.
        let mut slots = Vec::with_capacity(entry_count.min(directory_size as usize / RECORD_SIZE));
        let mut window = Window::new(file, DIRECTORY_CHUNK, directory_offset + directory_size);
        let mut offset = 0;
        for _ in 0..entry_count {
            let header = window.get(directory_offset + offset, RECORD_SIZE)?;
            if u32_at(header, 0) != CENTRAL_FILE_HEADER {
                return Err(invalid(DAMAGED));
            }
            let name_len = usize::from(u16_at(header, 28));
            if name_len > MAX_NAME_BYTES {
                return Err(invalid("a name in the zip archive is too long"));
            }
            let skip = u64::from(u16_at(header, 30)) + u64::from(u16_at(header, 32));
            let name = window.get(directory_offset + offset + RECORD_SIZE as u64, name_len)?;
            // The offset is within the directory, which is at most 4 GiB (a 32-bit size).
            slots.push(Slot { hash: stored_name_hash(name), record: offset as u32 });
            offset += (RECORD_SIZE + name_len) as u64 + skip;
        }
        let slots = slots.into_boxed_slice();
        Ok(Self { path: path.to_path_buf(), size, modified, directory_offset, directory_size, slots })
    }

    /// Whether the file at the archive's path is still the one it was opened from, as far as
    /// its size and its time tell: an archive kept open for long checks before it is used.
    pub fn is_current(&self) -> bool {
        std::fs::metadata(&self.path)
            .is_ok_and(|metadata| metadata.len() == self.size && metadata.modified().ok() == self.modified)
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The entries in the order of the directory, read from it as they are asked for. The
    /// first error ends them.
    pub fn entries(&self) -> Entries<'_> {
        Entries { archive: self, window: None, index: 0 }
    }

    /// The first entry named `name`, if there is one. Reads the records of the entries whose
    /// names have the same hash, mostly that one; a name no hash matches reads nothing.
    pub fn find(&self, name: &str) -> io::Result<Option<ZipEntry>> {
        self.lookups().find(name)
    }

    /// Lookups that share one opening of the file, for many names at once.
    pub fn lookups(&self) -> Lookups<'_> {
        Lookups { archive: self, window: None }
    }

    /// The first entry named `name`, or an error of kind [`io::ErrorKind::NotFound`].
    pub fn entry(&self, name: &str) -> io::Result<ZipEntry> {
        self.find(name)?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file in the archive"))
    }

    /// The directory in `kept`, or through a buffer of `chunk` bytes with the file opened again.
    fn window<'w>(&self, kept: &'w mut Option<Window>, chunk: usize) -> io::Result<&'w mut Window> {
        if let Some(window) = kept {
            return Ok(window);
        }
        let end = self.directory_offset + self.directory_size;
        Ok(kept.insert(Window::new(File::open(&self.path)?, chunk, end)))
    }

    /// The entry of `slot`, from its record, or `None` if its name is longer than `longest`
    /// bytes (as stored), which is not read then. A record that is not where the index has it
    /// means the file changed since it was opened.
    #[inline(never)]
    fn record(&self, window: &mut Window, slot: Slot, longest: usize) -> io::Result<Option<ZipEntry>> {
        let at = self.directory_offset + u64::from(slot.record);
        let header = window.get(at, RECORD_SIZE)?;
        let name_len = usize::from(u16_at(header, 28));
        if u32_at(header, 0) != CENTRAL_FILE_HEADER || name_len > MAX_NAME_BYTES {
            return Err(invalid(DAMAGED));
        }
        if name_len > longest {
            return Ok(None);
        }
        let flags = u16_at(header, 8);
        // Bit 0 marks an encrypted entry; it stays listed but cannot be read.
        let method = if flags & 1 != 0 { u16::MAX } else { u16_at(header, 10) };
        let compressed_size = u64::from(u32_at(header, 20));
        let uncompressed_size = u64::from(u32_at(header, 24));
        let crc32 = u32_at(header, 16);
        let header_offset = u64::from(u32_at(header, 42));
        let name = decode_name(window.get(at + RECORD_SIZE as u64, name_len)?);
        Ok(Some(ZipEntry { name, compressed_size, uncompressed_size, crc32, method, header_offset }))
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

/// Lookups of names in an archive that share one opening of its file
/// ([`ZipArchive::lookups`]).
pub struct Lookups<'a> {
    archive: &'a ZipArchive,
    /// The directory, opened at the first record read.
    window: Option<Window>,
}

impl Lookups<'_> {
    /// As [`ZipArchive::find`]. Reads at most [`MAX_SAME_HASH`] records; more names with the
    /// hash of `name` before it is found make the directory damaged. A record whose stored name
    /// is longer than `name` cannot hold it (a Latin-1 name only grows when decoded), and its
    /// name is not read.
    pub fn find(&mut self, name: &str) -> io::Result<Option<ZipEntry>> {
        let hash = name_hash(name.as_bytes());
        let mut candidates = self.archive.slots.iter().filter(|slot| slot.hash == hash);
        for slot in candidates.by_ref().take(MAX_SAME_HASH) {
            let window = self.archive.window(&mut self.window, RECORD_CHUNK)?;
            if let Some(entry) = self.archive.record(window, *slot, name.len())?
                && entry.name == name
            {
                return Ok(Some(entry));
            }
        }
        match candidates.next() {
            Some(_) => Err(invalid(DAMAGED)),
            None => Ok(None),
        }
    }
}

/// The entries of an archive, read from its directory one after the other
/// ([`ZipArchive::entries`]).
pub struct Entries<'a> {
    archive: &'a ZipArchive,
    /// The directory, opened at the first entry.
    window: Option<Window>,
    index: usize,
}

impl Iterator for Entries<'_> {
    type Item = io::Result<ZipEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let slot = *self.archive.slots.get(self.index)?;
        let window = self.archive.window(&mut self.window, DIRECTORY_CHUNK);
        let entry = window
            .and_then(|window| self.archive.record(window, slot, MAX_NAME_BYTES))
            .and_then(|entry| entry.ok_or_else(|| invalid(DAMAGED)));
        self.index = if entry.is_ok() { self.index + 1 } else { usize::MAX };
        Some(entry)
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

    /// The entry `index` of the directory.
    fn nth(archive: &ZipArchive, index: usize) -> ZipEntry {
        archive.entries().nth(index).unwrap().unwrap()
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
        let names: Vec<String> = archive.entries().map(|entry| entry.unwrap().name).collect();
        assert_eq!(names, ["a.txt", "папка/книга.fb2", "empty"]);

        let read = |index: usize| {
            let mut content = Vec::new();
            archive.read(&nth(&archive, index)).unwrap().read_to_end(&mut content).unwrap();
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
        let mut reader = archive.read(&nth(&archive, 0)).unwrap();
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
        let result = archive.read(&nth(&archive, 0)).unwrap().read_to_end(&mut content);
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
        let mut reader = archive.read(&nth(&archive, 0)).unwrap();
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
        let mut reader = archive.read(&nth(&archive, 0)).unwrap();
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
        let count = archive.read(&nth(&archive, 0)).unwrap().read(&mut buffer).unwrap();
        assert_eq!(&buffer[..count], &text.as_bytes()[..count]);
        std::fs::remove_file(&path).unwrap();
    }

    /// The archive with its comment replaced by `comment`.
    fn with_comment(mut zip: Vec<u8>, comment: &[u8]) -> Vec<u8> {
        zip.truncate(zip.len() - 2 - b"comment".len());
        zip.extend((comment.len() as u16).to_le_bytes());
        zip.extend(comment);
        zip
    }

    #[test]
    fn the_index_finds_every_entry_and_the_first_of_a_name() {
        let names: Vec<String> = (0..3000).map(|index| format!("OEBPS/images/fig{index:04}.png")).collect();
        let mut entries: Vec<(&str, &[u8], bool)> =
            names.iter().map(|name| (name.as_str(), name.as_bytes(), false)).collect();
        entries.push(("OEBPS/images/fig0007.png", b"second", false));
        let path = temp_zip("index", &build_zip(&entries));
        let archive = ZipArchive::open(&path).unwrap();
        assert_eq!(archive.len(), 3001);
        for name in names.iter().step_by(97) {
            let entry = archive.find(name).unwrap().unwrap();
            let mut content = Vec::new();
            archive.read(&entry).unwrap().read_to_end(&mut content).unwrap();
            assert_eq!(content, name.as_bytes());
        }
        let first = archive.find("OEBPS/images/fig0007.png").unwrap().unwrap();
        assert_eq!(first.uncompressed_size, 24, "the first entry of a name, as the directory orders them");
        assert_eq!(archive.find("OEBPS/images/fig3000.png").unwrap(), None);
        assert_eq!(archive.find("").unwrap(), None);
        let listed: Vec<String> = archive.entries().map(|entry| entry.unwrap().name).collect();
        assert_eq!(listed.len(), 3001);
        assert!(listed[..3000] == names[..]);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn names_with_the_same_hash_are_told_apart() {
        // A known pair of 32-bit FNV-1a collisions.
        assert_eq!(name_hash(b"costarring"), name_hash(b"liquid"));
        let path = temp_zip("collision", &build_zip(&[("costarring", b"one", false), ("liquid", b"two", false)]));
        let archive = ZipArchive::open(&path).unwrap();
        assert_eq!(archive.find("liquid").unwrap().unwrap().name, "liquid");
        assert_eq!(archive.find("costarring").unwrap().unwrap().name, "costarring");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn latin1_and_long_names_are_found_by_their_names() {
        // As long as a name may be: four times a piece of a record, and short of 1 KiB.
        let long = "d/".repeat(504) + "book.txt";
        let mut zip = build_zip(&[("cafe.txt", b"cafe", false), (long.as_str(), b"long", false)]);
        // Store the first name as Latin-1, which is not valid UTF-8: "caf\xE9.txt".
        while let Some(index) = zip.windows(8).position(|window| window == b"cafe.txt") {
            zip[index + 3] = 0xE9;
        }
        let path = temp_zip("names", &zip);
        let archive = ZipArchive::open(&path).unwrap();
        let names: Vec<String> = archive.entries().map(|entry| entry.unwrap().name).collect();
        assert_eq!(names[0], "caf\u{e9}.txt");
        assert_eq!(names[1], long);
        assert!(archive.find("caf\u{e9}.txt").unwrap().is_some(), "found by the Latin-1 reading");
        assert!(archive.find(&long).unwrap().is_some(), "a name longer than a piece of a record");
        std::fs::remove_file(&path).unwrap();
        // A longer name refuses the archive.
        let longer = long.clone() + &"x".repeat(MAX_NAME_BYTES + 1 - long.len());
        let path = temp_zip("names-long", &build_zip(&[(longer.as_str(), b"long", false)]));
        assert_eq!(ZipArchive::open(&path).err().map(|error| error.kind()), Some(io::ErrorKind::InvalidData));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn names_made_to_collide_cost_a_bounded_number_of_reads() {
        // Every name has the same hash: as many as an archive made to collide.
        HASH_MASK.with(|mask| mask.set(0));
        let names: Vec<String> = (0..50).map(|index| format!("n{index:02}.txt")).collect();
        let entries: Vec<(&str, &[u8], bool)> = names.iter().map(|name| (name.as_str(), &b"x"[..], false)).collect();
        let path = temp_zip("collide", &build_zip(&entries));
        let archive = ZipArchive::open(&path).unwrap();
        // The first names with a hash are found among the records a lookup reads.
        assert_eq!(archive.find("n00.txt").unwrap().unwrap().name, "n00.txt");
        assert_eq!(archive.find("n03.txt").unwrap().unwrap().name, "n03.txt");
        // A later one makes the directory damaged, after a few reads of the file.
        let reads = READS.with(std::cell::Cell::get);
        assert_eq!(archive.find("n40.txt").unwrap_err().kind(), io::ErrorKind::InvalidData);
        let reads = READS.with(std::cell::Cell::get) - reads;
        assert!(reads <= MAX_SAME_HASH, "{reads} reads");
        // Records with names longer than the one looked up are skipped, and still counted.
        assert_eq!(archive.find("n").unwrap_err().kind(), io::ErrorKind::InvalidData);
        // Listing reads every record, whatever its hash.
        assert_eq!(archive.entries().count(), 50);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_end_record_is_found_behind_a_long_comment() {
        // Comments of every length around the pieces the end is searched in, one with the
        // signature cut by a piece's edge.
        for length in [0, 1, 1000, 1021, 1022, 1023, 3000, MAX_COMMENT_SIZE] {
            let zip = with_comment(build_zip(&[("a.txt", b"hello", false)]), &vec![b'x'; length]);
            let path = temp_zip(&format!("comment-{length}"), &zip);
            let archive = ZipArchive::open(&path).unwrap_or_else(|error| panic!("{length}: {error}"));
            assert_eq!(archive.entries().next().unwrap().unwrap().name, "a.txt");
            std::fs::remove_file(&path).unwrap();
        }
        // A comment longer than any allowed hides the end record.
        let mut zip = with_comment(build_zip(&[("a.txt", b"hello", false)]), &[]);
        zip.extend(vec![b'x'; MAX_COMMENT_SIZE + 1]);
        let path = temp_zip("comment-over", &zip);
        assert!(ZipArchive::open(&path).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn archives_beyond_the_limits_do_not_open() {
        let names: Vec<String> = (0..100).map(|index| format!("{index:03}.txt")).collect();
        let entries: Vec<(&str, &[u8], bool)> = names.iter().map(|name| (name.as_str(), &b""[..], false)).collect();
        let path = temp_zip("limits", &build_zip(&entries));
        let directory = 100 * (RECORD_SIZE as u64 + 7);
        let open = |max_entries, max_directory_bytes| {
            ZipArchive::open_with(&path, ZipLimits { max_entries, max_directory_bytes }).map(|archive| archive.len())
        };
        assert_eq!(open(100, directory).unwrap(), 100);
        assert!(open(99, directory).is_err());
        assert!(open(100, directory - 1).is_err());
        assert_eq!(ZipArchive::open(&path).unwrap().len(), 100);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_changed_file_is_no_longer_current() {
        let path = temp_zip("current", &build_zip(&[("a.txt", b"hello", false)]));
        let archive = ZipArchive::open(&path).unwrap();
        assert!(archive.is_current());
        std::fs::write(&path, build_zip(&[("a.txt", b"hello", false), ("b.txt", b"", false)])).unwrap();
        assert!(!archive.is_current());
        std::fs::remove_file(&path).unwrap();
        assert!(!archive.is_current());
    }
}
