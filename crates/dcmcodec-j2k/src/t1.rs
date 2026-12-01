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

const fn build_states() -> [State; 256] {
    // Padded to 256 entries so a `u8` index needs no bounds check.
    let mut t = [State {
        qe: 0,
        mps: 0,
        next_mps: 0,
        next_lps: 0,
    }; 256];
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

static STATES: [State; 256] = build_states();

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

const fn build_zc() -> [[u8; 256]; 4] {
    let mut t = [[0u8; 256]; 4];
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
            t[orient][f] = n;
            f += 1;
        }
        orient += 1;
    }
    t
}

static ZC: [[u8; 256]; 4] = build_zc();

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

/// MQ decoder registers (T.800 C.3). `Copy`, so the passes keep them in
/// locals; reading past the end of the segment behaves as if it were
/// followed by `0xFF 0xFF` (the software conventions of Annex C).
#[derive(Clone, Copy)]
struct Mq {
    pos: usize,
    c: u32,
    a: u32,
    ct: u32,
}

/// Contexts: 19 used, padded so a masked index needs no bounds check.
type Contexts = [u8; 32];

fn initial_contexts() -> Contexts {
    let mut ctx = [0u8; 32];
    ctx[0] = 4 * 2;
    ctx[CTX_RL] = 3 * 2;
    ctx[CTX_UNI] = 46 * 2;
    ctx
}

#[inline(always)]
fn byte(data: &[u8], i: usize) -> u32 {
    data.get(i).map_or(0xFF, |&b| b as u32)
}

impl Mq {
    fn new(data: &[u8]) -> Self {
        let mut m = Mq {
            pos: 0,
            c: byte(data, 0) << 16,
            a: 0x8000,
            ct: 0,
        };
        m.byte_in(data);
        m.c <<= 7;
        m.ct -= 7;
        m
    }

    #[inline(always)]
    fn byte_in(&mut self, data: &[u8]) {
        let b = byte(data, self.pos);
        let b1 = byte(data, self.pos + 1);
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
    fn renorm(&mut self, data: &[u8]) {
        loop {
            if self.ct == 0 {
                self.byte_in(data);
            }
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
            if self.a >= 0x8000 {
                break;
            }
        }
    }

    /// Decodes one decision with branches: fastest when the decisions are
    /// predictable (significance and cleanup passes).
    #[inline(always)]
    fn decode_p(&mut self, data: &[u8], ctx: &mut Contexts, cx: usize) -> u32 {
        let slot = &mut ctx[cx & 31];
        let st = STATES[*slot as usize];
        let qe = st.qe;
        self.a -= qe;
        if (self.c >> 16) < qe {
            let d = if self.a < qe {
                *slot = st.next_mps;
                st.mps
            } else {
                *slot = st.next_lps;
                1 - st.mps
            };
            self.a = qe;
            self.renorm(data);
            d
        } else {
            self.c -= qe << 16;
            if self.a & 0x8000 == 0 {
                let d = if self.a < qe {
                    *slot = st.next_lps;
                    1 - st.mps
                } else {
                    *slot = st.next_mps;
                    st.mps
                };
                self.renorm(data);
                d
            } else {
                st.mps
            }
        }
    }

    /// Decodes one decision. Written without data-dependent branches
    /// (other than fetching a new byte): the decisions of the refinement
    /// passes are close to random, so branches would mispredict.
    #[inline(always)]
    fn decode(&mut self, data: &[u8], ctx: &mut Contexts, cx: usize) -> u32 {
        let slot = &mut ctx[cx & 31];
        let cur = *slot;
        let st = STATES[cur as usize];
        let qe = st.qe;
        let a = self.a - qe;
        let lps = (self.c >> 16) < qe;
        let exchange = a < qe;
        // MPS path: d = mps, or 1 - mps after a conditional exchange; LPS
        // path the other way round (C.3.2).
        let d = st.mps ^ (exchange ^ lps) as u32;
        let renorm = lps | (a < 0x8000);
        let next = if d == st.mps {
            st.next_mps
        } else {
            st.next_lps
        };
        *slot = if renorm { next } else { cur };
        self.c = if lps { self.c } else { self.c - (qe << 16) };
        self.a = if lps { qe } else { a };
        let n = self.a.leading_zeros() - 16;
        if n <= self.ct {
            self.a <<= n;
            self.c <<= n;
            self.ct -= n;
        } else {
            self.renorm(data);
        }
        d
    }
}

/// Raw (bypass) bit reader with bit unstuffing after 0xFF.
#[derive(Clone, Copy)]
struct Raw {
    pos: usize,
    c: u32,
    ct: u32,
}

impl Raw {
    #[inline(always)]
    fn bit(&mut self, data: &[u8]) -> u32 {
        if self.ct == 0 {
            let b = byte(data, self.pos);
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
    /// Flags, one `u64` per stripe column: the 16-bit flags of its four
    /// samples, row `k` in bits `16k..16k+16`. There is a border column on
    /// each side and a border stripe above and below.
    flags: Vec<u64>,
    /// Decoded samples (row-major, `w × h`), signed, with one fractional
    /// bit.
    pub data: Vec<i32>,
}

/// A flag repeated in all four lanes of a stripe column.
const fn lanes(f: u16) -> u64 {
    (f as u64) * 0x0001_0001_0001_0001
}

/// Lane `k`'s flags.
#[inline(always)]
fn lane(v: u64, k: usize) -> u16 {
    (v >> (16 * k)) as u16
}

/// One code-block being decoded.
struct Block<'a> {
    flags: &'a mut [u64],
    data: &'a mut [i32],
    w: usize,
    h: usize,
    /// Words per stripe row (`w + 2`).
    row: usize,
    zc: &'static [u8; 256],
    vcausal: bool,
    ctx: Contexts,
}

impl Block<'_> {
    /// Marks sample `k` of the stripe column at word `wi` significant and
    /// tells its eight neighbours.
    #[inline(always)]
    fn set_significant(&mut self, wi: usize, k: usize, negative: bool) {
        let s = negative as u16;
        let row = self.row;
        let f = &mut *self.flags;
        let sh = 16 * k;
        f[wi] |= ((SIG | (s << 15)) as u64) << sh;
        f[wi - 1] |= ((E | (s << SGN_E)) as u64) << sh;
        f[wi + 1] |= ((W | (s << SGN_W)) as u64) << sh;
        // The row above.
        if k > 0 {
            let sh = sh - 16;
            f[wi] |= ((S | (s << SGN_S)) as u64) << sh;
            f[wi - 1] |= (SE as u64) << sh;
            f[wi + 1] |= (SW as u64) << sh;
        } else if !self.vcausal {
            let up = wi - row;
            f[up] |= ((S | (s << SGN_S)) as u64) << 48;
            f[up - 1] |= (SE as u64) << 48;
            f[up + 1] |= (SW as u64) << 48;
        }
        // The row below.
        if k < 3 {
            let sh = sh + 16;
            f[wi] |= ((N | (s << SGN_N)) as u64) << sh;
            f[wi - 1] |= (NE as u64) << sh;
            f[wi + 1] |= (NW as u64) << sh;
        } else {
            let down = wi + row;
            f[down] |= (N | (s << SGN_N)) as u64;
            f[down - 1] |= NE as u64;
            f[down + 1] |= NW as u64;
        }
    }

    /// Calls `step(self, word index, x, y0, rows)` for every stripe column.
    #[inline(always)]
    fn columns(&mut self, mut step: impl FnMut(&mut Self, usize, usize, usize, usize)) {
        let (w, h, row) = (self.w, self.h, self.row);
        let mut y0 = 0;
        let mut s = 1;
        while y0 < h {
            let rows = (h - y0).min(4);
            for x in 0..w {
                step(self, s * row + x + 1, x, y0, rows);
            }
            y0 += 4;
            s += 1;
        }
    }

    #[inline(never)]
    fn sigprop_mq(&mut self, mq: &mut Mq, data: &[u8], plane: u32) {
        let oneplushalf = 3i32 << plane;
        let mut m = *mq;
        let b = &mut *self;
        let (w, h, row) = (b.w, b.h, b.row);
        let mut y0 = 0;
        let mut stripe = 1;
        while y0 < h {
            let rows = (h - y0).min(4);
            for x in 0..w {
                let wi = stripe * row + x + 1;
                let v = b.flags[wi];
                // Nothing to do unless some insignificant sample has a
                // significant neighbour.
                let sig = (v >> 12) & lanes(1);
                let nb = (((v & lanes(NEIGHBOURS)) + lanes(NEIGHBOURS)) >> 8) & lanes(1);
                if nb & !sig == 0 {
                    continue;
                }
                for k in 0..rows {
                    let f = lane(b.flags[wi], k);
                    if f & SIG == 0 && f & NEIGHBOURS != 0 {
                        let cx = b.zc[(f & NEIGHBOURS) as usize] as usize;
                        if m.decode_p(data, &mut b.ctx, cx) == 1 {
                            let lut = SC[(f & 0xFFF) as usize];
                            let neg = m.decode_p(data, &mut b.ctx, (lut & 0x1F) as usize)
                                ^ (lut >> 7) as u32;
                            b.data[(y0 + k) * b.w + x] = oneplushalf;
                            b.set_significant(wi, k, neg != 0);
                        }
                        b.flags[wi] |= (VISIT as u64) << (16 * k);
                    }
                }
            }
            y0 += 4;
            stripe += 1;
        }
        *mq = m;
    }

    #[inline(never)]
    fn sigprop_raw(&mut self, raw: &mut Raw, data: &[u8], plane: u32) {
        let oneplushalf = 3i32 << plane;
        let mut r = *raw;
        self.columns(|b, wi, x, y0, rows| {
            let v = b.flags[wi];
            let sig = (v >> 12) & lanes(1);
            let nb = (((v & lanes(NEIGHBOURS)) + lanes(NEIGHBOURS)) >> 8) & lanes(1);
            if nb & !sig == 0 {
                return;
            }
            for k in 0..rows {
                let f = lane(b.flags[wi], k);
                if f & SIG == 0 && f & NEIGHBOURS != 0 {
                    if r.bit(data) == 1 {
                        let neg = r.bit(data) == 1;
                        b.data[(y0 + k) * b.w + x] = oneplushalf;
                        b.set_significant(wi, k, neg);
                    }
                    b.flags[wi] |= (VISIT as u64) << (16 * k);
                }
            }
        });
        *raw = r;
    }

    #[inline(never)]
    fn magref_mq(&mut self, mq: &mut Mq, data: &[u8], plane: u32) {
        let half = 1i32 << plane;
        let mut m = *mq;
        let b = &mut *self;
        let (w, h, row) = (b.w, b.h, b.row);
        let mut y0 = 0;
        let mut stripe = 1;
        while y0 < h {
            let rows = (h - y0).min(4);
            for x in 0..w {
                let wi = stripe * row + x + 1;
                let v = b.flags[wi];
                if v & lanes(SIG) == 0 {
                    continue;
                }
                for k in 0..rows {
                    let f = lane(v, k);
                    if f & (SIG | VISIT) == SIG {
                        let cx = if f & REFINED != 0 {
                            CTX_MAG + 2
                        } else if f & NEIGHBOURS != 0 {
                            CTX_MAG + 1
                        } else {
                            CTX_MAG
                        };
                        let bit = m.decode(data, &mut b.ctx, cx);
                        let d = &mut b.data[(y0 + k) * b.w + x];
                        *d += if bit == 1 { half } else { -half };
                    }
                }
                // Every significant sample not visited in this plane is refined.
                let refine = v & lanes(SIG) & !((v & lanes(VISIT)) >> 1);
                b.flags[wi] = v | (refine << 2);
            }
            y0 += 4;
            stripe += 1;
        }
        *mq = m;
    }

    #[inline(never)]
    fn magref_raw(&mut self, raw: &mut Raw, data: &[u8], plane: u32) {
        let half = 1i32 << plane;
        let mut r = *raw;
        self.columns(|b, wi, x, y0, rows| {
            let v = b.flags[wi];
            if v & lanes(SIG) == 0 {
                return;
            }
            for k in 0..rows {
                let f = lane(v, k);
                if f & (SIG | VISIT) == SIG {
                    let bit = r.bit(data);
                    let d = &mut b.data[(y0 + k) * b.w + x];
                    *d += if bit == 1 { half } else { -half };
                }
            }
            let refine = v & lanes(SIG) & !((v & lanes(VISIT)) >> 1);
            b.flags[wi] = v | (refine << 2);
        });
        *raw = r;
    }

    #[inline(never)]
    fn cleanup(&mut self, mq: &mut Mq, data: &[u8], plane: u32, segsym: bool) {
        let oneplushalf = 3i32 << plane;
        let mut m = *mq;
        let b = &mut *self;
        let (w, h, row) = (b.w, b.h, b.row);
        let mut y0 = 0;
        let mut stripe = 1;
        while y0 < h {
            let rows = (h - y0).min(4);
            for x in 0..w {
                let wi = stripe * row + x + 1;
                let v = b.flags[wi];
                let mut start = 0;
                if rows == 4 && v & lanes(NEIGHBOURS | SIG | VISIT) == 0 {
                    // Run-length mode.
                    if m.decode_p(data, &mut b.ctx, CTX_RL) == 0 {
                        continue;
                    }
                    let hi = m.decode_p(data, &mut b.ctx, CTX_UNI);
                    let lo = m.decode_p(data, &mut b.ctx, CTX_UNI);
                    let k = ((hi << 1) | lo) as usize;
                    let lut = SC[(lane(v, k) & 0xFFF) as usize];
                    let neg =
                        m.decode_p(data, &mut b.ctx, (lut & 0x1F) as usize) ^ (lut >> 7) as u32;
                    b.data[(y0 + k) * b.w + x] = oneplushalf;
                    b.set_significant(wi, k, neg != 0);
                    start = k + 1;
                } else {
                    // Skip columns whose samples were all coded already.
                    let done = ((v >> 12) | (v >> 13)) & lanes(1);
                    let valid = lanes(1) >> (16 * (4 - rows));
                    if done & valid == valid {
                        b.flags[wi] = v & !lanes(VISIT);
                        continue;
                    }
                }
                for k in start..rows {
                    let f = lane(b.flags[wi], k);
                    if f & (SIG | VISIT) == 0 {
                        let cx = b.zc[(f & NEIGHBOURS) as usize] as usize;
                        if m.decode_p(data, &mut b.ctx, cx) == 1 {
                            let lut = SC[(f & 0xFFF) as usize];
                            let neg = m.decode_p(data, &mut b.ctx, (lut & 0x1F) as usize)
                                ^ (lut >> 7) as u32;
                            b.data[(y0 + k) * b.w + x] = oneplushalf;
                            b.set_significant(wi, k, neg != 0);
                        }
                    }
                }
                b.flags[wi] &= !lanes(VISIT);
            }
            y0 += 4;
            stripe += 1;
        }
        if segsym {
            for _ in 0..4 {
                m.decode_p(data, &mut self.ctx, CTX_UNI);
            }
        }
        *mq = m;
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
        self.data.clear();
        self.data.resize(w * h, 0);
        if planes <= 0 || segments.is_empty() {
            return Ok(());
        }
        if planes > 30 {
            return Err(J2kError::Unsupported("more than 30 coded bit-planes"));
        }
        if roi_shift >= 31 {
            return Err(J2kError::Unsupported("ROI shift of 31 or more"));
        }
        let row = w + 2;
        let stripes = h.div_ceil(4);
        self.flags.clear();
        self.flags.resize(row * (stripes + 2), 0);
        let mut block = Block {
            flags: &mut self.flags,
            data: &mut self.data,
            w,
            h,
            row,
            zc: &ZC[(orient & 3) as usize],
            vcausal: style & STYLE_VCAUSAL != 0,
            ctx: initial_contexts(),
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
            let mut raw = Raw {
                pos: 0,
                c: 0,
                ct: 0,
            };
            let mut mq = Mq::new(seg_data);
            for _ in 0..seg.passes {
                if plane < 0 {
                    break 'segments;
                }
                let p = plane as u32;
                match pass_type {
                    0 if raw_segment => block.sigprop_raw(&mut raw, seg_data, p),
                    0 => block.sigprop_mq(&mut mq, seg_data, p),
                    1 if raw_segment => block.magref_raw(&mut raw, seg_data, p),
                    1 => block.magref_mq(&mut mq, seg_data, p),
                    _ => block.cleanup(&mut mq, seg_data, p, segsym),
                }
                if reset && !(raw_segment && pass_type < 2) {
                    block.ctx = initial_contexts();
                }
                pass_type += 1;
                if pass_type == 3 {
                    pass_type = 0;
                    plane -= 1;
                }
            }
        }
        // Apply signs (and undo the ROI up-shift, as OpenJPEG does).
        let thresh = 1i32 << roi_shift;
        for y in 0..h {
            let frow = &self.flags[(y / 4 + 1) * row + 1..(y / 4 + 1) * row + 1 + w];
            let drow = &mut self.data[y * w..y * w + w];
            for (d, &f) in drow.iter_mut().zip(frow) {
                let mut m = *d;
                if roi_shift > 0 && m >= thresh {
                    m >>= roi_shift;
                }
                *d = if lane(f, y % 4) & SIGN != 0 { -m } else { m };
            }
        }
        Ok(())
    }
}
