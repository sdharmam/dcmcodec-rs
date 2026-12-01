//! HTJ2K code-block decoder (ITU-T T.814): the cleanup pass (MEL, VLC and
//! MagSgn bit-streams) and the SigProp and MagRef refinement passes.
//!
//! Output uses the same representation as the classic decoder (`t1.rs`):
//! signed values with one fractional bit, so `2·|value| + 1` for a sample
//! decoded down to bit-plane 0 (the bin centre). The structure follows
//! OpenJPEG's and OpenJPH's decoders (both by Aous Naman), written out
//! without their pointer arithmetic.

use alloc::vec;
use alloc::vec::Vec;

use crate::ht_tables::{VLC0, VLC1};
use crate::tile::Segment;
use crate::J2kError;

/// Forward bit reader (MagSgn and SigProp): LSB first; a byte following
/// 0xFF carries 7 bits. Past the end it reads `fill` bytes.
struct Forward<'a> {
    data: &'a [u8],
    pos: usize,
    tmp: u64,
    bits: u32,
    unstuff: bool,
    fill: u8,
}

impl<'a> Forward<'a> {
    fn new(data: &'a [u8], fill: u8) -> Self {
        let mut f = Forward {
            data,
            pos: 0,
            tmp: 0,
            bits: 0,
            unstuff: false,
            fill,
        };
        f.refill();
        f
    }
    #[inline(always)]
    fn refill(&mut self) {
        while self.bits <= 56 {
            let b = match self.data.get(self.pos) {
                Some(&b) => {
                    self.pos += 1;
                    b
                }
                None => self.fill,
            };
            let (v, n) = if self.unstuff { (b & 0x7F, 7) } else { (b, 8) };
            self.tmp |= (v as u64) << self.bits;
            self.bits += n;
            self.unstuff = b == 0xFF;
        }
    }
    #[inline(always)]
    fn peek(&mut self) -> u32 {
        if self.bits < 32 {
            self.refill();
        }
        self.tmp as u32
    }
    #[inline(always)]
    fn advance(&mut self, n: u32) {
        self.tmp >>= n;
        self.bits -= n;
    }
    #[inline(always)]
    fn bit(&mut self) -> u32 {
        let b = self.peek() & 1;
        self.advance(1);
        b
    }
}

/// Backward bit reader (VLC and MagRef): reads bytes from the end towards
/// `lo`, LSB first; a byte whose 7 LSBs are all 1 after a byte above 0x8F
/// carries 7 bits. Past the end it reads zeros.
struct Backward<'a> {
    data: &'a [u8],
    /// Next byte to read; reading stops below `lo`.
    pos: isize,
    lo: isize,
    tmp: u64,
    bits: u32,
    unstuff: bool,
}

impl<'a> Backward<'a> {
    #[inline(always)]
    fn refill(&mut self) {
        while self.bits <= 56 {
            let b = if self.pos >= self.lo {
                let v = self.data[self.pos as usize];
                self.pos -= 1;
                v
            } else {
                0
            };
            let (v, n) = if self.unstuff && b & 0x7F == 0x7F {
                (b & 0x7F, 7)
            } else {
                (b, 8)
            };
            self.tmp |= (v as u64) << self.bits;
            self.bits += n;
            self.unstuff = b > 0x8F;
        }
    }
    #[inline(always)]
    fn peek(&mut self) -> u32 {
        if self.bits < 32 {
            self.refill();
        }
        self.tmp as u32
    }
    #[inline(always)]
    fn advance(&mut self, n: u32) {
        self.tmp >>= n;
        self.bits -= n;
    }
    #[inline(always)]
    fn bit(&mut self) -> u32 {
        let b = self.peek() & 1;
        self.advance(1);
        b
    }
}

/// MEL decoder (T.814 7.3.3): an adaptive run-length code, MSB first.
struct Mel<'a> {
    data: &'a [u8],
    pos: usize,
    end: usize,
    byte: u32,
    bits: u32,
    unstuff: bool,
    k: usize,
    run: u32,
    one_pending: bool,
}

const MEL_E: [u32; 13] = [0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 4, 5];

impl<'a> Mel<'a> {
    #[inline(always)]
    fn bit(&mut self) -> u32 {
        if self.bits == 0 {
            let b = if self.pos < self.end {
                let mut v = self.data[self.pos];
                if self.pos + 1 == self.end {
                    // The last byte is shared with the VLC segment.
                    v |= 0x0F;
                }
                self.pos += 1;
                v
            } else {
                0xFF
            };
            self.bits = if self.unstuff { 7 } else { 8 };
            self.unstuff = b == 0xFF;
            self.byte = b as u32;
        }
        self.bits -= 1;
        (self.byte >> self.bits) & 1
    }

    /// Decodes the next MEL event (`true` = significant).
    fn event(&mut self) -> bool {
        if self.run > 0 {
            self.run -= 1;
            return false;
        }
        if self.one_pending {
            self.one_pending = false;
            return true;
        }
        let e = MEL_E[self.k];
        if self.bit() == 1 {
            // A full run of 2^e zero events.
            self.run = (1 << e) - 1;
            self.k = (self.k + 1).min(12);
            false
        } else {
            let mut r = 0u32;
            for _ in 0..e {
                r = (r << 1) | self.bit();
            }
            self.k = self.k.saturating_sub(1);
            if r > 0 {
                self.run = r - 1;
                self.one_pending = true;
                false
            } else {
                true
            }
        }
    }
}

/// U-VLC prefix table: `prefix length | suffix length << 2 | base << 5`,
/// indexed by the next 3 bits.
const UVLC_PREFIX: [u8; 8] = [
    3 | (5 << 2) | (5 << 5),
    1 | (1 << 5),
    2 | (2 << 5),
    1 | (1 << 5),
    3 | (1 << 2) | (3 << 5),
    1 | (1 << 5),
    2 | (2 << 5),
    1 | (1 << 5),
];

/// Decodes the U-VLC codewords of a quad pair in the initial row
/// (T.814 7.3.6). `mode` is `u_off0 | u_off1 << 1`, plus one when both are
/// set and the MEL event is 1. Returns `(bits consumed, U0, U1)` with
/// `U = u + 1`.
fn uvlc_initial(mut vlc: u32, mode: u32) -> (u32, u32, u32) {
    let mut consumed = 0;
    match mode {
        0 => (0, 1, 1),
        1 | 2 => {
            let d = UVLC_PREFIX[(vlc & 7) as usize] as u32;
            vlc >>= d & 3;
            consumed += d & 3;
            let suffix_len = (d >> 2) & 7;
            consumed += suffix_len;
            let u = (d >> 5) + (vlc & ((1 << suffix_len) - 1));
            if mode == 1 {
                (consumed, u + 1, 1)
            } else {
                (consumed, 1, u + 1)
            }
        }
        3 => {
            let d1 = UVLC_PREFIX[(vlc & 7) as usize] as u32;
            vlc >>= d1 & 3;
            consumed += d1 & 3;
            if d1 & 3 > 2 {
                // u0 > 2: u1 is coded with a single bit.
                let u1 = (vlc & 1) + 1 + 1;
                consumed += 1;
                vlc >>= 1;
                let suffix_len = (d1 >> 2) & 7;
                consumed += suffix_len;
                let u0 = (d1 >> 5) + (vlc & ((1 << suffix_len) - 1));
                (consumed, u0 + 1, u1)
            } else {
                let d2 = UVLC_PREFIX[(vlc & 7) as usize] as u32;
                vlc >>= d2 & 3;
                consumed += d2 & 3;
                let s1 = (d1 >> 2) & 7;
                consumed += s1;
                let u0 = (d1 >> 5) + (vlc & ((1 << s1) - 1));
                vlc >>= s1;
                let s2 = (d2 >> 2) & 7;
                consumed += s2;
                let u1 = (d2 >> 5) + (vlc & ((1 << s2) - 1));
                (consumed, u0 + 1, u1 + 1)
            }
        }
        _ => {
            // Both u_off set and MEL event 1: u = 2 + decoded value.
            let d1 = UVLC_PREFIX[(vlc & 7) as usize] as u32;
            vlc >>= d1 & 3;
            consumed += d1 & 3;
            let d2 = UVLC_PREFIX[(vlc & 7) as usize] as u32;
            vlc >>= d2 & 3;
            consumed += d2 & 3;
            let s1 = (d1 >> 2) & 7;
            consumed += s1;
            let u0 = (d1 >> 5) + (vlc & ((1 << s1) - 1));
            vlc >>= s1;
            let s2 = (d2 >> 2) & 7;
            consumed += s2;
            let u1 = (d2 >> 5) + (vlc & ((1 << s2) - 1));
            (consumed, u0 + 3, u1 + 3)
        }
    }
}

/// U-VLC decoding for the other rows (no MEL involvement).
fn uvlc_other(mut vlc: u32, mode: u32) -> (u32, u32, u32) {
    let mut consumed = 0;
    match mode {
        0 => (0, 1, 1),
        1 | 2 => {
            let d = UVLC_PREFIX[(vlc & 7) as usize] as u32;
            vlc >>= d & 3;
            consumed += d & 3;
            let suffix_len = (d >> 2) & 7;
            consumed += suffix_len;
            let u = (d >> 5) + (vlc & ((1 << suffix_len) - 1));
            if mode == 1 {
                (consumed, u + 1, 1)
            } else {
                (consumed, 1, u + 1)
            }
        }
        _ => {
            let d1 = UVLC_PREFIX[(vlc & 7) as usize] as u32;
            vlc >>= d1 & 3;
            consumed += d1 & 3;
            let d2 = UVLC_PREFIX[(vlc & 7) as usize] as u32;
            vlc >>= d2 & 3;
            consumed += d2 & 3;
            let s1 = (d1 >> 2) & 7;
            consumed += s1;
            let u0 = (d1 >> 5) + (vlc & ((1 << s1) - 1));
            vlc >>= s1;
            let s2 = (d2 >> 2) & 7;
            consumed += s2;
            let u1 = (d2 >> 5) + (vlc & ((1 << s2) - 1));
            (consumed, u0 + 1, u1 + 1)
        }
    }
}

/// Decodes one HT code-block of `w × h` samples into `out` (signed, one
/// fractional bit). `mb` is the sub-band's `Mb`, `zbp` the code-block's
/// missing MSBs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode(
    out: &mut Vec<i32>,
    w: usize,
    h: usize,
    data: &[u8],
    segments: &[Segment],
    mb: i32,
    zbp: u32,
    vcausal: bool,
) -> Result<(), J2kError> {
    out.clear();
    out.resize(w * h, 0);
    if segments.is_empty() || mb <= 0 {
        return Ok(());
    }
    if segments.len() > 2 || segments.iter().map(|s| s.passes).sum::<u32>() > 3 {
        return Err(J2kError::Unsupported(
            "HT code-block with more than one HT set",
        ));
    }
    if mb > 30 {
        return Err(J2kError::Unsupported(
            "more than 30 bit-planes in an HT code-block",
        ));
    }
    // In OpenJPEG's terms the HT "zero bit-planes" count is the tag-tree
    // value plus one: the cleanup pass ends at bit-plane `Mb - zbp`.
    let zbp = zbp as i32 + 1;
    if zbp > mb {
        return Err(J2kError::InvalidData(
            "more missing bit-planes than bit-planes",
        ));
    }
    let lcup = segments[0].len as usize;
    let mut num_passes = segments.iter().map(|s| s.passes).sum::<u32>();
    let lref = segments.get(1).map_or(0, |s| s.len as usize);
    if num_passes > 1 && lref == 0 {
        num_passes = 1;
    }
    if zbp == mb {
        num_passes = 1;
    }
    if lcup < 2 || lcup + lref > data.len() {
        return Err(J2kError::InvalidData("HT code-block lengths"));
    }
    let scup = ((data[lcup - 1] as usize) << 4) | (data[lcup - 2] & 0x0F) as usize;
    if scup < 2 || scup > lcup || scup > 4079 {
        return Err(J2kError::InvalidData("HT cleanup segment suffix length"));
    }
    // OpenJPEG's "p": the cleanup pass leaves bin centres at bit p-1 of the
    // one-fractional-bit representation.
    let p = (mb + 1 - zbp) as u32;
    let max_u = zbp as u32 + 1;

    let mut magsgn = Forward::new(&data[..lcup - scup], 0xFF);
    let mut mel = Mel {
        data,
        pos: lcup - scup,
        end: lcup - 1,
        byte: 0,
        bits: 0,
        unstuff: false,
        k: 0,
        run: 0,
        one_pending: false,
    };
    let mut vlc = {
        let d = data[lcup - 2];
        let mut tmp = (d >> 4) as u64;
        let mut bits = 4;
        if tmp & 7 == 7 {
            tmp &= 7;
            bits = 3;
        }
        Backward {
            data,
            pos: lcup as isize - 3,
            lo: (lcup - scup) as isize,
            tmp,
            bits,
            unstuff: (d | 0x0F) > 0x8F,
        }
    };

    // Sample values while decoding: sign in bit 31, magnitude below.
    let qw = w.div_ceil(2);
    let qh = h.div_ceil(2);
    // Line state per quad column: bit 7 = significance of the two bottom
    // samples above-left/above, bits 0-6 = their largest exponent E.
    let mut prev = vec![0u8; qw + 3];
    let mut cur = vec![0u8; qw + 3];
    let mut mags = vec![0u32; w * h];

    for qy in 0..qh {
        let y = 2 * qy;
        let initial = qy == 0;
        let bottom = y + 1 < h;
        let mut c_q = 0u32;
        cur.iter_mut().for_each(|v| *v = 0);
        let mut q = 0;
        while q < qw {
            let has2 = q + 1 < qw;
            let mut qinf = [0u32; 2];
            for (i, qi) in qinf.iter_mut().enumerate() {
                if i == 1 && !has2 {
                    break;
                }
                let qq = q + i;
                if !initial {
                    c_q |= (prev[qq] >> 7) as u32;
                    c_q |= ((prev[qq + 1] >> 5) & 4) as u32;
                }
                let bits = vlc.peek();
                let table = if initial { &VLC0 } else { &VLC1 };
                let mut v = table[((c_q << 7) | (bits & 0x7F)) as usize] as u32;
                if c_q == 0 && !mel.event() {
                    v = 0;
                }
                vlc.advance(v & 7);
                *qi = v;
                c_q = if initial {
                    ((v & 0x10) >> 4) | ((v & 0xE0) >> 5)
                } else {
                    ((v & 0x40) >> 5) | ((v & 0x80) >> 6)
                };
            }
            // Exponent bounds U for the pair.
            let mut mode = ((qinf[0] & 0x8) >> 3) | ((qinf[1] & 0x8) >> 2);
            let (consumed, mut u0, mut u1) = if initial {
                if mode == 3 && mel.event() {
                    mode = 4;
                }
                uvlc_initial(vlc.peek(), mode)
            } else {
                uvlc_other(vlc.peek(), mode)
            };
            vlc.advance(consumed);
            if !initial {
                // kappa = max(E_max - 1, 1) when more than one sample is
                // significant (T.814 equations 5 and 6).
                for (i, u) in [&mut u0, &mut u1].into_iter().enumerate() {
                    let rho = (qinf[i] >> 4) & 0xF;
                    if rho & rho.wrapping_sub(1) != 0 {
                        let qq = q + i;
                        let e = ((prev[qq] & 0x7F) as u32).max((prev[qq + 1] & 0x7F) as u32);
                        *u += e.saturating_sub(2);
                    }
                }
            }
            if u0 > max_u || u1 > max_u {
                return Err(J2kError::InvalidData(
                    "HT exponent bound exceeds the bit-planes",
                ));
            }
            // MagSgn: magnitudes and signs of significant samples.
            for (i, (&qi, uq)) in qinf.iter().zip([u0, u1]).enumerate() {
                let qq = q + i;
                if i == 1 && !has2 {
                    break;
                }
                let x = 2 * qq;
                let right = x + 1 < w;
                let rho = (qi >> 4) & 0xF;
                let mut allowed = 0xFu32;
                if !right {
                    allowed &= 0x3;
                }
                if !bottom {
                    allowed &= 0x5;
                }
                if rho & !allowed != 0 {
                    return Err(J2kError::InvalidData(
                        "HT significance outside the code-block",
                    ));
                }
                for k in 0..4u32 {
                    if rho & (1 << k) == 0 {
                        continue;
                    }
                    let ms = magsgn.peek();
                    let m_n = uq - ((qi >> (12 + k)) & 1);
                    magsgn.advance(m_n);
                    let mut v = (ms as u64) & ((1u64 << m_n) - 1);
                    v |= (((qi >> (8 + k)) & 1) as u64) << m_n;
                    v |= 1;
                    let mag = ((v + 2) << (p - 1)) & 0x7FFF_FFFF;
                    let sx = x + (k as usize >> 1);
                    let sy = y + (k as usize & 1);
                    mags[sy * w + sx] = ((ms & 1) << 31) | mag as u32;
                    if k & 1 == 1 {
                        // Bottom row: update the line state for the next row.
                        let e = (64 - v.leading_zeros()) as u8;
                        let slot = qq + (k as usize >> 1);
                        cur[slot] = 0x80 | (cur[slot] & 0x7F).max(e);
                    }
                }
            }
            q += 2;
        }
        core::mem::swap(&mut prev, &mut cur);
    }

    if num_passes > 1 {
        refine(&mut mags, w, h, data, lcup, lref, p, num_passes, vcausal);
    }

    for (o, &m) in out.iter_mut().zip(mags.iter()) {
        let mag = (m & 0x7FFF_FFFF) as i32;
        *o = if m >> 31 == 1 { -mag } else { mag };
    }
    Ok(())
}

/// SigProp (and, with three passes, MagRef) refinement of an HT
/// code-block.
#[allow(clippy::too_many_arguments)]
fn refine(
    mags: &mut [u32],
    w: usize,
    h: usize,
    data: &[u8],
    lcup: usize,
    lref: usize,
    p: u32,
    num_passes: u32,
    vcausal: bool,
) {
    let stride = w + 2;
    // Bit 0: significant after cleanup; bit 1: significant in SigProp.
    let mut sig = vec![0u8; stride * (h + 2)];
    for y in 0..h {
        for x in 0..w {
            if mags[y * w + x] & 0x7FFF_FFFF != 0 {
                sig[(y + 1) * stride + x + 1] = 1;
            }
        }
    }
    let seg = &data[lcup..lcup + lref];
    if num_passes > 2 {
        let mut mrp = Backward {
            data: seg,
            pos: lref as isize - 1,
            lo: 0,
            tmp: 0,
            bits: 0,
            unstuff: true,
        };
        let half = 1u32 << (p - 2);
        let mut y0 = 0;
        while y0 < h {
            for x in 0..w {
                for y in y0..(y0 + 4).min(h) {
                    if sig[(y + 1) * stride + x + 1] & 1 != 0 {
                        let bit = mrp.bit();
                        let m = &mut mags[y * w + x];
                        *m ^= (1 - bit) << (p - 1);
                        *m |= half;
                    }
                }
            }
            y0 += 4;
        }
    }
    let mut sp = Forward::new(seg, 0);
    let value = 3u32 << (p - 2);
    let mut newly: Vec<(usize, usize)> = Vec::with_capacity(16);
    let mut y0 = 0;
    while y0 < h {
        let y_end = (y0 + 4).min(h);
        let mut gx = 0;
        while gx < w {
            newly.clear();
            for x in gx..(gx + 4).min(w) {
                for y in y0..y_end {
                    let i = (y + 1) * stride + x + 1;
                    if sig[i] != 0 {
                        continue;
                    }
                    let mut nb = sig[i - stride - 1]
                        | sig[i - stride]
                        | sig[i - stride + 1]
                        | sig[i - 1]
                        | sig[i + 1];
                    let below = sig[i + stride - 1] | sig[i + stride] | sig[i + stride + 1];
                    if y + 1 < y_end || !vcausal {
                        nb |= below;
                    }
                    if nb == 0 {
                        continue;
                    }
                    if sp.bit() == 1 {
                        sig[i] = 2;
                        newly.push((x, y));
                    }
                }
            }
            for &(x, y) in &newly {
                mags[y * w + x] = (sp.bit() << 31) | value;
            }
            gx += 4;
        }
        y0 += 4;
    }
}
