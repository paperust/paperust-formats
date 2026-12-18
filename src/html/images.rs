//! Pictures of a book, converted for the panel and kept on the card.
//!
//! Port of `ChapterHtmlSlimParser::cacheImage`: an image of the archive (or, for FB2, a decoded
//! `<binary>`) is copied to a temporary file (the converters seek), converted into the 2-bit BMP the reader draws, scaled
//! down to fit the page, and kept as `<hash>.bmp` in the book's image folder, where later layouts
//! find it. An image that cannot be converted leaves a `<hash>.failed` marker so it is not tried
//! again; a failure of the card itself leaves none.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use paperust_doc::{Image, ImageHandle, ImageSink, Picture, PictureBytes};
use paperust_image::{BmpReader, ConvertConfig, ConvertError, convert_image, detect_format};

use crate::epub::{find_entry, folder_of, resolve};
use crate::zip::ZipArchive;

/// After this many failed conversions in a row, further images of the document are not tried:
/// a book whose images all fail should not spend seconds on each.
const MAX_CONSECUTIVE_FAILURES: u8 = 3;
/// Largest image file copied out of a book. Pictures of a book are rarely over a few megabytes;
/// the limit keeps a damaged size field from filling the card.
pub(crate) const MAX_IMAGE_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Pictures smaller than this in either direction (rules, spacers) are not shown: on e-paper
/// they are invisible.
const MIN_SHOWN_SIZE: i32 = 20;
/// `should_abort` is polled once per this many bytes copied.
const COPY_CHUNK: usize = 4096;

/// Image types the reader can convert, by the extension of the file name.
pub(crate) fn is_supported_image(src: &[u8]) -> bool {
    let Some(dot) = src.iter().rposition(|byte| *byte == b'.') else { return false };
    let extension = &src[dot + 1..];
    [b"jpg" as &[u8], b"jpeg", b"png", b"bmp"].iter().any(|known| known.eq_ignore_ascii_case(extension))
}

pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3))
}

/// A converted picture, ready for a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CachedImage {
    pub path: String,
    pub width: u16,
    pub height: u16,
}

/// What became of an image.
pub(crate) enum Outcome {
    Shown(CachedImage),
    /// Too small to see: the picture is left out without a trace.
    Tiny,
    /// Not available: the placeholder takes its place.
    Missing,
}

/// The image folder of a book and what the conversions of one document have learned.
pub(crate) struct ImageCache {
    dir: PathBuf,
    archive: Option<ZipArchive>,
    consecutive_failures: u8,
}

/// Writes the bytes of a picture into the file it is given, polling the request to stop.
pub(crate) type Extract<'a> = dyn FnMut(&Path, &mut dyn FnMut() -> bool) -> Result<(), Failure> + 'a;

pub(crate) enum Failure {
    /// The image itself cannot be used; a marker keeps it from being tried again.
    Permanent,
    /// The card or the request to stop got in the way; the next layout tries again.
    Transient,
}

/// The converted picture named `hash` in the image folder `dir`.
pub(crate) fn bmp_path(dir: &Path, hash: u64) -> PathBuf {
    dir.join(format!("{hash:016x}.bmp"))
}

impl ImageCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, archive: None, consecutive_failures: 0 }
    }

    /// Finds or makes the BMP of the image `src` of the document `entry` of the archive at
    /// `archive_path`, scaled to fit `max_width` × `max_height`, and reads its size.
    pub fn image(
        &mut self,
        archive_path: &Path,
        entry: &str,
        src: &[u8],
        size: (u16, u16),
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Outcome {
        // Embedded `data:` images would have to be decoded from the markup; they are skipped.
        if src.len() >= 5 && src[..5].eq_ignore_ascii_case(b"data:") {
            let _ = should_abort();
            return Outcome::Missing;
        }
        let resolved = resolve(folder_of(entry), &String::from_utf8_lossy(src));
        let extension = if src.to_ascii_lowercase().ends_with(b".png") { "png" } else { "jpg" };
        let supported = is_supported_image(src);
        let mut archive = self.archive.take();
        let path = self.cached_bmp(
            resolved.as_bytes(),
            extension,
            supported,
            size,
            should_abort,
            &mut |target, should_abort| extract_entry(&mut archive, archive_path, &resolved, target, should_abort),
        );
        self.archive = archive;
        self.outcome(path)
    }

    /// Starts a new part of the book (a section of an FB2 book): earlier failures no longer stop
    /// the pictures from being tried, as a new EPUB document starts with a new cache.
    pub fn start_part(&mut self) {
        self.consecutive_failures = 0;
    }

    /// Like [`ImageCache::image`] for a picture that `extract` writes into the file it is given;
    /// `key` names the picture in the book.
    pub fn image_with(
        &mut self,
        key: &[u8],
        size: (u16, u16),
        should_abort: &mut dyn FnMut() -> bool,
        extract: &mut Extract,
    ) -> Outcome {
        // The type is known only from the bytes: `extract` checks it (`PageImages` does), and the
        // converter reads it from them too, so the extension names the temporary file only.
        let path = self.cached_bmp(key, "img", true, size, should_abort, extract);
        self.outcome(path)
    }

    fn outcome(&mut self, path: Option<PathBuf>) -> Outcome {
        let Some(path) = path else { return Outcome::Missing };
        let header = File::open(&path).map_err(|_| ()).and_then(|file| {
            let bitmap = BmpReader::new(BufReader::new(file), false).map_err(|_| ())?;
            if bitmap.has_complete_pixel_data() { Ok((bitmap.width(), bitmap.height())) } else { Err(()) }
        });
        let Ok((width, height)) = header else {
            // A damaged file in the cache is made again next time.
            let _ = fs::remove_file(&path);
            return Outcome::Missing;
        };
        if width < MIN_SHOWN_SIZE || height < MIN_SHOWN_SIZE {
            return Outcome::Tiny;
        }
        let (Ok(width), Ok(height)) = (u16::try_from(width), u16::try_from(height)) else { return Outcome::Missing };
        Outcome::Shown(CachedImage { path: path.to_string_lossy().into_owned(), width, height })
    }

    fn cached_bmp(
        &mut self,
        key: &[u8],
        extension: &str,
        supported: bool,
        size: (u16, u16),
        should_abort: &mut dyn FnMut() -> bool,
        extract: &mut Extract,
    ) -> Option<PathBuf> {
        if should_abort() {
            return None;
        }
        let hash = fnv1a64(key);
        let bmp = bmp_path(&self.dir, hash);
        if bmp.exists() {
            self.consecutive_failures = 0;
            return Some(bmp);
        }
        let marker = self.dir.join(format!("{hash:016x}.failed"));
        if marker.exists() {
            // Counted like a failed attempt: a layout that finds the markers must stop trying at
            // the same picture as the layout that wrote them, or the two give different pages
            // (a partly laid-out book is continued by laying it out again).
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
            return None;
        }
        if self.consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
            return None;
        }
        match self.convert(hash, extension, supported, size, should_abort, extract) {
            Ok(()) => {
                self.consecutive_failures = 0;
                Some(bmp)
            }
            Err(failure) => {
                if should_abort() {
                    return None;
                }
                if matches!(failure, Failure::Permanent) {
                    let _ =
                        File::create(&marker).and_then(|mut file| file.write_all(&[1]).and_then(|()| file.sync_all()));
                }
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                None
            }
        }
    }

    fn convert(
        &mut self,
        hash: u64,
        extension: &str,
        supported: bool,
        (max_width, max_height): (u16, u16),
        should_abort: &mut dyn FnMut() -> bool,
        extract: &mut Extract,
    ) -> Result<(), Failure> {
        if !supported {
            return Err(Failure::Permanent);
        }
        let temp = self.dir.join(format!(".tmp_{hash:016x}.{extension}"));
        let copied =
            fs::create_dir_all(&self.dir).map_err(|_| Failure::Transient).and_then(|()| extract(&temp, should_abort));
        if let Err(failure) = copied {
            let _ = fs::remove_file(&temp);
            return Err(failure);
        }
        let part = self.dir.join(format!("{hash:016x}.bmp.part"));
        let config = ConvertConfig {
            max_width: i32::from(max_width),
            max_height: i32::from(max_height),
            one_bit: false,
            // The X4 Pro has the memory for progressive JPEG.
            progressive_jpeg: true,
        };
        let converted = (|| -> Result<(), ConvertError> {
            let input = BufReader::new(File::open(&temp)?);
            let mut output = BufWriter::new(File::create(&part)?);
            convert_image(input, &mut output, &config, should_abort)?;
            let file = output.into_inner().map_err(|error| error.into_error())?;
            file.sync_all()?;
            Ok(())
        })();
        let _ = fs::remove_file(&temp);
        let result = match converted {
            Ok(()) => fs::rename(&part, bmp_path(&self.dir, hash)).map_err(|_| Failure::Transient),
            // The input is a complete copy on the card: running out of it means a cut-off image.
            Err(ConvertError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof => Err(Failure::Permanent),
            Err(ConvertError::Io(_) | ConvertError::Aborted) => Err(Failure::Transient),
            Err(_) => Err(Failure::Permanent),
        };
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }
}

/// The image folder of a book as the [`ImageSink`] of its parser, for pages of one size: a
/// picture is converted to fit them, and its handle is the hash that names its file
/// ([`bmp_path`]).
pub(crate) struct PageImages {
    cache: ImageCache,
    size: (u16, u16),
}

impl PageImages {
    pub fn new(dir: PathBuf, size: (u16, u16)) -> Self {
        Self { cache: ImageCache::new(dir), size }
    }
}

impl ImageSink for PageImages {
    fn picture(&mut self, key: &[u8], bytes: &mut dyn PictureBytes, should_abort: &mut dyn FnMut() -> bool) -> Picture {
        let outcome = self.cache.image_with(key, self.size, should_abort, &mut |target, should_abort| {
            let mut output = BufWriter::new(File::create(target).map_err(|_| Failure::Transient)?);
            // The first bytes tell the type; a picture past the limit is not copied on.
            let (mut written, mut head, mut too_large) = (0u64, [0u8; 8], false);
            let result = bytes.write_to(
                &mut |piece| {
                    let filled = head.len().min(usize::try_from(written).unwrap_or(usize::MAX));
                    let take = (head.len() - filled).min(piece.len());
                    head[filled..filled + take].copy_from_slice(&piece[..take]);
                    written = written.saturating_add(piece.len() as u64);
                    if written > MAX_IMAGE_FILE_BYTES {
                        too_large = true;
                        return Err(io::Error::from(io::ErrorKind::InvalidData));
                    }
                    output.write_all(piece)
                },
                should_abort,
            );
            if too_large {
                return Err(Failure::Permanent);
            }
            result.map_err(|error| match error.kind() {
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::Unsupported => {
                    Failure::Permanent
                }
                _ => Failure::Transient,
            })?;
            // Only the types the converter reads are worth converting.
            let known = usize::try_from(written).map_or(head.len(), |written| written.min(head.len()));
            if detect_format(&head[..known]).is_none() {
                return Err(Failure::Permanent);
            }
            output.flush().map_err(|_| Failure::Transient)
        });
        match outcome {
            Outcome::Shown(image) => {
                Picture::Shown(Image { handle: ImageHandle(fnv1a64(key)), width: image.width, height: image.height })
            }
            Outcome::Tiny => Picture::TooSmall,
            Outcome::Missing => Picture::Missing,
        }
    }

    fn start_part(&mut self) {
        self.cache.start_part();
    }
}

/// Copies the image `resolved` out of the archive at `archive_path` (opened once, into
/// `archive`) into `target`.
fn extract_entry(
    archive: &mut Option<ZipArchive>,
    archive_path: &Path,
    resolved: &str,
    target: &Path,
    should_abort: &mut dyn FnMut() -> bool,
) -> Result<(), Failure> {
    if archive.is_none() {
        *archive = Some(ZipArchive::open(archive_path).map_err(|_| Failure::Transient)?);
    }
    let Some(archive) = archive.as_ref() else { return Err(Failure::Transient) };
    let Some(entry) = find_entry(archive, resolved) else { return Err(Failure::Permanent) };
    if entry.uncompressed_size > MAX_IMAGE_FILE_BYTES {
        return Err(Failure::Permanent);
    }
    // An unknown compression method or a damaged entry will not read any better next time.
    let failure = |error: io::Error| match error.kind() {
        io::ErrorKind::InvalidData | io::ErrorKind::Unsupported | io::ErrorKind::UnexpectedEof => Failure::Permanent,
        _ => Failure::Transient,
    };
    let mut input = archive.read(entry).map_err(failure)?;
    let mut output = BufWriter::new(File::create(target).map_err(|_| Failure::Transient)?);
    let mut buffer = vec![0; COPY_CHUNK];
    loop {
        if should_abort() {
            return Err(Failure::Transient);
        }
        let count = input.read(&mut buffer).map_err(failure)?;
        if count == 0 {
            break;
        }
        output.write_all(&buffer[..count]).map_err(|_| Failure::Transient)?;
    }
    output.flush().map_err(|_| Failure::Transient)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_images_are_known_by_extension() {
        assert!(is_supported_image(b"images/a.JPG"));
        assert!(is_supported_image(b"b.jpeg"));
        assert!(is_supported_image(b"../c.png"));
        assert!(is_supported_image(b"d.bmp"));
        assert!(!is_supported_image(b"e.gif"));
        assert!(!is_supported_image(b"f.svg"));
        assert!(!is_supported_image(b"png"));
        assert!(!is_supported_image(b"data:image/png;base64,AAAA"));
    }

    /// Picture bytes of `size` bytes after `head`, in pieces of 64 KiB.
    struct Bytes {
        head: &'static [u8],
        size: u64,
        written: u64,
    }

    impl PictureBytes for Bytes {
        fn write_to(
            &mut self,
            out: &mut dyn FnMut(&[u8]) -> io::Result<()>,
            _should_abort: &mut dyn FnMut() -> bool,
        ) -> io::Result<()> {
            out(self.head)?;
            let piece = vec![0; 64 * 1024];
            let mut left = self.size;
            while left > 0 {
                let length = left.min(piece.len() as u64);
                out(&piece[..length as usize])?;
                self.written += length;
                left -= length;
            }
            Ok(())
        }
    }

    #[test]
    fn pictures_of_unknown_type_or_too_large_fail_for_good() {
        let dir = std::env::temp_dir().join(format!("paperust-page-images-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut sink = PageImages::new(dir.clone(), (100, 100));
        let failed = |key: &[u8]| dir.join(format!("{:016x}.failed", fnv1a64(key))).exists();
        // A GIF is not converted.
        let mut gif = Bytes { head: b"GIF89a", size: 10, written: 0 };
        assert_eq!(sink.picture(b"#gif", &mut gif, &mut || false), Picture::Missing);
        assert!(failed(b"#gif"));
        // A picture past the limit is not copied on.
        let mut large = Bytes { head: &[0xFF, 0xD8], size: MAX_IMAGE_FILE_BYTES + 1, written: 0 };
        assert_eq!(sink.picture(b"#large", &mut large, &mut || false), Picture::Missing);
        assert!(failed(b"#large"));
        assert!(large.written <= MAX_IMAGE_FILE_BYTES);
        // A card that fails is not the picture's fault.
        let mut cut = Bytes { head: &[0xFF, 0xD8], size: 0, written: 0 };
        struct Failing;
        impl PictureBytes for Failing {
            fn write_to(
                &mut self,
                _out: &mut dyn FnMut(&[u8]) -> io::Result<()>,
                _should_abort: &mut dyn FnMut() -> bool,
            ) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::Other))
            }
        }
        assert_eq!(sink.picture(b"#failing", &mut Failing, &mut || false), Picture::Missing);
        assert!(!failed(b"#failing"));
        // A JPEG that is only its signature reaches the converter, which finds it broken.
        sink.start_part();
        assert_eq!(sink.picture(b"#cut", &mut cut, &mut || false), Picture::Missing);
        assert!(failed(b"#cut"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
