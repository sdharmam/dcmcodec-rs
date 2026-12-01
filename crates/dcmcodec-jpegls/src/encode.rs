use alloc::vec;
use alloc::vec::Vec;

use dcmcodec_core::{FrameInfo, Limits};

use crate::bits::BitWriter;
use crate::params::{med, CodingParams, Model, PresetParameters, Quantizer, RunContext, J};
use crate::{bytes_per_sample, ColorTransform, InterleaveMode, JlsError};

/// Options for [`encode_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct EncodeOptions {
    /// Sample precision in bits (2..=16), usually Bits Stored.
    /// 0 means "same as Bits Allocated".
    pub precision: u8,
    /// Maximum absolute error per sample (0 = lossless).
    pub near: u8,
    /// Scan layout for colour images.
    pub interleave: InterleaveMode,
    /// Custom coding parameters, written as an LSE segment. `None` uses the
    /// defaults and writes no LSE.
    pub preset: Option<PresetParameters>,
    /// Insert a restart marker every this many lines (0 = none).
    pub restart_interval: u16,
    /// HP colour transform (8-bit colour, line or sample interleave only).
    pub color_transform: ColorTransform,
}

/// Encodes one frame of interleaved little-endian samples as a JPEG-LS
/// stream.
pub fn encode_frame(
    pixels: &[u8],
    info: &FrameInfo,
    options: &EncodeOptions,
) -> Result<Vec<u8>, JlsError> {
    let bytes = bytes_per_sample(info.bits_allocated)?;
    let size = info.validate(&Limits {
        max_frame_bytes: usize::MAX,
    })?;
    if pixels.len() != size {
        return Err(JlsError::InputSizeMismatch {
            expected: size,
            actual: pixels.len(),
        });
    }
    let precision = match options.precision {
        0 => info.bits_allocated as u8,
        p => p,
    };
    if !(2..=16).contains(&precision) || precision as u16 > info.bits_allocated {
        return Err(JlsError::InvalidOptions("precision"));
    }
    let preset = options.preset.unwrap_or_default();
    let params = CodingParams::new(precision, options.near, &preset)
        .map_err(|_| JlsError::InvalidOptions("NEAR or preset parameters out of range"))?;
    let samples = info.samples_per_pixel as usize;
    let (columns, rows) = (info.columns as usize, info.rows as usize);
    let interleave = if samples == 1 {
        InterleaveMode::None
    } else {
        options.interleave
    };
    if options.color_transform != ColorTransform::None
        && (samples != 3 || precision != 8 || interleave == InterleaveMode::None)
    {
        return Err(JlsError::InvalidOptions(
            "colour transforms need 8-bit, 3-component, interleaved scans",
        ));
    }

    if options.color_transform != ColorTransform::None && params.maxval != 255 {
        return Err(JlsError::InvalidOptions(
            "colour transforms need MAXVAL 255",
        ));
    }

    // One plane per component, masked to the precision and range-checked.
    let maxval = params.maxval;
    let mut planes: Vec<Vec<i32>> = vec![Vec::with_capacity(rows * columns); samples];
    for (i, chunk) in pixels.chunks_exact(bytes).enumerate() {
        let v = if bytes == 2 {
            u16::from_le_bytes([chunk[0], chunk[1]])
        } else {
            chunk[0] as u16
        } as i32;
        let v = v & ((1 << precision) - 1);
        if v > maxval {
            return Err(JlsError::InvalidOptions("sample exceeds MAXVAL"));
        }
        planes[i % samples].push(v);
    }
    if options.color_transform != ColorTransform::None {
        forward_transform(options.color_transform, &mut planes);
    }

    let mut out = Vec::with_capacity(size / 2 + 1024);
    out.extend_from_slice(&[0xFF, 0xD8]);
    // SOF55
    out.extend_from_slice(&[0xFF, 0xF7]);
    out.extend_from_slice(&(8 + 3 * samples as u16).to_be_bytes());
    out.push(precision);
    out.extend_from_slice(&info.rows.to_be_bytes());
    out.extend_from_slice(&info.columns.to_be_bytes());
    out.push(samples as u8);
    for c in 0..samples {
        out.extend_from_slice(&[c as u8 + 1, 0x11, 0]);
    }
    if options.color_transform != ColorTransform::None {
        let id = options.color_transform as u8;
        out.extend_from_slice(&[0xFF, 0xE8, 0, 7, b'm', b'r', b'f', b'x', id]);
    }
    if options.preset.is_some() {
        // Write the resolved values rather than 0 ("default"): libjpeg 9
        // reads MAXVAL = 0 literally.
        out.extend_from_slice(&[0xFF, 0xF8, 0, 13, 1]);
        let p = &params;
        for v in [p.maxval, p.t1, p.t2, p.t3, p.reset] {
            out.extend_from_slice(&(v as u16).to_be_bytes());
        }
    }
    if options.restart_interval > 0 {
        out.extend_from_slice(&[0xFF, 0xDD, 0, 4]);
        out.extend_from_slice(&options.restart_interval.to_be_bytes());
    }

    let scans: Vec<Vec<usize>> = if interleave == InterleaveMode::None {
        (0..samples).map(|c| vec![c]).collect()
    } else {
        vec![(0..samples).collect()]
    };
    let ilv = match interleave {
        InterleaveMode::None => 0,
        InterleaveMode::Line => 1,
        InterleaveMode::Sample => 2,
    };
    for scan in &scans {
        out.extend_from_slice(&[0xFF, 0xDA]);
        out.extend_from_slice(&(6 + 2 * scan.len() as u16).to_be_bytes());
        out.push(scan.len() as u8);
        for &c in scan {
            out.extend_from_slice(&[c as u8 + 1, 0]);
        }
        out.extend_from_slice(&[options.near, ilv, 0]);

        let mut encoder = ScanEncoder {
            writer: BitWriter::new(&mut out),
            quantizer: params.quantizer(),
            model: Model::new(&params),
            p: params,
        };
        let planes: Vec<&[i32]> = scan.iter().map(|&c| planes[c].as_slice()).collect();
        encoder.encode(&planes, columns, rows, interleave, options.restart_interval);
        encoder.writer.flush();
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    Ok(out)
}

fn forward_transform(transform: ColorTransform, planes: &mut [Vec<i32>]) {
    let [r, g, b] = planes else {
        return;
    };
    const RANGE: i32 = 256;
    for ((r, g), b) in r.iter_mut().zip(g.iter_mut()).zip(b.iter_mut()) {
        let (red, green, blue) = (*r, *g, *b);
        let (v1, v2, v3) = match transform {
            ColorTransform::Hp1 => (red - green + RANGE / 2, green, blue - green + RANGE / 2),
            ColorTransform::Hp2 => (
                red - green + RANGE / 2,
                green,
                blue - ((red + green) >> 1) - RANGE / 2,
            ),
            ColorTransform::Hp3 => {
                let v2 = (blue - green + RANGE / 2) & 0xFF;
                let v3 = (red - green + RANGE / 2) & 0xFF;
                (green + ((v2 + v3) >> 2) - RANGE / 4, v2, v3)
            }
            ColorTransform::None => (red, green, blue),
        };
        *r = v1 & 0xFF;
        *g = v2 & 0xFF;
        *b = v3 & 0xFF;
    }
}

struct ScanEncoder<'a> {
    writer: BitWriter<'a>,
    p: CodingParams,
    quantizer: Quantizer,
    model: Model,
}

impl ScanEncoder<'_> {
    fn encode(
        &mut self,
        planes: &[&[i32]],
        columns: usize,
        rows: usize,
        interleave: InterleaveMode,
        restart_interval: u16,
    ) {
        let n = planes.len();
        let stride = columns + 2;
        // prev/cur reconstructed lines and the source line, per component.
        let mut prev = vec![vec![0i32; stride]; n];
        let mut cur = vec![vec![0i32; stride]; n];
        let mut src = vec![vec![0i32; stride]; n];
        let mut run_index = vec![0usize; n];
        let mut rst = 0u8;
        for y in 0..rows {
            if restart_interval > 0 && y > 0 && y % restart_interval as usize == 0 {
                self.writer.flush();
                self.writer_marker(0xD0 + rst);
                rst = (rst + 1) & 7;
                self.model = Model::new(&self.p);
                run_index.fill(0);
                for l in prev.iter_mut().chain(cur.iter_mut()) {
                    l.fill(0);
                }
            }
            for i in 0..n {
                src[i][1..=columns].copy_from_slice(&planes[i][y * columns..(y + 1) * columns]);
                prev[i][columns + 1] = prev[i][columns];
                cur[i][0] = prev[i][1];
            }
            if interleave == InterleaveMode::Sample && n > 1 {
                self.sample_line(&prev, &mut cur, &src, &mut run_index[0]);
            } else {
                for i in 0..n {
                    self.line(&prev[i], &mut cur[i], &src[i], &mut run_index[i]);
                }
            }
            core::mem::swap(&mut prev, &mut cur);
        }
    }

    fn writer_marker(&mut self, code: u8) {
        // The writer is byte-aligned after flush; markers bypass stuffing.
        self.writer.raw(&[0xFF, code]);
    }

    fn golomb(&mut self, k: u32, value: u32, limit: u32) {
        let qbpp = self.p.qbpp;
        let max_unary = limit - qbpp - 1;
        let high = value >> k;
        if high < max_unary {
            self.writer.unary(high);
            if k > 0 {
                self.writer.put(value & ((1u32 << k) - 1), k);
            }
        } else {
            self.writer.unary(max_unary);
            self.writer.put(value - 1, qbpp);
        }
    }

    fn regular(&mut self, ctx: i32, ra: i32, rb: i32, rc: i32, x: i32) -> i32 {
        let (sign, q) = if ctx < 0 { (-1, -ctx) } else { (1, ctx) };
        let p = &self.p;
        let c = &mut self.model.regular[q as usize];
        let px = (med(ra, rb, rc) + sign * c.c as i32).clamp(0, p.maxval);
        let e = p.reduce_error(sign * (x - px));
        let k = c.k();
        let mapped = if p.near == 0 && k == 0 && c.invert_map() {
            if e >= 0 {
                2 * e + 1
            } else {
                -2 * (e + 1)
            }
        } else if e >= 0 {
            2 * e
        } else {
            -2 * e - 1
        };
        c.update(e, p.near, p.reset);
        let rx = p.reconstruct(px, sign * e);
        let limit = p.limit;
        self.golomb(k, mapped as u32, limit);
        rx
    }

    fn run_length(&mut self, mut length: usize, end_of_line: bool, run_index: &mut usize) {
        while length >= 1 << J[*run_index] {
            self.writer.put(1, 1);
            length -= 1 << J[*run_index];
            *run_index = (*run_index + 1).min(31);
        }
        if end_of_line {
            if length > 0 {
                self.writer.put(1, 1);
            }
        } else {
            self.writer.put(length as u32, J[*run_index] as u32 + 1);
        }
    }

    fn interruption(&mut self, ritype: i32, e: i32, run_index: usize) {
        let ctx: &mut RunContext = &mut self.model.run[ritype as usize];
        let k = ctx.k(ritype);
        let map = (k == 0 && e > 0 && 2 * ctx.nn < ctx.n)
            || (e < 0 && 2 * ctx.nn >= ctx.n)
            || (e < 0 && k != 0);
        let mapped = (2 * e.abs() - ritype - map as i32) as u32;
        ctx.update(e, mapped, ritype, self.p.reset);
        let limit = self.p.limit - J[run_index] as u32 - 1;
        self.golomb(k, mapped, limit);
    }

    fn line(&mut self, prev: &[i32], cur: &mut [i32], src: &[i32], run_index: &mut usize) {
        let w = cur.len() - 2;
        let near = self.p.near;
        let mut x = 1;
        while x <= w {
            let (ra, rb, rc, rd) = (cur[x - 1], prev[x], prev[x - 1], prev[x + 1]);
            let ctx = self.quantizer.context(rd - rb, rb - rc, rc - ra);
            if ctx != 0 {
                cur[x] = self.regular(ctx, ra, rb, rc, src[x]);
                x += 1;
                continue;
            }
            let mut length = 0;
            while x + length <= w && (src[x + length] - ra).abs() <= near {
                length += 1;
            }
            cur[x..x + length].fill(ra);
            self.run_length(length, x + length > w, run_index);
            x += length;
            if x > w {
                break;
            }
            let rb = prev[x];
            let p = &self.p;
            if (ra - rb).abs() <= near {
                let e = p.reduce_error(src[x] - ra);
                cur[x] = p.reconstruct(ra, e);
                self.interruption(1, e, *run_index);
            } else {
                let sign = if rb > ra { 1 } else { -1 };
                let e = p.reduce_error(sign * (src[x] - rb));
                cur[x] = p.reconstruct(rb, sign * e);
                self.interruption(0, e, *run_index);
            }
            *run_index = run_index.saturating_sub(1);
            x += 1;
        }
    }

    fn sample_line(
        &mut self,
        prev: &[Vec<i32>],
        cur: &mut [Vec<i32>],
        src: &[Vec<i32>],
        run_index: &mut usize,
    ) {
        let n = prev.len();
        let w = cur[0].len() - 2;
        let near = self.p.near;
        let mut x = 1;
        while x <= w {
            let ctx: Vec<i32> = (0..n)
                .map(|i| {
                    let (ra, rb, rc, rd) =
                        (cur[i][x - 1], prev[i][x], prev[i][x - 1], prev[i][x + 1]);
                    self.quantizer.context(rd - rb, rb - rc, rc - ra)
                })
                .collect();
            if ctx.iter().any(|&c| c != 0) {
                for i in 0..n {
                    let (ra, rb, rc) = (cur[i][x - 1], prev[i][x], prev[i][x - 1]);
                    cur[i][x] = self.regular(ctx[i], ra, rb, rc, src[i][x]);
                }
                x += 1;
                continue;
            }
            let mut length = 0;
            while x + length <= w
                && (0..n).all(|i| (src[i][x + length] - cur[i][x - 1]).abs() <= near)
            {
                length += 1;
            }
            for c in cur.iter_mut() {
                let ra = c[x - 1];
                c[x..x + length].fill(ra);
            }
            self.run_length(length, x + length > w, run_index);
            x += length;
            if x > w {
                break;
            }
            for i in 0..n {
                let (ra, rb) = (cur[i][x - 1], prev[i][x]);
                let sign = if rb >= ra { 1 } else { -1 };
                let e = self.p.reduce_error(sign * (src[i][x] - rb));
                cur[i][x] = self.p.reconstruct(rb, sign * e);
                self.interruption(0, e, *run_index);
            }
            *run_index = run_index.saturating_sub(1);
            x += 1;
        }
    }
}
