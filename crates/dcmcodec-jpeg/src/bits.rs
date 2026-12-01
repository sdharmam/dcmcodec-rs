//! Bit reader for JPEG entropy-coded data.
//!
//! Handles byte stuffing (`FF 00` means a literal `FF`) and stops at the
//! first real marker. Past a marker or the end of the data it supplies zero
//! bits, as libjpeg does, and records how many it supplied, so the caller can
//! decide whether running out of data is an error.

#[derive(Clone, Copy)]
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    /// Next byte to load into the accumulator.
    pos: usize,
    /// Bits waiting to be read, most significant first.
    acc: u64,
    /// Number of valid bits in `acc`.
    bits: u32,
    /// Set once a marker (or the end of the data) has been reached.
    at_marker: bool,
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
            at_marker: false,
            padding: 0,
        }
    }

    /// Tops the accumulator up to at least 57 bits.
    #[inline(always)]
    fn refill(&mut self) {
        // Fast path: 8 bytes are available and none is 0xFF, so they can be
        // loaded as plain data. (A whole number of bytes, at most 7 of them,
        // fits in the free space.)
        if !self.at_marker {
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
        while self.bits <= 56 {
            let byte = self.next_byte();
            self.acc |= (byte as u64) << (56 - self.bits);
            self.bits += 8;
        }
    }

    #[inline]
    fn next_byte(&mut self) -> u8 {
        if self.at_marker {
            self.padding += 8;
            return 0;
        }
        match self.data.get(self.pos) {
            Some(&0xFF) => match self.data.get(self.pos + 1) {
                Some(0x00) => {
                    self.pos += 2;
                    0xFF
                }
                // A marker: leave `pos` on its 0xFF.
                _ => {
                    self.at_marker = true;
                    self.padding += 8;
                    0
                }
            },
            Some(&b) => {
                self.pos += 1;
                b
            }
            None => {
                self.at_marker = true;
                self.padding += 8;
                0
            }
        }
    }

    /// Ensures at least 32 bits are buffered: enough for any code plus its
    /// extra bits.
    #[inline(always)]
    pub fn fill(&mut self) {
        if self.bits < 32 {
            self.refill();
        }
    }

    /// The next `n` bits (1..=32) after [`fill`](Self::fill).
    #[inline(always)]
    pub fn peek_filled(&self, n: u32) -> u32 {
        (self.acc >> (64 - n)) as u32
    }

    /// The next `n` bits (1..=16) without consuming them.
    #[inline(always)]
    pub fn peek(&mut self, n: u32) -> u32 {
        if self.bits < n {
            self.refill();
        }
        (self.acc >> (64 - n)) as u32
    }

    #[inline(always)]
    pub fn consume(&mut self, n: u32) {
        self.acc <<= n;
        self.bits -= n;
    }

    /// Reads `n` bits (0..=16).
    #[inline(always)]
    pub fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = self.peek(n);
        self.consume(n);
        v
    }

    /// True if more bits were consumed than the data actually held.
    pub fn overran(&self) -> bool {
        self.padding > self.bits
    }

    /// Discards buffered bits and skips the next restart marker.
    /// Returns its number (0-7), or `None` if the next marker is not RSTn.
    pub fn restart(&mut self) -> Option<u8> {
        self.acc = 0;
        self.bits = 0;
        self.padding = 0;
        self.at_marker = false;
        let at = find_marker(self.data, self.pos)?;
        match self.data.get(at + 1) {
            Some(&m @ 0xD0..=0xD7) => {
                self.pos = at + 2;
                Some(m - 0xD0)
            }
            _ => None,
        }
    }

    /// Position of the marker that ended the scan, or the end of the data.
    pub fn end_position(&self) -> usize {
        find_marker(self.data, self.pos).unwrap_or(self.data.len())
    }
}

/// Index of the next marker (`FF` followed by anything other than `00` or
/// another `FF`) at or after `from`.
pub(crate) fn find_marker(data: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 1 < data.len() {
        if data[i] == 0xFF {
            match data[i + 1] {
                0x00 => i += 2,
                0xFF => i += 1, // fill byte
                _ => return Some(i),
            }
        } else {
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bits_msb_first_and_unstuffs() {
        let data = [0b1010_0000, 0xFF, 0x00, 0x0F, 0xFF, 0xD9];
        let mut r = BitReader::new(&data, 0);
        assert_eq!(r.read(3), 0b101);
        assert_eq!(r.read(5), 0);
        assert_eq!(r.read(8), 0xFF); // stuffed byte
        assert_eq!(r.read(8), 0x0F);
        assert!(!r.overran());
        assert_eq!(r.read(16), 0); // past the marker: zero padding
        assert!(r.overran());
        assert_eq!(r.end_position(), 4);
    }

    #[test]
    fn fast_path_matches_slow_path() {
        let data: [u8; 20] = core::array::from_fn(|i| (i as u8).wrapping_mul(37));
        let mut r = BitReader::new(&data, 0);
        for &b in &data {
            assert_eq!(r.read(8), b as u32);
        }
    }

    #[test]
    fn restart_skips_to_marker() {
        let data = [0xAB, 0xFF, 0xD3, 0xCD];
        let mut r = BitReader::new(&data, 0);
        assert_eq!(r.read(4), 0xA);
        assert_eq!(r.restart(), Some(3));
        assert_eq!(r.read(8), 0xCD);
    }
}
