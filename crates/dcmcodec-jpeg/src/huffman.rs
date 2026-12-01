//! Huffman tables for DCT coefficients (T.81 F.2.2), with a combined lookup
//! that decodes a code *and* its extra bits in one step.

use crate::bits::BitReader;
use crate::JpegError;

/// Lookup table sizes: 11 bits for 8-bit images, 12 for 12-bit ones, whose
/// longer extra-bit fields would otherwise miss the combined lookup more
/// often (measured fastest for each).
pub(crate) const FAST_8BIT: usize = 1 << 11;
pub(crate) const FAST_12BIT: usize = 1 << 12;

/// Run value that ends a block: `k + EOB_RUN` is past the last coefficient.
pub(crate) const EOB_RUN: u32 = 64;

/// What a Huffman table codes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    /// DC difference categories (`SSSS`, 0..=15).
    Dc,
    /// AC run/size pairs (`RRRRSSSS`).
    Ac,
}

/// A validated, decode-ready Huffman table.
#[derive(Clone)]
pub(crate) struct HuffmanTable<const N: usize> {
    class: Class,
    /// Indexed by the next `bits` bits. When a code and its extra
    /// bits fit, `(value << 16) | (run << 8) | total bits`, with the value
    /// already sign-extended. For AC end-of-block the run is [`EOB_RUN`]
    /// and for ZRL 15, both with value 0. 0 means "use the slow path".
    fast: [i32; N],
    /// Indexed by the next `bits` bits: `(code length << 8) | symbol` for
    /// codes up to `bits` long, otherwise 0.
    lookup: [u16; N],
    /// Largest code of each length (index = length), or -1.
    max_code: [i32; 17],
    /// `symbol index - code` for the codes of each length.
    value_offset: [i32; 17],
    values: [u8; 256],
    count: usize,
}

impl<const N: usize> HuffmanTable<N> {
    /// Bits indexed by `fast` and `lookup`.
    const BITS: u32 = N.trailing_zeros();

    /// Builds a table from a DHT segment's 16 code-length counts and symbols.
    pub fn new(class: Class, counts: &[u8; 16], symbols: &[u8]) -> Result<Self, JpegError> {
        let bits = Self::BITS;
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        if total > 256 || symbols.len() != total {
            return Err(JpegError::InvalidHuffmanTable);
        }
        // DC difference categories above 15 cannot be coded (libjpeg makes
        // the same check).
        if class == Class::Dc && symbols.iter().any(|&s| s > 15) {
            return Err(JpegError::InvalidHuffmanTable);
        }

        let mut table = HuffmanTable {
            class,
            fast: [0; N],
            lookup: [0; N],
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
                    if length <= bits {
                        let shift = bits - length;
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
            let entry = table.lookup[i];
            if entry == 0 {
                continue;
            }
            let (length, symbol) = ((entry >> 8) as u32, (entry & 0xFF) as u32);
            let (run, size) = match class {
                Class::Dc => (0, symbol),
                Class::Ac => (symbol >> 4, symbol & 15),
            };
            if class == Class::Ac && size == 0 {
                // ZRL (16 zeros) or end of block (libjpeg treats every
                // `R/0` other than ZRL as end of block).
                let run = if run == 15 { 15 } else { EOB_RUN };
                *slot = ((run << 8) | length) as i32;
                continue;
            }
            if length + size > bits {
                continue;
            }
            let extra = (i as u32 >> (bits - length - size)) & ((1 << size) - 1);
            let value = extend(extra, size);
            *slot = (value << 16) | ((run << 8) | (length + size)) as i32;
        }
        Ok(table)
    }

    /// The combined lookup entry for the next bits (after
    /// [`BitReader::fill`]); see [`HuffmanTable::fast`].
    #[inline(always)]
    pub fn fast_entry(&self, reader: &BitReader) -> i32 {
        self.fast[reader.peek_filled(Self::BITS) as usize]
    }

    /// Decodes one coefficient the slow way, for codes the combined lookup
    /// does not cover. Returns `(run, value)` with the same meaning as a
    /// fast entry.
    #[inline(never)]
    pub fn decode_slow<'a>(
        &self,
        mut reader: BitReader<'a>,
    ) -> Result<(BitReader<'a>, u32, i32), JpegError> {
        let symbol = self.decode_symbol(&mut reader)? as u32;
        let (run, size) = match self.class {
            Class::Dc => (0, symbol),
            Class::Ac => (symbol >> 4, symbol & 15),
        };
        if self.class == Class::Ac && size == 0 {
            return Ok((reader, if run == 15 { 15 } else { EOB_RUN }, 0));
        }
        let value = if size == 0 {
            0
        } else {
            extend(reader.read(size), size)
        };
        Ok((reader, run, value))
    }

    fn decode_symbol(&self, reader: &mut BitReader) -> Result<u8, JpegError> {
        let entry = self.lookup[reader.peek(Self::BITS) as usize];
        if entry != 0 {
            reader.consume((entry >> 8) as u32);
            return Ok(entry as u8);
        }
        let bits = reader.peek(16) as i32;
        for length in Self::BITS + 1..=16 {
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

/// "Extend" (T.81 F.2.2.1): `size`-bit values below 2^(size-1) are negative.
#[inline(always)]
fn extend(v: u32, size: u32) -> i32 {
    if size == 0 {
        0
    } else if v < 1 << (size - 1) {
        v as i32 - ((1i32 << size) - 1)
    } else {
        v as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_tables() {
        let mut counts = [0u8; 16];
        counts[0] = 3; // three 1-bit codes cannot exist
        assert!(HuffmanTable::<FAST_8BIT>::new(Class::Ac, &counts, &[0, 1, 2]).is_err());
        counts[0] = 1;
        assert!(HuffmanTable::<FAST_8BIT>::new(Class::Dc, &counts, &[16]).is_err()); // DC category > 15
        assert!(HuffmanTable::<FAST_8BIT>::new(Class::Ac, &counts, &[0x16]).is_ok());
        assert!(HuffmanTable::<FAST_8BIT>::new(Class::Ac, &counts, &[0, 1]).is_err());
        // count mismatch
    }

    #[test]
    fn decodes_fast_and_slow_codes() {
        // AC table: "0" = 0x01 (run 0, size 1), "10" = EOB, and one
        // 12-bit code "110000000000" = 0x2A (run 2, size 10).
        let mut counts = [0u8; 16];
        counts[0] = 1;
        counts[1] = 1;
        counts[11] = 1;
        let t = HuffmanTable::<1024>::new(Class::Ac, &counts, &[0x01, 0x00, 0x2A]).unwrap();
        // 0 1 | 0 0 | 10 | 110000000000 1111111111 | ...
        let data = [
            0b0100_1011,
            0b0000_0000,
            0b0011_1111,
            0b1111_0000,
            0,
            0,
            0,
            0,
        ];
        let mut r = BitReader::new(&data, 0);
        r.fill();
        let e = t.fast_entry(&r);
        assert_eq!((e >> 16, (e >> 8) & 0xFF, e & 0xFF), (1, 0, 2));
        r.consume(2);
        let e = t.fast_entry(&r);
        assert_eq!((e >> 16, (e >> 8) & 0xFF, e & 0xFF), (-1, 0, 2));
        r.consume(2);
        let e = t.fast_entry(&r);
        assert_eq!((e >> 16, (e >> 8) as u32 & 0xFF, e & 0xFF), (0, EOB_RUN, 2));
        r.consume(2);
        assert_eq!(t.fast_entry(&r), 0);
        let (_, run, value) = t.decode_slow(r).unwrap();
        assert_eq!((run, value), (2, 1023));
    }
}
