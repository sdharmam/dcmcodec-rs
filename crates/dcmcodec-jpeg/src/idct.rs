//! Accurate integer inverse DCT: libjpeg's `jpeg_idct_islow` (the
//! Loeffler–Ligtenberg–Moschytz algorithm with 13-bit fixed-point
//! constants), reproduced exactly so the output is bit-identical to
//! libjpeg-turbo's default IDCT.
//!
//! Both passes are written over eight "lanes" (columns in the first pass,
//! rows in the second) so the compiler can vectorise them. Blocks whose
//! non-zero coefficients all lie in the top-left 4×4 corner, and DC-only
//! blocks, take shorter paths that give the same results.

/// Sample types: `u8` for 8-bit images, `u16` for 12-bit images.
pub(crate) trait Sample: Copy + Default + Send + Sync + 'static {
    /// libjpeg's `PASS1_BITS` for this precision.
    const PASS1_BITS: u32;
    /// Largest sample value.
    const MAX: i32;
    /// `MAX / 2 + 1`, the level shift.
    const CENTER: i32 = Self::MAX / 2 + 1;
    /// libjpeg's post-IDCT range limit: descaled IDCT output (before the
    /// level shift) to a sample.
    fn from_idct(v: i32) -> Self;
    /// Clamps to `0..=MAX`.
    fn clamp(v: i32) -> Self;
    fn get(self) -> i32;
    /// libjpeg's YCbCr to RGB conversion of one row.
    fn ycc_row(
        y: &[Self],
        cb: &[Self],
        cr: &[Self],
        r: &mut [Self],
        g: &mut [Self],
        b: &mut [Self],
    ) {
        crate::output::ycc_row_generic(y, cb, cr, r, g, b)
    }
}

impl Sample for u8 {
    #[inline(always)]
    fn ycc_row(y: &[u8], cb: &[u8], cr: &[u8], r: &mut [u8], g: &mut [u8], b: &mut [u8]) {
        crate::output::ycc_row_u8(y, cb, cr, r, g, b)
    }
    const PASS1_BITS: u32 = 2;
    const MAX: i32 = 255;
    #[inline(always)]
    fn from_idct(v: i32) -> u8 {
        // libjpeg-turbo's NEON and SSE2 IDCTs saturate, which matches the C
        // range-limit table on every value a valid stream can produce.
        (v + 128).clamp(0, 255) as u8
    }
    #[inline(always)]
    fn clamp(v: i32) -> u8 {
        v.clamp(0, 255) as u8
    }
    #[inline(always)]
    fn get(self) -> i32 {
        self as i32
    }
}

impl Sample for u16 {
    const PASS1_BITS: u32 = 1;
    const MAX: i32 = 4095;
    #[inline(always)]
    fn from_idct(v: i32) -> u16 {
        // libjpeg-turbo has no SIMD 12-bit IDCT; its C range-limit table
        // wraps values modulo 4 * 4096 before clamping. Do the same.
        let wrapped = ((v + 8192) & 16383) - 8192;
        (wrapped + 2048).clamp(0, 4095) as u16
    }
    #[inline(always)]
    fn clamp(v: i32) -> u16 {
        v.clamp(0, 4095) as u16
    }
    #[inline(always)]
    fn get(self) -> i32 {
        self as i32
    }
}

const CONST_BITS: u32 = 13;
const FIX_0_298631336: i32 = 2446;
const FIX_0_390180644: i32 = 3196;
const FIX_0_541196100: i32 = 4433;
const FIX_0_765366865: i32 = 6270;
const FIX_0_899976223: i32 = 7373;
const FIX_1_175875602: i32 = 9633;
const FIX_1_501321110: i32 = 12299;
const FIX_1_847759065: i32 = 15137;
const FIX_1_961570560: i32 = 16069;
const FIX_2_053119869: i32 = 16819;
const FIX_2_562915447: i32 = 20995;
const FIX_3_072711026: i32 = 25172;

type Lanes = [i32; 8];

/// One 8-point inverse DCT on eight lanes at once: `x[k]` holds input
/// frequency `k` of every lane. Results are descaled by `shift` bits with
/// rounding. With `HALF`, inputs 4..8 are known to be zero.
///
/// Wrapping arithmetic: valid streams never overflow (libjpeg uses the
/// same 32-bit arithmetic in its SIMD code), and hostile ones must not
/// panic.
#[inline(always)]
fn kernel<const HALF: bool>(x: &[Lanes; 8], shift: u32) -> [Lanes; 8] {
    let round = 1i32 << (shift - 1);
    let mut o = [[0i32; 8]; 8];
    for l in 0..8 {
        let (x0, x1, x2, x3) = (x[0][l], x[1][l], x[2][l], x[3][l]);
        let (x4, x5, x6, x7) = if HALF {
            (0, 0, 0, 0)
        } else {
            (x[4][l], x[5][l], x[6][l], x[7][l])
        };
        // Even part.
        let z1 = x2.wrapping_add(x6).wrapping_mul(FIX_0_541196100);
        let tmp2 = z1.wrapping_add(x6.wrapping_mul(-FIX_1_847759065));
        let tmp3 = z1.wrapping_add(x2.wrapping_mul(FIX_0_765366865));
        let tmp0 = x0.wrapping_add(x4).wrapping_shl(CONST_BITS);
        let tmp1 = x0.wrapping_sub(x4).wrapping_shl(CONST_BITS);
        let tmp10 = tmp0.wrapping_add(tmp3);
        let tmp13 = tmp0.wrapping_sub(tmp3);
        let tmp11 = tmp1.wrapping_add(tmp2);
        let tmp12 = tmp1.wrapping_sub(tmp2);
        // Odd part.
        let (t0, t1, t2, t3) = (x7, x5, x3, x1);
        let z1 = t0.wrapping_add(t3);
        let z2 = t1.wrapping_add(t2);
        let z3 = t0.wrapping_add(t2);
        let z4 = t1.wrapping_add(t3);
        let z5 = z3.wrapping_add(z4).wrapping_mul(FIX_1_175875602);
        let t0 = t0.wrapping_mul(FIX_0_298631336);
        let t1 = t1.wrapping_mul(FIX_2_053119869);
        let t2 = t2.wrapping_mul(FIX_3_072711026);
        let t3 = t3.wrapping_mul(FIX_1_501321110);
        let z1 = z1.wrapping_mul(-FIX_0_899976223);
        let z2 = z2.wrapping_mul(-FIX_2_562915447);
        let z3 = z3.wrapping_mul(-FIX_1_961570560).wrapping_add(z5);
        let z4 = z4.wrapping_mul(-FIX_0_390180644).wrapping_add(z5);
        let t0 = t0.wrapping_add(z1).wrapping_add(z3);
        let t1 = t1.wrapping_add(z2).wrapping_add(z4);
        let t2 = t2.wrapping_add(z2).wrapping_add(z3);
        let t3 = t3.wrapping_add(z1).wrapping_add(z4);

        let d = |v: i32| v.wrapping_add(round) >> shift;
        o[0][l] = d(tmp10.wrapping_add(t3));
        o[7][l] = d(tmp10.wrapping_sub(t3));
        o[1][l] = d(tmp11.wrapping_add(t2));
        o[6][l] = d(tmp11.wrapping_sub(t2));
        o[2][l] = d(tmp12.wrapping_add(t1));
        o[5][l] = d(tmp12.wrapping_sub(t1));
        o[3][l] = d(tmp13.wrapping_add(t0));
        o[4][l] = d(tmp13.wrapping_sub(t0));
    }
    o
}

#[inline(always)]
fn transpose(m: &[Lanes; 8]) -> [Lanes; 8] {
    let mut t = [[0i32; 8]; 8];
    for (r, row) in m.iter().enumerate() {
        for (c, &v) in row.iter().enumerate() {
            t[c][r] = v;
        }
    }
    t
}

/// Inverse DCT of one dequantised block (natural order), written as 8 rows
/// of 8 samples to `out[row * stride ..]`.
///
/// `last` is the zigzag index of the last non-zero coefficient (0 for a
/// DC-only block).
#[inline(always)]
pub(crate) fn idct_block<S: Sample>(coef: &[i32; 64], last: usize, out: &mut [S], stride: usize) {
    if last == 0 {
        // Only DC: every pass reduces to a shift (exactly what the full
        // computation gives).
        let ws = coef[0].wrapping_shl(S::PASS1_BITS);
        let shift = S::PASS1_BITS + 3;
        let v = S::from_idct(ws.wrapping_add(1 << (shift - 1)) >> shift);
        for row in out.chunks_mut(stride).take(8) {
            row[..8].fill(v);
        }
        return;
    }
    // Zigzag positions 0..=9 are exactly the top-left 4x4 corner's first
    // ten; anything later may be outside it.
    if last <= 9 {
        idct::<S, true>(coef, out, stride)
    } else {
        idct::<S, false>(coef, out, stride)
    }
}

#[inline(always)]
fn idct<S: Sample, const HALF: bool>(coef: &[i32; 64], out: &mut [S], stride: usize) {
    // Pass 1: columns. Lanes are columns, x[k] is row k of the block.
    let mut x = [[0i32; 8]; 8];
    for (k, lanes) in x.iter_mut().enumerate() {
        lanes.copy_from_slice(&coef[k * 8..k * 8 + 8]);
    }
    let ws = kernel::<HALF>(&x, CONST_BITS - S::PASS1_BITS);
    // Pass 2: rows. Lanes are rows; input k is column k of the workspace.
    // (With HALF, columns 4..8 of the workspace are zero.)
    let y = kernel::<HALF>(&transpose(&ws), CONST_BITS + S::PASS1_BITS + 3);
    // y[c][r] is the sample at row r, column c.
    for (r, row) in out.chunks_mut(stride).take(8).enumerate() {
        for (c, dst) in row[..8].iter_mut().enumerate() {
            *dst = S::from_idct(y[c][r]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// libjpeg's scalar `jpeg_idct_islow`, transcribed directly (with its
    /// zero-column and zero-row shortcuts), as an oracle.
    fn reference(coef: &[i32; 64], pass1_bits: u32) -> [i32; 64] {
        fn one(v: [i32; 8], shift: u32) -> [i32; 8] {
            let r = |x: i64| ((x + (1i64 << (shift - 1))) >> shift) as i32;
            let (z2, z3) = (v[2] as i64, v[6] as i64);
            let z1 = (z2 + z3) * 4433;
            let tmp2 = z1 + z3 * -15137;
            let tmp3 = z1 + z2 * 6270;
            let tmp0 = (v[0] as i64 + v[4] as i64) << 13;
            let tmp1 = (v[0] as i64 - v[4] as i64) << 13;
            let (tmp10, tmp13, tmp11, tmp12) = (tmp0 + tmp3, tmp0 - tmp3, tmp1 + tmp2, tmp1 - tmp2);
            let (t0, t1, t2, t3) = (v[7] as i64, v[5] as i64, v[3] as i64, v[1] as i64);
            let (z1, z2, z3, z4) = (t0 + t3, t1 + t2, t0 + t2, t1 + t3);
            let z5 = (z3 + z4) * 9633;
            let (t0, t1, t2, t3) = (t0 * 2446, t1 * 16819, t2 * 25172, t3 * 12299);
            let (z1, z2) = (z1 * -7373, z2 * -20995);
            let (z3, z4) = (z3 * -16069 + z5, z4 * -3196 + z5);
            let (t0, t1, t2, t3) = (t0 + z1 + z3, t1 + z2 + z4, t2 + z2 + z3, t3 + z1 + z4);
            [
                r(tmp10 + t3),
                r(tmp11 + t2),
                r(tmp12 + t1),
                r(tmp13 + t0),
                r(tmp13 - t0),
                r(tmp12 - t1),
                r(tmp11 - t2),
                r(tmp10 - t3),
            ]
        }
        let mut ws = [0i32; 64];
        for c in 0..8 {
            let col: [i32; 8] = core::array::from_fn(|k| coef[k * 8 + c]);
            let o = if col[1..].iter().all(|&v| v == 0) {
                [col[0] << pass1_bits; 8]
            } else {
                one(col, 13 - pass1_bits)
            };
            for k in 0..8 {
                ws[k * 8 + c] = o[k];
            }
        }
        let mut out = [0i32; 64];
        for r in 0..8 {
            let row: [i32; 8] = core::array::from_fn(|k| ws[r * 8 + k]);
            let shift = pass1_bits + 3;
            let o = if row[1..].iter().all(|&v| v == 0) {
                [(row[0] + (1 << (shift - 1))) >> shift; 8]
            } else {
                one(row, 13 + pass1_bits + 3)
            };
            out[r * 8..r * 8 + 8].copy_from_slice(&o);
        }
        out
    }

    #[test]
    fn matches_libjpeg_islow_on_random_blocks() {
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case in 0..20_000 {
            let mut coef = [0i32; 64];
            let dense = case % 3;
            for (i, c) in coef.iter_mut().enumerate() {
                let keep = match dense {
                    0 => i == 0,
                    1 => i % 8 < 4 && i / 8 < 4,
                    _ => true,
                };
                if keep && next() % 3 != 0 {
                    // Dequantised 8-bit coefficients stay within about ±2^14.
                    *c = (next() % 4096) as i32 - 2048;
                    if i == 0 {
                        *c *= 4;
                    }
                }
            }
            let last = match dense {
                0 => 0,
                1 => 9,
                _ => 63,
            };
            let mut out = [0u8; 64];
            idct_block::<u8>(&coef, last, &mut out, 8);
            let want = reference(&coef, 2);
            for (o, w) in out.iter().zip(want) {
                assert_eq!(*o, (w + 128).clamp(0, 255) as u8, "case {case}");
            }
            let mut out = [0u16; 64];
            let coef12 = coef.map(|c| c * 8);
            idct_block::<u16>(&coef12, last, &mut out, 8);
            let want = reference(&coef12, 1);
            for (o, w) in out.iter().zip(want) {
                // Random dense blocks overshoot; the C range-limit table wraps.
                assert_eq!(*o, u16::from_idct(w), "case {case} (12-bit)");
            }
        }
    }
}
