//! Classic (EBCOT) code-block decoder: the MQ arithmetic decoder (T.800
//! Annex C) and the three coding passes (Annex D).
//!
//! Decoded coefficients use one fractional bit, like OpenJPEG: a sample
//! that is significant at bit-plane `p` holds `2·|value| + 2^p`, i.e. its
//! decoded bits plus half of the last decoded bit-plane (the mid-point
//! reconstruction of E.1.1.2).

use alloc::vec::Vec;

use crate::codestream::{STYLE_BYPASS, STYLE_RESET, STYLE_SEGSYM, STYLE_VCAUSAL};
use crate::tile::Segment;
use crate::J2kError;

// Per-sample flags.
const NW: u16 = 1 << 0;
const N: u16 = 1 << 1;
const NE: u16 = 1 << 2;
const W: u16 = 1 << 3;
const E: u16 = 1 << 4;
const SW: u16 = 1 << 5;
const S: u16 = 1 << 6;
const SE: u16 = 1 << 7;
const NEIGHBOURS: u16 = 0xFF;
const SGN_N: u16 = 8;
const SGN_S: u16 = 9;
const SGN_W: u16 = 10;
const SGN_E: u16 = 11;
const SIG: u16 = 1 << 12;
const VISIT: u16 = 1 << 13;
const REFINED: u16 = 1 << 14;
const SIGN: u16 = 1 << 15;

// Context numbers.
const CTX_MAG: usize = 14;
const CTX_RL: usize = 17;
const CTX_UNI: usize = 18;
const CONTEXTS: usize = 19;

/// MQ coder probability states (T.800 Table C.2): `(Qe, NMPS, NLPS,
/// SWITCH)`.
const QE_TABLE: [(u16, u8, u8, u8); 47] = [
    (0x5601, 1, 1, 1),
    (0x3401, 2, 6, 0),
    (0x1801, 3, 9, 0),
    (0x0AC1, 4, 12, 0),
    (0x0521, 5, 29, 0),
    (0x0221, 38, 33, 0),
    (0x5601, 7, 6, 1),
    (0x5401, 8, 14, 0),
    (0x4801, 9, 14, 0),
    (0x3801, 10, 14, 0),
    (0x3001, 11, 17, 0),
    (0x2401, 12, 18, 0),
    (0x1C01, 13, 20, 0),
    (0x1601, 29, 21, 0),
    (0x5601, 15, 14, 1),
    (0x5401, 16, 14, 0),
    (0x5101, 17, 15, 0),
    (0x4801, 18, 16, 0),
    (0x3801, 19, 17, 0),
    (0x3401, 20, 18, 0),
    (0x3001, 21, 19, 0),
    (0x2801, 22, 19, 0),
    (0x2401, 23, 20, 0),
    (0x2201, 24, 21, 0),
    (0x1C01, 25, 22, 0),
    (0x1801, 26, 23, 0),
    (0x1601, 27, 24, 0),
    (0x1401, 28, 25, 0),
    (0x1201, 29, 26, 0),
    (0x1101, 30, 27, 0),
    (0x0AC1, 31, 28, 0),
    (0x09C1, 32, 29, 0),
    (0x08A1, 33, 30, 0),
    (0x0521, 34, 31, 0),
    (0x0441, 35, 32, 0),
    (0x02A1, 36, 33, 0),
    (0x0221, 37, 34, 0),
    (0x0141, 38, 35, 0),
    (0x0111, 39, 36, 0),
    (0x0085, 40, 37, 0),
    (0x0049, 41, 38, 0),
    (0x0025, 42, 39, 0),
    (0x0015, 43, 40, 0),
    (0x0009, 44, 41, 0),
    (0x0005, 45, 42, 0),
    (0x0001, 45, 43, 0),
    (0x5601, 46, 46, 0),
];

/// A state with its MPS folded in: index `2·state + mps`.
#[derive(Clone, Copy)]
struct State {
    qe: u32,
    mps: u32,
    next_mps: u8,
    next_lps: u8,
}

const fn build_states() -> [State; 94] {
    let mut t = [State {
        qe: 0,
        mps: 0,
        next_mps: 0,
        next_lps: 0,
    }; 94];
    let mut i = 0;
    while i < 94 {
        let (qe, nmps, nlps, switch) = QE_TABLE[i / 2];
        let mps = (i % 2) as u8;
        let lps_mps = if switch == 1 { 1 - mps } else { mps };
        t[i] = State {
            qe: qe as u32,
            mps: mps as u32,
            next_mps: nmps * 2 + mps,
            next_lps: nlps * 2 + lps_mps,
        };
        i += 1;
    }
    t
}

static STATES: [State; 94] = build_states();

/// Zero-coding contexts (Table D.1) for each sub-band orientation, indexed
/// by the 8 neighbour-significance flags (0 = LL, 1 = HL, 2 = LH, 3 = HH).
/// LL and LH use the table as written; HL swaps the horizontal and vertical
/// counts.
const fn has(f: usize, m: u16) -> u32 {
    (f as u16 & m != 0) as u32
}

/// Positive and negative contribution of one neighbour to the sign context.
const fn contrib(f: usize, sig: u16, sign_bit: u16) -> (i32, i32) {
    if f as u16 & sig == 0 {
        (0, 0)
    } else if (f >> sign_bit) & 1 == 1 {
        (0, 1)
    } else {
        (1, 0)
    }
}

const fn min1(v: i32) -> i32 {
    if v > 1 {
        1
    } else {
        v
    }
}

const fn build_zc() -> [u8; 1024] {
    let mut t = [0u8; 1024];
    let mut orient = 0;
    while orient < 4 {
        let mut f = 0usize;
        while f < 256 {
            let mut h = has(f, W) + has(f, E);
            let mut v = has(f, N) + has(f, S);
            let d = has(f, NW) + has(f, NE) + has(f, SW) + has(f, SE);
            if orient == 1 {
                let t = h;
                h = v;
                v = t;
            }
            let n = if orient == 3 {
                let hv = h + v;
                if d == 0 {
                    if hv == 0 {
                        0
                    } else if hv == 1 {
                        1
                    } else {
                        2
                    }
                } else if d == 1 {
                    if hv == 0 {
                        3
                    } else if hv == 1 {
                        4
                    } else {
                        5
                    }
                } else if d == 2 {
                    if hv == 0 {
                        6
                    } else {
                        7
                    }
                } else {
                    8
                }
            } else if h == 0 {
                if v == 0 {
                    if d == 0 {
                        0
                    } else if d == 1 {
                        1
                    } else {
                        2
                    }
                } else if v == 1 {
                    3
                } else {
                    4
                }
            } else if h == 1 {
                if v == 0 {
                    if d == 0 {
                        5
                    } else {
                        6
                    }
                } else {
                    7
                }
            } else {
                8
            };
            t[orient * 256 + f] = n;
            f += 1;
        }
        orient += 1;
    }
    t
}

static ZC: [u8; 1024] = build_zc();

/// Sign-coding context and XOR bit (Table D.3), indexed by the low 12 flag
/// bits: `context | xor << 7`.
const fn build_sc() -> [u8; 4096] {
    let mut t = [0u8; 4096];
    let mut f = 0usize;
    while f < 4096 {
        let (ep, en) = contrib(f, E, SGN_E);
        let (wp, wn) = contrib(f, W, SGN_W);
        let (np, nn) = contrib(f, N, SGN_N);
        let (sp, sn) = contrib(f, S, SGN_S);
        let mut hc = min1(ep + wp) - min1(en + wn);
        let mut vc = min1(np + sp) - min1(nn + sn);
        let xor = if hc < 0 || (hc == 0 && vc < 0) { 1 } else { 0 };
        if hc < 0 {
            hc = -hc;
            vc = -vc;
        }
        let n = if hc == 0 {
            if vc == 0 {
                0
            } else {
                1
            }
        } else if vc == -1 {
            2
        } else if vc == 0 {
            3
        } else {
            4
        };
        t[f] = (9 + n) as u8 | (xor << 7);
        f += 1;
    }
    t
}

static SC: [u8; 4096] = build_sc();

/// The MQ arithmetic decoder (T.800 C.3), with the software conventions of
/// Annex C: reading past the end of the segment behaves as if it were
/// followed by `0xFF 0xFF`.
struct Mq<'a> {
    data: &'a [u8],
    pos: usize,
    c: u32,
    a: u32,
    ct: u32,
    ctx: [u8; CONTEXTS],
}

impl<'a> Mq<'a> {
    fn new() -> Self {
        let mut m = Mq {
            data: &[],
            pos: 0,
            c: 0,
            a: 0,
            ct: 0,
            ctx: [0; CONTEXTS],
        };
        m.reset_contexts();
        m
    }

    fn reset_contexts(&mut self) {
        self.ctx = [0; CONTEXTS];
        self.ctx[0] = 4 * 2;
        self.ctx[CTX_RL] = 3 * 2;
        self.ctx[CTX_UNI] = 46 * 2;
    }

    #[inline(always)]
    fn byte(&self, i: usize) -> u32 {
        self.data.get(i).map_or(0xFF, |&b| b as u32)
    }

    fn init(&mut self, data: &'a [u8]) {
        self.data = data;
        self.pos = 0;
        self.c = self.byte(0) << 16;
        self.byte_in();
        self.c <<= 7;
        self.ct -= 7;
        self.a = 0x8000;
    }

    #[inline(always)]
    fn byte_in(&mut self) {
        let b = self.byte(self.pos);
        let b1 = self.byte(self.pos + 1);
        if b == 0xFF {
            if b1 > 0x8F {
                self.c = self.c.wrapping_add(0xFF00);
                self.ct = 8;
            } else {
                self.pos += 1;
                self.c = self.c.wrapping_add(b1 << 9);
                self.ct = 7;
            }
        } else {
            self.pos += 1;
            self.c = self.c.wrapping_add(b1 << 8);
            self.ct = 8;
        }
    }

    #[inline(always)]
    fn renorm(&mut self) {
        loop {
            if self.ct == 0 {
                self.byte_in();
            }
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
            if self.a >= 0x8000 {
                break;
            }
        }
    }

    #[inline(always)]
    fn decode(&mut self, cx: usize) -> u32 {
        let st = STATES[self.ctx[cx] as usize];
        let qe = st.qe;
        self.a -= qe;
        let d;
        if (self.c >> 16) < qe {
            // LPS exchange.
            if self.a < qe {
                d = st.mps;
                self.ctx[cx] = st.next_mps;
            } else {
                d = 1 - st.mps;
                self.ctx[cx] = st.next_lps;
            }
            self.a = qe;
            self.renorm();
        } else {
            self.c -= qe << 16;
            if self.a & 0x8000 == 0 {
                // MPS exchange.
                if self.a < qe {
                    d = 1 - st.mps;
                    self.ctx[cx] = st.next_lps;
                } else {
                    d = st.mps;
                    self.ctx[cx] = st.next_mps;
                }
                self.renorm();
            } else {
                d = st.mps;
            }
        }
        d
    }
}

/// Raw (bypass) bit reader with bit unstuffing after 0xFF.
struct Raw<'a> {
    data: &'a [u8],
    pos: usize,
    c: u32,
    ct: u32,
}

impl<'a> Raw<'a> {
    fn new(data: &'a [u8]) -> Self {
        Raw {
            data,
            pos: 0,
            c: 0,
            ct: 0,
        }
    }

    #[inline(always)]
    fn bit(&mut self) -> u32 {
        if self.ct == 0 {
            let b = self.data.get(self.pos).map_or(0xFF, |&b| b as u32);
            if self.c == 0xFF {
                if b > 0x8F {
                    self.c = 0xFF;
                    self.ct = 8;
                } else {
                    self.c = b;
                    self.pos += 1;
                    self.ct = 7;
                }
            } else {
                self.c = b;
                self.pos += 1;
                self.ct = 8;
            }
        }
        self.ct -= 1;
        (self.c >> self.ct) & 1
    }
}

/// Reusable code-block decoding buffers.
#[derive(Default)]
pub(crate) struct T1 {
    flags: Vec<u16>,
    /// Decoded samples (row-major, `w × h`), signed, with one fractional
    /// bit.
    pub data: Vec<i32>,
    w: usize,
    h: usize,
}

struct Pass<'a, 'b> {
    flags: &'a mut [u16],
    data: &'a mut [i32],
    w: usize,
    h: usize,
    stride: usize,
    zc: &'static [u8],
    vcausal: bool,
    mq: Mq<'b>,
}

impl Pass<'_, '_> {
    #[inline(always)]
    fn set_significant(&mut self, i: usize, negative: bool, first_row: bool) {
        let s = negative as u16;
        let st = self.stride;
        let f = &mut *self.flags;
        f[i] |= SIG | (s << 15);
        if !(first_row && self.vcausal) {
            f[i - st - 1] |= SE;
            f[i - st] |= S | (s << SGN_S);
            f[i - st + 1] |= SW;
        }
        f[i - 1] |= E | (s << SGN_E);
        f[i + 1] |= W | (s << SGN_W);
        f[i + st - 1] |= NE;
        f[i + st] |= N | (s << SGN_N);
        f[i + st + 1] |= NW;
    }

    #[inline(always)]
    fn decode_sign(&mut self, f: u16) -> bool {
        let lut = SC[(f & 0xFFF) as usize];
        (self.mq.decode((lut & 0x1F) as usize) ^ (lut >> 7) as u32) != 0
    }

    /// Visits samples in stripe order, calling `step(self, flag index,
    /// data index, first row of stripe)`.
    #[inline(always)]
    fn scan(&mut self, mut step: impl FnMut(&mut Self, usize, usize, bool)) {
        let (w, h, st) = (self.w, self.h, self.stride);
        let mut y0 = 0;
        while y0 < h {
            let rows = (h - y0).min(4);
            for x in 0..w {
                for k in 0..rows {
                    let y = y0 + k;
                    step(self, (y + 1) * st + x + 1, y * w + x, k == 0);
                }
            }
            y0 += 4;
        }
    }

    fn sigprop_mq(&mut self, plane: u32) {
        let oneplushalf = 3i32 << plane;
        self.scan(|p, i, di, first| {
            let f = p.flags[i];
            if f & SIG == 0 && f & NEIGHBOURS != 0 {
                if p.mq.decode(p.zc[(f & NEIGHBOURS) as usize] as usize) == 1 {
                    let neg = p.decode_sign(f);
                    p.data[di] = oneplushalf;
                    p.set_significant(i, neg, first);
                }
                p.flags[i] |= VISIT;
            }
        });
    }

    fn sigprop_raw(&mut self, plane: u32, raw: &mut Raw) {
        let oneplushalf = 3i32 << plane;
        self.scan(|p, i, di, first| {
            let f = p.flags[i];
            if f & SIG == 0 && f & NEIGHBOURS != 0 {
                if raw.bit() == 1 {
                    let neg = raw.bit() == 1;
                    p.data[di] = oneplushalf;
                    p.set_significant(i, neg, first);
                }
                p.flags[i] |= VISIT;
            }
        });
    }

    fn magref_mq(&mut self, plane: u32) {
        let half = 1i32 << plane;
        self.scan(|p, i, di, _| {
            let f = p.flags[i];
            if f & (SIG | VISIT) == SIG {
                let ctx = if f & REFINED != 0 {
                    CTX_MAG + 2
                } else if f & NEIGHBOURS != 0 {
                    CTX_MAG + 1
                } else {
                    CTX_MAG
                };
                let bit = p.mq.decode(ctx);
                p.data[di] += if bit == 1 { half } else { -half };
                p.flags[i] |= REFINED;
            }
        });
    }

    fn magref_raw(&mut self, plane: u32, raw: &mut Raw) {
        let half = 1i32 << plane;
        self.scan(|p, i, di, _| {
            let f = p.flags[i];
            if f & (SIG | VISIT) == SIG {
                let bit = raw.bit();
                p.data[di] += if bit == 1 { half } else { -half };
                p.flags[i] |= REFINED;
            }
        });
    }

    fn cleanup(&mut self, plane: u32, segsym: bool) {
        let oneplushalf = 3i32 << plane;
        let (w, h, st) = (self.w, self.h, self.stride);
        let mut y0 = 0;
        while y0 < h {
            let rows = (h - y0).min(4);
            for x in 0..w {
                let base = (y0 + 1) * st + x + 1;
                let mut start = 0;
                if rows == 4 {
                    let f = &self.flags;
                    let any = f[base] | f[base + st] | f[base + 2 * st] | f[base + 3 * st];
                    if any & (NEIGHBOURS | SIG | VISIT) == 0 {
                        // Run-length mode.
                        if self.mq.decode(CTX_RL) == 0 {
                            continue;
                        }
                        let k = ((self.mq.decode(CTX_UNI) << 1) | self.mq.decode(CTX_UNI)) as usize;
                        let i = base + k * st;
                        let neg = self.decode_sign(self.flags[i]);
                        self.data[(y0 + k) * w + x] = oneplushalf;
                        self.set_significant(i, neg, k == 0);
                        start = k + 1;
                    }
                }
                for k in start..rows {
                    let i = base + k * st;
                    let f = self.flags[i];
                    if f & (SIG | VISIT) == 0
                        && self.mq.decode(self.zc[(f & NEIGHBOURS) as usize] as usize) == 1
                    {
                        let neg = self.decode_sign(f);
                        self.data[(y0 + k) * w + x] = oneplushalf;
                        self.set_significant(i, neg, k == 0);
                    }
                    self.flags[i] &= !VISIT;
                }
            }
            y0 += 4;
        }
        if segsym {
            for _ in 0..4 {
                self.mq.decode(CTX_UNI);
            }
        }
    }
}

impl T1 {
    /// Decodes one classic code-block of `w × h` samples whose coded data
    /// is `data`, split into `segments`. `planes` is the number of coded
    /// bit-planes (`Mb − zero bit-planes`, including any ROI shift).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decode(
        &mut self,
        w: usize,
        h: usize,
        data: &[u8],
        segments: &[Segment],
        orient: u8,
        planes: i32,
        style: u8,
        roi_shift: u8,
    ) -> Result<(), J2kError> {
        self.w = w;
        self.h = h;
        self.data.clear();
        self.data.resize(w * h, 0);
        if planes <= 0 || segments.is_empty() {
            return Ok(());
        }
        if planes > 30 {
            return Err(J2kError::Unsupported("more than 30 coded bit-planes"));
        }
        let stride = w + 2;
        self.flags.clear();
        self.flags.resize(stride * (h + 2), 0);
        let mut pass = Pass {
            flags: &mut self.flags,
            data: &mut self.data,
            w,
            h,
            stride,
            zc: &ZC[orient as usize * 256..orient as usize * 256 + 256],
            vcausal: style & STYLE_VCAUSAL != 0,
            mq: Mq::new(),
        };
        let bypass = style & STYLE_BYPASS != 0;
        let reset = style & STYLE_RESET != 0;
        let segsym = style & STYLE_SEGSYM != 0;
        let mut plane = planes - 1;
        let mut pass_type = 2u8; // 0 = significance, 1 = refinement, 2 = cleanup
        let mut offset = 0usize;
        'segments: for seg in segments {
            let end = offset + seg.len as usize;
            let Some(seg_data) = data.get(offset..end) else {
                break;
            };
            offset = end;
            let raw_segment = bypass && plane <= planes - 5 && pass_type < 2;
            let mut raw = Raw::new(seg_data);
            pass.mq.init(seg_data);
            for _ in 0..seg.passes {
                if plane < 0 {
                    break 'segments;
                }
                let p = plane as u32;
                match pass_type {
                    0 if raw_segment => pass.sigprop_raw(p, &mut raw),
                    0 => pass.sigprop_mq(p),
                    1 if raw_segment => pass.magref_raw(p, &mut raw),
                    1 => pass.magref_mq(p),
                    _ => pass.cleanup(p, segsym),
                }
                if reset && !(raw_segment && pass_type < 2) {
                    pass.mq.reset_contexts();
                }
                pass_type += 1;
                if pass_type == 3 {
                    pass_type = 0;
                    plane -= 1;
                }
            }
        }
        // Apply signs (and undo the ROI up-shift, as OpenJPEG does).
        if roi_shift >= 31 {
            return Err(J2kError::Unsupported("ROI shift of 31 or more"));
        }
        let thresh = 1i32 << roi_shift;
        for y in 0..h {
            for x in 0..w {
                let di = y * w + x;
                let mut m = self.data[di];
                if roi_shift > 0 && m >= thresh {
                    m >>= roi_shift;
                }
                if self.flags[(y + 1) * stride + x + 1] & SIGN != 0 {
                    m = -m;
                }
                self.data[di] = m;
            }
        }
        Ok(())
    }
}
