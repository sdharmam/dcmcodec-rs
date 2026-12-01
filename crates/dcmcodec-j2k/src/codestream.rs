//! Codestream syntax (T.800 Annex A): locating the codestream, the main
//! header, tile-part headers and the coding parameters they carry.

use alloc::vec;
use alloc::vec::Vec;

use crate::J2kError;

pub(crate) const SOC: u16 = 0xFF4F;
const CAP: u16 = 0xFF50;
const SIZ: u16 = 0xFF51;
const COD: u16 = 0xFF52;
const COC: u16 = 0xFF53;
const TLM: u16 = 0xFF55;
const PLM: u16 = 0xFF57;
const PLT: u16 = 0xFF58;
const CPF: u16 = 0xFF59;
const QCD: u16 = 0xFF5C;
const QCC: u16 = 0xFF5D;
const RGN: u16 = 0xFF5E;
const POC: u16 = 0xFF5F;
const PPM: u16 = 0xFF60;
const PPT: u16 = 0xFF61;
const CRG: u16 = 0xFF63;
const COM: u16 = 0xFF64;
const SOT: u16 = 0xFF90;
const SOD: u16 = 0xFF93;
const EOC: u16 = 0xFFD9;

/// Code-block style flags (SPcod/SPcoc).
pub(crate) const STYLE_BYPASS: u8 = 0x01;
pub(crate) const STYLE_RESET: u8 = 0x02;
pub(crate) const STYLE_TERMALL: u8 = 0x04;
pub(crate) const STYLE_VCAUSAL: u8 = 0x08;
pub(crate) const STYLE_SEGSYM: u8 = 0x20;
pub(crate) const STYLE_HT: u8 = 0x40;
pub(crate) const STYLE_HT_MIXED: u8 = 0x80;

/// Most decomposition levels the standard allows.
pub(crate) const MAX_LEVELS: u8 = 32;

/// Packet progression order (T.800 Table A.16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progression {
    /// Layer, resolution, component, position.
    Lrcp,
    /// Resolution, layer, component, position.
    Rlcp,
    /// Resolution, position, component, layer.
    Rpcl,
    /// Position, component, resolution, layer.
    Pcrl,
    /// Component, position, resolution, layer.
    Cprl,
}

impl Progression {
    fn from_byte(b: u8) -> Result<Self, J2kError> {
        Ok(match b {
            0 => Progression::Lrcp,
            1 => Progression::Rlcp,
            2 => Progression::Rpcl,
            3 => Progression::Pcrl,
            4 => Progression::Cprl,
            _ => return Err(J2kError::InvalidSegment("unknown progression order")),
        })
    }
}

/// Big-endian reader over one marker segment.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }
    fn u8(&mut self) -> Result<u8, J2kError> {
        let v = *self.data.get(self.pos).ok_or(J2kError::Truncated)?;
        self.pos += 1;
        Ok(v)
    }
    fn u16(&mut self) -> Result<u16, J2kError> {
        Ok(((self.u8()? as u16) << 8) | self.u8()? as u16)
    }
    fn u32(&mut self) -> Result<u32, J2kError> {
        Ok(((self.u16()? as u32) << 16) | self.u16()? as u32)
    }
    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    fn rest(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
}

/// One image component (SIZ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Component {
    /// Bit depth, 1..=38.
    pub precision: u8,
    pub signed: bool,
    pub dx: u8,
    pub dy: u8,
}

/// Image and tile geometry (SIZ).
#[derive(Debug, Clone)]
pub(crate) struct Siz {
    pub rsiz: u16,
    /// Image area: `[x0, x1) × [y0, y1)` on the reference grid.
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    /// Tile size and tile grid origin.
    pub tw: u32,
    pub th: u32,
    pub tx0: u32,
    pub ty0: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub comps: Vec<Component>,
}

impl Siz {
    pub(crate) fn tile_count(&self) -> u32 {
        self.tiles_x * self.tiles_y
    }

    /// Tile rectangle on the reference grid, clipped to the image.
    pub(crate) fn tile_rect(&self, tile: u32) -> (u32, u32, u32, u32) {
        let p = tile % self.tiles_x;
        let q = tile / self.tiles_x;
        let x0 = (self.tx0 as u64 + p as u64 * self.tw as u64).max(self.x0 as u64);
        let y0 = (self.ty0 as u64 + q as u64 * self.th as u64).max(self.y0 as u64);
        let x1 = (self.tx0 as u64 + (p as u64 + 1) * self.tw as u64).min(self.x1 as u64);
        let y1 = (self.ty0 as u64 + (q as u64 + 1) * self.th as u64).min(self.y1 as u64);
        (x0 as u32, y0 as u32, x1 as u32, y1 as u32)
    }
}

/// Coding style of one component (COD/COC SPcod).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompCoding {
    pub levels: u8,
    /// Code-block width and height exponents (2..=10).
    pub xcb: u8,
    pub ycb: u8,
    pub style: u8,
    pub reversible: bool,
    /// Precinct size exponents per resolution: `PPx | PPy << 4`.
    pub precincts: [u8; MAX_LEVELS as usize + 1],
}

/// Quantisation of one component (QCD/QCC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Quant {
    pub guard: u8,
    /// 0 = none (reversible), 1 = scalar derived, 2 = scalar expounded.
    pub style: u8,
    /// `(exponent, mantissa)` per sub-band, in codestream order.
    pub steps: Vec<(u8, u16)>,
}

impl Quant {
    /// Exponent and mantissa for the sub-band `band` (0 = LL, 1 = HL,
    /// 2 = LH, 3 = HH) of resolution `res` in a component with `levels`
    /// decomposition levels.
    pub(crate) fn step(&self, levels: u8, res: u8, band: u8) -> Result<(u8, u16), J2kError> {
        if self.style == 1 {
            let (e0, m0) = self.steps[0];
            // Equation E-5: the exponent grows by one per decomposition level.
            let nb = if res == 0 { levels } else { levels - res + 1 };
            let e = e0 as i32 - levels as i32 + nb as i32;
            if e < 0 {
                return Err(J2kError::InvalidSegment(
                    "derived quantisation exponent < 0",
                ));
            }
            return Ok((e as u8, m0));
        }
        let index = if res == 0 {
            0
        } else {
            1 + 3 * (res as usize - 1) + (band as usize - 1)
        };
        self.steps
            .get(index)
            .copied()
            .ok_or(J2kError::InvalidSegment("too few quantisation step sizes"))
    }
}

/// One progression order change (POC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Poc {
    pub res_start: u8,
    pub comp_start: u16,
    pub layer_end: u16,
    pub res_end: u8,
    pub comp_end: u16,
    pub progression: Progression,
}

/// Coding parameters in force for the main header or one tile.
#[derive(Debug, Clone)]
pub(crate) struct Params {
    pub sop: bool,
    pub eph: bool,
    pub progression: Progression,
    pub layers: u16,
    pub mct: bool,
    pub coding: Vec<CompCoding>,
    pub quant: Vec<Quant>,
    pub roi: Vec<u8>,
    pub pocs: Vec<Poc>,
}

#[derive(Clone, Copy)]
struct Cod {
    sop: bool,
    eph: bool,
    progression: Progression,
    layers: u16,
    mct: bool,
    coding: CompCoding,
}

/// Marker segments of one header, before they are merged by precedence
/// (T.800 A.6: tile COC > tile COD > main COC > main COD, and likewise for
/// quantisation).
#[derive(Default)]
pub(crate) struct HeaderSegments {
    cod: Option<Cod>,
    coc: Vec<(usize, CompCoding)>,
    qcd: Option<Quant>,
    qcc: Vec<(usize, Quant)>,
    rgn: Vec<(usize, u8)>,
    pocs: Vec<Poc>,
    /// `(Zppm or Zppt, data)` pieces of packed packet headers.
    packed: Vec<(u8, Vec<u8>)>,
    has_coding: bool,
}

impl HeaderSegments {
    /// Whether this header carries COD, COC, QCD, QCC or RGN.
    pub(crate) fn has_coding(&self) -> bool {
        self.has_coding
    }

    /// Applies these segments on top of `base`.
    pub(crate) fn apply(&self, base: &Params) -> Params {
        let mut p = base.clone();
        if let Some(cod) = &self.cod {
            p.sop = cod.sop;
            p.eph = cod.eph;
            p.progression = cod.progression;
            p.layers = cod.layers;
            p.mct = cod.mct;
            for c in p.coding.iter_mut() {
                *c = cod.coding;
            }
        }
        for &(c, coding) in &self.coc {
            p.coding[c] = coding;
        }
        if let Some(q) = &self.qcd {
            for c in p.quant.iter_mut() {
                *c = q.clone();
            }
        }
        for (c, q) in &self.qcc {
            p.quant[*c] = q.clone();
        }
        for &(c, shift) in &self.rgn {
            p.roi[c] = shift;
        }
        if !self.pocs.is_empty() {
            p.pocs = self.pocs.clone();
        }
        p
    }

    /// Packed packet header data in Z order.
    pub(crate) fn take_packed(&mut self) -> Vec<u8> {
        self.packed.sort_by_key(|(z, _)| *z);
        let mut out = Vec::new();
        for (_, d) in self.packed.drain(..) {
            out.extend_from_slice(&d);
        }
        out
    }

    /// Progression order changes in this header.
    pub(crate) fn take_pocs(&mut self) -> Vec<Poc> {
        core::mem::take(&mut self.pocs)
    }

    pub(crate) fn has_packed(&self) -> bool {
        !self.packed.is_empty()
    }

    /// Parses one marker segment of a main or tile-part header.
    pub(crate) fn parse(
        &mut self,
        marker: u16,
        seg: &[u8],
        ncomp: usize,
        main: bool,
        strict: bool,
    ) -> Result<(), J2kError> {
        let mut r = Reader::new(seg);
        match marker {
            COD => {
                if self.cod.is_some() {
                    return Err(J2kError::InvalidSegment("more than one COD"));
                }
                let scod = r.u8()?;
                let progression = Progression::from_byte(r.u8()?)?;
                let layers = r.u16()?;
                if layers == 0 {
                    return Err(J2kError::InvalidSegment("zero quality layers"));
                }
                let mct = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(J2kError::Unsupported("Part 2 multi-component transform")),
                };
                let coding = parse_spcod(&mut r, scod & 1 != 0)?;
                end_of_segment(&r, strict)?;
                self.cod = Some(Cod {
                    sop: scod & 2 != 0,
                    eph: scod & 4 != 0,
                    progression,
                    layers,
                    mct,
                    coding,
                });
                self.has_coding = true;
            }
            COC => {
                let c = comp_index(&mut r, ncomp)?;
                let scoc = r.u8()?;
                let coding = parse_spcod(&mut r, scoc & 1 != 0)?;
                end_of_segment(&r, strict)?;
                self.coc.retain(|(i, _)| *i != c);
                self.coc.push((c, coding));
                self.has_coding = true;
            }
            QCD => {
                if self.qcd.is_some() {
                    return Err(J2kError::InvalidSegment("more than one QCD"));
                }
                self.qcd = Some(parse_quant(&mut r)?);
                self.has_coding = true;
            }
            QCC => {
                let c = comp_index(&mut r, ncomp)?;
                let q = parse_quant(&mut r)?;
                self.qcc.retain(|(i, _)| *i != c);
                self.qcc.push((c, q));
                self.has_coding = true;
            }
            RGN => {
                let c = comp_index(&mut r, ncomp)?;
                if r.u8()? != 0 {
                    return Err(J2kError::Unsupported("ROI style other than max-shift"));
                }
                let shift = r.u8()?;
                end_of_segment(&r, strict)?;
                self.rgn.retain(|(i, _)| *i != c);
                self.rgn.push((c, shift));
                self.has_coding = true;
            }
            POC => {
                let wide = ncomp >= 257;
                let entry = if wide { 9 } else { 7 };
                if r.remaining() == 0 || r.remaining() % entry != 0 {
                    return Err(J2kError::InvalidSegment("POC length"));
                }
                while r.remaining() > 0 {
                    let res_start = r.u8()?;
                    let comp_start = if wide { r.u16()? } else { r.u8()? as u16 };
                    let layer_end = r.u16()?;
                    let res_end = r.u8()?;
                    let comp_end = match (wide, if wide { r.u16()? } else { r.u8()? as u16 }) {
                        (false, 0) => 256,
                        (true, 0) => 16384,
                        (_, v) => v,
                    };
                    let progression = Progression::from_byte(r.u8()?)?;
                    if res_start >= res_end || comp_start >= comp_end || layer_end == 0 {
                        return Err(J2kError::InvalidSegment("empty POC range"));
                    }
                    self.pocs.push(Poc {
                        res_start,
                        comp_start,
                        layer_end,
                        res_end,
                        comp_end,
                        progression,
                    });
                }
            }
            PPM | PPT => {
                if (marker == PPM) != main {
                    return Err(J2kError::InvalidSegment("PPM/PPT in the wrong header"));
                }
                let z = r.u8()?;
                self.packed.push((z, r.rest().to_vec()));
            }
            TLM | PLM | PLT | CRG | COM | CPF | CAP => {}
            _ => {
                if strict {
                    return Err(J2kError::InvalidSegment("unknown marker in header"));
                }
            }
        }
        Ok(())
    }
}

fn end_of_segment(r: &Reader, strict: bool) -> Result<(), J2kError> {
    if strict && r.remaining() != 0 {
        return Err(J2kError::InvalidSegment(
            "marker segment longer than its contents",
        ));
    }
    Ok(())
}

fn comp_index(r: &mut Reader, ncomp: usize) -> Result<usize, J2kError> {
    let c = if ncomp >= 257 {
        r.u16()? as usize
    } else {
        r.u8()? as usize
    };
    if c >= ncomp {
        return Err(J2kError::InvalidSegment("component index out of range"));
    }
    Ok(c)
}

fn parse_spcod(r: &mut Reader, precincts: bool) -> Result<CompCoding, J2kError> {
    let levels = r.u8()?;
    if levels > MAX_LEVELS {
        return Err(J2kError::InvalidSegment(
            "more than 32 decomposition levels",
        ));
    }
    let xcb = r.u8()?;
    let ycb = r.u8()?;
    if xcb > 8 || ycb > 8 || xcb + ycb > 8 {
        return Err(J2kError::InvalidSegment("code-block size"));
    }
    let style = r.u8()?;
    if style & STYLE_HT_MIXED != 0 {
        return Err(J2kError::Unsupported("mixed HT and classic code-blocks"));
    }
    let reversible = match r.u8()? {
        0 => false,
        1 => true,
        _ => return Err(J2kError::Unsupported("Part 2 wavelet kernel")),
    };
    let mut pp = [0xFFu8; MAX_LEVELS as usize + 1];
    if precincts {
        for (res, slot) in pp.iter_mut().enumerate().take(levels as usize + 1) {
            let b = r.u8()?;
            if res > 0 && (b & 0x0F == 0 || b >> 4 == 0) {
                return Err(J2kError::InvalidSegment(
                    "zero precinct size above resolution 0",
                ));
            }
            *slot = b;
        }
    }
    Ok(CompCoding {
        levels,
        xcb: xcb + 2,
        ycb: ycb + 2,
        style,
        reversible,
        precincts: pp,
    })
}

fn parse_quant(r: &mut Reader) -> Result<Quant, J2kError> {
    let s = r.u8()?;
    let style = s & 0x1F;
    let guard = s >> 5;
    let mut steps = Vec::new();
    match style {
        0 => {
            while r.remaining() > 0 {
                steps.push((r.u8()? >> 3, 0));
            }
        }
        1 => {
            let v = r.u16()?;
            steps.push(((v >> 11) as u8, v & 0x7FF));
            if r.remaining() != 0 {
                return Err(J2kError::InvalidSegment("derived quantisation length"));
            }
        }
        2 => {
            if r.remaining() % 2 != 0 {
                return Err(J2kError::InvalidSegment("expounded quantisation length"));
            }
            while r.remaining() > 0 {
                let v = r.u16()?;
                steps.push(((v >> 11) as u8, v & 0x7FF));
            }
        }
        _ => return Err(J2kError::InvalidSegment("unknown quantisation style")),
    }
    if steps.is_empty() || steps.len() > 3 * MAX_LEVELS as usize + 1 {
        return Err(J2kError::InvalidSegment("quantisation step count"));
    }
    Ok(Quant {
        guard,
        style,
        steps,
    })
}

fn parse_siz(seg: &[u8]) -> Result<Siz, J2kError> {
    let mut r = Reader::new(seg);
    let rsiz = r.u16()?;
    let x1 = r.u32()?;
    let y1 = r.u32()?;
    let x0 = r.u32()?;
    let y0 = r.u32()?;
    let tw = r.u32()?;
    let th = r.u32()?;
    let tx0 = r.u32()?;
    let ty0 = r.u32()?;
    let csiz = r.u16()? as usize;
    if csiz == 0 || csiz > 16384 {
        return Err(J2kError::InvalidSegment("component count"));
    }
    if r.remaining() != 3 * csiz {
        return Err(J2kError::InvalidSegment("SIZ length"));
    }
    if x1 <= x0 || y1 <= y0 {
        return Err(J2kError::InvalidSegment("empty image area"));
    }
    if tw == 0 || th == 0 {
        return Err(J2kError::InvalidSegment("zero tile size"));
    }
    if tx0 > x0
        || ty0 > y0
        || tx0 as u64 + tw as u64 <= x0 as u64
        || ty0 as u64 + th as u64 <= y0 as u64
    {
        return Err(J2kError::InvalidSegment(
            "tile grid does not cover the image origin",
        ));
    }
    let tiles_x = (x1 - tx0).div_ceil(tw);
    let tiles_y = (y1 - ty0).div_ceil(th);
    if tiles_x as u64 * tiles_y as u64 > 65535 {
        return Err(J2kError::InvalidSegment("more than 65535 tiles"));
    }
    let mut comps = Vec::with_capacity(csiz);
    for _ in 0..csiz {
        let s = r.u8()?;
        let dx = r.u8()?;
        let dy = r.u8()?;
        let precision = (s & 0x7F) + 1;
        if precision > 38 || dx == 0 || dy == 0 {
            return Err(J2kError::InvalidSegment(
                "component precision or subsampling",
            ));
        }
        comps.push(Component {
            precision,
            signed: s & 0x80 != 0,
            dx,
            dy,
        });
    }
    Ok(Siz {
        rsiz,
        x0,
        y0,
        x1,
        y1,
        tw,
        th,
        tx0,
        ty0,
        tiles_x,
        tiles_y,
        comps,
    })
}

/// One tile-part: its header segments (unparsed) and its packet data.
pub(crate) struct TilePart<'a> {
    pub tile: u16,
    pub index: u8,
    pub header: &'a [u8],
    pub data: &'a [u8],
}

/// A parsed codestream.
pub(crate) struct Codestream<'a> {
    pub siz: Siz,
    pub main: Params,
    /// PPM data (packed packet headers for every tile-part), if present.
    pub ppm: Option<Vec<u8>>,
    pub tile_parts: Vec<TilePart<'a>>,
}

/// Iterates over the marker segments in `data` (a sequence of
/// `marker [length body]`), up to and excluding `stop`. Returns the position
/// of `stop`, or the end of `data` if `stop` is `None`.
pub(crate) fn walk_segments(
    data: &[u8],
    start: usize,
    stop: &[u16],
    mut f: impl FnMut(u16, &[u8]) -> Result<(), J2kError>,
) -> Result<(usize, Option<u16>), J2kError> {
    let mut p = start;
    loop {
        if p == data.len() && stop.is_empty() {
            return Ok((p, None));
        }
        if p + 2 > data.len() {
            return Err(J2kError::Truncated);
        }
        let marker = u16::from_be_bytes([data[p], data[p + 1]]);
        if stop.contains(&marker) {
            return Ok((p, Some(marker)));
        }
        if marker >> 8 != 0xFF || marker < 0xFF01 {
            return Err(J2kError::InvalidSegment("expected a marker"));
        }
        if (0xFF30..=0xFF3F).contains(&marker) {
            p += 2;
            continue;
        }
        if p + 4 > data.len() {
            return Err(J2kError::Truncated);
        }
        let len = u16::from_be_bytes([data[p + 2], data[p + 3]]) as usize;
        if len < 2 {
            return Err(J2kError::InvalidSegment("marker segment length < 2"));
        }
        let end = p + 2 + len;
        if end > data.len() {
            return Err(J2kError::Truncated);
        }
        f(marker, &data[p + 4..end])?;
        p = end;
    }
}

/// Finds the codestream, skipping a JP2 file wrapper if there is one.
fn locate(input: &[u8]) -> Result<&[u8], J2kError> {
    const JP2_SIGNATURE: [u8; 12] = [0, 0, 0, 12, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A];
    if !input.starts_with(&JP2_SIGNATURE) {
        return Ok(input);
    }
    let mut p = 0usize;
    while p + 8 <= input.len() {
        let lbox = u32::from_be_bytes([input[p], input[p + 1], input[p + 2], input[p + 3]]) as u64;
        let tbox = &input[p + 4..p + 8];
        let (header, length) = match lbox {
            0 => (8u64, (input.len() - p) as u64),
            1 => {
                if p + 16 > input.len() {
                    return Err(J2kError::Truncated);
                }
                let mut b = [0u8; 8];
                b.copy_from_slice(&input[p + 8..p + 16]);
                (16, u64::from_be_bytes(b))
            }
            n => (8, n),
        };
        if length < header {
            return Err(J2kError::InvalidSegment("JP2 box length"));
        }
        let end = (p as u64).saturating_add(length).min(input.len() as u64) as usize;
        let body = p + header as usize;
        if body > end {
            return Err(J2kError::Truncated);
        }
        if tbox == b"jp2c" {
            return Ok(&input[body..end]);
        }
        p = end;
    }
    Err(J2kError::MissingSoc)
}

/// Parses SOC, SIZ and the main header. Returns the codestream, the main
/// header's segments and the position of the first SOT (or end).
pub(crate) fn parse_main(
    input: &[u8],
    strict: bool,
) -> Result<(&[u8], Siz, Params, HeaderSegments, usize), J2kError> {
    let cs = locate(input)?;
    if cs.len() < 2 || u16::from_be_bytes([cs[0], cs[1]]) != SOC {
        return Err(J2kError::MissingSoc);
    }
    if cs.len() < 6 {
        return Err(J2kError::Truncated);
    }
    if u16::from_be_bytes([cs[2], cs[3]]) != SIZ {
        return Err(J2kError::MissingSegment("SIZ must follow SOC"));
    }
    let lsiz = u16::from_be_bytes([cs[4], cs[5]]) as usize;
    if lsiz < 2 || 4 + lsiz > cs.len() {
        return Err(J2kError::Truncated);
    }
    let siz = parse_siz(&cs[6..4 + lsiz])?;
    let ncomp = siz.comps.len();
    let mut segs = HeaderSegments::default();
    let (pos, found) = walk_segments(cs, 4 + lsiz, &[SOT, EOC], |m, s| {
        if m == SIZ {
            return Err(J2kError::InvalidSegment("more than one SIZ"));
        }
        segs.parse(m, s, ncomp, true, strict)
    })?;
    if found.is_none() {
        return Err(J2kError::Truncated);
    }
    let cod = segs.cod.ok_or(J2kError::MissingSegment("COD"))?;
    let qcd = segs.qcd.clone().ok_or(J2kError::MissingSegment("QCD"))?;
    let base = Params {
        sop: cod.sop,
        eph: cod.eph,
        progression: cod.progression,
        layers: cod.layers,
        mct: cod.mct,
        coding: vec![cod.coding; ncomp],
        quant: vec![qcd; ncomp],
        roi: vec![0; ncomp],
        pocs: Vec::new(),
    };
    let main = segs.apply(&base);
    Ok((cs, siz, main, segs, pos))
}

/// Parses the whole codestream into its main header and tile-parts.
pub(crate) fn parse(input: &[u8], strict: bool) -> Result<Codestream<'_>, J2kError> {
    let (cs, siz, main, mut segs, mut p) = parse_main(input, strict)?;
    let ppm = if segs.has_packed() {
        Some(segs.take_packed())
    } else {
        None
    };
    let tiles = siz.tile_count();
    let mut tile_parts = Vec::new();
    let mut eoc = false;
    loop {
        if p + 2 > cs.len() {
            break;
        }
        let marker = u16::from_be_bytes([cs[p], cs[p + 1]]);
        if marker == EOC {
            eoc = true;
            break;
        }
        if marker != SOT {
            if strict {
                return Err(J2kError::InvalidSegment("expected SOT or EOC"));
            }
            break;
        }
        if p + 12 > cs.len() {
            if strict {
                return Err(J2kError::Truncated);
            }
            break;
        }
        let mut r = Reader::new(&cs[p + 2..p + 12]);
        if r.u16()? != 10 {
            return Err(J2kError::InvalidSegment("SOT length"));
        }
        let isot = r.u16()?;
        let psot = r.u32()? as usize;
        let tpsot = r.u8()?;
        let _tnsot = r.u8()?;
        if isot as u32 >= tiles {
            return Err(J2kError::InvalidSegment("tile index out of range"));
        }
        if psot != 0 && psot < 14 {
            return Err(J2kError::InvalidSegment("tile-part length"));
        }
        let end = if psot == 0 {
            codestream_end(cs)
        } else {
            match p.checked_add(psot) {
                Some(e) if e <= cs.len() => e,
                _ => {
                    if strict {
                        return Err(J2kError::Truncated);
                    }
                    cs.len()
                }
            }
        };
        let header_start = p + 12;
        let sod = match walk_segments(&cs[..end], header_start, &[SOD], |_, _| Ok(())) {
            Ok((sod, _)) => sod,
            Err(e) => {
                if strict {
                    return Err(e);
                }
                break;
            }
        };
        tile_parts.push(TilePart {
            tile: isot,
            index: tpsot,
            header: &cs[header_start..sod],
            data: &cs[sod + 2..end],
        });
        if psot == 0 {
            eoc = end + 2 <= cs.len() && cs[end] == 0xFF && cs[end + 1] == 0xD9;
            break;
        }
        p = end;
    }
    if strict && !eoc {
        return Err(J2kError::MissingEoc);
    }
    Ok(Codestream {
        siz,
        main,
        ppm,
        tile_parts,
    })
}

/// Position of the final EOC marker (ignoring trailing zero padding), or the
/// end of the data if there is none.
fn codestream_end(cs: &[u8]) -> usize {
    let mut end = cs.len();
    while end > 0 && cs[end - 1] == 0 {
        end -= 1;
    }
    if end >= 2 && cs[end - 2] == 0xFF && cs[end - 1] == 0xD9 {
        end - 2
    } else {
        cs.len()
    }
}
