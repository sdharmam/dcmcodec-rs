//! Inverse discrete wavelet transforms (T.800 Annex F): the reversible 5/3
//! (integer) and irreversible 9/7 (float) filters, by lifting, with
//! symmetric extension at the borders.
//!
//! Coefficients sit in the tile component buffer in the usual
//! "deinterleaved" layout: at each level the low-pass half of a row or
//! column comes first, then the high-pass half. Each level is synthesised
//! horizontally (every row) and then vertically (every column), as in
//! F.3.2. Columns are processed in strips so that the vertical lifting
//! steps run over contiguous rows.

use alloc::vec;
use alloc::vec::Vec;

use crate::tile::Rect;

/// 9/7 lifting constants as used by OpenJPEG (its "two_invK" scales the
/// high-pass band; the step sizes compensate, see `tile.rs`).
const ALPHA: f32 = -1.586_134_3;
const BETA: f32 = -0.052_980_118;
const GAMMA: f32 = 0.882_911_1;
const DELTA: f32 = 0.443_506_87;
const K: f32 = 1.230_174_1;
const TWO_INV_K: f32 = 1.625_732_4;

/// Width of the column strips of the vertical pass.
const STRIP: usize = 32;

/// Sample type of a transform: `i32` for 5/3, `f32` for 9/7.
pub(crate) trait Lifting: Copy + Default {
    /// Synthesises one line. `low` (`sn` samples) and `high` (`dn`
    /// samples) are lifted in place, then interleaved into `out`. `cas` is
    /// the parity of the first sample's coordinate (1 = the line starts with
    /// a high-pass sample).
    fn line(low: &mut [Self], high: &mut [Self], out: &mut [Self], cas: bool);
    /// Same for `width`-wide row vectors: `low` holds `sn` rows, `high` holds
    /// `dn` rows and `out` receives `sn + dn` rows, all with stride `width`.
    fn rows(
        low: &[Self],
        high: &[Self],
        out: &mut [Self],
        sn: usize,
        dn: usize,
        width: usize,
        cas: bool,
    );
}

#[inline(always)]
fn clamp_index(i: isize, n: usize) -> usize {
    i.clamp(0, n as isize - 1) as usize
}

impl Lifting for i32 {
    fn line(low: &mut [i32], high: &mut [i32], out: &mut [i32], cas: bool) {
        let (sn, dn) = (low.len(), high.len());
        if sn + dn == 1 {
            out[0] = if cas { high[0] / 2 } else { low[0] };
            return;
        }
        let p2 = |a: i32, b: i32| a.wrapping_add(b).wrapping_add(2) >> 2;
        if !cas {
            // L(j) -= (H(j-1) + H(j) + 2) >> 2, with H(-1) = H(0) and H(dn) = H(dn-1).
            low[0] = low[0].wrapping_sub(p2(high[0], high[0]));
            let m = sn.min(dn);
            for (l, w) in low[1..m].iter_mut().zip(high.windows(2)) {
                *l = l.wrapping_sub(p2(w[0], w[1]));
            }
            if sn > dn {
                low[sn - 1] = low[sn - 1].wrapping_sub(p2(high[dn - 1], high[dn - 1]));
            }
            // H(j) += (L(j) + L(j+1)) >> 1, with L(sn) = L(sn-1).
            for (h, w) in high.iter_mut().zip(low.windows(2)) {
                *h = h.wrapping_add(w[0].wrapping_add(w[1]) >> 1);
            }
            if dn >= sn {
                high[sn - 1] =
                    high[sn - 1].wrapping_add(low[sn - 1].wrapping_add(low[sn - 1]) >> 1);
            }
            for (j, &l) in low.iter().enumerate() {
                out[2 * j] = l;
            }
            for (j, &h) in high.iter().enumerate() {
                out[2 * j + 1] = h;
            }
        } else {
            // L(j) -= (H(j) + H(j+1) + 2) >> 2, with H(dn) = H(dn-1).
            for (l, w) in low.iter_mut().zip(high.windows(2)) {
                *l = l.wrapping_sub(p2(w[0], w[1]));
            }
            if sn >= dn {
                low[dn - 1] = low[dn - 1].wrapping_sub(p2(high[dn - 1], high[dn - 1]));
            }
            // H(j) += (L(j-1) + L(j)) >> 1, with L(-1) = L(0) and L(sn) = L(sn-1).
            high[0] = high[0].wrapping_add(low[0].wrapping_add(low[0]) >> 1);
            let m = dn.min(sn);
            for (h, w) in high[1..m].iter_mut().zip(low.windows(2)) {
                *h = h.wrapping_add(w[0].wrapping_add(w[1]) >> 1);
            }
            if dn > sn {
                high[dn - 1] =
                    high[dn - 1].wrapping_add(low[sn - 1].wrapping_add(low[sn - 1]) >> 1);
            }
            for (j, &h) in high.iter().enumerate() {
                out[2 * j] = h;
            }
            for (j, &l) in low.iter().enumerate() {
                out[2 * j + 1] = l;
            }
        }
    }

    fn rows(low: &[i32], high: &[i32], out: &mut [i32], sn: usize, dn: usize, w: usize, cas: bool) {
        let n = sn + dn;
        if n == 1 {
            for x in 0..w {
                out[x] = if cas { high[x] / 2 } else { low[x] };
            }
            return;
        }
        let (lo_par, hi_par) = if cas { (1, 0) } else { (0, 1) };
        // Low-pass rows first.
        for j in 0..sn {
            let (ja, jb) = if cas {
                (j, (j + 1).min(dn - 1))
            } else {
                (clamp_index(j as isize - 1, dn), j.min(dn - 1))
            };
            let (a, b) = (&high[ja * w..ja * w + w], &high[jb * w..jb * w + w]);
            let l = &low[j * w..j * w + w];
            let o = &mut out[(2 * j + lo_par) * w..(2 * j + lo_par) * w + w];
            for x in 0..w {
                o[x] = l[x].wrapping_sub(a[x].wrapping_add(b[x]).wrapping_add(2) >> 2);
            }
        }
        for j in 0..dn {
            let (ja, jb) = if cas {
                (clamp_index(j as isize - 1, sn), j.min(sn - 1))
            } else {
                (j, (j + 1).min(sn - 1))
            };
            let ra = 2 * ja + lo_par;
            let rb = 2 * jb + lo_par;
            let ro = 2 * j + hi_par;
            let h = &high[j * w..j * w + w];
            for x in 0..w {
                let v = out[ra * w + x].wrapping_add(out[rb * w + x]) >> 1;
                out[ro * w + x] = h[x].wrapping_add(v);
            }
        }
    }
}

/// One 9/7 lifting step: `out[target rows] += (left + right) · c`.
impl Lifting for f32 {
    fn line(low: &mut [f32], high: &mut [f32], out: &mut [f32], cas: bool) {
        let (sn, dn) = (low.len(), high.len());
        if sn + dn == 1 {
            out[0] = if cas { high[0] } else { low[0] };
            return;
        }
        low.iter_mut().for_each(|v| *v *= K);
        high.iter_mut().for_each(|v| *v *= TWO_INV_K);
        // Each step adds (left + right) * c to one parity, the neighbours
        // mirrored at the ends, exactly as OpenJPEG computes it.
        if !cas {
            lift_even(low, high, -DELTA);
            lift_odd(high, low, -GAMMA);
            lift_even(low, high, -BETA);
            lift_odd(high, low, -ALPHA);
            for (j, &l) in low.iter().enumerate() {
                out[2 * j] = l;
            }
            for (j, &h) in high.iter().enumerate() {
                out[2 * j + 1] = h;
            }
        } else {
            lift_odd(low, high, -DELTA);
            lift_even(high, low, -GAMMA);
            lift_odd(low, high, -BETA);
            lift_even(high, low, -ALPHA);
            for (j, &h) in high.iter().enumerate() {
                out[2 * j] = h;
            }
            for (j, &l) in low.iter().enumerate() {
                out[2 * j + 1] = l;
            }
        }
    }

    fn rows(low: &[f32], high: &[f32], out: &mut [f32], sn: usize, dn: usize, w: usize, cas: bool) {
        let n = sn + dn;
        if n == 1 {
            out[..w].copy_from_slice(if cas { &high[..w] } else { &low[..w] });
            return;
        }
        let (lp, hp) = if cas { (1, 0) } else { (0, 1) };
        for j in 0..sn {
            let o = (2 * j + lp) * w;
            for x in 0..w {
                out[o + x] = low[j * w + x] * K;
            }
        }
        for j in 0..dn {
            let o = (2 * j + hp) * w;
            for x in 0..w {
                out[o + x] = high[j * w + x] * TWO_INV_K;
            }
        }
        let step = |out: &mut [f32], parity: usize, c: f32| {
            let mut i = parity;
            while i < n {
                let l = if i == 0 { 1 } else { i - 1 };
                let r = if i + 1 < n { i + 1 } else { i - 1 };
                for x in 0..w {
                    let v = (out[l * w + x] + out[r * w + x]) * c;
                    out[i * w + x] += v;
                }
                i += 2;
            }
        };
        step(out, lp, -DELTA);
        step(out, hp, -GAMMA);
        step(out, lp, -BETA);
        step(out, hp, -ALPHA);
    }
}

/// Lifting step for samples that come first in each pair: `t(j) += (o(j-1)
/// + o(j)) · c`, mirroring `o(-1) = o(0)` and `o(n) = o(n-1)`.
fn lift_even(t: &mut [f32], o: &[f32], c: f32) {
    let (n, m) = (t.len(), o.len());
    if m == 0 {
        return;
    }
    t[0] += (o[0] + o[0]) * c;
    let k = n.min(m);
    for (v, w) in t[1..k].iter_mut().zip(o.windows(2)) {
        *v += (w[0] + w[1]) * c;
    }
    if n > m {
        t[n - 1] += (o[m - 1] + o[m - 1]) * c;
    }
}

/// Lifting step for samples that come second in each pair: `t(j) += (o(j)
/// + o(j+1)) · c`, mirroring `o(m) = o(m-1)`.
fn lift_odd(t: &mut [f32], o: &[f32], c: f32) {
    let (n, m) = (t.len(), o.len());
    if m == 0 {
        return;
    }
    for (v, w) in t.iter_mut().zip(o.windows(2)) {
        *v += (w[0] + w[1]) * c;
    }
    if n >= m {
        t[m - 1] += (o[m - 1] + o[m - 1]) * c;
    }
}

/// Inverse transform of one tile component, in place. `resolutions` holds
/// the rectangle of every resolution level, lowest first; `stride` is the
/// buffer's row length.
pub(crate) fn inverse<T: Lifting>(buf: &mut [T], stride: usize, resolutions: &[Rect]) {
    let max_w = resolutions
        .iter()
        .map(|r| r.width() as usize)
        .max()
        .unwrap_or(0);
    let max_h = resolutions
        .iter()
        .map(|r| r.height() as usize)
        .max()
        .unwrap_or(0);
    let mut line = vec![T::default(); max_w.max(max_h)];
    let mut col_in: Vec<T> = vec![T::default(); max_h * STRIP];
    let mut col_out: Vec<T> = vec![T::default(); max_h * STRIP];
    for pair in resolutions.windows(2) {
        let (lower, cur) = (&pair[0], &pair[1]);
        let (w, h) = (cur.width() as usize, cur.height() as usize);
        if w == 0 || h == 0 {
            continue;
        }
        let sn = lower.width() as usize;
        let cas = cur.x0 & 1 == 1;
        // Horizontal synthesis of every row.
        for y in 0..h {
            let row = &mut buf[y * stride..y * stride + w];
            let (low, high) = row.split_at_mut(sn);
            T::line(low, high, &mut line[..w], cas);
            row.copy_from_slice(&line[..w]);
        }
        // Vertical synthesis, a strip of columns at a time.
        let (vsn, vdn) = (lower.height() as usize, h - lower.height() as usize);
        let vcas = cur.y0 & 1 == 1;
        let mut x0 = 0;
        while x0 < w {
            let sw = STRIP.min(w - x0);
            for y in 0..h {
                col_in[y * sw..y * sw + sw]
                    .copy_from_slice(&buf[y * stride + x0..y * stride + x0 + sw]);
            }
            let (low, high) = col_in[..h * sw].split_at(vsn * sw);
            T::rows(low, high, &mut col_out[..h * sw], vsn, vdn, sw, vcas);
            for y in 0..h {
                buf[y * stride + x0..y * stride + x0 + sw]
                    .copy_from_slice(&col_out[y * sw..y * sw + sw]);
            }
            x0 += sw;
        }
    }
}
