//! Hostile-input tests for the JPEG 2000 / HTJ2K decoder: truncation,
//! random mutations, malformed and forged marker segments, resource limits,
//! DICOM header mismatches and random entropy-coded data.
//!
//! Whatever the input, decoding must return `Ok` or `Err`: never panic
//! (these tests run in debug builds, so arithmetic overflow panics too),
//! never hang and never allocate more than the limits allow. The fixtures
//! in `tests/data` are described in `tests/data/README.md`.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};
use dcmcodec_j2k::{
    decode_frame, decode_frame_into, read_header, DecodeOptions, J2kError, J2kLimits, Progression,
};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

struct XorShift(u64);
impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

fn info(rows: u16, columns: u16, spp: u16, bits: u16) -> FrameInfo {
    FrameInfo {
        rows,
        columns,
        samples_per_pixel: spp,
        bits_allocated: bits,
    }
}

fn options(strict: bool) -> DecodeOptions {
    DecodeOptions {
        strict,
        ..Default::default()
    }
}

const STRICT: [bool; 2] = [false, true];

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

struct Fixture {
    name: &'static str,
    data: &'static [u8],
    info: FrameInfo,
    /// HT (Part 15) code-blocks.
    ht: bool,
    /// SHA-256 of the expected decoded frame (the source image for lossless
    /// fixtures, `opj_decompress` output for lossy ones), if checked.
    sha256: Option<&'static str>,
}

const GRAY_53: &[u8] = include_bytes!("data/gray_53.j2k");
const GRAY_97: &[u8] = include_bytes!("data/gray_97.j2k");
const GRAY_M63: &[u8] = include_bytes!("data/gray_m63.j2k");
const GRAY64_TILES: &[u8] = include_bytes!("data/gray64_sop_eph_layers_tiles.j2k");
const RGB_RCT: &[u8] = include_bytes!("data/rgb_rct.j2k");
const RGB_ICT: &[u8] = include_bytes!("data/rgb_ict.j2k");
const S12: &[u8] = include_bytes!("data/s12_signed.j2k");
const HT_REV: &[u8] = include_bytes!("data/ht_rev.j2c");
const HT_LOSSY: &[u8] = include_bytes!("data/ht_lossy.j2c");
const HT_RGB: &[u8] = include_bytes!("data/ht_rgb_rev.j2c");

fn fixtures() -> Vec<Fixture> {
    let gray = info(24, 32, 1, 8);
    let rgb = info(24, 32, 3, 8);
    vec![
        Fixture {
            name: "gray_53",
            data: GRAY_53,
            info: gray,
            ht: false,
            sha256: Some("652ffd89d058f594cfea9f46ffd2cf90115c32e43a24cd8b99c29a837b6983e6"),
        },
        Fixture {
            name: "gray_97",
            data: GRAY_97,
            info: gray,
            ht: false,
            sha256: None,
        },
        Fixture {
            name: "gray_m63",
            data: GRAY_M63,
            info: gray,
            ht: false,
            sha256: Some("652ffd89d058f594cfea9f46ffd2cf90115c32e43a24cd8b99c29a837b6983e6"),
        },
        Fixture {
            name: "gray64_sop_eph_layers_tiles",
            data: GRAY64_TILES,
            info: info(48, 64, 1, 8),
            ht: false,
            sha256: Some("4169c342371f1783beeeeb5259b90a87fa2213efc742f9b7028f6c8011ad9b34"),
        },
        Fixture {
            name: "rgb_rct",
            data: RGB_RCT,
            info: rgb,
            ht: false,
            sha256: Some("4b563508d0557d0e2d50451c35a8dcae9c4c3194d3bdd3e4680b89413a838330"),
        },
        Fixture {
            name: "rgb_ict",
            data: RGB_ICT,
            info: rgb,
            ht: false,
            sha256: None,
        },
        Fixture {
            name: "s12_signed",
            data: S12,
            info: info(24, 32, 1, 16),
            ht: false,
            sha256: Some("8b5fcfebd3f408323c27e16c02d2975c15086438d70e749bfc390eaa1057186a"),
        },
        Fixture {
            name: "ht_rev",
            data: HT_REV,
            info: info(24, 32, 1, 16),
            ht: true,
            sha256: Some("10a886bdb1752dd09bbd3959fdf787345ed26b91c7402e5485dffbd79363b8c1"),
        },
        Fixture {
            name: "ht_lossy",
            data: HT_LOSSY,
            info: gray,
            ht: true,
            sha256: None,
        },
        Fixture {
            name: "ht_rgb_rev",
            data: HT_RGB,
            info: rgb,
            ht: true,
            sha256: Some("4b563508d0557d0e2d50451c35a8dcae9c4c3194d3bdd3e4680b89413a838330"),
        },
    ]
}

fn fixture(name: &str) -> Fixture {
    fixtures().into_iter().find(|f| f.name == name).unwrap()
}

/// Decodes `data` with `opts`; if the decoder panics, prints the input so
/// the failure can be reproduced, then re-raises the panic.
fn guarded<T>(what: &str, data: &[u8], f: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(e) => {
            eprintln!(
                "decoder panicked ({what}) on {} bytes: {}",
                data.len(),
                hex(data)
            );
            resume_unwind(e)
        }
    }
}

/// Runs `read_header` and `decode_frame` in lenient and strict mode.
/// Returns `[lenient, strict]`.
fn decode_modes(what: &str, data: &[u8], info: &FrameInfo) -> [Result<Vec<u8>, J2kError>; 2] {
    guarded(what, data, || {
        let _ = read_header(data);
        STRICT.map(|s| decode_frame(data, info, &options(s)))
    })
}

fn decode_opts(data: &[u8], info: &FrameInfo, opts: &DecodeOptions) -> Result<Vec<u8>, J2kError> {
    guarded("decode", data, || decode_frame(data, info, opts))
}

fn decode_lenient(data: &[u8], info: &FrameInfo) -> Result<Vec<u8>, J2kError> {
    decode_opts(data, info, &options(false))
}

fn decode_strict(data: &[u8], info: &FrameInfo) -> Result<Vec<u8>, J2kError> {
    decode_opts(data, info, &options(true))
}

/// Both modes must give `Err`.
#[track_caller]
fn assert_err_both(data: &[u8], info: &FrameInfo) -> [J2kError; 2] {
    let [l, s] = decode_modes("assert_err_both", data, info);
    match (l, s) {
        (Err(l), Err(s)) => [l, s],
        (l, s) => panic!(
            "expected errors, got lenient {:?} / strict {:?}",
            l.map(|v| v.len()),
            s.map(|v| v.len())
        ),
    }
}

/// Both modes must fail with `expected`.
#[track_caller]
fn assert_both(data: &[u8], info: &FrameInfo, expected: J2kError) {
    let [l, s] = assert_err_both(data, info);
    assert_eq!(l, expected, "lenient");
    assert_eq!(s, expected, "strict");
}

/// Both modes must fail with an `InvalidSegment` error.
#[track_caller]
fn assert_invalid_segment(data: &[u8], info: &FrameInfo) {
    for e in assert_err_both(data, info) {
        assert!(matches!(e, J2kError::InvalidSegment(_)), "{e:?}");
    }
}

// --- Codestream inspection and patching ---------------------------------

const SOC: u16 = 0xFF4F;
const SIZ: u16 = 0xFF51;
const COD: u16 = 0xFF52;
const COC: u16 = 0xFF53;
const QCD: u16 = 0xFF5C;
const QCC: u16 = 0xFF5D;
const RGN: u16 = 0xFF5E;
const POC: u16 = 0xFF5F;
const PPM: u16 = 0xFF60;
const PPT: u16 = 0xFF61;
const COM: u16 = 0xFF64;
const SOT: u16 = 0xFF90;
const SOD: u16 = 0xFF93;
const EOC: u16 = 0xFFD9;

fn be16(d: &[u8], p: usize) -> u16 {
    u16::from_be_bytes([d[p], d[p + 1]])
}

fn be32(d: &[u8], p: usize) -> u32 {
    u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]])
}

/// A complete marker segment: marker, length, body.
fn seg(marker: u16, body: &[u8]) -> Vec<u8> {
    let mut v = marker.to_be_bytes().to_vec();
    v.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    v.extend_from_slice(body);
    v
}

/// Main-header marker segments of a (valid) codestream after SOC:
/// `(position, marker, total length including the marker)`, up to the
/// first SOT.
fn main_segments(cs: &[u8]) -> Vec<(usize, u16, usize)> {
    let mut out = Vec::new();
    let mut p = 2;
    loop {
        let m = be16(cs, p);
        if m == SOT || m == EOC {
            return out;
        }
        let len = be16(cs, p + 2) as usize;
        out.push((p, m, len + 2));
        p += 2 + len;
    }
}

/// Position of the first SOT.
fn first_sot(cs: &[u8]) -> usize {
    let segs = main_segments(cs);
    let &(p, _, n) = segs.last().unwrap();
    p + n
}

/// Tile-parts of a (valid) codestream: `(SOT position, SOD position, end)`
/// where the packet data is `[SOD + 2, end)`.
fn tile_parts(cs: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    let mut p = first_sot(cs);
    while be16(cs, p) == SOT {
        let psot = be32(cs, p + 6) as usize;
        let mut q = p + 12;
        while be16(cs, q) != SOD {
            q += 2 + be16(cs, q + 2) as usize;
        }
        let end = if psot == 0 { cs.len() - 2 } else { p + psot };
        out.push((p, q, end));
        p = end;
    }
    out
}

/// Body of the first main-header segment `marker`.
fn body_of(cs: &[u8], marker: u16) -> Vec<u8> {
    let &(p, _, n) = main_segments(cs)
        .iter()
        .find(|s| s.1 == marker)
        .expect("segment present");
    cs[p + 4..p + n].to_vec()
}

/// Replaces the first main-header segment `marker` with `new` (raw bytes,
/// possibly empty to delete it).
fn replace_segment(cs: &[u8], marker: u16, new: &[u8]) -> Vec<u8> {
    let &(p, _, n) = main_segments(cs)
        .iter()
        .find(|s| s.1 == marker)
        .expect("segment present");
    let mut v = cs[..p].to_vec();
    v.extend_from_slice(new);
    v.extend_from_slice(&cs[p + n..]);
    v
}

/// Rewrites the body of the first main-header segment `marker`.
fn patch_body(cs: &[u8], marker: u16, f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut body = body_of(cs, marker);
    f(&mut body);
    replace_segment(cs, marker, &seg(marker, &body))
}

/// Inserts raw bytes at the end of the main header (before the first SOT).
fn insert_main(cs: &[u8], bytes: &[u8]) -> Vec<u8> {
    let p = first_sot(cs);
    let mut v = cs[..p].to_vec();
    v.extend_from_slice(bytes);
    v.extend_from_slice(&cs[p..]);
    v
}

/// Inserts raw bytes right after the first SOT segment (in the first
/// tile-part header), fixing Psot.
fn insert_tile_header(cs: &[u8], bytes: &[u8]) -> Vec<u8> {
    let p = first_sot(cs);
    let mut v = cs[..p + 12].to_vec();
    v.extend_from_slice(bytes);
    v.extend_from_slice(&cs[p + 12..]);
    let psot = be32(&v, p + 6);
    if psot != 0 {
        let psot = psot + bytes.len() as u32;
        v[p + 6..p + 10].copy_from_slice(&psot.to_be_bytes());
    }
    v
}

// --- Synthetic codestreams -------------------------------------------------

#[derive(Clone)]
struct Siz {
    rsiz: u16,
    x1: u32,
    y1: u32,
    x0: u32,
    y0: u32,
    tw: u32,
    th: u32,
    tx0: u32,
    ty0: u32,
    /// `(Ssiz, XRsiz, YRsiz)` per component.
    comps: Vec<(u8, u8, u8)>,
}

impl Siz {
    /// Unsigned 8-bit grayscale, one tile.
    fn gray(w: u32, h: u32) -> Siz {
        Siz {
            rsiz: 0,
            x1: w,
            y1: h,
            x0: 0,
            y0: 0,
            tw: w,
            th: h,
            tx0: 0,
            ty0: 0,
            comps: vec![(7, 1, 1)],
        }
    }
    fn body(&self) -> Vec<u8> {
        let mut v = self.rsiz.to_be_bytes().to_vec();
        for x in [
            self.x1, self.y1, self.x0, self.y0, self.tw, self.th, self.tx0, self.ty0,
        ] {
            v.extend_from_slice(&x.to_be_bytes());
        }
        v.extend_from_slice(&(self.comps.len() as u16).to_be_bytes());
        for &(s, dx, dy) in &self.comps {
            v.extend_from_slice(&[s, dx, dy]);
        }
        v
    }
    fn tiles(&self) -> u32 {
        (self.x1 - self.tx0).div_ceil(self.tw) * (self.y1 - self.ty0).div_ceil(self.th)
    }
}

#[derive(Clone)]
struct Cod {
    scod: u8,
    progression: u8,
    layers: u16,
    mct: u8,
    levels: u8,
    /// Code-block size exponents minus 2, as coded.
    xcb: u8,
    ycb: u8,
    style: u8,
    transform: u8,
    /// Precinct sizes (written only if `scod & 1`).
    precincts: Vec<u8>,
}

impl Cod {
    /// Reversible 5/3, LRCP, one layer, 64x64 code-blocks.
    fn new(levels: u8) -> Cod {
        Cod {
            scod: 0,
            progression: 0,
            layers: 1,
            mct: 0,
            levels,
            xcb: 4,
            ycb: 4,
            style: 0,
            transform: 1,
            precincts: Vec::new(),
        }
    }
    fn body(&self) -> Vec<u8> {
        let mut v = vec![self.scod, self.progression];
        v.extend_from_slice(&self.layers.to_be_bytes());
        v.extend_from_slice(&[
            self.mct,
            self.levels,
            self.xcb,
            self.ycb,
            self.style,
            self.transform,
        ]);
        if self.scod & 1 != 0 {
            v.extend_from_slice(&self.precincts);
        }
        v
    }
}

/// QCD body for reversible coding: guard bits 1, exponent 9 for each of
/// the `3 * levels + 1` sub-bands.
fn qcd_reversible(levels: u8) -> Vec<u8> {
    let mut v = vec![1 << 5];
    v.extend(vec![9 << 3; 3 * levels as usize + 1]);
    v
}

/// QCD body for scalar derived quantisation.
fn qcd_derived() -> Vec<u8> {
    vec![(2 << 5) | 1, 0x50, 0x00]
}

#[derive(Clone)]
struct Stream {
    siz: Siz,
    cod: Cod,
    qcd: Vec<u8>,
    /// Extra main-header segments (raw bytes), after QCD.
    extra: Vec<u8>,
    /// Packet data of each tile (one tile-part per tile, in tile order);
    /// `None` = the number of empty packets the tile needs.
    data: Option<Vec<u8>>,
    /// Emit tile-parts at all.
    tiles: bool,
    eoc: bool,
}

impl Stream {
    fn new(siz: Siz, cod: Cod) -> Stream {
        let qcd = qcd_reversible(cod.levels);
        Stream {
            siz,
            cod,
            qcd,
            extra: Vec::new(),
            data: None,
            tiles: true,
            eoc: true,
        }
    }
    fn gray(w: u32, h: u32, levels: u8) -> Stream {
        Stream::new(Siz::gray(w, h), Cod::new(levels))
    }
    /// Main header only.
    fn main_header(&self) -> Vec<u8> {
        let mut v = SOC.to_be_bytes().to_vec();
        v.extend(seg(SIZ, &self.siz.body()));
        v.extend(seg(COD, &self.cod.body()));
        v.extend(seg(QCD, &self.qcd));
        v.extend_from_slice(&self.extra);
        v
    }
    fn build(&self) -> Vec<u8> {
        let mut v = self.main_header();
        if self.tiles {
            for t in 0..self.siz.tiles() {
                // Empty packets (a single 0 bit, one byte each) when the
                // default (maximal) precincts give one precinct per
                // resolution.
                let empty = vec![
                    0u8;
                    self.cod.layers as usize
                        * (self.cod.levels as usize + 1)
                        * self.siz.comps.len()
                ];
                let data = self.data.as_deref().unwrap_or(&empty);
                v.extend(sot(t as u16, 14 + data.len() as u32, 0, 1));
                v.extend_from_slice(&SOD.to_be_bytes());
                v.extend_from_slice(data);
            }
        }
        if self.eoc {
            v.extend_from_slice(&EOC.to_be_bytes());
        }
        v
    }
}

/// An SOT marker segment.
fn sot(isot: u16, psot: u32, tpsot: u8, tnsot: u8) -> Vec<u8> {
    let mut body = isot.to_be_bytes().to_vec();
    body.extend_from_slice(&psot.to_be_bytes());
    body.extend_from_slice(&[tpsot, tnsot]);
    seg(SOT, &body)
}

// ---------------------------------------------------------------------------
// Clean streams
// ---------------------------------------------------------------------------

#[test]
fn fixtures_decode_cleanly_in_both_modes() {
    for f in fixtures() {
        let lenient = decode_lenient(f.data, &f.info).unwrap_or_else(|e| panic!("{}: {e}", f.name));
        let strict = decode_strict(f.data, &f.info).unwrap_or_else(|e| panic!("{}: {e}", f.name));
        assert_eq!(lenient, strict, "{}", f.name);
        if let Some(h) = f.sha256 {
            assert_eq!(sha256_hex(&lenient), h, "{}", f.name);
        }
        let h = read_header(f.data).unwrap();
        assert_eq!(h.columns, f.info.columns as u32, "{}", f.name);
        assert_eq!(h.rows, f.info.rows as u32, "{}", f.name);
        assert_eq!(h.components, f.info.samples_per_pixel, "{}", f.name);
        assert_eq!(h.high_throughput, f.ht, "{}", f.name);

        let mut out = vec![0xA5u8; lenient.len()];
        decode_frame_into(f.data, &f.info, &options(true), &mut out).unwrap();
        assert_eq!(out, lenient, "{}", f.name);
    }
}

#[test]
fn fixture_headers_describe_the_coding_options() {
    let h = read_header(GRAY64_TILES).unwrap();
    assert_eq!((h.tiles, h.layers), (4, 2));
    assert!(h.reversible);
    let h = read_header(GRAY_97).unwrap();
    assert!(!h.reversible);
    let h = read_header(RGB_RCT).unwrap();
    assert!(h.mct && h.reversible);
    let h = read_header(S12).unwrap();
    assert_eq!((h.precision, h.signed), (12, true));
    let h = read_header(HT_REV).unwrap();
    assert_eq!(h.progression, Progression::Rpcl);
    assert_eq!(h.precision, 12);
}

#[test]
fn synthetic_stream_of_empty_packets_decodes_to_mid_grey() {
    let s = Stream::gray(16, 8, 2);
    let cs = s.build();
    let info = info(8, 16, 1, 8);
    let [l, st] = decode_modes("synthetic", &cs, &info);
    assert_eq!(l.unwrap(), vec![128; 128]);
    assert_eq!(st.unwrap(), vec![128; 128]);
}

// ---------------------------------------------------------------------------
// 1. Truncation
// ---------------------------------------------------------------------------

/// Every proper prefix: lenient may succeed, strict must fail (no EOC),
/// nothing may panic.
fn truncate_everywhere(f: &Fixture) {
    let main_end = first_sot(f.data);
    for n in 0..f.data.len() {
        let prefix = &f.data[..n];
        let what = format!("{} truncated to {n}", f.name);
        let [l, s] = decode_modes(&what, prefix, &f.info);
        assert!(s.is_err(), "{what}: strict decode succeeded");
        if n < main_end {
            assert!(l.is_err(), "{what}: lenient decode without a main header");
        }
        let mut out = vec![0u8; f.data.len().max(1)];
        let _ = guarded(&what, prefix, || {
            decode_frame_into(prefix, &f.info, &options(false), &mut out)
        });
    }
}

#[test]
fn truncation_classic_lossless() {
    truncate_everywhere(&fixture("gray_53"));
}

#[test]
fn truncation_classic_lossy_and_colour() {
    truncate_everywhere(&fixture("gray_97"));
    truncate_everywhere(&fixture("rgb_ict"));
}

#[test]
fn truncation_classic_all_code_block_styles() {
    truncate_everywhere(&fixture("gray_m63"));
}

#[test]
fn truncation_tiles_layers_sop_eph() {
    truncate_everywhere(&fixture("gray64_sop_eph_layers_tiles"));
}

#[test]
fn truncation_signed_12_bit() {
    truncate_everywhere(&fixture("s12_signed"));
}

#[test]
fn truncation_ht() {
    truncate_everywhere(&fixture("ht_rev"));
    truncate_everywhere(&fixture("ht_lossy"));
}

#[test]
fn truncation_inside_the_main_header_is_an_error() {
    for f in fixtures() {
        for n in 0..first_sot(f.data) {
            assert_err_both(&f.data[..n], &f.info);
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Random mutations
// ---------------------------------------------------------------------------

/// Applies 1-4 random edits: bit flips, byte overwrites (random, 0x00,
/// 0xFF, marker-like pairs), insertions, deletions and chunk duplication.
/// Half the edits land in the headers (before the first SOD), where a
/// single change most often reaches unusual code paths.
fn mutate(rng: &mut XorShift, src: &[u8], header_end: usize) -> Vec<u8> {
    let mut v = src.to_vec();
    let edits = 1 + rng.below(4);
    for _ in 0..edits {
        if v.is_empty() {
            v.push(rng.byte());
            continue;
        }
        let len = v.len() as u64;
        let p = if rng.below(2) == 0 {
            rng.below(header_end.min(v.len()).max(1) as u64) as usize
        } else {
            rng.below(len) as usize
        };
        match rng.below(9) {
            0 | 1 => v[p] ^= 1 << rng.below(8),
            2 => v[p] = rng.byte(),
            3 => v[p] = if rng.below(2) == 0 { 0x00 } else { 0xFF },
            4 => {
                // Marker-like pair.
                v[p] = 0xFF;
                if p + 1 < v.len() {
                    v[p + 1] =
                        [0x90, 0x91, 0x92, 0x93, 0xD9, 0x52, 0x5C, 0x5F][rng.below(8) as usize];
                }
            }
            5 => v.insert(p, rng.byte()),
            6 => {
                v.remove(p);
            }
            7 => {
                // Small value bumps on 16-bit fields.
                if p + 1 < v.len() {
                    let x = be16(&v, p)
                        .wrapping_add(rng.below(5) as u16)
                        .wrapping_sub(2);
                    v[p..p + 2].copy_from_slice(&x.to_be_bytes());
                }
            }
            _ => {
                let n = (rng.below(16) as usize + 1).min(v.len() - p);
                let chunk = v[p..p + n].to_vec();
                let q = rng.below(len) as usize;
                v.splice(q..q, chunk);
            }
        }
    }
    v
}

/// Mutation count per fixture.
const MUTATIONS: usize = 2_000;

/// Multiplier for the random test iteration counts, from the environment
/// variable `J2K_ROBUSTNESS_SCALE` (default 1), for longer fuzzing runs.
fn scale() -> usize {
    std::env::var("J2K_ROBUSTNESS_SCALE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
}

/// Seed offset from `J2K_ROBUSTNESS_SEED` (default 0), to explore new inputs.
fn seed_offset() -> u64 {
    std::env::var("J2K_ROBUSTNESS_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn mutate_fixture(name: &str, seed: u64) {
    mutate_fixture_n(name, seed, MUTATIONS);
}

fn mutate_fixture_n(name: &str, seed: u64, count: usize) {
    let f = fixture(name);
    let header_end = tile_parts(f.data)[0].1 + 2;
    let seed = seed ^ seed_offset();
    let mut rng = XorShift(seed);
    let mut ok = 0;
    for i in 0..count * scale() {
        let m = mutate(&mut rng, f.data, header_end);
        let what = format!("{name} mutation {i} (seed {seed})");
        let [l, s] = decode_modes(&what, &m, &f.info);
        ok += l.is_ok() as usize;
        if let Ok(s) = s {
            // A stream strict mode accepts is accepted by lenient mode too,
            // with the same result.
            assert_eq!(l.as_ref().ok(), Some(&s), "{what}");
        }
    }
    // Sanity: some mutations land in the entropy-coded data and still decode.
    assert!(ok > 0, "{name}: no mutation decoded");
}

#[test]
fn random_mutations_classic_lossless() {
    mutate_fixture("gray_53", 0x1234_5678_9ABC_DEF1);
}

#[test]
fn random_mutations_classic_lossy() {
    mutate_fixture("gray_97", 0x0F0F_1E1E_2D2D_3C3C);
}

#[test]
fn random_mutations_classic_colour_ict() {
    mutate_fixture("rgb_ict", 0x5555_AAAA_1234_9876);
}

#[test]
fn random_mutations_classic_all_code_block_styles() {
    mutate_fixture("gray_m63", 0xDEAD_BEEF_0BAD_F00D);
}

#[test]
fn random_mutations_ht_lossy() {
    mutate_fixture("ht_lossy", 0xC0FF_EE00_1111_2222);
}

#[test]
fn random_mutations_ht_lossless() {
    mutate_fixture("ht_rev", 0x7777_3333_9999_1111);
}

#[test]
fn random_mutations_larger_fixtures() {
    // Tiles, layers, SOP/EPH; RCT; signed samples; HT colour.
    mutate_fixture_n("gray64_sop_eph_layers_tiles", 0x0123_4567_89AB_CDEF, 500);
    mutate_fixture_n("rgb_rct", 0x1111_2222_3333_4444, 500);
    mutate_fixture_n("s12_signed", 0x2468_ACE0_1357_9BDF, 500);
    mutate_fixture_n("ht_rgb_rev", 0x0BAD_CAFE_F00D_D00D, 500);
}

// ---------------------------------------------------------------------------
// 3. Malformed marker segments
// ---------------------------------------------------------------------------

fn gray() -> FrameInfo {
    info(24, 32, 1, 8)
}

#[test]
fn missing_soc() {
    assert_both(&[], &gray(), J2kError::MissingSoc);
    assert_both(&[0xFF], &gray(), J2kError::MissingSoc);
    assert_both(&GRAY_53[2..], &gray(), J2kError::MissingSoc);
    let mut cs = GRAY_53.to_vec();
    cs[1] = 0x4E;
    assert_both(&cs, &gray(), J2kError::MissingSoc);
    // A JP2 signature box with no codestream box.
    let jp2 = [0, 0, 0, 12, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A];
    assert_both(&jp2, &gray(), J2kError::MissingSoc);
}

#[test]
fn malformed_jp2_wrapper() {
    let sig = [0, 0, 0, 12, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A];
    let wrap = |boxes: &[u8]| {
        let mut v = sig.to_vec();
        v.extend_from_slice(boxes);
        v
    };
    // A proper jp2c box holding the codestream decodes.
    let mut b = ((GRAY_53.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(b"jp2c");
    b.extend_from_slice(GRAY_53);
    assert!(decode_strict(&wrap(&b), &gray()).is_ok());
    // Box length running past the end is clipped; length 0 means "to the end".
    let mut b2 = b.clone();
    b2[..4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(decode_strict(&wrap(&b2), &gray()).is_ok());
    b2[..4].copy_from_slice(&0u32.to_be_bytes());
    assert!(decode_strict(&wrap(&b2), &gray()).is_ok());
    // Box length below the box header.
    b2[..4].copy_from_slice(&3u32.to_be_bytes());
    assert_invalid_segment(&wrap(&b2), &gray());
    // XL box (length 1) with a truncated 64-bit length, and a huge one.
    assert_err_both(&wrap(&[0, 0, 0, 1, b'j', b'p', b'2', b'c', 0, 0]), &gray());
    let mut xl = vec![0, 0, 0, 1, b'j', b'p', b'2', b'c'];
    xl.extend_from_slice(&u64::MAX.to_be_bytes());
    xl.extend_from_slice(GRAY_53);
    let _ = decode_modes("jp2 xl", &wrap(&xl), &gray());
    xl[8..16].copy_from_slice(&2u64.to_be_bytes());
    assert_invalid_segment(&wrap(&xl), &gray());
    // Many tiny boxes, none of them jp2c.
    let mut many = Vec::new();
    for _ in 0..1000 {
        many.extend_from_slice(&[0, 0, 0, 8, b'f', b'r', b'e', b'e']);
    }
    assert_both(&wrap(&many), &gray(), J2kError::MissingSoc);
}

#[test]
fn missing_siz() {
    let s = Stream::gray(32, 24, 3);
    let mut cs = SOC.to_be_bytes().to_vec();
    cs.extend(seg(COD, &s.cod.body()));
    cs.extend(seg(QCD, &s.qcd));
    cs.extend_from_slice(&EOC.to_be_bytes());
    assert_both(
        &cs,
        &gray(),
        J2kError::MissingSegment("SIZ must follow SOC"),
    );
    // SOC alone, and SOC + a partial marker.
    assert_both(&[0xFF, 0x4F], &gray(), J2kError::Truncated);
    assert_both(
        &[0xFF, 0x4F, 0xFF, 0x51, 0x00],
        &gray(),
        J2kError::Truncated,
    );
}

#[test]
fn siz_with_wrong_length() {
    // One byte too many, one too few.
    assert_both(
        &patch_body(GRAY_53, SIZ, |b| b.push(0)),
        &gray(),
        J2kError::InvalidSegment("SIZ length"),
    );
    assert_both(
        &patch_body(GRAY_53, SIZ, |b| {
            b.pop();
        }),
        &gray(),
        J2kError::InvalidSegment("SIZ length"),
    );
    // Too short to hold the fixed fields.
    for keep in [0, 1, 2, 10, 33, 34, 35] {
        let cs = patch_body(GRAY_53, SIZ, |b| b.truncate(keep));
        assert_both(&cs, &gray(), J2kError::Truncated);
    }
    for keep in [36, 37, 38] {
        let cs = patch_body(GRAY_53, SIZ, |b| b.truncate(keep));
        assert_both(&cs, &gray(), J2kError::InvalidSegment("SIZ length"));
    }
    // Lsiz past the end of the data, and Lsiz < 2.
    let mut cs = GRAY_53[..20].to_vec();
    cs[4..6].copy_from_slice(&0x0100u16.to_be_bytes());
    assert_both(&cs, &gray(), J2kError::Truncated);
    let mut cs = GRAY_53.to_vec();
    cs[4..6].copy_from_slice(&1u16.to_be_bytes());
    assert_both(&cs, &gray(), J2kError::Truncated);
    // Lsiz says 3 components but the component count says 1.
    let mut s = Stream::gray(32, 24, 3);
    s.siz.comps = vec![(7, 1, 1); 3];
    let mut cs = s.build();
    cs[40..42].copy_from_slice(&1u16.to_be_bytes());
    assert_both(&cs, &gray(), J2kError::InvalidSegment("SIZ length"));
}

#[test]
fn siz_with_zero_or_too_many_components() {
    let mut s = Stream::gray(32, 24, 3);
    s.siz.comps.clear();
    assert_both(
        &s.build(),
        &gray(),
        J2kError::InvalidSegment("component count"),
    );
    // 16385 components cannot be described by a single 16-bit length; the
    // count check fires first.
    let cs = patch_body(GRAY_53, SIZ, |b| {
        b[34..36].copy_from_slice(&16385u16.to_be_bytes())
    });
    assert_invalid_segment(&cs, &gray());
    // Four components on a DICOM image with three samples per pixel.
    let mut s = Stream::gray(32, 24, 3);
    s.siz.comps = vec![(7, 1, 1); 4];
    let e = decode_lenient(&s.build(), &info(24, 32, 3, 8)).unwrap_err();
    assert!(
        matches!(
            e,
            J2kError::HeaderMismatch {
                field: "components",
                ..
            }
        ),
        "{e:?}"
    );
}

#[test]
fn siz_with_empty_image_or_zero_tile_size() {
    for (x0, y0, x1, y1) in [(0, 0, 0, 24), (0, 0, 32, 0), (32, 0, 32, 24), (5, 0, 4, 24)] {
        let mut s = Stream::gray(32, 24, 3);
        (s.siz.x0, s.siz.y0, s.siz.x1, s.siz.y1) = (x0, y0, x1, y1);
        s.siz.tx0 = 0;
        s.siz.ty0 = 0;
        assert_both(
            &s.main_header(),
            &gray(),
            J2kError::InvalidSegment("empty image area"),
        );
    }
    for (tw, th) in [(0, 24), (32, 0), (0, 0)] {
        let mut s = Stream::gray(32, 24, 3);
        s.siz.tw = tw;
        s.siz.th = th;
        s.tiles = false;
        assert_both(
            &s.build(),
            &gray(),
            J2kError::InvalidSegment("zero tile size"),
        );
    }
}

#[test]
fn siz_with_tile_grid_not_covering_the_origin() {
    let e = J2kError::InvalidSegment("tile grid does not cover the image origin");
    let base = || {
        let mut s = Stream::gray(32, 24, 3);
        s.tiles = false;
        s
    };
    // Tile origin right of / below the image origin.
    let mut s = base();
    s.siz.tx0 = 1;
    assert_both(&s.build(), &gray(), e.clone());
    let mut s = base();
    s.siz.ty0 = 1;
    assert_both(&s.build(), &gray(), e.clone());
    // First tile ends at or before the image origin.
    let mut s = base();
    (s.siz.x0, s.siz.x1, s.siz.tw) = (10, 42, 10);
    assert_both(&s.build(), &gray(), e.clone());
    let mut s = base();
    (s.siz.y0, s.siz.y1, s.siz.th) = (u32::MAX - 24, u32::MAX, 5);
    assert_both(&s.build(), &gray(), e.clone());
    // Extreme values with u32 wrap-around potential.
    let mut s = base();
    (s.siz.tx0, s.siz.tw) = (0, u32::MAX);
    (s.siz.x0, s.siz.x1) = (u32::MAX - 32, u32::MAX);
    let _ = decode_modes("huge tile", &s.build(), &gray());
}

#[test]
fn siz_with_more_than_65535_tiles() {
    // 300 x 300 one-pixel tiles.
    let mut s = Stream::gray(300, 300, 0);
    s.siz.tw = 1;
    s.siz.th = 1;
    s.tiles = false;
    let e = J2kError::InvalidSegment("more than 65535 tiles");
    assert_both(&s.build(), &info(300, 300, 1, 8), e.clone());
    // The largest image with the smallest tiles.
    let mut s = Stream::gray(u32::MAX, u32::MAX, 0);
    s.siz.tw = 1;
    s.siz.th = 1;
    s.tiles = false;
    assert_both(&s.build(), &info(300, 300, 1, 8), e);
    assert!(read_header(&s.build()).is_err());
}

#[test]
fn siz_with_bad_precision_or_subsampling() {
    let e = J2kError::InvalidSegment("component precision or subsampling");
    // Ssiz holds precision - 1, so precision 0 cannot be written; the
    // nearest invalid values are 39 and 128 bits.
    for ssiz in [38u8, 0x7F, 0xA6, 0xFF] {
        let cs = patch_body(GRAY_53, SIZ, |b| b[36] = ssiz);
        assert_both(&cs, &gray(), e.clone());
    }
    // Valid in SIZ, but beyond what the decoder handles.
    for ssiz in [16u8, 37, 0x90, 0xA5] {
        let cs = patch_body(GRAY_53, SIZ, |b| b[36] = ssiz);
        for bits in [8, 16] {
            let [l, s] = assert_err_both(&cs, &info(24, 32, 1, bits));
            for e in [l, s] {
                assert!(
                    matches!(
                        e,
                        J2kError::Unsupported(_) | J2kError::PrecisionTooLarge { .. }
                    ),
                    "{e:?}"
                );
            }
        }
    }
    // One-bit samples are valid.
    let cs = patch_body(GRAY_53, SIZ, |b| b[36] = 0);
    let _ = decode_modes("1-bit", &cs, &gray());
    // Zero subsampling is invalid; other subsampling is unsupported.
    for (dx, dy) in [(0u8, 1u8), (1, 0), (0, 0)] {
        let cs = patch_body(GRAY_53, SIZ, |b| {
            b[37] = dx;
            b[38] = dy;
        });
        assert_both(&cs, &gray(), e.clone());
    }
    for (dx, dy) in [(2u8, 1u8), (1, 2), (255, 255)] {
        let cs = patch_body(GRAY_53, SIZ, |b| {
            b[37] = dx;
            b[38] = dy;
        });
        assert_both(&cs, &gray(), J2kError::Unsupported("component subsampling"));
    }
}

#[test]
fn duplicate_siz() {
    let siz = seg(SIZ, &body_of(GRAY_53, SIZ));
    assert_both(
        &insert_main(GRAY_53, &siz),
        &gray(),
        J2kError::InvalidSegment("more than one SIZ"),
    );
}

#[test]
fn cod_with_more_than_32_levels() {
    for levels in [33u8, 34, 100, 255] {
        let cs = patch_body(GRAY_53, COD, |b| b[5] = levels);
        assert_both(
            &cs,
            &gray(),
            J2kError::InvalidSegment("more than 32 decomposition levels"),
        );
    }
}

#[test]
fn cod_with_32_levels_on_a_small_image() {
    // Most resolutions are empty; nothing may overflow.
    for (w, h) in [(1, 1), (3, 2), (32, 24)] {
        let mut s = Stream::gray(w, h, 32);
        let info = info(h as u16, w as u16, 1, 8);
        let [l, st] = decode_modes("32 levels", &s.build(), &info);
        assert_eq!(l.unwrap(), vec![128; (w * h) as usize]);
        assert_eq!(st.unwrap(), vec![128; (w * h) as usize]);
        // Irreversible, with derived quantisation.
        s.cod.transform = 0;
        s.qcd = qcd_derived();
        let _ = decode_modes("32 levels 9/7", &s.build(), &info);
        // Huge image offset.
        s.siz.x0 = u32::MAX - w;
        s.siz.x1 = u32::MAX;
        s.siz.tx0 = s.siz.x0;
        let _ = decode_modes("32 levels offset", &s.build(), &info);
    }
}

#[test]
fn cod_with_bad_code_block_size() {
    // xcb, ycb as coded (exponent - 2): each at most 8, sum at most 8.
    for (xcb, ycb) in [(9u8, 0u8), (0, 9), (5, 4), (8, 1), (255, 255), (4, 5)] {
        let cs = patch_body(GRAY_53, COD, |b| {
            b[6] = xcb;
            b[7] = ycb;
        });
        assert_both(&cs, &gray(), J2kError::InvalidSegment("code-block size"));
    }
    // Extreme valid shapes: 4 x 1024 and 1024 x 4.
    for (xcb, ycb) in [(0u8, 8u8), (8, 0), (0, 0)] {
        let cs = patch_body(GRAY_53, COD, |b| {
            b[6] = xcb;
            b[7] = ycb;
        });
        let _ = decode_modes("code-block shape", &cs, &gray());
    }
}

#[test]
fn cod_with_unknown_progression_zero_layers_or_bad_transform() {
    for prog in [5u8, 6, 0x80, 0xFF] {
        let cs = patch_body(GRAY_53, COD, |b| b[1] = prog);
        assert_both(
            &cs,
            &gray(),
            J2kError::InvalidSegment("unknown progression order"),
        );
    }
    let cs = patch_body(GRAY_53, COD, |b| b[2..4].copy_from_slice(&[0, 0]));
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("zero quality layers"),
    );
    for t in [2u8, 0x80, 0xFF] {
        let cs = patch_body(GRAY_53, COD, |b| b[9] = t);
        assert_both(&cs, &gray(), J2kError::Unsupported("Part 2 wavelet kernel"));
    }
    for mct in [2u8, 0xFF] {
        let cs = patch_body(GRAY_53, COD, |b| b[4] = mct);
        assert_both(
            &cs,
            &gray(),
            J2kError::Unsupported("Part 2 multi-component transform"),
        );
    }
    let cs = patch_body(GRAY_53, COD, |b| b[8] |= 0x80);
    assert_both(
        &cs,
        &gray(),
        J2kError::Unsupported("mixed HT and classic code-blocks"),
    );
    // Colour transform on a single component.
    let cs = patch_body(GRAY_53, COD, |b| b[4] = 1);
    assert_invalid_segment(&cs, &gray());
    // Irreversible wavelet with "no quantisation".
    let cs = patch_body(GRAY_53, COD, |b| b[9] = 0);
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("irreversible wavelet without quantisation"),
    );
}

#[test]
fn cod_truncated_or_overlong() {
    for keep in 0..10 {
        let cs = patch_body(GRAY_53, COD, |b| b.truncate(keep));
        assert_both(&cs, &gray(), J2kError::Truncated);
    }
    // Precinct flag set but no precinct sizes.
    let cs = patch_body(GRAY_53, COD, |b| b[0] |= 1);
    assert_both(&cs, &gray(), J2kError::Truncated);
    // Zero precinct size above resolution 0.
    let cs = patch_body(GRAY_53, COD, |b| {
        b[0] |= 1;
        b.extend_from_slice(&[0xFF, 0xFF, 0x0F, 0xFF, 0xFF]);
    });
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("zero precinct size above resolution 0"),
    );
    // Extra bytes: strict rejects, lenient ignores.
    let cs = patch_body(GRAY_53, COD, |b| b.push(0));
    assert_eq!(
        decode_strict(&cs, &gray()),
        Err(J2kError::InvalidSegment(
            "marker segment longer than its contents"
        ))
    );
    assert_eq!(
        decode_lenient(&cs, &gray()),
        decode_lenient(GRAY_53, &gray())
    );
}

#[test]
fn duplicate_or_missing_cod_and_qcd() {
    let cod = seg(COD, &body_of(GRAY_53, COD));
    let qcd = seg(QCD, &body_of(GRAY_53, QCD));
    assert_both(
        &insert_main(GRAY_53, &cod),
        &gray(),
        J2kError::InvalidSegment("more than one COD"),
    );
    assert_both(
        &insert_main(GRAY_53, &qcd),
        &gray(),
        J2kError::InvalidSegment("more than one QCD"),
    );
    // In a tile-part header too.
    let cs = insert_tile_header(GRAY_53, &[cod.clone(), cod.clone()].concat());
    assert_both(&cs, &gray(), J2kError::InvalidSegment("more than one COD"));
    let cs = insert_tile_header(GRAY_53, &[qcd.clone(), qcd.clone()].concat());
    assert_both(&cs, &gray(), J2kError::InvalidSegment("more than one QCD"));
    // A single tile COD/QCD repeating the main header is fine.
    let cs = insert_tile_header(GRAY_53, &[cod, qcd].concat());
    assert_eq!(decode_strict(&cs, &gray()), decode_strict(GRAY_53, &gray()));

    assert_both(
        &replace_segment(GRAY_53, COD, &[]),
        &gray(),
        J2kError::MissingSegment("COD"),
    );
    assert_both(
        &replace_segment(GRAY_53, QCD, &[]),
        &gray(),
        J2kError::MissingSegment("QCD"),
    );
}

#[test]
fn qcd_with_bad_style_or_step_count() {
    for style in [3u8, 4, 0x1F, 0xFF] {
        let cs = patch_body(GRAY_53, QCD, |b| b[0] = style);
        assert_both(
            &cs,
            &gray(),
            J2kError::InvalidSegment("unknown quantisation style"),
        );
    }
    // No step sizes at all.
    let cs = patch_body(GRAY_53, QCD, |b| b.truncate(1));
    assert_invalid_segment(&cs, &gray());
    // Empty body.
    let cs = patch_body(GRAY_53, QCD, |b| b.clear());
    assert_both(&cs, &gray(), J2kError::Truncated);
    // Too few step sizes for 3 decomposition levels (needs 10).
    for n in [2usize, 5, 9] {
        let cs = patch_body(GRAY_53, QCD, |b| b.truncate(n));
        assert_both(
            &cs,
            &gray(),
            J2kError::InvalidSegment("too few quantisation step sizes"),
        );
    }
    // More than 97 step sizes.
    let cs = patch_body(GRAY_53, QCD, |b| b.resize(1 + 98, 0x48));
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("quantisation step count"),
    );
    // Expounded with an odd length, derived with extra bytes.
    let cs = patch_body(GRAY_97, QCD, |b| b.push(0));
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("expounded quantisation length"),
    );
    let cs = patch_body(GRAY_97, QCD, |b| {
        b.truncate(3);
        b[0] = (b[0] & 0xE0) | 1;
        b.push(0);
    });
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("derived quantisation length"),
    );
    // Derived quantisation whose exponent goes negative at low resolutions.
    let cs = patch_body(GRAY_97, QCD, |b| {
        b.truncate(3);
        b[0] = (b[0] & 0xE0) | 1;
        b[1] = 0x00;
    });
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("derived quantisation exponent < 0"),
    );
    // Maximal guard bits and exponents: too many bit-planes, never a panic.
    let cs = patch_body(GRAY_53, QCD, |b| {
        b[0] = 0xE0;
        b[1..].iter_mut().for_each(|x| *x = 0xFF);
    });
    let _ = decode_modes("huge exponents", &cs, &gray());
    let cs = patch_body(GRAY_97, QCD, |b| {
        b[0] = 0xE2;
        b[1..].iter_mut().for_each(|x| *x = 0xFF);
    });
    let _ = decode_modes("huge exponents 9/7", &cs, &gray());
    let cs = patch_body(GRAY_97, QCD, |b| b[1..].iter_mut().for_each(|x| *x = 0));
    let _ = decode_modes("zero exponents 9/7", &cs, &gray());
}

#[test]
fn coc_qcc_rgn_with_bad_component_index() {
    let e = J2kError::InvalidSegment("component index out of range");
    for (m, body) in [
        (COC, vec![1u8, 0, 3, 4, 4, 0, 1]),
        (QCC, vec![1u8, 0x40, 0x48]),
        (RGN, vec![1u8, 0, 4]),
        (COC, vec![0xFF, 0, 3, 4, 4, 0, 1]),
    ] {
        assert_both(&insert_main(GRAY_53, &seg(m, &body)), &gray(), e.clone());
        assert_both(
            &insert_tile_header(GRAY_53, &seg(m, &body)),
            &gray(),
            e.clone(),
        );
    }
    // Truncated COC/QCC/RGN.
    for (m, body) in [
        (COC, vec![0u8, 0, 3]),
        (QCC, vec![0u8]),
        (RGN, vec![0u8, 0]),
    ] {
        assert_both(
            &insert_main(GRAY_53, &seg(m, &body)),
            &gray(),
            J2kError::Truncated,
        );
    }
}

#[test]
fn rgn_extremes() {
    // ROI style other than max-shift.
    let cs = insert_main(GRAY_53, &seg(RGN, &[0, 1, 4]));
    assert_both(
        &cs,
        &gray(),
        J2kError::Unsupported("ROI style other than max-shift"),
    );
    // Huge shifts must not overflow any shift or add.
    for shift in [20u8, 30, 31, 32, 63, 64, 200, 255] {
        for (f, info) in [(GRAY_53, gray()), (GRAY_97, gray()), (HT_LOSSY, gray())] {
            let cs = insert_main(f, &seg(RGN, &[0, 0, shift]));
            let _ = decode_modes("rgn", &cs, &info);
        }
    }
}

#[test]
fn poc_segments() {
    // Bad length, empty ranges, unknown progression.
    for body in [
        vec![],
        vec![0u8; 6],
        vec![0u8; 8],
        vec![0, 0, 0, 1, 0, 1, 0], // res_start == res_end
        vec![0, 1, 0, 1, 5, 1, 0], // comp_start == comp_end
        vec![0, 0, 0, 0, 5, 1, 0], // zero layers
        vec![0, 0, 0, 1, 5, 1, 7], // unknown progression
    ] {
        let cs = insert_main(GRAY_53, &seg(POC, &body));
        assert_invalid_segment(&cs, &gray());
    }
    // Valid but extreme POCs (beyond the real ranges, comp_end 0 = 256).
    for body in [
        vec![0u8, 0, 0xFF, 0xFF, 33, 0, 4],
        vec![30u8, 200, 0xFF, 0xFF, 33, 0, 2],
        vec![0u8, 0, 0, 1, 1, 1, 0, 1, 0, 0, 0xFF, 0xFF, 33, 0, 3],
        vec![0u8, 0, 0, 1, 255, 1, 1],
    ] {
        for (f, info) in [(GRAY_53, gray()), (RGB_RCT, info(24, 32, 3, 8))] {
            let cs = insert_main(f, &seg(POC, &body));
            let _ = decode_modes("poc main", &cs, &info);
            let cs = insert_tile_header(f, &seg(POC, &body));
            let _ = decode_modes("poc tile", &cs, &info);
        }
    }
}

#[test]
fn ppm_and_ppt_segments() {
    // PPT in the main header, PPM in a tile-part header.
    let cs = insert_main(GRAY_53, &seg(PPT, &[0, 0]));
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("PPM/PPT in the wrong header"),
    );
    let cs = insert_tile_header(GRAY_53, &seg(PPM, &[0, 0]));
    assert_both(
        &cs,
        &gray(),
        J2kError::InvalidSegment("PPM/PPT in the wrong header"),
    );
    // Empty bodies.
    assert_both(
        &insert_main(GRAY_53, &seg(PPM, &[])),
        &gray(),
        J2kError::Truncated,
    );
    // PPM too short for its tile-parts, or whose block length overruns.
    let cs = insert_main(GRAY_53, &seg(PPM, &[0, 0, 0]));
    assert_both(&cs, &gray(), J2kError::InvalidSegment("PPM data too short"));
    let cs = insert_main(GRAY_53, &seg(PPM, &[0, 0xFF, 0xFF, 0xFF, 0xFF, 1, 2]));
    assert_both(&cs, &gray(), J2kError::InvalidSegment("PPM data too short"));
    // Random packed headers (PPM and PPT), with and without SOP/EPH.
    let mut rng = XorShift(0xABCD);
    for i in 0..300 {
        let n = rng.below(64) as usize;
        let mut packed: Vec<u8> = (0..n).map(|_| rng.byte()).collect();
        let base = if i % 2 == 0 { GRAY_53 } else { GRAY64_TILES };
        let info = if i % 2 == 0 {
            gray()
        } else {
            info(48, 64, 1, 8)
        };
        let cs = if i % 3 == 0 {
            let mut body = vec![0u8];
            let tps = tile_parts(base).len();
            for _ in 0..tps {
                body.extend_from_slice(&(packed.len() as u32).to_be_bytes());
                body.extend_from_slice(&packed);
            }
            insert_main(base, &seg(PPM, &body))
        } else {
            packed.insert(0, rng.byte());
            insert_tile_header(base, &seg(PPT, &packed))
        };
        let _ = decode_modes("packed headers", &cs, &info);
    }
    // Both PPM and PPT.
    let mut body = vec![0u8];
    body.extend_from_slice(&1u32.to_be_bytes());
    body.push(0);
    let cs = insert_main(GRAY_53, &seg(PPM, &body));
    let cs = insert_tile_header(&cs, &seg(PPT, &[0, 0]));
    assert_both(&cs, &gray(), J2kError::InvalidSegment("both PPM and PPT"));
}

#[test]
fn marker_segment_length_below_two() {
    for len in [0u16, 1] {
        let mut bad = COM.to_be_bytes().to_vec();
        bad.extend_from_slice(&len.to_be_bytes());
        let e = J2kError::InvalidSegment("marker segment length < 2");
        assert_both(&insert_main(GRAY_53, &bad), &gray(), e.clone());
        // In a tile-part header: strict reports it, lenient drops the
        // tile-part (and may then fail or produce a grey frame).
        let cs = insert_tile_header(GRAY_53, &bad);
        assert_eq!(decode_strict(&cs, &gray()), Err(e));
        let _ = decode_lenient(&cs, &gray());
    }
}

#[test]
fn marker_segment_running_past_the_end() {
    let mut bad = COM.to_be_bytes().to_vec();
    bad.extend_from_slice(&0xFFFFu16.to_be_bytes());
    bad.extend_from_slice(&[0, 0, 0]);
    let mut cs = GRAY_53[..first_sot(GRAY_53)].to_vec();
    cs.extend_from_slice(&bad);
    assert_both(&cs, &gray(), J2kError::Truncated);
    // Header ends right after a marker, or inside its length.
    let p = first_sot(GRAY_53);
    for extra in [&[0xFFu8, 0x64][..], &[0xFF, 0x64, 0x00]] {
        let mut cs = GRAY_53[..p].to_vec();
        cs.extend_from_slice(extra);
        assert_both(&cs, &gray(), J2kError::Truncated);
    }
    // Main header with no SOT or EOC at all.
    assert_both(&GRAY_53[..p], &gray(), J2kError::Truncated);
}

#[test]
fn garbage_where_a_marker_should_be() {
    for bytes in [
        &[0x00u8, 0x00][..],
        &[0x12, 0x34, 0x00, 0x04],
        &[0xFF, 0x00, 0x00, 0x04],
    ] {
        assert_both(
            &insert_main(GRAY_53, bytes),
            &gray(),
            J2kError::InvalidSegment("expected a marker"),
        );
    }
    // Unknown marker: strict rejects, lenient skips it.
    let cs = insert_main(GRAY_53, &seg(0xFF6F, &[1, 2, 3]));
    assert_eq!(
        decode_strict(&cs, &gray()),
        Err(J2kError::InvalidSegment("unknown marker in header"))
    );
    assert_eq!(
        decode_lenient(&cs, &gray()),
        decode_lenient(GRAY_53, &gray())
    );
    // Reserved length-less markers 0xFF30..0xFF3F are skipped.
    let cs = insert_main(GRAY_53, &[0xFF, 0x30, 0xFF, 0x3F]);
    assert_eq!(
        decode_lenient(&cs, &gray()),
        decode_lenient(GRAY_53, &gray())
    );
    // Garbage after the last tile-part: strict rejects, lenient stops.
    let mut cs = GRAY_53[..GRAY_53.len() - 2].to_vec();
    cs.extend_from_slice(&[0x12, 0x34, 0xFF, 0xD9]);
    assert_eq!(
        decode_strict(&cs, &gray()),
        Err(J2kError::InvalidSegment("expected SOT or EOC"))
    );
    assert_eq!(
        decode_lenient(&cs, &gray()),
        decode_lenient(GRAY_53, &gray())
    );
}

#[test]
fn sot_with_bad_length_tile_index_or_psot() {
    let (p, _, _) = tile_parts(GRAY_53)[0];
    let patch = |off: usize, bytes: &[u8]| {
        let mut cs = GRAY_53.to_vec();
        cs[p + off..p + off + bytes.len()].copy_from_slice(bytes);
        cs
    };
    for lsot in [0u16, 2, 9, 11, 0xFFFF] {
        assert_both(
            &patch(2, &lsot.to_be_bytes()),
            &gray(),
            J2kError::InvalidSegment("SOT length"),
        );
    }
    for isot in [1u16, 2, 0xFFFF] {
        assert_both(
            &patch(4, &isot.to_be_bytes()),
            &gray(),
            J2kError::InvalidSegment("tile index out of range"),
        );
    }
    for psot in [1u32, 12, 13] {
        assert_both(
            &patch(6, &psot.to_be_bytes()),
            &gray(),
            J2kError::InvalidSegment("tile-part length"),
        );
    }
    // Psot past the end: strict says truncated, lenient reads what is there.
    for psot in [GRAY_53.len() as u32, u32::MAX] {
        let cs = patch(6, &psot.to_be_bytes());
        assert_eq!(decode_strict(&cs, &gray()), Err(J2kError::Truncated));
        let _ = decode_lenient(&cs, &gray());
    }
    // Psot = 0 (the tile-part runs to EOC) is valid.
    let cs = patch(6, &0u32.to_be_bytes());
    assert_eq!(decode_strict(&cs, &gray()), decode_strict(GRAY_53, &gray()));
    // Psot too small to reach SOD.
    let cs = patch(6, &14u32.to_be_bytes());
    let [_, s] = decode_modes("psot 14", &cs, &gray());
    assert!(s.is_err());
    // Tile-part index out of order: strict rejects.
    let cs = patch(10, &[1]);
    assert_eq!(
        decode_strict(&cs, &gray()),
        Err(J2kError::InvalidSegment("tile-parts out of order"))
    );
    let _ = decode_lenient(&cs, &gray());
    // An SOT cut short.
    let mut cs = GRAY_53[..p + 8].to_vec();
    assert_eq!(decode_strict(&cs, &gray()), Err(J2kError::Truncated));
    cs.extend_from_slice(&[0xFF, 0xD9]);
    let _ = decode_modes("short sot", &cs, &gray());
}

#[test]
fn tile_parts_in_odd_orders() {
    // Duplicate the only tile-part, and reverse a multi-tile stream.
    let tps = tile_parts(GRAY_53);
    let (a, _, b) = tps[0];
    let mut cs = GRAY_53[..b].to_vec();
    cs.extend_from_slice(&GRAY_53[a..b]);
    cs.extend_from_slice(&EOC.to_be_bytes());
    let _ = decode_modes("duplicate tile-part", &cs, &gray());

    let tps = tile_parts(GRAY64_TILES);
    let mut cs = GRAY64_TILES[..tps[0].0].to_vec();
    for &(a, _, b) in tps.iter().rev() {
        cs.extend_from_slice(&GRAY64_TILES[a..b]);
    }
    cs.extend_from_slice(&EOC.to_be_bytes());
    let info = info(48, 64, 1, 8);
    assert_eq!(
        decode_strict(&cs, &info),
        decode_strict(GRAY64_TILES, &info),
        "tiles may come in any order"
    );
    // Coding parameters in a second tile-part: strict rejects.
    let (a, s, b) = tps[0];
    let mut cs = GRAY64_TILES[..b].to_vec();
    let cod = seg(COD, &body_of(GRAY64_TILES, COD));
    cs.extend(sot(0, (12 + cod.len() + 2) as u32, 1, 2));
    cs.extend_from_slice(&cod);
    cs.extend_from_slice(&SOD.to_be_bytes());
    cs.extend_from_slice(&GRAY64_TILES[b..]);
    assert_eq!(
        decode_strict(&cs, &info),
        Err(J2kError::InvalidSegment(
            "coding parameters after the first tile-part"
        ))
    );
    let _ = decode_lenient(&cs, &info);
    let _ = (a, s);
}

#[test]
fn eoc_missing_in_strict_mode() {
    for f in fixtures() {
        let cs = &f.data[..f.data.len() - 2];
        assert_eq!(
            decode_strict(cs, &f.info),
            Err(J2kError::MissingEoc),
            "{}",
            f.name
        );
        assert_eq!(
            decode_lenient(cs, &f.info),
            decode_lenient(f.data, &f.info),
            "{}",
            f.name
        );
    }
    // Psot = 0 without EOC.
    let (p, _, _) = tile_parts(GRAY_53)[0];
    let mut cs = GRAY_53[..GRAY_53.len() - 2].to_vec();
    cs[p + 6..p + 10].copy_from_slice(&[0; 4]);
    assert_eq!(decode_strict(&cs, &gray()), Err(J2kError::MissingEoc));
    // No tile-parts at all, just EOC: lenient gives a grey frame.
    let mut s = Stream::gray(32, 24, 3);
    s.tiles = false;
    let _ = decode_modes("no tiles", &s.build(), &gray());
    // Trailing zero padding after EOC is tolerated with Psot = 0.
    let mut cs = GRAY_53.to_vec();
    cs[p + 6..p + 10].copy_from_slice(&[0; 4]);
    cs.extend_from_slice(&[0; 7]);
    assert_eq!(decode_strict(&cs, &gray()), decode_strict(GRAY_53, &gray()));
}

#[test]
fn sop_and_eph_flags_without_markers() {
    // EPH announced but absent: strict rejects, lenient decodes.
    let cs = patch_body(GRAY_53, COD, |b| b[0] |= 4);
    assert_eq!(
        decode_strict(&cs, &gray()),
        Err(J2kError::InvalidData("missing EPH marker"))
    );
    let _ = decode_lenient(&cs, &gray());
    // SOP announced but absent: allowed.
    let cs = patch_body(GRAY_53, COD, |b| b[0] |= 2);
    assert_eq!(
        decode_lenient(&cs, &gray()),
        decode_lenient(GRAY_53, &gray())
    );
    // SOP/EPH present but not announced.
    let cs = patch_body(GRAY64_TILES, COD, |b| b[0] &= !6);
    let _ = decode_modes("unannounced sop/eph", &cs, &info(48, 64, 1, 8));
}

// ---------------------------------------------------------------------------
// 4. Forged sizes and resource limits
// ---------------------------------------------------------------------------

#[test]
fn huge_image_dimensions_vs_frame_info() {
    for (w, h) in [(u32::MAX, u32::MAX), (65536, 24), (32, 65536), (33, 24)] {
        let mut s = Stream::gray(w, h, 5);
        s.tiles = false;
        s.siz.tw = u32::MAX;
        s.siz.th = u32::MAX;
        let e = decode_lenient(&s.build(), &gray()).unwrap_err();
        assert!(matches!(e, J2kError::HeaderMismatch { .. }), "{e:?}");
        let mut out = vec![0; 32 * 24];
        let e = decode_frame_into(&s.build(), &gray(), &options(true), &mut out).unwrap_err();
        assert!(matches!(e, J2kError::HeaderMismatch { .. }), "{e:?}");
    }
}

#[test]
fn frame_too_large_fails_before_allocation() {
    let info = info(65535, 65535, 3, 16);
    let mut s = Stream::new(
        Siz {
            comps: vec![(15, 1, 1); 3],
            ..Siz::gray(65535, 65535)
        },
        Cod::new(5),
    );
    s.tiles = false;
    let cs = s.build();
    let start = Instant::now();
    let e = decode_lenient(&cs, &info).unwrap_err();
    assert!(
        matches!(e, J2kError::Frame(FrameError::FrameTooLarge { .. })),
        "{e:?}"
    );
    // A small limit on a small frame.
    let opts = DecodeOptions {
        limits: Limits {
            max_frame_bytes: 100,
        },
        ..Default::default()
    };
    let e = decode_opts(GRAY_53, &gray(), &opts).unwrap_err();
    assert_eq!(
        e,
        J2kError::Frame(FrameError::FrameTooLarge {
            size: 768,
            limit: 100
        })
    );
    let mut out = vec![0u8; 768];
    assert!(matches!(
        decode_frame_into(GRAY_53, &gray(), &opts, &mut out),
        Err(J2kError::Frame(FrameError::FrameTooLarge { .. }))
    ));
    assert!(start.elapsed() < Duration::from_secs(2));
}

fn limits(f: impl FnOnce(&mut J2kLimits)) -> DecodeOptions {
    let mut o = DecodeOptions::default();
    f(&mut o.j2k_limits);
    o
}

#[test]
fn too_many_tiles() {
    // 200 x 200 one-pixel tiles = 40000 tiles.
    let mut s = Stream::gray(200, 200, 0);
    s.siz.tw = 1;
    s.siz.th = 1;
    s.tiles = false;
    let cs = s.build();
    let info = info(200, 200, 1, 8);
    let start = Instant::now();
    for max in [0u32, 1, 39_999] {
        let opts = limits(|l| l.max_tiles = max);
        assert_eq!(
            decode_opts(&cs, &info, &opts),
            Err(J2kError::LimitExceeded("too many tiles"))
        );
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(read_header(&cs).unwrap().tiles, 40_000);
    // At the limit, with no tile data, lenient mode decodes a grey frame.
    let opts = limits(|l| l.max_tiles = 40_000);
    assert_eq!(decode_opts(&cs, &info, &opts).unwrap(), vec![128; 40_000]);
    assert_eq!(decode_strict(&cs, &info), Err(J2kError::PrematureEnd));
}

#[test]
fn too_many_layers() {
    let mut s = Stream::gray(32, 24, 3);
    s.cod.layers = 65535;
    s.data = Some(vec![0; 16]);
    let cs = s.build();
    let opts = limits(|l| l.max_layers = 100);
    assert_eq!(
        decode_opts(&cs, &gray(), &opts),
        Err(J2kError::LimitExceeded("too many quality layers"))
    );
    // Layer count in a tile-part COD.
    let mut cod = Cod::new(3);
    cod.layers = 101;
    let cs = insert_tile_header(&Stream::gray(32, 24, 3).build(), &seg(COD, &cod.body()));
    assert_eq!(
        decode_opts(&cs, &gray(), &opts),
        Err(J2kError::LimitExceeded("too many quality layers"))
    );
    // Within the default limit: 65535 layers of empty packets, all present.
    let mut s = Stream::gray(8, 8, 1);
    s.cod.layers = 65535;
    let cs = s.build();
    let info = info(8, 8, 1, 8);
    let start = Instant::now();
    assert_eq!(decode_strict(&cs, &info).unwrap(), vec![128; 64]);
    // And with no packets at all.
    s.data = Some(Vec::new());
    assert_eq!(decode_lenient(&s.build(), &info).unwrap(), vec![128; 64]);
    assert!(start.elapsed() < Duration::from_secs(20));
}

/// COD with explicit precinct sizes `pp` (PPx | PPy << 4) at every
/// resolution.
fn with_precincts(mut cod: Cod, r0: u8, pp: u8) -> Cod {
    cod.scod |= 1;
    cod.precincts = vec![pp; cod.levels as usize + 1];
    cod.precincts[0] = r0;
    cod
}

#[test]
fn too_many_precincts() {
    // 64 x 64 with 2 x 2 precincts at every resolution.
    let s = Stream::new(Siz::gray(64, 64), with_precincts(Cod::new(3), 0x11, 0x11));
    let mut s2 = s.clone();
    s2.data = Some(vec![0; 4]);
    let info = info(64, 64, 1, 8);
    for max in [0usize, 10, 100, 1000] {
        let opts = limits(|l| l.max_precincts = max);
        assert_eq!(
            decode_opts(&s2.build(), &info, &opts),
            Err(J2kError::LimitExceeded("too many precincts")),
            "max_precincts {max}"
        );
    }
    let _ = decode_modes("2x2 precincts", &s2.build(), &info);
}

#[test]
fn too_many_code_blocks() {
    // 64 x 64 with 4 x 4 code-blocks: 256 code-blocks.
    let mut s = Stream::gray(64, 64, 0);
    s.cod.xcb = 0;
    s.cod.ycb = 0;
    s.data = Some(vec![0]);
    let info = info(64, 64, 1, 8);
    for max in [0usize, 100, 255] {
        let opts = limits(|l| l.max_code_blocks = max);
        assert_eq!(
            decode_opts(&s.build(), &info, &opts),
            Err(J2kError::LimitExceeded("too many code-blocks")),
            "max_code_blocks {max}"
        );
    }
    let opts = limits(|l| l.max_code_blocks = 256);
    assert_eq!(
        decode_opts(&s.build(), &info, &opts).unwrap(),
        vec![128; 4096]
    );
    // Precincts shrink code-blocks to 1 x 1 above resolution 0.
    let cod = with_precincts(Cod::new(2), 0x00, 0x11);
    let mut s = Stream::new(Siz::gray(64, 64), cod);
    s.data = Some(vec![0]);
    let opts = limits(|l| l.max_code_blocks = 1000);
    let e = decode_opts(&s.build(), &info, &opts).unwrap_err();
    assert!(matches!(e, J2kError::LimitExceeded(_)), "{e:?}");
}

#[test]
fn forged_headers_needing_millions_of_code_blocks_fail_fast() {
    let start = Instant::now();
    // 8192 x 8192, no decomposition, one precinct, 4 x 4 code-blocks:
    // 4 Mi code-blocks, above the default limit of 2 Mi. The check runs
    // before the code-blocks are allocated.
    let mut s = Stream::gray(8192, 8192, 0);
    s.cod.xcb = 0;
    s.cod.ycb = 0;
    s.data = Some(vec![0]);
    let info = info(8192, 8192, 1, 8);
    assert_eq!(
        decode_lenient(&s.build(), &info),
        Err(J2kError::LimitExceeded("too many code-blocks"))
    );
    // 1 x 1 precincts at resolution 0 (so 1 x 1 code-blocks): 64 Mi
    // precincts.
    let s = Stream::new(Siz::gray(8192, 8192), with_precincts(Cod::new(0), 0x00, 0));
    assert_eq!(
        decode_lenient(&s.build(), &info),
        Err(J2kError::LimitExceeded("too many precincts"))
    );
    // The same with 5 levels and 2 x 2 precincts (1 x 1 code-blocks) above
    // resolution 0, with tight limits.
    let s = Stream::new(
        Siz::gray(8192, 8192),
        with_precincts(Cod::new(5), 0x00, 0x11),
    );
    let opts = limits(|l| {
        l.max_precincts = 10_000;
        l.max_code_blocks = 10_000;
    });
    let e = decode_opts(&s.build(), &info, &opts).unwrap_err();
    assert!(matches!(e, J2kError::LimitExceeded(_)), "{e:?}");
    // Many tiles, each within budget, but not in total.
    let mut s = Stream::gray(8192, 8192, 0);
    (s.siz.tw, s.siz.th) = (256, 256);
    s.cod.xcb = 0;
    s.cod.ycb = 0;
    s.data = Some(vec![0]);
    let opts = limits(|l| l.max_code_blocks = 100_000);
    assert_eq!(
        decode_opts(&s.build(), &info, &opts),
        Err(J2kError::LimitExceeded("too many code-blocks"))
    );
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "took {:?}",
        start.elapsed()
    );
}

#[test]
fn forged_component_counts_and_colour_transforms() {
    // Colour transform over components with different precisions.
    let mut s = Stream::new(
        Siz {
            comps: vec![(7, 1, 1), (7, 1, 1), (6, 1, 1)],
            ..Siz::gray(16, 16)
        },
        Cod {
            mct: 1,
            ..Cod::new(2)
        },
    );
    let info = info(16, 16, 3, 8);
    assert_both(
        &s.build(),
        &info,
        J2kError::Unsupported("colour transform over unequal components"),
    );
    // Over mixed wavelets (a COC switches component 1 to 9/7).
    s.siz.comps = vec![(7, 1, 1); 3];
    s.extra = seg(COC, &[1, 0, 2, 4, 4, 0, 0]);
    s.extra.extend(seg(QCC, &[1, (2 << 5) | 1, 0x50, 0]));
    assert_both(
        &s.build(),
        &info,
        J2kError::InvalidSegment("colour transform over mixed wavelets"),
    );
    // Without the colour transform, components may differ.
    s.cod.mct = 0;
    assert_eq!(decode_strict(&s.build(), &info).unwrap().len(), 768);
}

// ---------------------------------------------------------------------------
// 5. Header / DICOM mismatches
// ---------------------------------------------------------------------------

#[test]
fn dicom_header_mismatches() {
    let mismatch = |r: Result<Vec<u8>, J2kError>, f: &str| match r {
        Err(J2kError::HeaderMismatch { field, .. }) => assert_eq!(field, f),
        other => panic!("{f}: {:?}", other.map(|v| v.len())),
    };
    mismatch(decode_lenient(GRAY_53, &info(23, 32, 1, 8)), "rows");
    mismatch(decode_lenient(GRAY_53, &info(25, 32, 1, 8)), "rows");
    mismatch(decode_lenient(GRAY_53, &info(24, 31, 1, 8)), "columns");
    mismatch(decode_lenient(GRAY_53, &info(24, 32, 3, 8)), "components");
    mismatch(decode_lenient(RGB_RCT, &info(24, 32, 1, 8)), "components");
    mismatch(decode_lenient(HT_RGB, &info(24, 32, 1, 8)), "components");
    mismatch(decode_strict(HT_REV, &info(24, 33, 1, 16)), "columns");
    assert_eq!(
        decode_lenient(GRAY_53, &info(24, 32, 1, 8)).unwrap().len(),
        768
    );
}

#[test]
fn precision_and_bits_allocated() {
    assert_both(
        S12,
        &info(24, 32, 1, 8),
        J2kError::PrecisionTooLarge {
            precision: 12,
            bits_allocated: 8,
        },
    );
    assert_both(
        HT_REV,
        &info(24, 32, 1, 8),
        J2kError::PrecisionTooLarge {
            precision: 12,
            bits_allocated: 8,
        },
    );
    // 8-bit data in 16-bit containers is fine.
    let out = decode_strict(GRAY_53, &info(24, 32, 1, 16)).unwrap();
    let narrow = decode_strict(GRAY_53, &gray()).unwrap();
    assert_eq!(out.len(), 2 * narrow.len());
    assert!(out.chunks(2).zip(&narrow).all(|(w, &n)| w == [n, 0]));
    for bits in [0u16, 1, 7, 12, 24, 32, 64, 0xFFFF] {
        for f in [GRAY_53, HT_LOSSY] {
            assert_both(
                f,
                &info(24, 32, 1, bits),
                J2kError::UnsupportedBitsAllocated(bits),
            );
            let mut out = vec![0u8; 24 * 32 * 4];
            assert_eq!(
                decode_frame_into(f, &info(24, 32, 1, bits), &options(false), &mut out),
                Err(J2kError::UnsupportedBitsAllocated(bits))
            );
        }
    }
}

#[test]
fn invalid_frame_info() {
    assert_both(GRAY_53, &info(0, 32, 1, 8), FrameError::EmptyFrame.into());
    assert_both(GRAY_53, &info(24, 0, 1, 8), FrameError::EmptyFrame.into());
    for spp in [0u16, 2, 4, 0xFFFF] {
        assert_both(
            GRAY_53,
            &info(24, 32, spp, 8),
            FrameError::UnsupportedSamplesPerPixel(spp).into(),
        );
    }
}

#[test]
fn output_buffer_size_mismatch() {
    for f in fixtures() {
        let size = decode_lenient(f.data, &f.info).unwrap().len();
        for len in [0, 1, size - 1, size + 1, 2 * size] {
            let mut out = vec![0u8; len];
            for strict in STRICT {
                assert_eq!(
                    decode_frame_into(f.data, &f.info, &options(strict), &mut out),
                    Err(J2kError::Frame(FrameError::OutputSizeMismatch {
                        expected: size,
                        actual: len
                    })),
                    "{}",
                    f.name
                );
            }
        }
    }
    // A mismatching header is still caught with a correctly sized buffer.
    let mut out = vec![0u8; 23 * 32];
    assert!(matches!(
        decode_frame_into(GRAY_53, &info(23, 32, 1, 8), &options(false), &mut out),
        Err(J2kError::HeaderMismatch { field: "rows", .. })
    ));
}

#[test]
fn planar_layout_matches_interleaved() {
    for f in fixtures()
        .into_iter()
        .filter(|f| f.info.samples_per_pixel == 3)
    {
        let inter = decode_lenient(f.data, &f.info).unwrap();
        let opts = DecodeOptions {
            layout: PlanarConfiguration::Planar,
            ..Default::default()
        };
        let planar = decode_opts(f.data, &f.info, &opts).unwrap();
        let n = inter.len() / 3;
        for i in 0..n {
            for c in 0..3 {
                assert_eq!(planar[c * n + i], inter[i * 3 + c], "{}", f.name);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 6. Random entropy-coded data behind valid headers
// ---------------------------------------------------------------------------

/// Replaces the packet data of every tile-part with random bytes. Even
/// iterations keep the data length (Psot unchanged); odd ones pick a new
/// length and fix Psot. Every third iteration keeps the first half of the
/// real data, so packet headers parse further before going wrong.
fn random_entropy(name: &str, seed: u64, iterations: usize) {
    let f = fixture(name);
    let tps = tile_parts(f.data);
    let seed = seed ^ seed_offset();
    let mut rng = XorShift(seed);
    for i in 0..iterations * scale() {
        let mut cs = f.data[..tps[0].0].to_vec();
        for &(a, s, b) in &tps {
            let real = &f.data[s + 2..b];
            let len = if i % 2 == 0 {
                real.len()
            } else {
                rng.below(2 * real.len() as u64 + 8) as usize
            };
            let keep = if i % 3 == 0 {
                (real.len() / 2).min(len)
            } else {
                0
            };
            let mut data = real[..keep].to_vec();
            while data.len() < len {
                // Bias towards 0xFF to exercise marker and stuffing logic.
                data.push(if rng.below(8) == 0 { 0xFF } else { rng.byte() });
            }
            let start = cs.len();
            cs.extend_from_slice(&f.data[a..s + 2]);
            let psot = (s + 2 - a + data.len()) as u32;
            cs[start + 6..start + 10].copy_from_slice(&psot.to_be_bytes());
            cs.extend_from_slice(&data);
        }
        cs.extend_from_slice(&EOC.to_be_bytes());
        let what = format!("{name} random entropy {i} (seed {seed})");
        let _ = decode_modes(&what, &cs, &f.info);
    }
}

#[test]
fn random_entropy_data_classic() {
    random_entropy("gray_53", 1, 800);
    random_entropy("gray_97", 2, 800);
    random_entropy("gray_m63", 3, 800);
}

#[test]
fn random_entropy_data_classic_tiles_and_colour() {
    random_entropy("gray64_sop_eph_layers_tiles", 4, 300);
    random_entropy("rgb_ict", 5, 500);
}

#[test]
fn random_entropy_data_ht() {
    random_entropy("ht_lossy", 6, 1200);
    random_entropy("ht_rev", 7, 1200);
    random_entropy("ht_rgb_rev", 8, 300);
}

#[test]
fn random_entropy_data_with_every_code_block_style() {
    // Each code-block style flag combination (and HT with vertically
    // causal mode) on random data.
    let mut rng = XorShift(9);
    for style in 0..0x40u8 {
        for (base, info) in [(GRAY_53, gray()), (GRAY_97, gray())] {
            let cs = patch_body(base, COD, |b| b[8] = style);
            let (_, s, b) = tile_parts(&cs)[0];
            for _ in 0..8 {
                let mut m = cs.clone();
                for x in &mut m[s + 2..b] {
                    *x = rng.byte();
                }
                let _ = decode_modes("style", &m, &info);
            }
        }
    }
    for style in [0x40u8, 0x48, 0x41, 0x44, 0x60] {
        let cs = patch_body(HT_LOSSY, COD, |b| b[8] = style);
        let (_, s, b) = tile_parts(&cs)[0];
        for _ in 0..50 {
            let mut m = cs.clone();
            for x in &mut m[s + 2..b] {
                *x = rng.byte();
            }
            let _ = decode_modes("ht style", &m, &gray());
        }
    }
}

#[test]
fn packed_headers_with_a_truncated_sop_marker() {
    // One code-block (16 x 16, no decomposition), SOP announced, packet
    // headers in a PPT: 1 (non-empty), 1 (included), 1 (zero bit-planes 0),
    // 0 (one pass), 0 (no Lblock increment), 001 (length 1) = 0xE1.
    let mut s = Stream::gray(16, 16, 0);
    s.cod.scod |= 2;
    let info = info(16, 16, 1, 8);
    for data in [
        &[0xFFu8, 0x91][..],
        &[0xFF, 0x91, 0x00],
        &[0xFF, 0x91, 0x00, 0x04, 0x00],
        &[0xFF, 0x91, 0x00, 0x04, 0x00, 0x00],
        &[0xFF, 0x91, 0x00, 0x04, 0x00, 0x00, 0x80],
    ] {
        s.data = Some(data.to_vec());
        let cs = insert_tile_header(&s.build(), &seg(PPT, &[0, 0xE1]));
        let what = format!("PPT + SOP, data {}", hex(data));
        let [_, st] = decode_modes(&what, &cs, &info);
        if data.len() < 7 {
            assert!(st.is_err(), "{what}");
        }
    }
}

// ---------------------------------------------------------------------------
// Structured fuzzing: random but well-formed headers, random packet data
// ---------------------------------------------------------------------------

/// A random codestream whose marker segments are individually valid (so
/// decoding gets past the header checks) with random coding parameters and
/// random packet data. Returns the stream and a matching `FrameInfo`.
fn random_stream(rng: &mut XorShift) -> (Vec<u8>, FrameInfo) {
    let w = 1 + rng.below(40) as u32;
    let h = 1 + rng.below(40) as u32;
    let ncomp = if rng.below(3) == 0 { 3 } else { 1 };
    let precision = 1 + rng.below(16) as u8;
    let signed = rng.below(2) == 0;
    let ssiz = (precision - 1) | if signed { 0x80 } else { 0 };
    let mut siz = Siz {
        comps: vec![(ssiz, 1, 1); ncomp],
        ..Siz::gray(w, h)
    };
    match rng.below(4) {
        0 => {
            // Image offset, possibly near the end of the reference grid.
            let x0 = if rng.below(2) == 0 {
                rng.below(100) as u32
            } else {
                u32::MAX - w - rng.below(50) as u32
            };
            let y0 = rng.below(100) as u32;
            (siz.x0, siz.y0, siz.x1, siz.y1) = (x0, y0, x0 + w, y0 + h);
            siz.tx0 = x0 - rng.below(x0 as u64 + 1).min(5) as u32;
            siz.ty0 = y0 - rng.below(y0 as u64 + 1).min(5) as u32;
            siz.tw = (x0 - siz.tx0) + 1 + rng.below(40) as u32;
            siz.th = (y0 - siz.ty0) + 1 + rng.below(40) as u32;
        }
        1 => {
            siz.tw = 1 + rng.below(16) as u32;
            siz.th = 1 + rng.below(16) as u32;
        }
        _ => {}
    }
    let levels = if rng.below(10) == 0 {
        32
    } else {
        rng.below(7) as u8
    };
    let reversible = rng.below(2) == 0;
    let xcb = rng.below(7) as u8;
    let ycb = rng.below(9 - xcb as u64) as u8;
    let mut cod = Cod {
        scod: (rng.below(8) as u8) & 6,
        progression: rng.below(5) as u8,
        layers: 1 + rng.below(4) as u16,
        mct: (ncomp == 3 && rng.below(2) == 0) as u8,
        levels,
        xcb,
        ycb,
        style: rng.byte() & 0x7F,
        transform: reversible as u8,
        precincts: Vec::new(),
    };
    if cod.style & 0x40 != 0 {
        cod.style &= 0x48 | (rng.byte() & 0x37);
    }
    if rng.below(2) == 0 {
        cod.scod |= 1;
        cod.precincts = (0..=levels)
            .map(|r| {
                let lo = if r == 0 { 0 } else { 1 };
                let x = lo + rng.below(16 - lo as u64) as u8;
                let y = lo + rng.below(16 - lo as u64) as u8;
                x | (y << 4)
            })
            .collect();
    }
    let guard = rng.below(4) as u8;
    let bands = 3 * levels as usize + 1;
    let qcd = if reversible {
        let mut v = vec![guard << 5];
        for _ in 0..bands {
            v.push(((precision as u64 + rng.below(4)) as u8) << 3);
        }
        v
    } else if rng.below(2) == 0 {
        let e = (precision as u64 + levels as u64 + rng.below(4)) as u16;
        let v = (e.min(31) << 11) | rng.below(2048) as u16;
        let mut q = vec![(guard << 5) | 1];
        q.extend_from_slice(&v.to_be_bytes());
        q
    } else {
        let mut q = vec![(guard << 5) | 2];
        for _ in 0..bands {
            let e = (precision as u64 + rng.below(6)) as u16;
            let v = (e.min(31) << 11) | rng.below(2048) as u16;
            q.extend_from_slice(&v.to_be_bytes());
        }
        q
    };
    let mut extra = Vec::new();
    if rng.below(5) == 0 {
        let mut body = Vec::new();
        for _ in 0..1 + rng.below(3) {
            let rs = rng.below(levels as u64 + 1) as u8;
            let re = rs + 1 + rng.below(3) as u8;
            let cs = rng.below(ncomp as u64) as u8;
            body.extend_from_slice(&[rs, cs]);
            body.extend_from_slice(&(1 + rng.below(4) as u16).to_be_bytes());
            body.extend_from_slice(&[re, ncomp as u8, rng.below(5) as u8]);
        }
        extra.extend(seg(POC, &body));
    }
    if rng.below(6) == 0 {
        extra.extend(seg(RGN, &[0, 0, rng.below(12) as u8]));
    }
    let mut s = Stream {
        siz,
        cod,
        qcd,
        extra,
        data: None,
        tiles: true,
        eoc: true,
    };
    // Random packet data, with real-looking SOP/EPH markers sprinkled in.
    let n = rng.below(300) as usize;
    let data: Vec<u8> = (0..n)
        .map(|_| match rng.below(16) {
            0 => 0xFF,
            1 => 0x00,
            _ => rng.byte(),
        })
        .collect();
    let use_ppt = rng.below(6) == 0;
    s.data = Some(data);
    let mut cs = s.build();
    if use_ppt {
        let packed: Vec<u8> = (0..1 + rng.below(40)).map(|_| rng.byte()).collect();
        let mut body = vec![0];
        body.extend_from_slice(&packed);
        cs = insert_tile_header(&cs, &seg(PPT, &body));
    }
    let bits = if precision > 8 { 16 } else { 8 };
    (cs, info(h as u16, w as u16, ncomp as u16, bits))
}

#[test]
fn random_structured_streams() {
    let mut rng = XorShift(0x5EED_0000_0000_0001 ^ seed_offset());
    let mut decoded = 0;
    for i in 0..3_000 * scale() {
        let (cs, info) = random_stream(&mut rng);
        let what = format!("structured stream {i}");
        let [l, s] = decode_modes(&what, &cs, &info);
        decoded += l.is_ok() as usize;
        if let Ok(s) = s {
            assert_eq!(l.as_ref().ok(), Some(&s), "{what}");
        }
        // And a few mutations of each.
        for _ in 0..2 {
            let m = mutate(&mut rng, &cs, cs.len());
            let _ = decode_modes(&what, &m, &info);
        }
    }
    assert!(decoded > 0);
}
