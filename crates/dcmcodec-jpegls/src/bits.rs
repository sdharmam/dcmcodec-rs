//! Bit reader and writer for JPEG-LS entropy-coded data.
//!
//! JPEG-LS stuffs bits, not bytes (T.87 A.1): after a `0xFF` byte the
//! encoder inserts a single 0 bit, so the next byte carries only 7 data
//! bits and its top bit is always 0. `0xFF` followed by a byte with the top
//! bit set is a marker.
//!
//! Past a marker or the end of the data the reader supplies zero bits and
//! records how many, so the caller can decide whether running out of data
//! is an error.

use alloc::vec::Vec;

use crate::JlsError;

/// `Copy`, and its slow paths take and return it by value: hot loops work on
/// a local copy whose address is never taken, so the accumulator stays in
/// registers instead of round-tripping through memory on every code.
#[derive(Clone, Copy)]
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    /// Next byte to load into the accumulator.
    pos: usize,
    /// Bits waiting to be read, most significant first; unused low bits
    /// are zero.
    acc: u64,
    /// Number of valid bits in `acc` (at most 63).
    bits: u32,
    /// The byte at `pos` follows a data `0xFF` and carries 7 bits.
    stuffed: bool,
    /// Position of the marker that ended the data, once reached.
    marker: Option<usize>,
    /// Zero bits supplied after the real data ran out.
    padding: u32,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Self {
        BitReader {
            data,
            pos,
            acc: 0,
            bits: 0,
            stuffed: false,
            marker: None,
            padding: 0,
        }
    }

    /// Tops the accumulator up to at least 56 bits.
    #[inline(always)]
    fn refill(&mut self) {
        // Fast path: 8 plain bytes (no 0xFF among them, and the first is
        // not a stuffed byte), of which up to 7 fit.
        if !self.stuffed && self.marker.is_none() {
            if let Some(chunk) = self.data.get(self.pos..self.pos + 8) {
                let word = u64::from_be_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ]);
                // Exact test for "no byte is 0xFF".
                let has_ff =
                    (!word).wrapping_sub(0x0101_0101_0101_0101) & word & 0x8080_8080_8080_8080;
                if has_ff == 0 {
                    let take = (63 - self.bits) / 8;
                    let fresh = (word >> (64 - 8 * take)) << (64 - 8 * take);
                    self.acc |= fresh >> self.bits;
                    self.bits += 8 * take;
                    self.pos += take as usize;
                    return;
                }
            }
        }
        *self = self.refill_slow();
    }

    #[inline(never)]
    fn refill_slow(mut self) -> Self {
        while self.bits < 56 {
            if self.marker.is_some() {
                self.bits += 8;
                self.padding += 8;
                continue;
            }
            let Some(&byte) = self.data.get(self.pos) else {
                self.marker = Some(self.data.len());
                continue;
            };
            if self.stuffed {
                // The top bit is the stuffed 0 (a set top bit would have
                // made the 0xFF a marker, which was checked below).
                self.acc |= ((byte & 0x7F) as u64) << (57 - self.bits);
                self.bits += 7;
                self.stuffed = false;
                self.pos += 1;
                continue;
            }
            if byte == 0xFF {
                match self.data.get(self.pos + 1) {
                    Some(&next) if next < 0x80 => self.stuffed = true,
                    // A marker (or the end of the data): stop before it.
                    _ => {
                        self.marker = Some(self.pos);
                        continue;
                    }
                }
            }
            self.acc |= (byte as u64) << (56 - self.bits);
            self.bits += 8;
            self.pos += 1;
        }
        self
    }

    #[inline(always)]
    fn consume(&mut self, n: u32) {
        debug_assert!(n <= self.bits && n < 64);
        self.acc <<= n;
        self.bits -= n;
    }

    /// Reads `n` bits (0..=32).
    #[inline(always)]
    pub fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if self.bits < n {
            self.refill();
        }
        let v = (self.acc >> (64 - n)) as u32;
        self.consume(n);
        v
    }

    #[inline(always)]
    pub fn read_bit(&mut self) -> bool {
        self.read(1) == 1
    }

    /// Decodes a limited-length Golomb code (T.87 A.5.3) with parameter `k`
    /// and length limit `limit`. Returns the mapped error value.
    #[inline(always)]
    pub fn golomb(&mut self, k: u32, limit: u32, qbpp: u32) -> Result<u64, JlsError> {
        if self.bits < 32 {
            self.refill();
        }
        let max_unary = limit.saturating_sub(qbpp + 1);
        let zeros = self.acc.leading_zeros();
        // Common case: the whole code is already buffered.
        if zeros < max_unary && zeros + 1 + k <= self.bits && k < 32 {
            self.consume(zeros + 1);
            let low = if k == 0 {
                0
            } else {
                let v = self.acc >> (64 - k);
                self.consume(k);
                v
            };
            // At most 2^38: the caller range-checks it.
            return Ok(((zeros as u64) << k) | low);
        }
        let (reader, value) = self.golomb_slow(k, max_unary, qbpp);
        *self = reader;
        value.map(u64::from)
    }

    #[inline(never)]
    fn golomb_slow(mut self, k: u32, max_unary: u32, qbpp: u32) -> (Self, Result<u32, JlsError>) {
        let value = self.golomb_long(k, max_unary, qbpp);
        (self, value)
    }

    fn golomb_long(&mut self, k: u32, max_unary: u32, qbpp: u32) -> Result<u32, JlsError> {
        let mut zeros = 0u32;
        loop {
            if self.bits < 56 {
                self.refill();
            }
            let lz = self.acc.leading_zeros();
            if lz < self.bits {
                zeros += lz;
                self.consume(lz + 1);
                break;
            }
            zeros += self.bits;
            let n = self.bits;
            self.consume(n);
            if zeros > max_unary {
                return Err(JlsError::InvalidData);
            }
        }
        if zeros > max_unary {
            return Err(JlsError::InvalidData);
        }
        if zeros == max_unary {
            // Escape: the value minus one follows in qbpp bits.
            return Ok(self.read(qbpp) + 1);
        }
        if k >= 32 {
            // No valid stream gets here: the value would exceed any RANGE.
            return Err(JlsError::InvalidData);
        }
        let low = self.read(k);
        (zeros as u64)
            .checked_shl(k)
            .map(|v| v | low as u64)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or(JlsError::InvalidData)
    }

    /// True if more bits were consumed than the data actually held.
    pub fn overran(&self) -> bool {
        self.padding > self.bits
    }

    /// Position of the marker that ends the entropy-coded data.
    pub fn end_position(&mut self) -> usize {
        if let Some(m) = self.marker {
            return m;
        }
        // Skip what is left of the segment: stuffed bytes never look like
        // markers.
        let mut i = self.pos;
        while i < self.data.len() {
            if self.data[i] == 0xFF && self.data.get(i + 1).map_or(true, |&b| b >= 0x80) {
                break;
            }
            i += 1;
        }
        self.marker = Some(i);
        i
    }

    /// Discards buffered bits and skips the next restart marker. Returns its
    /// number (0-7), or `None` if the next marker is not RSTn.
    pub fn restart(&mut self) -> Option<u8> {
        let mut at = self.end_position();
        // Fill bytes may precede the marker code.
        while self.data.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        let code = *self.data.get(at + 1)?;
        if !(0xD0..=0xD7).contains(&code) {
            return None;
        }
        self.pos = at + 2;
        self.acc = 0;
        self.bits = 0;
        self.stuffed = false;
        self.marker = None;
        self.padding = 0;
        Some(code - 0xD0)
    }
}

/// Bit writer with JPEG-LS bit stuffing.
pub(crate) struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    /// Pending bits, right-aligned.
    acc: u64,
    bits: u32,
    /// The last byte written was 0xFF, so the next carries 7 bits.
    after_ff: bool,
}

impl<'a> BitWriter<'a> {
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        BitWriter {
            out,
            acc: 0,
            bits: 0,
            after_ff: false,
        }
    }

    /// Writes the low `n` bits (0..=32) of `value`.
    pub fn put(&mut self, value: u32, n: u32) {
        if n == 0 {
            return;
        }
        let mask = if n == 32 { u32::MAX } else { (1 << n) - 1 };
        self.acc = (self.acc << n) | (value & mask) as u64;
        self.bits += n;
        loop {
            let width = if self.after_ff { 7 } else { 8 };
            if self.bits < width {
                break;
            }
            self.bits -= width;
            let byte = ((self.acc >> self.bits) & ((1 << width) - 1)) as u8;
            self.out.push(byte);
            self.after_ff = byte == 0xFF;
        }
    }

    /// Writes `n` zero bits followed by a 1.
    pub fn unary(&mut self, mut n: u32) {
        while n >= 32 {
            self.put(0, 32);
            n -= 32;
        }
        self.put(1, n + 1);
    }

    /// Appends bytes verbatim (a marker); only valid right after
    /// [`flush`](Self::flush).
    pub fn raw(&mut self, bytes: &[u8]) {
        debug_assert_eq!(self.bits, 0);
        self.out.extend_from_slice(bytes);
        self.after_ff = false;
    }

    /// Pads with zero bits to a byte boundary. A final 0xFF gets a zero byte
    /// after it so that it cannot merge with the following marker.
    pub fn flush(&mut self) {
        if self.bits > 0 {
            let width = if self.after_ff { 7 } else { 8 };
            self.put(0, width - self.bits);
        }
        if self.after_ff {
            self.put(0, 7);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuffing_round_trips() {
        let mut out = Vec::new();
        let mut w = BitWriter::new(&mut out);
        let values: [(u32, u32); 7] = [
            (0xFF, 8),
            (0x7F, 7),
            (0x1, 1),
            (0xFFFF, 16),
            (0x5, 3),
            (0x3FFFF, 18),
            (0, 5),
        ];
        for &(v, n) in &values {
            w.put(v, n);
        }
        w.flush();
        out.extend_from_slice(&[0xFF, 0xD9]);
        // No byte after 0xFF has its top bit set, except the marker.
        for pair in out[..out.len() - 2].windows(2) {
            assert!(pair[0] != 0xFF || pair[1] < 0x80, "{out:02X?}");
        }
        let mut r = BitReader::new(&out, 0);
        for &(v, n) in &values {
            assert_eq!(r.read(n), v);
        }
        assert!(!r.overran());
        assert_eq!(r.end_position(), out.len() - 2);
    }

    #[test]
    fn golomb_codes_decode() {
        let mut out = Vec::new();
        let mut w = BitWriter::new(&mut out);
        w.unary(3);
        w.put(0b10, 2); // k = 2: value 3 * 4 + 2 = 14
        w.unary(40 - 9); // escape for LIMIT 40, qbpp 8
        w.put(200 - 1, 8);
        w.unary(70); // too long
        w.flush();
        let mut r = BitReader::new(&out, 0);
        assert_eq!(r.golomb(2, 40, 8), Ok(14));
        assert_eq!(r.golomb(0, 40, 8), Ok(200));
        assert_eq!(r.golomb(0, 40, 8), Err(JlsError::InvalidData));
    }

    #[test]
    fn restart_skips_to_marker() {
        let data = [0xAB, 0xFF, 0x7F, 0xFF, 0xFF, 0xD3, 0xCD];
        let mut r = BitReader::new(&data, 0);
        assert_eq!(r.read(4), 0xA);
        assert_eq!(r.restart(), Some(3));
        assert_eq!(r.read(8), 0xCD);
        assert!(r.read(16) == 0 && r.overran());
    }
}
