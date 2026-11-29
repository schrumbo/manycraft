//! What a server pack may make the renderer read and decode: every entry and the whole pack have a byte budget, and a picture
//! has a side and memory limit checked before its pixels are allocated.

use std::io::{Cursor, Read};

use image::{ImageFormat, ImageReader, Limits, RgbaImage};

pub(super) const MAX_ENTRY: u64 = 8 << 20;
const MAX_PACK: u64 = 96 << 20;
const MAX_SIDE: u32 = 4096;
const MAX_DECODED: u64 = 128 << 20;
const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// What became of an entry offered to a [`Budget`].
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Taken {
    Read,
    Skipped,
    Spent,
}

/// The bytes a pack may still have read and decoded.
pub(super) struct Budget {
    left: u64,
}

impl Budget {
    pub(super) fn jar() -> Self {
        Self { left: u64::MAX }
    }

    pub(super) fn pack() -> Self {
        Self { left: MAX_PACK }
    }

    /// Reads `entry`, which claims `size` bytes, into `bytes` unless it is above [`MAX_ENTRY`] or the budget; nothing past the
    /// smaller of the two is ever read, whatever the entry claims.
    pub(super) fn take(&mut self, size: u64, entry: &mut impl Read, bytes: &mut Vec<u8>) -> std::io::Result<Taken> {
        bytes.clear();
        if size > MAX_ENTRY {
            return Ok(Taken::Skipped);
        }
        if size > self.left {
            return Ok(Taken::Spent);
        }
        let cap = MAX_ENTRY.min(self.left);
        entry.take(cap + 1).read_to_end(bytes)?;
        let got = bytes.len() as u64;
        if got > cap {
            *bytes = Vec::new();
            return Ok(if cap == MAX_ENTRY { Taken::Skipped } else { Taken::Spent });
        }
        self.left -= got;
        Ok(Taken::Read)
    }

    /// Charges `n` bytes of decoded pixels; false when the budget cannot pay.
    pub(super) fn spend(&mut self, n: u64) -> bool {
        match self.left.checked_sub(n) {
            Some(left) => {
                self.left = left;
                true
            }
            None => false,
        }
    }
}

/// Whether `bytes` start like a PNG file.
pub(super) fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(&SIGNATURE)
}

/// Decodes a PNG within the side and memory limits; `None` for anything else or anything above them.
pub(super) fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    if !is_png(bytes) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    reader.limits(limits);
    reader.decode().ok().map(|i| i.into_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Endless(u64);

    impl Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            buf.fill(7);
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(RgbaImage::new(w, h)).write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn an_entry_that_claims_little_and_never_ends_is_cut_at_the_cap() {
        let mut source = Endless(0);
        let mut bytes = Vec::new();
        let taken = Budget::pack().take(10, &mut source, &mut bytes).unwrap();
        assert_eq!(taken, Taken::Skipped);
        assert!(source.0 <= (MAX_ENTRY + 1) * 2, "read {} bytes", source.0);
        assert_eq!(bytes.capacity(), 0, "what was read is let go");
    }

    #[test]
    fn an_entry_that_claims_more_than_the_cap_is_not_read_at_all() {
        let mut source = Endless(0);
        let mut bytes = Vec::new();
        assert_eq!(Budget::pack().take(MAX_ENTRY + 1, &mut source, &mut bytes).unwrap(), Taken::Skipped);
        assert_eq!(source.0, 0);
    }

    #[test]
    fn entries_are_read_until_the_pack_budget_is_spent() {
        let mut budget = Budget { left: 2500 };
        let mut bytes = Vec::new();
        let mut read = 0;
        for _ in 0..100 {
            match budget.take(1000, &mut Cursor::new(vec![1; 1000]), &mut bytes).unwrap() {
                Taken::Read => read += 1,
                Taken::Spent => break,
                Taken::Skipped => unreachable!(),
            }
        }
        assert_eq!(read, 2);
        assert_eq!(budget.take(0, &mut Endless(0), &mut bytes).unwrap(), Taken::Spent, "a lying entry cannot overdraw what is left");
        assert!(!budget.spend(501) && budget.spend(500));
    }

    #[test]
    fn pictures_above_the_limits_and_files_that_are_no_pictures_do_not_decode() {
        assert!(decode(&png(16, 16)).is_some());
        assert!(decode(&png(MAX_SIDE + 1, 1)).is_none());
        assert!(decode(&png(1, MAX_SIDE + 1)).is_none());
        assert!(decode(b"GIF89a not a png").is_none());
        assert!(decode(&[]).is_none());
        let mut cut = png(16, 16);
        cut.truncate(cut.len() / 2);
        assert!(decode(&cut).is_none());
    }
}
