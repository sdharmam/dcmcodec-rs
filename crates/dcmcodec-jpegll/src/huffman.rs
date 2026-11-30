//! Huffman tables for lossless JPEG difference categories (`SSSS` 0..=16).

use crate::bits::BitReader;
use crate::JpegError;

const LOOKUP_BITS: u32 = 9;
/// Bits indexed by the combined code + extra-bits table.
const FAST_BITS: u32 = 11;

/// A validated, decode-ready Huffman table.
#[derive(Clone)]
pub(crate) struct HuffmanTable {
    /// Indexed by the next 11 bits: when a code *and* its extra bits fit in
    /// them, `(difference << 16) | total bits`; otherwise 0. Small
    /// differences dominate real images, so most samples are decoded with
    /// this single lookup.
    fast: [u32; 1 << FAST_BITS],
    /// Indexed by the next 9 bits: `(code length << 8) | symbol`, or 0 if the
    /// code is longer than 9 bits.
    lookup: [u16; 1 << LOOKUP_BITS],
    /// Largest code of each length (index = length), or -1.
    max_code: [i32; 17],
    /// `symbol index - code` for the codes of each length.
    value_offset: [i32; 17],
    values: [u8; 256],
    count: usize,
}

impl HuffmanTable {
    /// Builds a table from a DHT segment's 16 code-length counts and symbols.
    pub fn new(counts: &[u8; 16], symbols: &[u8]) -> Result<Self, JpegError> {
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        if total == 0 || total > 256 || symbols.len() != total {
            return Err(JpegError::InvalidHuffmanTable);
        }
        // Lossless JPEG difference categories are 0..=16.
        if symbols.iter().any(|&s| s > 16) {
            return Err(JpegError::InvalidHuffmanTable);
        }

        let mut table = HuffmanTable {
            fast: [0; 1 << FAST_BITS],
            lookup: [0; 1 << LOOKUP_BITS],
            max_code: [-1; 17],
            value_offset: [0; 17],
            values: [0; 256],
            count: total,
        };
        table.values[..total].copy_from_slice(symbols);

        let mut code: u32 = 0;
        let mut index = 0usize;
        for length in 1..=16u32 {
            let n = counts[length as usize - 1] as usize;
            if n > 0 {
                table.value_offset[length as usize] = index as i32 - code as i32;
                for _ in 0..n {
                    // An overfull table would need codes that do not fit.
                    if code >= 1 << length {
                        return Err(JpegError::InvalidHuffmanTable);
                    }
                    if length <= LOOKUP_BITS {
                        let shift = LOOKUP_BITS - length;
                        let first = (code << shift) as usize;
                        let entry = ((length as u16) << 8) | symbols[index] as u16;
                        table.lookup[first..first + (1 << shift)].fill(entry);
                    }
                    code += 1;
                    index += 1;
                }
                table.max_code[length as usize] = code as i32 - 1;
            }
            code <<= 1;
        }

        for (i, slot) in table.fast.iter_mut().enumerate() {
            let entry = table.lookup[i >> (FAST_BITS - LOOKUP_BITS)];
            let (length, ssss) = ((entry >> 8) as u32, (entry & 0xFF) as u32);
            if entry == 0 || ssss == 16 || length + ssss > FAST_BITS {
                continue;
            }
            let extra = (i as u32 >> (FAST_BITS - length - ssss)) & ((1 << ssss) - 1);
            let diff = extend(extra, ssss) as i16 as u16 as u32;
            *slot = (diff << 16) | (length + ssss);
        }
        Ok(table)
    }

    /// Decodes one difference value (T.81 H.1.2.2 and Table H.2),
    /// modulo 2^16.
    #[inline(always)]
    pub fn decode_difference(&self, reader: &mut BitReader) -> Result<u32, JpegError> {
        reader.fill();
        let entry = self.fast[reader.peek_filled(FAST_BITS) as usize];
        if entry != 0 {
            reader.consume(entry & 0xFF);
            return Ok((entry >> 16) as u16 as i16 as i32 as u32);
        }
        self.decode_difference_slow(reader)
    }

    #[inline(never)]
    fn decode_difference_slow(&self, reader: &mut BitReader) -> Result<u32, JpegError> {
        Ok(match self.decode(reader)? as u32 {
            0 => 0,
            16 => 32768,
            s => extend(reader.read(s), s),
        })
    }

    /// Decodes one symbol.
    #[inline(always)]
    pub fn decode(&self, reader: &mut BitReader) -> Result<u8, JpegError> {
        let entry = self.lookup[reader.peek(LOOKUP_BITS) as usize];
        if entry != 0 {
            reader.consume((entry >> 8) as u32);
            return Ok(entry as u8);
        }
        self.decode_slow(reader)
    }

    #[cold]
    fn decode_slow(&self, reader: &mut BitReader) -> Result<u8, JpegError> {
        let bits = reader.peek(16) as i32;
        for length in LOOKUP_BITS + 1..=16 {
            let code = bits >> (16 - length);
            if code <= self.max_code[length as usize] {
                reader.consume(length);
                let index = code + self.value_offset[length as usize];
                return match usize::try_from(index) {
                    Ok(i) if i < self.count => Ok(self.values[i]),
                    _ => Err(JpegError::InvalidHuffmanCode),
                };
            }
        }
        Err(JpegError::InvalidHuffmanCode)
    }
}

/// "Extend" (T.81 F.2.2.1): `ssss`-bit values below 2^(ssss-1) are negative.
#[inline(always)]
fn extend(v: u32, ssss: u32) -> u32 {
    if ssss == 0 {
        0
    } else if v < 1 << (ssss - 1) {
        v.wrapping_sub((1 << ssss) - 1)
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_tables() {
        let mut counts = [0u8; 16];
        counts[0] = 3; // three 1-bit codes cannot exist
        assert!(HuffmanTable::new(&counts, &[0, 1, 2]).is_err());
        counts[0] = 1;
        assert!(HuffmanTable::new(&counts, &[17]).is_err()); // not a lossless category
        assert!(HuffmanTable::new(&counts, &[0, 1]).is_err()); // count mismatch
        assert!(HuffmanTable::new(&[0; 16], &[]).is_err()); // empty
    }

    #[test]
    fn decodes_short_and_long_codes() {
        // One 1-bit code (symbol 5) and one 12-bit code (symbol 16).
        let mut counts = [0u8; 16];
        counts[0] = 1;
        counts[11] = 1;
        let t = HuffmanTable::new(&counts, &[5, 16]).unwrap();
        // "0" then "100000000000" (the first 12-bit code after "0").
        let data = [0b0100_0000, 0b0000_0000, 0x00];
        let mut r = BitReader::new(&data, 0);
        assert_eq!(t.decode(&mut r), Ok(5));
        assert_eq!(t.decode(&mut r), Ok(16));
    }
}
