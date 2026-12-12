//! Streaming base64, as the C++ firmware's `Base64Decoder` decodes the binaries of FB2 books.

/// `Base64Decoder`: whitespace is skipped; every group of four is decoded on its own, so a
/// padded group may be followed by more; an invalid character or an incomplete last group fails.
#[derive(Default)]
pub(crate) struct Base64 {
    group: [u8; 4],
    count: usize,
    pub(crate) failed: bool,
}

impl Base64 {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    pub(crate) fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) {
        for &byte in input {
            if self.failed {
                return;
            }
            if matches!(byte, b' ' | b'\n' | b'\r' | b'\t') {
                continue;
            }
            self.group[self.count] = byte;
            self.count += 1;
            if self.count == 4 {
                self.count = 0;
                self.decode_group(out);
            }
        }
    }

    fn decode_group(&mut self, out: &mut Vec<u8>) {
        let [a, b, c, d] = self.group;
        let (Some(a), Some(b)) = (Self::value(a), Self::value(b)) else {
            self.failed = true;
            return;
        };
        let first = (a << 2) | (b >> 4);
        match (c, d, Self::value(c), Self::value(d)) {
            (b'=', b'=', _, _) => out.push(first),
            (_, _, None, _) => self.failed = true,
            (_, b'=', Some(c), _) => out.extend_from_slice(&[first, ((b & 0x0F) << 4) | (c >> 2)]),
            (_, _, Some(_), None) => self.failed = true,
            (_, _, Some(c), Some(d)) => {
                out.extend_from_slice(&[first, ((b & 0x0F) << 4) | (c >> 2), ((c & 0x03) << 6) | d])
            }
        }
    }

    pub(crate) fn finish(&mut self) -> bool {
        if self.count > 0 {
            self.failed = true;
        }
        !self.failed
    }
}
