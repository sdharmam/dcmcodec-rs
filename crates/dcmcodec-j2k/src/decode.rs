//! Frame decoding: header checks, per-tile decoding, inverse quantisation,
//! wavelet and colour transforms, and output.

use alloc::vec;
use alloc::vec::Vec;

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};

pub use crate::codestream::Progression;
use crate::codestream::{self, HeaderSegments, Params, STYLE_HT, STYLE_VCAUSAL};
use crate::dwt;
use crate::ht;
use crate::t1::T1;
use crate::tile::{Budget, Rect, Tile};
use crate::J2kError;

/// Limits on the structure a codestream may ask for, checked before
/// anything is allocated. The defaults are far above what real images use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct J2kLimits {
    /// Most tiles in one frame (the standard allows 65535).
    pub max_tiles: u32,
    /// Most precincts in one frame, over all tiles and components.
    pub max_precincts: usize,
    /// Most code-blocks in one frame, over all tiles and components.
    pub max_code_blocks: usize,
    /// Most quality layers.
    pub max_layers: u16,
}

impl Default for J2kLimits {
    fn default() -> Self {
        J2kLimits {
            max_tiles: 65535,
            max_precincts: 1 << 21,
            max_code_blocks: 1 << 21,
            max_layers: 65535,
        }
    }
}

/// Options for [`decode_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct DecodeOptions {
    /// Layout of decoded multi-component (colour) frames.
    pub layout: PlanarConfiguration,
    /// Reject streams most decoders tolerate: a missing EOC marker,
    /// truncated tile-parts or packets, missing EPH markers, unknown
    /// markers and over-long marker segments.
    pub strict: bool,
    /// Largest frame to allocate.
    pub limits: Limits,
    /// Limits on tiles, precincts, code-blocks and layers.
    pub j2k_limits: J2kLimits,
}

/// The main header of a codestream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub columns: u32,
    pub rows: u32,
    pub components: u16,
    /// Precision of the first component, in bits.
    pub precision: u8,
    /// Whether the first component is signed.
    pub signed: bool,
    pub tiles: u32,
    pub decomposition_levels: u8,
    pub layers: u16,
    pub progression: Progression,
    /// 5/3 reversible wavelet (otherwise 9/7 irreversible).
    pub reversible: bool,
    /// Multiple component transform (RCT or ICT) in use.
    pub mct: bool,
    /// Code-blocks use the HT block coder (Part 15).
    pub high_throughput: bool,
    /// Code-block width and height in samples.
    pub code_block: (u32, u32),
}

/// Reads the main header without decoding.
pub fn read_header(input: &[u8]) -> Result<Header, J2kError> {
    let (_, siz, main, _, _) = codestream::parse_main(input, false)?;
    let c0 = siz.comps[0];
    let cod = main.coding[0];
    Ok(Header {
        columns: siz.x1 - siz.x0,
        rows: siz.y1 - siz.y0,
        components: siz.comps.len() as u16,
        precision: c0.precision,
        signed: c0.signed,
        tiles: siz.tile_count(),
        decomposition_levels: cod.levels,
        layers: main.layers,
        progression: main.progression,
        reversible: cod.reversible,
        mct: main.mct,
        high_throughput: cod.style & STYLE_HT != 0 || siz.rsiz & 0x4000 != 0,
        code_block: (1 << cod.xcb, 1 << cod.ycb),
    })
}

/// Decodes one frame into a new buffer of little-endian samples (one byte
/// per sample for Bits Allocated 8, two for 16; signed samples in two's
/// complement).
pub fn decode_frame(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
) -> Result<Vec<u8>, J2kError> {
    let size = check_info(info, &options.limits)?;
    // Validate the headers before allocating the output.
    let header = read_header(input)?;
    check_main(input, info)?;
    let _ = header;
    let mut out = vec![0u8; size];
    decode(input, info, options, &mut out)?;
    Ok(out)
}

/// Like [`decode_frame`], but writes into a caller-provided buffer of
/// exactly the decoded frame size.
pub fn decode_frame_into(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), J2kError> {
    let size = check_info(info, &options.limits)?;
    if out.len() != size {
        return Err(FrameError::OutputSizeMismatch {
            expected: size,
            actual: out.len(),
        }
        .into());
    }
    decode(input, info, options, out)
}

fn check_info(info: &FrameInfo, limits: &Limits) -> Result<usize, J2kError> {
    match info.bits_allocated {
        8 | 16 => {}
        b => return Err(J2kError::UnsupportedBitsAllocated(b)),
    }
    Ok(info.validate(limits)?)
}

fn check_main(input: &[u8], info: &FrameInfo) -> Result<(), J2kError> {
    let (_, siz, _, _, _) = codestream::parse_main(input, false)?;
    check_siz(&siz, info)
}

fn check_siz(siz: &codestream::Siz, info: &FrameInfo) -> Result<(), J2kError> {
    let checks = [
        ("columns", siz.x1 - siz.x0, info.columns as u32),
        ("rows", siz.y1 - siz.y0, info.rows as u32),
        (
            "components",
            siz.comps.len() as u32,
            info.samples_per_pixel as u32,
        ),
    ];
    for (field, codestream, dicom) in checks {
        if codestream != dicom {
            return Err(J2kError::HeaderMismatch {
                field,
                codestream,
                dicom,
            });
        }
    }
    for c in &siz.comps {
        if c.dx != 1 || c.dy != 1 {
            return Err(J2kError::Unsupported("component subsampling"));
        }
        if c.precision > 16 {
            return Err(J2kError::Unsupported("sample precision above 16 bits"));
        }
        if c.precision as u16 > info.bits_allocated {
            return Err(J2kError::PrecisionTooLarge {
                precision: c.precision,
                bits_allocated: info.bits_allocated,
            });
        }
    }
    Ok(())
}

/// Coefficients of one tile component.
enum Coeffs {
    Int(Vec<i32>),
    Float(Vec<f32>),
}

fn decode(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), J2kError> {
    let strict = options.strict;
    let limits = &options.j2k_limits;
    let cs = codestream::parse(input, strict)?;
    let siz = &cs.siz;
    check_siz(siz, info)?;
    let tiles = siz.tile_count();
    if tiles > limits.max_tiles {
        return Err(J2kError::LimitExceeded("too many tiles"));
    }
    let ncomp = siz.comps.len();

    // Group tile-parts by tile, in codestream order.
    let mut parts: Vec<Vec<usize>> = (0..tiles).map(|_| Vec::new()).collect();
    for (i, tp) in cs.tile_parts.iter().enumerate() {
        let list = &mut parts[tp.tile as usize];
        if strict && tp.index as usize != list.len() {
            return Err(J2kError::InvalidSegment("tile-parts out of order"));
        }
        list.push(i);
    }
    // PPM: one packed-header block per tile-part, in codestream order.
    let mut ppm_blocks: Vec<&[u8]> = Vec::new();
    if let Some(ppm) = &cs.ppm {
        let mut p = 0usize;
        for _ in 0..cs.tile_parts.len() {
            if p + 4 > ppm.len() {
                return Err(J2kError::InvalidSegment("PPM data too short"));
            }
            let n = u32::from_be_bytes([ppm[p], ppm[p + 1], ppm[p + 2], ppm[p + 3]]) as usize;
            p += 4;
            let end = p.checked_add(n).filter(|&e| e <= ppm.len());
            let end = end.ok_or(J2kError::InvalidSegment("PPM data too short"))?;
            ppm_blocks.push(&ppm[p..end]);
            p = end;
        }
    }

    let mut budget = Budget {
        precincts: limits.max_precincts,
        code_blocks: limits.max_code_blocks,
    };
    let mut t1 = T1::default();
    let mut data_buf: Vec<u8> = Vec::new();
    let mut packed_buf: Vec<u8> = Vec::new();
    for t in 0..tiles {
        // Coding parameters: main header, then the tile-part headers.
        let mut params: Params = cs.main.clone();
        let mut ppt: Vec<u8> = Vec::new();
        let mut tile_pocs = Vec::new();
        let mut first = true;
        for &i in &parts[t as usize] {
            let tp = &cs.tile_parts[i];
            let mut segs = HeaderSegments::default();
            codestream::walk_segments(tp.header, 0, &[], |m, s| {
                segs.parse(m, s, ncomp, false, strict)
            })?;
            // COD, COC, QCD, QCC and RGN belong in the first tile-part;
            // POC may appear in any, and the tile's POCs accumulate.
            if segs.has_coding() && !first && strict {
                return Err(J2kError::InvalidSegment(
                    "coding parameters after the first tile-part",
                ));
            }
            tile_pocs.extend(segs.take_pocs());
            params = segs.apply(&params);
            if segs.has_packed() {
                ppt.extend_from_slice(&segs.take_packed());
            }
            first = false;
        }
        if !tile_pocs.is_empty() {
            params.pocs = tile_pocs;
        }
        if params.layers > limits.max_layers {
            return Err(J2kError::LimitExceeded("too many quality layers"));
        }
        check_params(&params, siz)?;

        // Packet data of all tile-parts, and packed headers if any.
        data_buf.clear();
        packed_buf.clear();
        for &i in &parts[t as usize] {
            data_buf.extend_from_slice(cs.tile_parts[i].data);
            if !ppm_blocks.is_empty() {
                packed_buf.extend_from_slice(ppm_blocks[i]);
            }
        }
        if !ppm_blocks.is_empty() && !ppt.is_empty() {
            return Err(J2kError::InvalidSegment("both PPM and PPT"));
        }
        let packed: Option<&[u8]> = if !ppm_blocks.is_empty() {
            Some(&packed_buf)
        } else if !ppt.is_empty() {
            Some(&ppt)
        } else {
            None
        };

        let (x0, y0, x1, y1) = siz.tile_rect(t);
        let rect = Rect { x0, y0, x1, y1 };
        let mut tile = Tile::new(rect, &siz.comps, params, &mut budget)?;
        tile.read_packets(&data_buf, packed, strict)?;
        let coeffs = decode_blocks(&mut tile, &mut t1)?;
        let coeffs = inverse_transforms(&tile, coeffs);
        write_tile(&tile, coeffs, siz, info, options.layout, out)?;
    }
    Ok(())
}

fn check_params(params: &Params, siz: &codestream::Siz) -> Result<(), J2kError> {
    if params.mct {
        if siz.comps.len() < 3 {
            return Err(J2kError::InvalidSegment(
                "colour transform with fewer than 3 components",
            ));
        }
        let r = params.coding[0].reversible;
        if params.coding[1].reversible != r || params.coding[2].reversible != r {
            return Err(J2kError::InvalidSegment(
                "colour transform over mixed wavelets",
            ));
        }
        if siz.comps[0..3].iter().any(|c| c != &siz.comps[0]) {
            return Err(J2kError::Unsupported(
                "colour transform over unequal components",
            ));
        }
    }
    Ok(())
}

/// Decodes every code-block of a tile into per-component coefficient
/// buffers (inverse quantisation included).
fn decode_blocks(tile: &mut Tile, t1: &mut T1) -> Result<Vec<Coeffs>, J2kError> {
    let mut coeffs: Vec<Coeffs> = tile
        .comps
        .iter()
        .map(|tc| {
            let n = tc.rect.width() as usize * tc.rect.height() as usize;
            if tc.coding.reversible {
                Coeffs::Int(vec![0; n])
            } else {
                Coeffs::Float(vec![0.0; n])
            }
        })
        .collect();
    for cb in &tile.blocks {
        if cb.segments.is_empty() {
            continue;
        }
        let tc = &tile.comps[cb.comp as usize];
        let res = &tc.resolutions[cb.res as usize];
        let band = &res.bands[cb.band as usize];
        let (w, h) = (cb.rect.width() as usize, cb.rect.height() as usize);
        if w == 0 || h == 0 {
            continue;
        }
        let style = tc.coding.style;
        if style & STYLE_HT != 0 {
            if tc.roi != 0 {
                return Err(J2kError::Unsupported("ROI in HT code-blocks"));
            }
            ht::decode(
                &mut t1.data,
                w,
                h,
                &cb.data,
                &cb.segments,
                band.mb,
                cb.zbp,
                style & STYLE_VCAUSAL != 0,
            )?;
        } else {
            let planes = band.mb - cb.zbp as i32;
            t1.decode(
                w,
                h,
                &cb.data,
                &cb.segments,
                band.orient,
                planes,
                style,
                tc.roi,
            )?;
        }
        // Place the samples in the tile component buffer.
        let stride = tc.rect.width() as usize;
        let bx = (cb.rect.x0 - band.rect.x0 + band.xoff) as usize;
        let by = (cb.rect.y0 - band.rect.y0 + band.yoff) as usize;
        let rows = tc.rect.height() as usize;
        if bx + w > stride || by + h > rows {
            return Err(J2kError::InvalidData(
                "code-block outside its tile component",
            ));
        }
        match &mut coeffs[cb.comp as usize] {
            Coeffs::Int(buf) => {
                for y in 0..h {
                    let src = &t1.data[y * w..y * w + w];
                    let dst = &mut buf[(by + y) * stride + bx..(by + y) * stride + bx + w];
                    for (d, &s) in dst.iter_mut().zip(src) {
                        *d = s / 2;
                    }
                }
            }
            Coeffs::Float(buf) => {
                let step = band.half_step;
                for y in 0..h {
                    let src = &t1.data[y * w..y * w + w];
                    let dst = &mut buf[(by + y) * stride + bx..(by + y) * stride + bx + w];
                    for (d, &s) in dst.iter_mut().zip(src) {
                        *d = s as f32 * step;
                    }
                }
            }
        }
    }
    Ok(coeffs)
}

fn inverse_transforms(tile: &Tile, mut coeffs: Vec<Coeffs>) -> Vec<Coeffs> {
    for (tc, c) in tile.comps.iter().zip(coeffs.iter_mut()) {
        let rects: Vec<Rect> = tc.resolutions.iter().map(|r| r.rect).collect();
        let stride = tc.rect.width() as usize;
        match c {
            Coeffs::Int(buf) => dwt::inverse(buf, stride, &rects),
            Coeffs::Float(buf) => dwt::inverse(buf, stride, &rects),
        }
    }
    coeffs
}

/// Applies the colour transform, DC level shift and clamping, and writes
/// the tile into the output frame.
fn write_tile(
    tile: &Tile,
    coeffs: Vec<Coeffs>,
    siz: &codestream::Siz,
    info: &FrameInfo,
    layout: PlanarConfiguration,
    out: &mut [u8],
) -> Result<(), J2kError> {
    let r = tile.rect;
    let (tw, th) = (r.width() as usize, r.height() as usize);
    let n = tw * th;
    // Integer samples (before DC shift) per component.
    let mut samples: Vec<Vec<i32>> = Vec::with_capacity(coeffs.len());
    let mct = tile.params.mct;
    let mut coeffs = coeffs;
    if mct {
        let (first, rest) = coeffs.split_at_mut(1);
        let (second, third) = rest.split_at_mut(1);
        match (&mut first[0], &mut second[0], &mut third[0]) {
            (Coeffs::Int(y), Coeffs::Int(u), Coeffs::Int(v)) => {
                // Inverse RCT (G.2).
                for i in 0..n {
                    let (yy, cb, cr) = (y[i], u[i], v[i]);
                    let g = yy.wrapping_sub(cb.wrapping_add(cr) >> 2);
                    y[i] = cr.wrapping_add(g);
                    u[i] = g;
                    v[i] = cb.wrapping_add(g);
                }
            }
            (Coeffs::Float(y), Coeffs::Float(u), Coeffs::Float(v)) => {
                // Inverse ICT (G.3), OpenJPEG's coefficients.
                for i in 0..n {
                    let (yy, cb, cr) = (y[i], u[i], v[i]);
                    y[i] = yy + cr * 1.402;
                    u[i] = yy - cb * 0.34413 - cr * 0.71414;
                    v[i] = yy + cb * 1.772;
                }
            }
            _ => {
                return Err(J2kError::InvalidSegment(
                    "colour transform over mixed wavelets",
                ))
            }
        }
    }
    for (c, buf) in coeffs.into_iter().enumerate() {
        let comp = siz.comps[c];
        let shift = if comp.signed {
            0
        } else {
            1i64 << (comp.precision - 1)
        };
        let (lo, hi) = if comp.signed {
            (
                -(1i64 << (comp.precision - 1)),
                (1i64 << (comp.precision - 1)) - 1,
            )
        } else {
            (0, (1i64 << comp.precision) - 1)
        };
        let v: Vec<i32> = match buf {
            Coeffs::Int(b) => b
                .into_iter()
                .map(|s| (s as i64 + shift).clamp(lo, hi) as i32)
                .collect(),
            Coeffs::Float(b) => b
                .into_iter()
                .map(|s| {
                    let r = if s.is_nan() {
                        0
                    } else {
                        round_ties_even(s).clamp(i32::MIN as f32, i32::MAX as f32) as i64
                    };
                    (r + shift).clamp(lo, hi) as i32
                })
                .collect(),
        };
        samples.push(v);
    }

    let cols = info.columns as usize;
    let rows = info.rows as usize;
    let spp = info.samples_per_pixel as usize;
    let bps = if info.bits_allocated == 16 { 2 } else { 1 };
    let ox = (r.x0 - siz.x0) as usize;
    let oy = (r.y0 - siz.y0) as usize;
    if ox + tw > cols || oy + th > rows {
        return Err(J2kError::InvalidData("tile outside the image"));
    }
    for (c, s) in samples.iter().enumerate() {
        for y in 0..th {
            for x in 0..tw {
                let v = s[y * tw + x];
                let pixel = (oy + y) * cols + ox + x;
                let index = match layout {
                    PlanarConfiguration::Interleaved => pixel * spp + c,
                    PlanarConfiguration::Planar => c * rows * cols + pixel,
                } * bps;
                if bps == 2 {
                    out[index..index + 2].copy_from_slice(&(v as u16).to_le_bytes());
                } else {
                    out[index] = v as u8;
                }
            }
        }
    }
    Ok(())
}

/// Rounds half to even, like C's `lrintf` in the default rounding mode
/// (`f32::round_ties_even` needs `std`).
fn round_ties_even(x: f32) -> f32 {
    // 2^23: at and above this every f32 is an integer.
    const BIG: f32 = 8_388_608.0;
    if x.is_nan() || x.abs() >= BIG {
        return x;
    }
    let t = x.abs() + BIG - BIG;
    if x < 0.0 {
        -t
    } else {
        t
    }
}
