//! Tile structure (T.800 Annex B): resolutions, sub-bands, precincts and
//! code-blocks; tag trees; packet headers; progression orders.

use alloc::vec;
use alloc::vec::Vec;

use crate::codestream::{
    CompCoding, Component, Params, Progression, STYLE_BYPASS, STYLE_HT, STYLE_TERMALL,
};
use crate::J2kError;

/// Ceiling of `a / 2^s` for non-negative `a`.
fn ceil_shr(a: u64, s: u32) -> u64 {
    if s >= 64 {
        return (a > 0) as u64;
    }
    (a + (1u64 << s) - 1) >> s
}

/// Ceiling of `a / 2^s` for possibly negative `a`.
fn ceil_shr_i(a: i64, s: u32) -> i64 {
    -((-a) >> s)
}

/// A rectangle `[x0, x1) × [y0, y1)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl Rect {
    pub(crate) fn width(&self) -> u32 {
        self.x1 - self.x0
    }
    pub(crate) fn height(&self) -> u32 {
        self.y1 - self.y0
    }
    fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    fn intersect(&self, o: &Rect) -> Rect {
        let r = Rect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        };
        if r.is_empty() {
            Rect {
                x0: r.x0,
                y0: r.y0,
                x1: r.x0,
                y1: r.y0,
            }
        } else {
            r
        }
    }
}

/// Bit reader for packet headers (T.800 B.10.1): MSB first, and a byte
/// following 0xFF carries only 7 bits.
pub(crate) struct HeaderBits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    ct: u32,
    pub overrun: bool,
}

impl<'a> HeaderBits<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        HeaderBits {
            data,
            pos,
            buf: 0,
            ct: 0,
            overrun: false,
        }
    }
    fn byte_in(&mut self) {
        self.buf = (self.buf << 8) & 0xFFFF;
        self.ct = if self.buf == 0xFF00 { 7 } else { 8 };
        match self.data.get(self.pos) {
            Some(&b) => {
                self.buf |= b as u32;
                self.pos += 1;
            }
            None => self.overrun = true,
        }
    }
    pub(crate) fn bit(&mut self) -> u32 {
        if self.ct == 0 {
            self.byte_in();
        }
        self.ct -= 1;
        (self.buf >> self.ct) & 1
    }
    fn bits(&mut self, n: u32) -> u32 {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.bit();
        }
        v
    }
    /// Skips to the next byte boundary (and past a stuffed byte).
    fn align(&mut self) {
        if self.buf & 0xFF == 0xFF {
            self.byte_in();
        }
        self.ct = 0;
    }
}

/// A tag tree (T.800 B.10.2).
pub(crate) struct TagTree {
    /// Grid width of each level, leaves first.
    widths: Vec<u32>,
    offsets: Vec<u32>,
    value: Vec<u32>,
    low: Vec<u32>,
}

impl TagTree {
    fn new(w: u32, h: u32) -> Self {
        let mut widths = Vec::new();
        let mut offsets = Vec::new();
        let (mut lw, mut lh) = (w.max(1), h.max(1));
        let mut total = 0u32;
        loop {
            widths.push(lw);
            offsets.push(total);
            total += lw * lh;
            if lw == 1 && lh == 1 {
                break;
            }
            lw = lw.div_ceil(2);
            lh = lh.div_ceil(2);
        }
        TagTree {
            widths,
            offsets,
            value: vec![u32::MAX; total as usize],
            low: vec![0; total as usize],
        }
    }

    /// Decodes enough bits to tell whether the value of leaf `(x, y)` is
    /// below `threshold`.
    fn decode(&mut self, bits: &mut HeaderBits, x: u32, y: u32, threshold: u32) -> bool {
        let mut low = 0u32;
        let mut leaf = 0usize;
        for k in (0..self.widths.len()).rev() {
            let i = (self.offsets[k] + (y >> k) * self.widths[k] + (x >> k)) as usize;
            if low > self.low[i] {
                self.low[i] = low;
            } else {
                low = self.low[i];
            }
            while low < threshold && low < self.value[i] {
                if bits.bit() == 1 {
                    self.value[i] = low;
                } else {
                    low += 1;
                }
                if bits.overrun {
                    break;
                }
            }
            self.low[i] = low;
            leaf = i;
        }
        self.value[leaf] < threshold
    }
}

/// One sub-band of one resolution of a tile component.
pub(crate) struct Band {
    /// 0 = LL, 1 = HL, 2 = LH, 3 = HH.
    pub orient: u8,
    pub rect: Rect,
    /// Position of the band in the tile component buffer.
    pub xoff: u32,
    pub yoff: u32,
    /// Magnitude bit-planes `Mb` (Equation E-2), including any ROI shift.
    pub mb: i32,
    /// Half the quantisation step size (irreversible only).
    pub half_step: f32,
}

pub(crate) struct Resolution {
    pub rect: Rect,
    pub ppx: u8,
    pub ppy: u8,
    pub pw: u32,
    pub ph: u32,
    pub bands: Vec<Band>,
    /// Index of this resolution's first precinct in [`Tile::precincts`].
    pub first_precinct: usize,
}

pub(crate) struct TileComp {
    pub rect: Rect,
    pub coding: CompCoding,
    pub roi: u8,
    pub resolutions: Vec<Resolution>,
}

struct PrecBand {
    cw: u32,
    ch: u32,
    first_cb: usize,
    incl: TagTree,
    zbp: TagTree,
}

pub(crate) struct Precinct {
    next_layer: u32,
    bands: Vec<PrecBand>,
}

/// A codeword segment of a code-block (a run of passes terminated together).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Segment {
    pub len: u32,
    pub passes: u32,
    max: u32,
}

pub(crate) struct CodeBlock {
    /// Rectangle in sub-band coordinates.
    pub rect: Rect,
    pub comp: u16,
    pub res: u8,
    pub band: u8,
    included: bool,
    /// Missing most significant bit-planes (zero bit-planes).
    pub zbp: u32,
    lblock: u32,
    pub data: Vec<u8>,
    pub segments: Vec<Segment>,
}

/// Running totals checked against [`crate::J2kLimits`].
pub(crate) struct Budget {
    pub precincts: usize,
    pub code_blocks: usize,
}

pub(crate) struct Tile {
    pub rect: Rect,
    pub comps: Vec<TileComp>,
    pub precincts: Vec<Precinct>,
    pub blocks: Vec<CodeBlock>,
    pub params: Params,
}

impl Tile {
    /// Builds the structure of a tile, checking every count against `budget`
    /// before allocating.
    pub(crate) fn new(
        rect: Rect,
        comps: &[Component],
        params: Params,
        budget: &mut Budget,
    ) -> Result<Tile, J2kError> {
        let mut tile_comps = Vec::with_capacity(comps.len());
        let mut precincts = Vec::new();
        let mut blocks = Vec::new();
        for (c, comp) in comps.iter().enumerate() {
            let coding = params.coding[c];
            let quant = &params.quant[c];
            let roi = params.roi[c];
            let nl = coding.levels as u32;
            if quant.style == 0 && !coding.reversible {
                return Err(J2kError::InvalidSegment(
                    "irreversible wavelet without quantisation",
                ));
            }
            let mut resolutions: Vec<Resolution> = Vec::with_capacity(nl as usize + 1);
            for r in 0..=nl {
                let l = nl - r;
                let rr = Rect {
                    x0: ceil_shr(rect.x0 as u64, l) as u32,
                    y0: ceil_shr(rect.y0 as u64, l) as u32,
                    x1: ceil_shr(rect.x1 as u64, l) as u32,
                    y1: ceil_shr(rect.y1 as u64, l) as u32,
                };
                let pp = coding.precincts[r as usize];
                let (ppx, ppy) = (pp & 0x0F, pp >> 4);
                let (pw, ph) = if rr.is_empty() {
                    (0, 0)
                } else {
                    (
                        (ceil_shr(rr.x1 as u64, ppx as u32) - (rr.x0 as u64 >> ppx)) as u32,
                        (ceil_shr(rr.y1 as u64, ppy as u32) - (rr.y0 as u64 >> ppy)) as u32,
                    )
                };
                let count = pw as usize * ph as usize;
                budget.precincts = budget
                    .precincts
                    .checked_sub(count)
                    .ok_or(J2kError::LimitExceeded("too many precincts"))?;
                let shrink = (r > 0) as u8;
                let cbw = coding.xcb.min(ppx.saturating_sub(shrink));
                let cbh = coding.ycb.min(ppy.saturating_sub(shrink));
                let mut bands = Vec::new();
                let orients: &[u8] = if r == 0 { &[0] } else { &[1, 2, 3] };
                for &orient in orients {
                    let (xob, yob) = ((orient & 1) as i64, (orient >> 1) as i64);
                    let br = if r == 0 {
                        rr
                    } else {
                        let nb = l + 1;
                        let half = 1i64 << (nb - 1);
                        Rect {
                            x0: ceil_shr_i(rect.x0 as i64 - half * xob, nb) as u32,
                            y0: ceil_shr_i(rect.y0 as i64 - half * yob, nb) as u32,
                            x1: ceil_shr_i(rect.x1 as i64 - half * xob, nb) as u32,
                            y1: ceil_shr_i(rect.y1 as i64 - half * yob, nb) as u32,
                        }
                    };
                    let (exp, mant) = quant.step(coding.levels, r as u8, orient)?;
                    let mb = quant.guard as i32 + exp as i32 - 1 + roi as i32;
                    let half_step = if coding.reversible {
                        0.0
                    } else {
                        // OpenJPEG's convention: the 9/7 synthesis absorbs the
                        // sub-band gains, so the nominal range is the precision.
                        let step =
                            (1.0 + mant as f64 / 2048.0) * pow2(comp.precision as i32 - exp as i32);
                        (step as f32) * 0.5
                    };
                    let (xoff, yoff) = if r == 0 {
                        (0, 0)
                    } else {
                        let lower = &resolutions[r as usize - 1].rect;
                        (
                            if xob == 1 { lower.width() } else { 0 },
                            if yob == 1 { lower.height() } else { 0 },
                        )
                    };
                    bands.push(Band {
                        orient,
                        rect: br,
                        xoff,
                        yoff,
                        mb,
                        half_step,
                    });
                }
                let first_precinct = precincts.len();
                for j in 0..ph {
                    for i in 0..pw {
                        let mut pbands = Vec::with_capacity(bands.len());
                        for (bi, band) in bands.iter().enumerate() {
                            let (sx, sy) = if r == 0 {
                                (ppx, ppy)
                            } else {
                                (ppx - 1, ppy - 1)
                            };
                            let px0 = ((rr.x0 as u64 >> ppx) + i as u64) << sx;
                            let py0 = ((rr.y0 as u64 >> ppy) + j as u64) << sy;
                            let prc = Rect {
                                x0: px0.min(u32::MAX as u64) as u32,
                                y0: py0.min(u32::MAX as u64) as u32,
                                x1: (px0 + (1u64 << sx)).min(u32::MAX as u64) as u32,
                                y1: (py0 + (1u64 << sy)).min(u32::MAX as u64) as u32,
                            }
                            .intersect(&band.rect);
                            let (cw, ch) = if prc.is_empty() {
                                (0, 0)
                            } else {
                                (
                                    (ceil_shr(prc.x1 as u64, cbw as u32) - (prc.x0 as u64 >> cbw))
                                        as u32,
                                    (ceil_shr(prc.y1 as u64, cbh as u32) - (prc.y0 as u64 >> cbh))
                                        as u32,
                                )
                            };
                            let n = cw as usize * ch as usize;
                            budget.code_blocks = budget
                                .code_blocks
                                .checked_sub(n)
                                .ok_or(J2kError::LimitExceeded("too many code-blocks"))?;
                            let first_cb = blocks.len();
                            let cx0 = prc.x0 >> cbw;
                            let cy0 = prc.y0 >> cbh;
                            for cy in 0..ch {
                                for cx in 0..cw {
                                    let gx = (cx0 + cx) as u64;
                                    let gy = (cy0 + cy) as u64;
                                    let cell = Rect {
                                        x0: (gx << cbw).min(u32::MAX as u64) as u32,
                                        y0: (gy << cbh).min(u32::MAX as u64) as u32,
                                        x1: ((gx + 1) << cbw).min(u32::MAX as u64) as u32,
                                        y1: ((gy + 1) << cbh).min(u32::MAX as u64) as u32,
                                    };
                                    blocks.push(CodeBlock {
                                        rect: cell.intersect(&prc),
                                        comp: c as u16,
                                        res: r as u8,
                                        band: bi as u8,
                                        included: false,
                                        zbp: 0,
                                        lblock: 3,
                                        data: Vec::new(),
                                        segments: Vec::new(),
                                    });
                                }
                            }
                            pbands.push(PrecBand {
                                cw,
                                ch,
                                first_cb,
                                incl: TagTree::new(cw, ch),
                                zbp: TagTree::new(cw, ch),
                            });
                        }
                        precincts.push(Precinct {
                            next_layer: 0,
                            bands: pbands,
                        });
                    }
                }
                resolutions.push(Resolution {
                    rect: rr,
                    ppx,
                    ppy,
                    pw,
                    ph,
                    bands,
                    first_precinct,
                });
            }
            tile_comps.push(TileComp {
                rect,
                coding,
                roi,
                resolutions,
            });
        }
        Ok(Tile {
            rect,
            comps: tile_comps,
            precincts,
            blocks,
            params,
        })
    }

    /// Reads every packet of the tile from `data` (headers from `packed`
    /// instead when PPM/PPT is used), filling the code-blocks.
    pub(crate) fn read_packets(
        &mut self,
        data: &[u8],
        packed: Option<&[u8]>,
        strict: bool,
    ) -> Result<(), J2kError> {
        let mut src = Source {
            data,
            pos: 0,
            packed,
            ppos: 0,
            sop: self.params.sop,
            eph: self.params.eph,
            strict,
            pending: Vec::new(),
        };
        let max_res = self
            .comps
            .iter()
            .map(|c| c.coding.levels as u32 + 1)
            .max()
            .unwrap_or(0);
        let ncomp = self.comps.len() as u32;
        let entries: Vec<(Progression, u32, u32, u32, u32, u32)> = if self.params.pocs.is_empty() {
            vec![(
                self.params.progression,
                self.params.layers as u32,
                0,
                max_res,
                0,
                ncomp,
            )]
        } else {
            self.params
                .pocs
                .iter()
                .map(|p| {
                    (
                        p.progression,
                        (p.layer_end as u32).min(self.params.layers as u32),
                        p.res_start as u32,
                        (p.res_end as u32).min(max_res),
                        p.comp_start as u32,
                        (p.comp_end as u32).min(ncomp),
                    )
                })
                .collect()
        };
        let Tile {
            comps,
            precincts,
            blocks,
            rect,
            ..
        } = self;
        for (prog, layers, r0, r1, c0, c1) in entries {
            let more = progress(comps, *rect, prog, layers, r0, r1, c0, c1, |l, c, r, p| {
                let tc = &comps[c as usize];
                let res = &tc.resolutions[r as usize];
                let pi = res.first_precinct + p as usize;
                if precincts[pi].next_layer != l {
                    return Ok(true);
                }
                precincts[pi].next_layer += 1;
                src.read_packet(tc, res, &mut precincts[pi], blocks, l)
            })?;
            if !more {
                break;
            }
        }
        Ok(())
    }
}

fn pow2(e: i32) -> f64 {
    let mut v = 1.0f64;
    if e >= 0 {
        for _ in 0..e {
            v *= 2.0;
        }
    } else {
        for _ in 0..(-e) {
            v *= 0.5;
        }
    }
    v
}

/// Calls `f(layer, comp, res, precinct)` for every packet of a progression
/// (restricted to the given layer, resolution and component ranges), in
/// order. Stops early if `f` returns `false`; returns whether it ran to the
/// end.
#[allow(clippy::too_many_arguments)]
fn progress(
    comps: &[TileComp],
    tile: Rect,
    prog: Progression,
    layers: u32,
    r0: u32,
    r1: u32,
    c0: u32,
    c1: u32,
    mut f: impl FnMut(u32, u32, u32, u32) -> Result<bool, J2kError>,
) -> Result<bool, J2kError> {
    let precinct_count = |c: u32, r: u32| -> u32 {
        let tc = &comps[c as usize];
        match tc.resolutions.get(r as usize) {
            Some(res) => res.pw * res.ph,
            None => 0,
        }
    };
    match prog {
        Progression::Lrcp => {
            for l in 0..layers {
                for r in r0..r1 {
                    for c in c0..c1 {
                        for p in 0..precinct_count(c, r) {
                            if !f(l, c, r, p)? {
                                return Ok(false);
                            }
                        }
                    }
                }
            }
        }
        Progression::Rlcp => {
            for r in r0..r1 {
                for l in 0..layers {
                    for c in c0..c1 {
                        for p in 0..precinct_count(c, r) {
                            if !f(l, c, r, p)? {
                                return Ok(false);
                            }
                        }
                    }
                }
            }
        }
        Progression::Rpcl | Progression::Pcrl | Progression::Cprl => {
            // Visit precincts in the order of their top-left corner on the
            // reference grid (T.800 B.12.1.3-5), clipped to the tile.
            let mut order: Vec<([u64; 4], u32, u32, u32)> = Vec::new();
            for c in c0..c1 {
                let tc = &comps[c as usize];
                for r in r0..r1.min(tc.resolutions.len() as u32) {
                    let res = &tc.resolutions[r as usize];
                    let l = tc.coding.levels as u32 - r;
                    for p in 0..res.pw * res.ph {
                        let i = (p % res.pw) as u64;
                        let j = (p / res.pw) as u64;
                        let px = (((res.rect.x0 as u64) >> res.ppx) + i) << (res.ppx as u32 + l);
                        let py = (((res.rect.y0 as u64) >> res.ppy) + j) << (res.ppy as u32 + l);
                        let x = px.max(tile.x0 as u64);
                        let y = py.max(tile.y0 as u64);
                        let (c, r) = (c as u64, r as u64);
                        let key = match prog {
                            Progression::Rpcl => [r, y, x, c],
                            Progression::Pcrl => [y, x, c, r],
                            _ => [c, y, x, r],
                        };
                        order.push((key, c as u32, r as u32, p));
                    }
                }
            }
            order.sort_unstable_by_key(|e| e.0);
            for (_, c, r, p) in order {
                for l in 0..layers {
                    if !f(l, c, r, p)? {
                        return Ok(false);
                    }
                }
            }
        }
    }
    Ok(true)
}

/// Where packets are read from.
struct Source<'a> {
    data: &'a [u8],
    pos: usize,
    packed: Option<&'a [u8]>,
    ppos: usize,
    sop: bool,
    eph: bool,
    strict: bool,
    /// Code-block contributions of the packet being read:
    /// `(block, segment index, length, passes)`.
    pending: Vec<(usize, usize, u32, u32)>,
}

fn segment_max(style: u8, first: bool, prev_max: u32) -> u32 {
    if style & STYLE_HT != 0 {
        if first {
            1
        } else {
            2
        }
    } else if style & STYLE_TERMALL != 0 {
        1
    } else if style & STYLE_BYPASS != 0 {
        if first {
            10
        } else if prev_max == 1 || prev_max == 10 {
            2
        } else {
            1
        }
    } else {
        u32::MAX
    }
}

impl Source<'_> {
    /// Reads one packet. Returns `false` when the data has run out (lenient
    /// mode), so the caller stops.
    fn read_packet(
        &mut self,
        tc: &TileComp,
        res: &Resolution,
        prc: &mut Precinct,
        blocks: &mut [CodeBlock],
        layer: u32,
    ) -> Result<bool, J2kError> {
        let style = tc.coding.style;
        let header_data = self.packed.unwrap_or(self.data);
        // SOP marker segment (6 bytes) in front of the packet, in the packet
        // data even when the headers are packed elsewhere.
        if self.sop && self.data[self.pos.min(self.data.len())..].starts_with(&[0xFF, 0x91]) {
            self.pos = (self.pos + 6).min(self.data.len());
        }
        let header_pos = if self.packed.is_some() {
            self.ppos
        } else {
            self.pos
        };
        if header_pos >= header_data.len() {
            return self.ran_out();
        }
        let mut bits = HeaderBits::new(header_data, header_pos);
        self.pending.clear();
        if bits.bit() == 1 {
            for (pb, band) in prc.bands.iter_mut().zip(res.bands.iter()) {
                for y in 0..pb.ch {
                    for x in 0..pb.cw {
                        let bi = pb.first_cb + (y * pb.cw + x) as usize;
                        let cb = &mut blocks[bi];
                        let included = if !cb.included {
                            pb.incl.decode(&mut bits, x, y, layer + 1)
                        } else {
                            bits.bit() == 1
                        };
                        if bits.overrun {
                            return self.ran_out();
                        }
                        if !included {
                            continue;
                        }
                        if !cb.included {
                            let mut t = 1;
                            while !pb.zbp.decode(&mut bits, x, y, t) {
                                t += 1;
                                if t > 75 || bits.overrun {
                                    if bits.overrun {
                                        return self.ran_out();
                                    }
                                    return Err(J2kError::InvalidData("zero bit-plane count"));
                                }
                            }
                            cb.zbp = t - 1;
                            cb.included = true;
                            if style & STYLE_HT != 0 && cb.zbp as i32 > band.mb.max(0) {
                                return Err(J2kError::InvalidData(
                                    "more missing bit-planes than bit-planes",
                                ));
                            }
                        }
                        // Number of coding passes (Table B.4).
                        let passes = if bits.bit() == 0 {
                            1
                        } else if bits.bit() == 0 {
                            2
                        } else {
                            let v = bits.bits(2);
                            if v < 3 {
                                3 + v
                            } else {
                                let v = bits.bits(5);
                                if v < 31 {
                                    6 + v
                                } else {
                                    37 + bits.bits(7)
                                }
                            }
                        };
                        // Lblock increment.
                        while bits.bit() == 1 {
                            cb.lblock += 1;
                            if cb.lblock > 32 {
                                return Err(J2kError::InvalidData("code-block length bits"));
                            }
                        }
                        // Split the passes over codeword segments.
                        let mut nseg = cb.segments.len();
                        let (mut seg_passes, mut seg_max) = match cb.segments.last() {
                            Some(s) => (s.passes, s.max),
                            None => (0, 0),
                        };
                        let mut left = passes;
                        while left > 0 {
                            if nseg == 0 || seg_passes >= seg_max {
                                seg_max = segment_max(style, nseg == 0, seg_max);
                                seg_passes = 0;
                                nseg += 1;
                            }
                            let take = left.min(seg_max - seg_passes);
                            let nbits = cb.lblock + (31 - take.leading_zeros());
                            if nbits > 32 {
                                return Err(J2kError::InvalidData("code-block length bits"));
                            }
                            let len = bits.bits(nbits);
                            self.pending.push((bi, nseg - 1, len, take));
                            seg_passes += take;
                            left -= take;
                        }
                        if bits.overrun {
                            return self.ran_out();
                        }
                    }
                }
            }
        }
        bits.align();
        if bits.overrun {
            return self.ran_out();
        }
        let mut hpos = bits.pos;
        if self.eph {
            if header_data[hpos.min(header_data.len())..].starts_with(&[0xFF, 0x92]) {
                hpos += 2;
            } else if self.strict {
                return Err(J2kError::InvalidData("missing EPH marker"));
            }
        }
        if self.packed.is_some() {
            self.ppos = hpos;
        } else {
            self.pos = hpos;
        }
        // Packet body.
        for k in 0..self.pending.len() {
            let (bi, seg, len, passes) = self.pending[k];
            let avail = self.data.len().saturating_sub(self.pos);
            let take = (len as usize).min(avail);
            let cb = &mut blocks[bi];
            cb.data
                .extend_from_slice(&self.data[self.pos..self.pos + take]);
            self.pos += take;
            if seg == cb.segments.len() {
                let first = seg == 0;
                let prev = cb.segments.last().map_or(0, |s| s.max);
                cb.segments.push(Segment {
                    len: 0,
                    passes: 0,
                    max: segment_max(style, first, prev),
                });
            }
            let s = &mut cb.segments[seg];
            s.len += take as u32;
            s.passes += passes;
            if take < len as usize {
                if self.strict {
                    return Err(J2kError::PrematureEnd);
                }
                self.pos = self.data.len();
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn ran_out(&mut self) -> Result<bool, J2kError> {
        if self.strict {
            Err(J2kError::PrematureEnd)
        } else {
            Ok(false)
        }
    }
}
