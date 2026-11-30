//! PackBits, the byte-oriented run-length scheme used inside each RLE segment.
//!
//! A header byte `n`, read as a signed integer, means:
//! - `0..=127`: copy the next `n + 1` bytes literally;
//! - `-127..=-1`: repeat the next byte `1 - n` times;
//! - `-128`: no operation.

use alloc::vec::Vec;

/// Why a segment could not be decoded.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PackBitsError {
    /// The input ended before the plane was full. Carries bytes written.
    Short(usize),
    /// A literal run claims more bytes than the input holds.
    TruncatedLiteral,
    /// A run would write past the end of the plane (only reported in strict mode).
    Overrun,
}

/// Decodes `src` into `plane`, where `plane` is every `stride`-th byte of
/// `out` starting at `base`, `len` bytes in all.
///
/// Stops as soon as the plane is full; anything after that (such as the pad
/// byte that keeps segments even-length) is ignored. A run that crosses the
/// end of the plane is clipped, or rejected when `strict` is set.
pub(crate) fn decode_strided(
    src: &[u8],
    out: &mut [u8],
    base: usize,
    stride: usize,
    len: usize,
    strict: bool,
) -> Result<(), PackBitsError> {
    debug_assert!(len == 0 || base + (len - 1) * stride < out.len());
    if stride == 1 {
        // The plane is one contiguous slice.
        let plane = &mut out[base..base + len];
        let (read, written) = decode_bulk(src, plane);
        let mut sink = Contiguous {
            plane: &mut plane[written..],
            pos: 0,
        };
        decode_with(&src[read..], len - written, strict, &mut sink).map_err(|e| match e {
            PackBitsError::Short(n) => PackBitsError::Short(written + n),
            other => other,
        })
    } else {
        // Iterating over the destination removes per-byte bounds checks and
        // makes writing outside the plane impossible by construction.
        let mut sink = Strided(out[base..].iter_mut().step_by(stride).take(len));
        decode_with(src, len, strict, &mut sink)
    }
}

/// Bulk decoder for the bulk of a contiguous plane.
///
/// Every literal or replicate run is at most 128 bytes, so while there are at
/// least 128 bytes left in the plane and 129 in the input, it always copies
/// or fills a fixed 128-byte block, then advances by the run's true length.
/// Bytes past the true length are overwritten by the next run. A fixed size
/// lets the compiler emit a few vector moves instead of calling `memcpy` for
/// every 1-3 byte run, which dominates on noisy images.
///
/// Returns `(bytes read, bytes written)`; the caller finishes the tail (and
/// handles errors, clipping and strict mode) with the general decoder. No run
/// here can overrun the plane, since each one fits in the 128-byte margin.
fn decode_bulk(src: &[u8], plane: &mut [u8]) -> (usize, usize) {
    const BLOCK: usize = 128;
    let (mut i, mut pos) = (0usize, 0usize);
    while pos + BLOCK <= plane.len() && i + BLOCK < src.len() {
        let n = src[i] as i8;
        i += 1;
        let dst: &mut [u8; BLOCK] = (&mut plane[pos..pos + BLOCK]).try_into().unwrap();
        if n >= 0 {
            let src_block: &[u8; BLOCK] = src[i..i + BLOCK].try_into().unwrap();
            *dst = *src_block;
            let count = n as usize + 1;
            i += count;
            pos += count;
        } else if n != -128 {
            *dst = [src[i]; BLOCK];
            i += 1;
            pos += (1 - n as isize) as usize;
        }
    }
    (i, pos)
}

/// Where decoded bytes go. Callers never pass more bytes than the plane has
/// room for.
trait Sink {
    fn literal(&mut self, bytes: &[u8]);
    fn repeat(&mut self, value: u8, count: usize);
}

struct Contiguous<'a> {
    plane: &'a mut [u8],
    pos: usize,
}

impl Sink for Contiguous<'_> {
    fn literal(&mut self, bytes: &[u8]) {
        self.plane[self.pos..self.pos + bytes.len()].copy_from_slice(bytes);
        self.pos += bytes.len();
    }
    fn repeat(&mut self, value: u8, count: usize) {
        self.plane[self.pos..self.pos + count].fill(value);
        self.pos += count;
    }
}

struct Strided<I>(I);

impl<'a, I: Iterator<Item = &'a mut u8>> Sink for Strided<I> {
    fn literal(&mut self, bytes: &[u8]) {
        // Source first: `zip` polls its left side first, so putting the
        // destination on the left would consume one extra slot whenever the
        // source runs out.
        for (&s, d) in bytes.iter().zip(&mut self.0) {
            *d = s;
        }
    }
    fn repeat(&mut self, value: u8, count: usize) {
        for d in (&mut self.0).take(count) {
            *d = value;
        }
    }
}

/// The PackBits state machine, independent of where bytes are written.
fn decode_with(
    src: &[u8],
    len: usize,
    strict: bool,
    sink: &mut impl Sink,
) -> Result<(), PackBitsError> {
    let mut written = 0usize;
    let mut i = 0usize;

    while written < len {
        let Some(&header) = src.get(i) else {
            return Err(PackBitsError::Short(written));
        };
        i += 1;
        let n = header as i8;
        let remaining = len - written;

        if n >= 0 {
            let count = n as usize + 1;
            let Some(chunk) = src.get(i..i + count) else {
                return Err(PackBitsError::TruncatedLiteral);
            };
            i += count;
            if count > remaining && strict {
                return Err(PackBitsError::Overrun);
            }
            let take = count.min(remaining);
            sink.literal(&chunk[..take]);
            written += take;
        } else if n != -128 {
            let count = 1 - n as isize; // 2..=128
            let count = count as usize;
            let Some(&value) = src.get(i) else {
                return Err(PackBitsError::Short(written));
            };
            i += 1;
            if count > remaining && strict {
                return Err(PackBitsError::Overrun);
            }
            let take = count.min(remaining);
            sink.repeat(value, take);
            written += take;
        }
    }
    Ok(())
}

/// Appends the PackBits encoding of `row` to `out`.
///
/// Runs of 3 or more equal bytes become replicate runs; everything else is
/// grouped into literal runs of up to 128 bytes. Never emits the `-128` no-op.
pub(crate) fn encode_row(row: &[u8], out: &mut Vec<u8>) {
    let n = row.len();
    let mut i = 0usize;

    while i < n {
        // Length of the run of identical bytes starting at i (max 128).
        let value = row[i];
        let run = row[i..]
            .iter()
            .take(128)
            .take_while(|&&b| b == value)
            .count();

        if run >= 3 {
            out.push((1 - run as i16) as i8 as u8);
            out.push(value);
            i += run;
            continue;
        }

        // Literal run: stop before a run of 3 begins, or at 128 bytes.
        let start = i;
        while i < n && i - start < 128 {
            if i + 2 < n && row[i] == row[i + 1] && row[i] == row[i + 2] {
                break;
            }
            i += 1;
        }
        // An exhausted row may stop with a pending pair; that is fine, it is
        // simply included in the literal.
        out.push((i - start - 1) as u8);
        out.extend_from_slice(&row[start..i]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn decode(src: &[u8], len: usize, strict: bool) -> Result<Vec<u8>, PackBitsError> {
        let mut out = vec![0u8; len];
        decode_strided(src, &mut out, 0, 1, len, strict).map(|_| out)
    }

    #[test]
    fn decodes_literal_repeat_and_noop() {
        // literal [1,2,3], no-op, repeat 0xAA x4
        let src = [2, 1, 2, 3, 0x80, 0xFD, 0xAA];
        assert_eq!(
            decode(&src, 7, true).unwrap(),
            [1, 2, 3, 0xAA, 0xAA, 0xAA, 0xAA]
        );
    }

    #[test]
    fn ignores_trailing_padding() {
        let src = [0xFF, 7, 0x00];
        assert_eq!(decode(&src, 2, true).unwrap(), [7, 7]);
    }

    #[test]
    fn reports_short_and_truncated_input() {
        assert_eq!(decode(&[0xFF, 7], 3, false), Err(PackBitsError::Short(2)));
        assert_eq!(
            decode(&[5, 1, 2], 6, false),
            Err(PackBitsError::TruncatedLiteral)
        );
        assert_eq!(decode(&[0xFF], 2, false), Err(PackBitsError::Short(0)));
    }

    #[test]
    fn overrun_is_clipped_or_rejected() {
        let src = [0xFB, 9]; // repeat x6
        assert_eq!(decode(&src, 4, false).unwrap(), [9; 4]);
        assert_eq!(decode(&src, 4, true), Err(PackBitsError::Overrun));
    }

    #[test]
    fn strided_writes_only_touch_the_plane() {
        let mut out = vec![0u8; 8];
        decode_strided(&[0xFD, 5], &mut out, 1, 2, 4, true).unwrap();
        assert_eq!(out, [0, 5, 0, 5, 0, 5, 0, 5]);

        // Two literal runs back to back must not skip a slot between them.
        let mut out = vec![0u8; 8];
        decode_strided(&[1, 1, 2, 1, 3, 4], &mut out, 0, 2, 4, true).unwrap();
        assert_eq!(out, [1, 0, 2, 0, 3, 0, 4, 0]);
    }

    #[test]
    fn encode_round_trips_edge_cases() {
        let rows: [&[u8]; 8] = [
            &[],
            &[1],
            &[1, 1],
            &[1, 1, 1],
            &[1, 2, 2, 3, 3, 3, 3, 4],
            &[7; 300],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
            &[5, 5, 1, 5, 5, 5],
        ];
        for row in rows {
            let mut enc = Vec::new();
            encode_row(row, &mut enc);
            assert!(!enc.contains(&0x80) || row.contains(&0x80));
            assert_eq!(decode(&enc, row.len(), true).unwrap(), row, "row {row:?}");
        }
        // Long literal (no runs) splits into 128-byte chunks.
        let lit: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let mut enc = Vec::new();
        encode_row(&lit, &mut enc);
        assert_eq!(decode(&enc, lit.len(), true).unwrap(), lit);
    }
}
