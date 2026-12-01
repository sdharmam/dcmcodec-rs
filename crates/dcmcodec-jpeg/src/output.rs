//! From decoded component planes to the output frame: libjpeg's upsampling
//! (its default "fancy" triangle filter where libjpeg uses one, box
//! replication otherwise), optional YCbCr to RGB conversion, and writing
//! little-endian samples in interleaved or planar order.

use alloc::vec;
use alloc::vec::Vec;

use dcmcodec_core::{FrameInfo, PlanarConfiguration};

use crate::decode::Frame;
use crate::idct::Sample;
use crate::JpegError;

/// One component's samples at its own resolution, padded to whole MCUs.
pub(crate) struct Plane<S> {
    pub data: Vec<S>,
    pub stride: usize,
    /// Real width and height (T.81 A.1.1).
    pub width: usize,
    pub height: usize,
}

impl<S: Sample> Plane<S> {
    #[inline(always)]
    fn row(&self, y: usize) -> &[S] {
        &self.data[y * self.stride..y * self.stride + self.width]
    }
}

/// How a component is brought to full resolution. libjpeg-turbo's choice
/// (`jinit_upsampler`) with its default settings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Upsample {
    Full,
    H2V1Fancy,
    H1V2Fancy,
    H2V2Fancy,
    Box(usize, usize),
}

fn method(frame: &Frame, c: usize, width: usize) -> Upsample {
    let comp = &frame.components[c];
    match (frame.h_max / comp.h, frame.v_max / comp.v) {
        (1, 1) => Upsample::Full,
        // libjpeg falls back to box filtering for very narrow components.
        (2, 1) if width > 2 => Upsample::H2V1Fancy,
        (1, 2) => Upsample::H1V2Fancy,
        (2, 2) if width > 2 => Upsample::H2V2Fancy,
        (h, v) => Upsample::Box(h, v),
    }
}

/// Upsamples row `y` of component plane `p` into `buf` (at least the
/// output width), or returns the plane row itself when no upsampling is
/// needed.
#[inline(always)]
fn upsampled_row<'a, S: Sample>(
    p: &'a Plane<S>,
    how: Upsample,
    y: usize,
    buf: &'a mut [S],
    sums: &mut [i32],
) -> &'a [S] {
    let last = p.height - 1;
    let w = p.width;
    match how {
        Upsample::Full => return p.row(y),
        Upsample::Box(h, v) => {
            let src = p.row(y / v);
            for (chunk, &v) in buf.chunks_exact_mut(h).zip(src) {
                chunk.fill(v);
            }
        }
        Upsample::H2V1Fancy => h2v1_fancy(p.row(y), buf),
        Upsample::H1V2Fancy => {
            let (near, far, bias) = vertical_pair(p, y, last);
            for ((dst, &a), &b) in buf[..w].iter_mut().zip(near).zip(far) {
                *dst = S::clamp((a.get() * 3 + b.get() + bias) >> 2);
            }
        }
        Upsample::H2V2Fancy => {
            let (near, far, _) = vertical_pair(p, y, last);
            h2v2_fancy(near, far, sums, buf);
        }
    }
    buf
}

/// The nearer and further component rows for output row `y` of a
/// vertically doubled component, edge rows replicated (libjpeg's context
/// rows), and the rounding bias libjpeg uses for that output row.
#[inline(always)]
fn vertical_pair<S: Sample>(p: &Plane<S>, y: usize, last: usize) -> (&[S], &[S], i32) {
    let cy = y / 2;
    if y % 2 == 0 {
        (p.row(cy), p.row(cy.saturating_sub(1)), 1)
    } else {
        (p.row(cy), p.row((cy + 1).min(last)), 2)
    }
}

/// libjpeg's `h2v1_fancy_upsample`: each output sample is 3/4 of the nearer
/// input sample plus 1/4 of the further one. Needs at least 2 inputs and
/// room for `2 * src.len()` outputs.
#[inline(always)]
fn h2v1_fancy<S: Sample>(src: &[S], dst: &mut [S]) {
    let n = src.len();
    let dst = &mut dst[..2 * n];
    let first = src[0].get();
    dst[0] = src[0];
    dst[1] = S::clamp((first * 3 + src[1].get() + 2) >> 2);
    for (pair, w) in dst[2..2 * n - 2].chunks_exact_mut(2).zip(src.windows(3)) {
        let v = w[1].get() * 3;
        pair[0] = S::clamp((v + w[0].get() + 1) >> 2);
        pair[1] = S::clamp((v + w[2].get() + 2) >> 2);
    }
    let last = src[n - 1].get();
    dst[2 * n - 2] = S::clamp((last * 3 + src[n - 2].get() + 1) >> 2);
    dst[2 * n - 1] = src[n - 1];
}

/// libjpeg's `h2v2_fancy_upsample` for one output row: vertical 3:1
/// weighting of the nearer and further rows (into `sums`), then horizontal
/// 3:1. Needs at least 2 inputs and room for `2 * near.len()` outputs.
#[inline(always)]
fn h2v2_fancy<S: Sample>(near: &[S], far: &[S], sums: &mut [i32], dst: &mut [S]) {
    let n = near.len();
    let sums = &mut sums[..n];
    for ((s, &a), &b) in sums.iter_mut().zip(near).zip(far) {
        *s = a.get() * 3 + b.get();
    }
    let dst = &mut dst[..2 * n];
    dst[0] = S::clamp((sums[0] * 4 + 8) >> 4);
    dst[1] = S::clamp((sums[0] * 3 + sums[1] + 7) >> 4);
    for (pair, w) in dst[2..2 * n - 2].chunks_exact_mut(2).zip(sums.windows(3)) {
        let v = w[1] * 3;
        pair[0] = S::clamp((v + w[0] + 8) >> 4);
        pair[1] = S::clamp((v + w[2] + 7) >> 4);
    }
    dst[2 * n - 2] = S::clamp((sums[n - 1] * 3 + sums[n - 2] + 8) >> 4);
    dst[2 * n - 1] = S::clamp((sums[n - 1] * 4 + 7) >> 4);
}

/// libjpeg's `ycc_rgb_convert` (16-bit fixed point, `SCALEBITS` = 16).
#[inline(always)]
pub(crate) fn ycc_to_rgb<S: Sample>(y: i32, cb: i32, cr: i32) -> (S, S, S) {
    const ONE_HALF: i32 = 1 << 15;
    let (cb, cr) = (cb - S::CENTER, cr - S::CENTER);
    let r = y + ((91881 * cr + ONE_HALF) >> 16);
    let g = y + ((-22554 * cb + ONE_HALF - 46802 * cr) >> 16);
    let b = y + ((116130 * cb + ONE_HALF) >> 16);
    (S::clamp(r), S::clamp(g), S::clamp(b))
}

#[inline(always)]
fn put_sample<S: Sample, const BYTES: usize>(dst: &mut [u8], v: S) {
    if BYTES == 1 {
        dst[0] = v.get() as u8;
    } else {
        dst[..2].copy_from_slice(&(v.get() as u16).to_le_bytes());
    }
}

/// Writes one row of samples.
#[inline(always)]
fn put_row<S: Sample, const BYTES: usize>(dst: &mut [u8], row: &[S]) {
    if BYTES == 1 {
        for (d, &v) in dst.iter_mut().zip(row) {
            *d = v.get() as u8;
        }
    } else {
        for (d, &v) in dst.chunks_exact_mut(2).zip(row) {
            d.copy_from_slice(&(v.get() as u16).to_le_bytes());
        }
    }
}

/// Writes one row of three interleaved components.
#[inline(always)]
fn put_row3<S: Sample, const BYTES: usize>(dst: &mut [u8], a: &[S], b: &[S], c: &[S]) {
    for (d, ((&a, &b), &c)) in dst.chunks_exact_mut(3 * BYTES).zip(a.iter().zip(b).zip(c)) {
        if BYTES == 1 {
            d.copy_from_slice(&[a.get() as u8, b.get() as u8, c.get() as u8]);
        } else {
            let (a, b, c) = (a.get() as u16, b.get() as u16, c.get() as u16);
            let [a0, a1] = a.to_le_bytes();
            let [b0, b1] = b.to_le_bytes();
            let [c0, c1] = c.to_le_bytes();
            d.copy_from_slice(&[a0, a1, b0, b1, c0, c1]);
        }
    }
}

/// Converts one row from YCbCr to RGB, any precision. Kept out of line, with
/// plain indexed loops, so that it vectorises.
#[inline(never)]
pub(crate) fn ycc_row_generic<S: Sample>(
    y: &[S],
    cb: &[S],
    cr: &[S],
    r: &mut [S],
    g: &mut [S],
    b: &mut [S],
) {
    let n = y.len();
    let (cb, cr, r, g, b) = (&cb[..n], &cr[..n], &mut r[..n], &mut g[..n], &mut b[..n]);
    for x in 0..n {
        (r[x], g[x], b[x]) = ycc_to_rgb::<S>(y[x].get(), cb[x].get(), cr[x].get());
    }
}

/// [`ycc_to_rgb`] for 8-bit samples, computed in 16-bit lanes so that twice
/// as many pixels fit in a vector register. Exactly equal: each 16.16
/// fixed-point constant is split into a whole part and a fraction below
/// 1/2 (e.g. 91881 = 65536 + 26345), and `(65536·k·x + p) >> 16` is
/// `k·x + (p >> 16)` because the first term is an exact multiple.
#[inline(never)]
pub(crate) fn ycc_row_u8(y: &[u8], cb: &[u8], cr: &[u8], r: &mut [u8], g: &mut [u8], b: &mut [u8]) {
    let n = y.len();
    let (cb, cr, r, g, b) = (&cb[..n], &cr[..n], &mut r[..n], &mut g[..n], &mut b[..n]);
    // High 16 bits, rounded, of a 16x16-bit product (plus another).
    let hi = |p: i32| ((p + 32768) >> 16) as i16;
    for x in 0..n {
        let yy = y[x] as i16;
        let (u, v) = (cb[x] as i16 - 128, cr[x] as i16 - 128);
        let (u32_, v32) = (u as i32, v as i32);
        // 1.40200: 91881 = 65536 + 26345
        let ro = v + hi(v32 * 26345);
        // -0.34414 cb - 0.71414 cr: -46802 = -65536 + 18734
        let go = -v + hi(u32_ * -22554 + v32 * 18734);
        // 1.77200: 116130 = 2 * 65536 - 14942
        let bo = 2 * u + hi(u32_ * -14942);
        r[x] = (yy + ro).clamp(0, 255) as u8;
        g[x] = (yy + go).clamp(0, 255) as u8;
        b[x] = (yy + bo).clamp(0, 255) as u8;
    }
}

pub(crate) fn write_output<S: Sample>(
    frame: &Frame,
    planes: &[Plane<S>],
    convert: bool,
    layout: PlanarConfiguration,
    info: &FrameInfo,
    out: &mut [u8],
) -> Result<(), JpegError> {
    if info.bits_allocated == 8 {
        write::<S, 1>(frame, planes, convert, layout, out)
    } else {
        write::<S, 2>(frame, planes, convert, layout, out)
    }
}

fn write<S: Sample, const BYTES: usize>(
    frame: &Frame,
    planes: &[Plane<S>],
    convert: bool,
    layout: PlanarConfiguration,
    out: &mut [u8],
) -> Result<(), JpegError> {
    let width = frame.header.columns as usize;
    let height = frame.header.rows as usize;
    let n = planes.len();
    let methods: Vec<Upsample> = (0..n).map(|c| method(frame, c, planes[c].width)).collect();
    // Room for a whole doubled row, which can be one sample wider than the
    // image.
    let mut bufs: Vec<Vec<S>> = (0..n)
        .map(|c| {
            let ratio = frame.h_max / frame.components[c].h;
            vec![S::default(); width.max(ratio * planes[c].width)]
        })
        .collect();
    let mut sums = vec![0i32; planes.iter().map(|p| p.width).max().unwrap_or(0)];
    let mut rgb: [Vec<S>; 3] = core::array::from_fn(|_| vec![S::default(); width]);
    let planar = layout == PlanarConfiguration::Planar && n > 1;
    let row_bytes = width * n * BYTES;
    let plane_bytes = width * height * BYTES;

    for y in 0..height {
        let mut rows: [&[S]; 4] = [&[]; 4];
        for (c, (buf, row)) in bufs.iter_mut().zip(rows.iter_mut()).enumerate() {
            *row = &upsampled_row(&planes[c], methods[c], y, buf, &mut sums)[..width];
        }
        if n == 3 && convert {
            let [r, g, b] = &mut rgb;
            S::ycc_row(rows[0], rows[1], rows[2], r, g, b);
            rows[..3].copy_from_slice(&[&rgb[0][..width], &rgb[1][..width], &rgb[2][..width]]);
        }
        if planar || n == 1 {
            for (c, row) in rows[..n].iter().enumerate() {
                let at = c * plane_bytes + y * width * BYTES;
                put_row::<S, BYTES>(&mut out[at..at + width * BYTES], row);
            }
        } else {
            let dst = &mut out[y * row_bytes..(y + 1) * row_bytes];
            if n == 3 {
                put_row3::<S, BYTES>(dst, rows[0], rows[1], rows[2]);
            } else {
                for (c, row) in rows[..n].iter().enumerate() {
                    for (d, &v) in dst[c * BYTES..].chunks_mut(n * BYTES).zip(row.iter()) {
                        put_sample::<S, BYTES>(d, v);
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixteen_bit_lane_conversion_equals_libjpeg_formula() {
        let cb: Vec<u8> = (0..=255u8).collect();
        for cr in 0..=255u8 {
            let crs = [cr; 256];
            for y in [0u8, 1, 37, 127, 128, 200, 254, 255] {
                let ys = [y; 256];
                let (mut r, mut g, mut b) = ([0u8; 256], [0u8; 256], [0u8; 256]);
                ycc_row_u8(&ys, &cb, &crs, &mut r, &mut g, &mut b);
                let (mut r2, mut g2, mut b2) = ([0u8; 256], [0u8; 256], [0u8; 256]);
                ycc_row_generic(&ys, &cb, &crs, &mut r2, &mut g2, &mut b2);
                assert_eq!((r, g, b), (r2, g2, b2), "y {y} cr {cr}");
            }
        }
    }
}
