//! What the sources know of the pictures of a book: the types worth handing to an image sink,
//! the largest picture they copy, and how reading one can fail. Converting a picture is the work
//! of the [`paperust_doc::ImageSink`] that the sources are given.

/// Largest picture copied out of a book. Pictures of a book are rarely over a few megabytes;
/// the limit keeps a damaged size field from filling the card.
pub(crate) const MAX_IMAGE_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Image types the reader can convert, by the extension of the file name.
pub(crate) fn is_supported_image(src: &[u8]) -> bool {
    let Some(dot) = src.iter().rposition(|byte| *byte == b'.') else { return false };
    let extension = &src[dot + 1..];
    [b"jpg" as &[u8], b"jpeg", b"png", b"bmp"].iter().any(|known| known.eq_ignore_ascii_case(extension))
}

/// 64-bit FNV-1a, which keys the binaries of an FB2 book.
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3))
}

/// How reading the bytes of a picture failed.
pub(crate) enum Failure {
    /// The picture itself cannot be used.
    Permanent,
    /// The card or the request to stop got in the way; a later try may work.
    Transient,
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
}
