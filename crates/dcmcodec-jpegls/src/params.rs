//! Coding parameters and the adaptive context model shared by the encoder
//! and decoder (T.87 Annex A and C.2.4.1).

use alloc::vec::Vec;

use crate::JlsError;

/// Preset coding parameters, as carried by an LSE (id 1) marker segment.
/// A value of 0 means "use the default".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PresetParameters {
    /// Largest sample value (default `2^P - 1`).
    pub maxval: u16,
    /// Gradient quantization thresholds.
    pub t1: u16,
    pub t2: u16,
    pub t3: u16,
    /// How often context statistics are halved (default 64).
    pub reset: u16,
}

/// `J[RUNindex]`: run-length order for each run index (T.87 A.7.1.1).
pub(crate) const J: [u8; 32] = [
    0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 9, 10, 11, 12, 13,
    14, 15,
];

/// Number of regular-mode contexts.
pub(crate) const CONTEXTS: usize = 365;

/// Everything derived from the frame, scan and preset parameters.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CodingParams {
    pub maxval: i32,
    pub near: i32,
    pub range: i32,
    /// Bits needed for a modulo-reduced error (`qbpp`).
    pub qbpp: u32,
    /// Longest Golomb code (`LIMIT`).
    pub limit: u32,
    pub t1: i32,
    pub t2: i32,
    pub t3: i32,
    pub reset: i32,
}

fn bits_for(n: i32) -> u32 {
    // ceil(log2(n)) for n >= 1.
    32 - (n.max(1) - 1).leading_zeros()
}

const BASIC_T1: i32 = 3;
const BASIC_T2: i32 = 7;
const BASIC_T3: i32 = 21;

/// Default thresholds (T.87 C.2.4.1.1.1).
fn default_thresholds(maxval: i32, near: i32) -> (i32, i32, i32) {
    let clamp = |i: i32, j: i32| if i > maxval || i < j { j } else { i };
    if maxval >= 128 {
        let factor = (maxval.min(4095) + 128) / 256;
        let t1 = clamp(factor * (BASIC_T1 - 2) + 2 + 3 * near, near + 1);
        let t2 = clamp(factor * (BASIC_T2 - 3) + 3 + 5 * near, t1);
        let t3 = clamp(factor * (BASIC_T3 - 4) + 4 + 7 * near, t2);
        (t1, t2, t3)
    } else {
        let factor = 256 / (maxval + 1);
        let t1 = clamp((BASIC_T1 / factor).max(2) + 3 * near, near + 1);
        let t2 = clamp((BASIC_T2 / factor).max(3) + 5 * near, t1);
        let t3 = clamp((BASIC_T3 / factor).max(4) + 7 * near, t2);
        (t1, t2, t3)
    }
}

impl CodingParams {
    /// Derives and validates the parameters for a scan.
    pub fn new(precision: u8, near: u8, preset: &PresetParameters) -> Result<Self, JlsError> {
        let full = (1i32 << precision) - 1;
        let maxval = match preset.maxval {
            0 => full,
            m if m as i32 > full => {
                return Err(JlsError::InvalidParameters("MAXVAL exceeds 2^P - 1"))
            }
            m => m as i32,
        };
        let near = near as i32;
        if near > (maxval / 2).min(255) {
            return Err(JlsError::InvalidScan("NEAR exceeds MAXVAL / 2"));
        }
        let (d1, d2, d3) = default_thresholds(maxval, near);
        let pick = |given: u16, default: i32, low: i32, what| match given as i32 {
            0 => Ok(default),
            t if t < low || t > maxval => Err(JlsError::InvalidParameters(what)),
            t => Ok(t),
        };
        let t1 = pick(preset.t1, d1, near + 1, "T1 outside NEAR+1..=MAXVAL")?;
        let t2 = pick(preset.t2, d2, t1, "T2 outside T1..=MAXVAL")?;
        let t3 = pick(preset.t3, d3, t2, "T3 outside T2..=MAXVAL")?;
        let reset = match preset.reset as i32 {
            0 => 64,
            r if r < 3 || r > maxval.max(255) => {
                return Err(JlsError::InvalidParameters(
                    "RESET outside 3..=max(255, MAXVAL)",
                ))
            }
            r => r,
        };
        let range = (maxval + 2 * near) / (2 * near + 1) + 1;
        let bpp = bits_for(maxval + 1).max(2);
        Ok(CodingParams {
            maxval,
            near,
            range,
            qbpp: bits_for(range),
            limit: 2 * (bpp + bpp.max(8)),
            t1,
            t2,
            t3,
            reset,
        })
    }

    /// Lookup table from a local gradient (`-MAXVAL..=MAXVAL`, offset by
    /// `MAXVAL`) to its quantized value `-4..=4`. Covering the whole range
    /// avoids clamping in the hot loop; only the middle part is ever hot.
    pub fn quantizer(&self) -> Quantizer {
        let (t1, t2, t3, near) = (self.t1, self.t2, self.t3, self.near);
        let q = |d: i32| -> i8 {
            if d <= -t3 {
                -4
            } else if d <= -t2 {
                -3
            } else if d <= -t1 {
                -2
            } else if d < -near {
                -1
            } else if d <= near {
                0
            } else if d < t1 {
                1
            } else if d < t2 {
                2
            } else if d < t3 {
                3
            } else {
                4
            }
        };
        // Beyond every threshold the value is +-4: fill those parts in bulk.
        let maxval = self.maxval;
        let edge = t1.max(t2).max(t3).min(maxval);
        let mut table = Vec::with_capacity(2 * maxval as usize + 1);
        table.resize((maxval - edge) as usize, -4);
        table.extend((-edge..=edge).map(q));
        table.resize(2 * maxval as usize + 1, 4);
        Quantizer { table, maxval }
    }

    /// Initial value of the `A` statistic.
    pub fn initial_a(&self) -> u32 {
        ((self.range + 32) / 64).max(2) as u32
    }

    /// Prediction error quantized for near-lossless coding and reduced
    /// modulo `RANGE` (T.87 A.4.4 and A.4.5).
    #[inline(always)]
    pub fn reduce_error(&self, e: i32) -> i32 {
        let near = self.near;
        let mut e = if near == 0 {
            e
        } else if e > 0 {
            (e + near) / (2 * near + 1)
        } else {
            -((near - e) / (2 * near + 1))
        };
        if e < 0 {
            e += self.range;
        }
        if e >= (self.range + 1) / 2 {
            e -= self.range;
        }
        e
    }

    /// Reconstructed sample from a prediction and a (sign-corrected) error
    /// (T.87 A.4.5, code segment A.8).
    #[inline(always)]
    pub fn reconstruct(&self, predicted: i32, error: i32) -> i32 {
        let step = 2 * self.near + 1;
        let mut rx = predicted + error * step;
        if rx < -self.near {
            rx += self.range * step;
        } else if rx > self.maxval + self.near {
            rx -= self.range * step;
        }
        rx.clamp(0, self.maxval)
    }
}

/// Gradient quantization table.
pub(crate) struct Quantizer {
    table: Vec<i8>,
    maxval: i32,
}

impl Quantizer {
    /// Quantized gradient. Gradients of valid samples lie in
    /// `-MAXVAL..=MAXVAL`; anything else (impossible, as reconstruction
    /// clamps) maps to 0 rather than panicking.
    #[inline(always)]
    pub fn q(&self, d: i32) -> i32 {
        self.table
            .get((d + self.maxval) as usize)
            .copied()
            .unwrap_or(0) as i32
    }

    /// Signed context number `81*q1 + 9*q2 + q3` for three gradients.
    #[inline(always)]
    pub fn context(&self, d1: i32, d2: i32, d3: i32) -> i32 {
        (self.q(d1) * 9 + self.q(d2)) * 9 + self.q(d3)
    }
}

/// Median edge detector (T.87 A.4.1): `min(Ra, Rb)` if `Rc >= max(Ra, Rb)`,
/// `max(Ra, Rb)` if `Rc <= min(Ra, Rb)`, else `Ra + Rb - Rc`. That is
/// exactly `Ra + Rb - Rc` clamped to `[min, max]`, which compiles to
/// selects instead of branches that mispredict on noisy images.
#[inline(always)]
pub(crate) fn med(ra: i32, rb: i32, rc: i32) -> i32 {
    (ra + rb - rc).max(ra.min(rb)).min(ra.max(rb))
}

/// Statistics of one regular-mode context (T.87 A.2.1), 16 bytes.
#[derive(Clone, Copy)]
pub(crate) struct Context {
    /// Sum of absolute errors. Unsigned: with RESET up to 65535 and
    /// errors up to 2^15 the sum can exceed `i32::MAX`.
    pub a: u32,
    /// Bias accumulator; always in `-n+1..=0` between samples.
    pub b: i32,
    pub n: i32,
    /// Bias correction, `-128..=127`.
    pub c: i16,
    /// Golomb parameter for the current `A` and `N`, kept up to date by
    /// [`update`](Self::update): computing it there, rather than when the
    /// context is next used, takes it off the decoder's critical path.
    pub k: u16,
}

impl Context {
    pub fn new(a: u32) -> Self {
        Context {
            a,
            b: 0,
            n: 1,
            c: 0,
            k: golomb_k(1, a) as u16,
        }
    }

    /// Golomb parameter: the smallest `k` with `N << k >= A`.
    #[inline(always)]
    pub fn k(&self) -> u32 {
        self.k as u32
    }

    /// Error-mapping inversion for `k == 0` in lossless mode (A.5.2).
    #[inline(always)]
    pub fn invert_map(&self) -> bool {
        2 * self.b <= -self.n
    }

    /// Updates the statistics after coding `error` (A.6). Written with
    /// selects rather than branches: the bias updates are data-dependent
    /// and would mispredict often.
    #[inline(always)]
    pub fn update(&mut self, error: i32, near: i32, reset: i32) {
        let mut a = self.a + error.unsigned_abs();
        let mut b = self.b + error * (2 * near + 1);
        let mut n = self.n;
        if n == reset {
            a >>= 1;
            b >>= 1;
            n >>= 1;
        }
        n += 1;
        self.a = a;
        self.n = n;
        let negative = b + n <= 0;
        let positive = b > 0;
        let b_negative = (b + n).max(1 - n);
        let b_positive = (b - n).min(0);
        self.b = if negative {
            b_negative
        } else if positive {
            b_positive
        } else {
            b
        };
        self.c += (positive & (self.c < 127)) as i16 - (negative & (self.c > -128)) as i16;
        self.k = golomb_k(n as u32, a) as u16;
    }
}

/// The smallest `k` with `n << k >= a` (`n >= 1`), from bit lengths
/// instead of a loop.
#[inline(always)]
pub(crate) fn golomb_k(n: u32, a: u32) -> u32 {
    // `n << d` has the same bit length as `a` (or d = 0 when `a` is
    // shorter); one more shift is needed if it is still below `a`. No
    // branches: whether k is 0 depends on the data and mispredicts.
    let d = n.leading_zeros().saturating_sub(a.leading_zeros());
    d + ((((n as u64) << d) < a as u64) as u32)
}

/// Statistics of one run-interruption context (T.87 A.7.2).
#[derive(Clone, Copy)]
pub(crate) struct RunContext {
    pub a: u32,
    pub n: i32,
    pub nn: i32,
}

impl RunContext {
    pub fn new(a: u32) -> Self {
        RunContext { a, n: 1, nn: 0 }
    }

    #[inline(always)]
    pub fn k(&self, ritype: i32) -> u32 {
        let temp = self.a + ((self.n >> 1) * ritype) as u32;
        golomb_k(self.n as u32, temp)
    }

    #[inline(always)]
    pub fn update(&mut self, error: i32, mapped: u32, ritype: i32, reset: i32) {
        if error < 0 {
            self.nn += 1;
        }
        self.a += (mapped + 1 - ritype as u32) >> 1;
        if self.n == reset {
            self.a >>= 1;
            self.n >>= 1;
            self.nn >>= 1;
        }
        self.n += 1;
    }
}

/// The full adaptive state of a scan; reset at the start of each scan and
/// after each restart marker.
pub(crate) struct Model {
    pub regular: [Context; CONTEXTS],
    pub run: [RunContext; 2],
}

impl Model {
    pub fn new(p: &CodingParams) -> Self {
        let a = p.initial_a();
        Model {
            regular: [Context::new(a); CONTEXTS],
            run: [RunContext::new(a); 2],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_parameters_match_the_standard() {
        // T.87 Table C.3: 8-bit lossless defaults are 3, 7, 21, RESET 64.
        let p = CodingParams::new(8, 0, &PresetParameters::default()).unwrap();
        assert_eq!((p.t1, p.t2, p.t3, p.reset), (3, 7, 21, 64));
        assert_eq!((p.range, p.qbpp, p.limit), (256, 8, 32));
        // 16-bit: FACTOR = (4095 + 128) / 256 = 16.
        let p = CodingParams::new(16, 0, &PresetParameters::default()).unwrap();
        assert_eq!((p.t1, p.t2, p.t3), (18, 67, 276));
        assert_eq!((p.range, p.qbpp, p.limit), (65536, 16, 64));
        // Near-lossless: RANGE shrinks, thresholds grow.
        let p = CodingParams::new(8, 3, &PresetParameters::default()).unwrap();
        assert_eq!((p.t1, p.t2, p.t3), (12, 22, 42));
        assert_eq!((p.range, p.qbpp), (38, 6));
    }

    #[test]
    fn rejects_bad_presets() {
        let bad = |pp: PresetParameters| CodingParams::new(8, 2, &pp).is_err();
        assert!(bad(PresetParameters {
            maxval: 256,
            ..Default::default()
        }));
        assert!(bad(PresetParameters {
            t1: 2,
            ..Default::default()
        })); // < NEAR+1
        assert!(bad(PresetParameters {
            t1: 9,
            t2: 8,
            ..Default::default()
        }));
        assert!(bad(PresetParameters {
            reset: 2,
            ..Default::default()
        }));
        assert!(bad(PresetParameters {
            reset: 256,
            ..Default::default()
        }));
        assert!(CodingParams::new(8, 128, &PresetParameters::default()).is_err());
    }

    #[test]
    fn golomb_k_matches_the_definition() {
        for n in 1..300u32 {
            for a in (0..5000u32).chain([u32::MAX - 1, u32::MAX]) {
                let mut k = 0;
                while ((n as u64) << k) < a as u64 {
                    k += 1;
                }
                assert_eq!(golomb_k(n, a), k, "n={n} a={a}");
            }
        }
    }

    #[test]
    fn context_update_matches_the_standard() {
        // Code segments A.12 and A.13, written with branches.
        let mut rng = 12345u32;
        for _ in 0..100_000 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = 1 + (rng >> 8) as i32 % 64;
            let b = -((rng >> 4) as i32 % n);
            let c = ((rng >> 16) as i32 % 256 - 128) as i16;
            let e = (rng >> 20) as i32 % 512 - 256;
            let near = (rng & 3) as i32;
            let mut ctx = Context {
                a: 100,
                b,
                c,
                n,
                k: 0,
            };
            ctx.update(e, near, 64);
            let (mut a2, mut b2, mut c2, mut n2) =
                (100 + e.unsigned_abs(), b + e * (2 * near + 1), c, n);
            if n2 == 64 {
                a2 >>= 1;
                b2 >>= 1;
                n2 >>= 1;
            }
            n2 += 1;
            if b2 <= -n2 {
                b2 += n2;
                if c2 > -128 {
                    c2 -= 1;
                }
                if b2 <= -n2 {
                    b2 = -n2 + 1;
                }
            } else if b2 > 0 {
                b2 -= n2;
                if c2 < 127 {
                    c2 += 1;
                }
                if b2 > 0 {
                    b2 = 0;
                }
            }
            assert_eq!((ctx.a, ctx.b, ctx.c, ctx.n), (a2, b2, c2, n2));
            assert_eq!(ctx.k(), golomb_k(n2 as u32, a2));
        }
    }

    #[test]
    fn quantizer_table_matches_thresholds() {
        for (precision, near, preset) in [
            (8, 0, PresetParameters::default()),
            (12, 3, PresetParameters::default()),
            (4, 1, PresetParameters::default()),
            (
                8,
                0,
                PresetParameters {
                    t1: 9,
                    t2: 9,
                    t3: 9,
                    ..Default::default()
                },
            ),
            (
                16,
                0,
                PresetParameters {
                    t1: 100,
                    ..Default::default()
                },
            ), // T2 < T1
        ] {
            let p = CodingParams::new(precision, near, &preset).unwrap();
            let q = p.quantizer();
            for d in -p.maxval..=p.maxval {
                let expected = if d <= -p.t3 {
                    -4
                } else if d <= -p.t2 {
                    -3
                } else if d <= -p.t1 {
                    -2
                } else if d < -p.near {
                    -1
                } else if d <= p.near {
                    0
                } else if d < p.t1 {
                    1
                } else if d < p.t2 {
                    2
                } else if d < p.t3 {
                    3
                } else {
                    4
                };
                assert_eq!(q.q(d), expected, "d={d} {p:?}");
            }
        }
    }

    #[test]
    fn med_predictor() {
        assert_eq!(med(10, 20, 25), 10);
        assert_eq!(med(10, 20, 5), 20);
        assert_eq!(med(10, 20, 15), 15);
        // Against the definition, over every ordering.
        for ra in 0..12 {
            for rb in 0..12 {
                for rc in 0..12 {
                    let expected = if rc >= ra.max(rb) {
                        ra.min(rb)
                    } else if rc <= ra.min(rb) {
                        ra.max(rb)
                    } else {
                        ra + rb - rc
                    };
                    assert_eq!(med(ra, rb, rc), expected);
                }
            }
        }
    }
}
