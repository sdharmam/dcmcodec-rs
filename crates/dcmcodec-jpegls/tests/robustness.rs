//! Round-trip and hostile-input tests for the JPEG-LS codec.

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};
use dcmcodec_jpegls::{
    decode_frame, decode_frame_into, encode_frame, read_header, ColorTransform, DecodeOptions,
    EncodeOptions, InterleaveMode, JlsError, PresetParameters,
};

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
}

fn info(rows: u16, columns: u16, spp: u16, bits: u16) -> FrameInfo {
    FrameInfo {
        rows,
        columns,
        samples_per_pixel: spp,
        bits_allocated: bits,
    }
}

/// Image-like data, `precision` bits per sample: smooth gradients with
/// noise, edges, and flat runs (which exercise run mode).
fn image(rng: &mut XorShift, info: &FrameInfo, precision: u8) -> Vec<u8> {
    let max = (1i64 << precision) - 1;
    let n = info.rows as usize * info.columns as usize * info.samples_per_pixel as usize;
    let mut v = Vec::new();
    let mut level = rng.below(max as u64 + 1) as i64;
    let mut flat = 0;
    for _ in 0..n {
        if flat > 0 {
            flat -= 1;
        } else {
            level += rng.below(9) as i64 - 4;
            match rng.below(60) {
                0 => level = rng.below(max as u64 + 1) as i64, // edge
                1 => flat = rng.below(40),                     // flat run
                _ => {}
            }
        }
        let s = level.clamp(0, max) as u16;
        if info.bits_allocated == 16 {
            v.extend_from_slice(&s.to_le_bytes());
        } else {
            v.push(s as u8);
        }
    }
    v
}

fn samples(data: &[u8], bits: u16) -> Vec<i32> {
    if bits == 16 {
        data.chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]) as i32)
            .collect()
    } else {
        data.iter().map(|&b| b as i32).collect()
    }
}

const MODES: [InterleaveMode; 3] = [
    InterleaveMode::None,
    InterleaveMode::Line,
    InterleaveMode::Sample,
];

fn decode_both(jls: &[u8], info: &FrameInfo) -> Vec<u8> {
    let lenient = decode_frame(jls, info, &DecodeOptions::default()).unwrap();
    let strict = DecodeOptions {
        strict: true,
        ..Default::default()
    };
    assert_eq!(decode_frame(jls, info, &strict).unwrap(), lenient);
    lenient
}

#[test]
fn lossless_round_trips_every_precision_shape_and_interleave_mode() {
    let mut rng = XorShift(7);
    let shapes = [(1, 1), (1, 9), (9, 1), (5, 7), (33, 64)];
    for &(rows, columns) in &shapes {
        for &(spp, bits) in &[(1u16, 8u16), (1, 16), (3, 8), (3, 16)] {
            for precision in 2..=16u8 {
                if precision as u16 > bits {
                    continue;
                }
                for interleave in MODES {
                    if spp == 1 && interleave != InterleaveMode::None {
                        continue;
                    }
                    let info = info(rows, columns, spp, bits);
                    let data = image(&mut rng, &info, precision);
                    let options = EncodeOptions {
                        precision,
                        interleave,
                        ..Default::default()
                    };
                    let jls = encode_frame(&data, &info, &options).unwrap();
                    assert_eq!(decode_both(&jls, &info), data, "{info:?} {options:?}");
                }
            }
        }
    }
}

#[test]
fn near_lossless_stays_within_near() {
    let mut rng = XorShift(11);
    for &(spp, bits, precision) in &[
        (1u16, 8u16, 8u8),
        (1, 16, 12),
        (1, 16, 16),
        (3, 8, 8),
        (1, 8, 4),
    ] {
        for near in [1u8, 2, 3, 7, 20] {
            if near as i32 > ((1 << precision) - 1) / 2 {
                continue;
            }
            for interleave in MODES {
                let info = info(23, 41, spp, bits);
                let data = image(&mut rng, &info, precision);
                let options = EncodeOptions {
                    precision,
                    near,
                    interleave,
                    ..Default::default()
                };
                let jls = encode_frame(&data, &info, &options).unwrap();
                let out = decode_both(&jls, &info);
                let worst = samples(&data, bits)
                    .iter()
                    .zip(samples(&out, bits))
                    .map(|(a, b)| (a - b).abs())
                    .max()
                    .unwrap();
                assert!(worst <= near as i32, "{options:?}: error {worst}");
                assert_eq!(read_header(&jls).unwrap().near, near);
            }
        }
    }
}

#[test]
fn custom_presets_restarts_and_transforms_round_trip() {
    let mut rng = XorShift(3);
    let presets = [
        PresetParameters::default(),
        PresetParameters {
            t1: 9,
            t2: 9,
            t3: 9,
            reset: 31,
            ..Default::default()
        },
        PresetParameters {
            maxval: 200,
            t1: 4,
            t2: 10,
            t3: 50,
            reset: 3,
        },
        PresetParameters {
            reset: 255,
            ..Default::default()
        },
    ];
    for preset in presets {
        for restart_interval in [0u16, 1, 2, 5] {
            for transform in [
                ColorTransform::None,
                ColorTransform::Hp1,
                ColorTransform::Hp2,
                ColorTransform::Hp3,
            ] {
                if preset.maxval > 0 && transform != ColorTransform::None {
                    continue; // transforms need the full 8-bit range
                }
                for interleave in [InterleaveMode::Line, InterleaveMode::Sample] {
                    for near in [0u8, 2] {
                        let info = info(17, 13, 3, 8);
                        let mut data = image(&mut rng, &info, 8);
                        if preset.maxval > 0 {
                            data.iter_mut()
                                .for_each(|v| *v = (*v).min(preset.maxval as u8));
                        }
                        let options = EncodeOptions {
                            near,
                            interleave,
                            preset: Some(preset),
                            restart_interval,
                            color_transform: transform,
                            ..Default::default()
                        };
                        let jls = encode_frame(&data, &info, &options).unwrap();
                        let out = decode_both(&jls, &info);
                        if near == 0 {
                            assert_eq!(out, data, "{options:?}");
                        } else if transform == ColorTransform::None {
                            let ok = data.iter().zip(&out).all(|(a, b)| a.abs_diff(*b) <= near);
                            assert!(ok, "{options:?}");
                        }
                        assert_eq!(read_header(&jls).unwrap().color_transform, transform);
                    }
                }
            }
        }
    }
}

#[test]
fn restart_markers_in_grayscale_and_separate_scans() {
    let mut rng = XorShift(5);
    for interval in [1u16, 3, 64] {
        for (spp, interleave) in [(1, InterleaveMode::None), (3, InterleaveMode::None)] {
            let info = info(20, 31, spp, 16);
            let data = image(&mut rng, &info, 12);
            let options = EncodeOptions {
                precision: 12,
                interleave,
                restart_interval: interval,
                ..Default::default()
            };
            let jls = encode_frame(&data, &info, &options).unwrap();
            assert_eq!(decode_both(&jls, &info), data);
        }
    }
}

#[test]
fn planar_layout_for_colour() {
    let info = info(1, 2, 3, 8);
    let data = vec![1, 2, 3, 4, 5, 6]; // RGB RGB
    for interleave in MODES {
        let options = EncodeOptions {
            interleave,
            ..Default::default()
        };
        let jls = encode_frame(&data, &info, &options).unwrap();
        let o = DecodeOptions {
            layout: PlanarConfiguration::Planar,
            ..Default::default()
        };
        assert_eq!(decode_frame(&jls, &info, &o).unwrap(), [1, 4, 2, 5, 3, 6]);
    }
}

fn sample() -> (FrameInfo, Vec<u8>) {
    let info = info(8, 8, 1, 16);
    let data: Vec<u8> = (0..64u16)
        .flat_map(|i| (i * 50 % 4096).to_le_bytes())
        .collect();
    let options = EncodeOptions {
        precision: 12,
        restart_interval: 3,
        ..Default::default()
    };
    (info, encode_frame(&data, &info, &options).unwrap())
}

fn find(jls: &[u8], marker: u8) -> usize {
    jls.windows(2).position(|w| w == [0xFF, marker]).unwrap()
}

#[test]
fn reads_header() {
    let (_, jls) = sample();
    let h = read_header(&jls).unwrap();
    assert_eq!(
        (h.precision, h.rows, h.columns, h.components, h.near),
        (12, 8, 8, 1, 0)
    );
    assert_eq!(h.interleave, InterleaveMode::None);
}

#[test]
fn rejects_mismatched_streams() {
    let (info, jls) = sample();
    let o = DecodeOptions::default();
    assert_eq!(
        decode_frame(&jls[2..], &info, &o),
        Err(JlsError::MissingSoi)
    );
    for (wrong, field) in [
        (FrameInfo { rows: 9, ..info }, "rows"),
        (FrameInfo { columns: 7, ..info }, "columns"),
        (
            FrameInfo {
                samples_per_pixel: 3,
                ..info
            },
            "components",
        ),
    ] {
        assert!(
            matches!(decode_frame(&jls, &wrong, &o), Err(JlsError::HeaderMismatch { field: f, .. }) if f == field),
            "{field}"
        );
        let mut out = vec![0; wrong.frame_size().unwrap()];
        assert!(decode_frame_into(&jls, &wrong, &o, &mut out).is_err());
    }
    let narrow = FrameInfo {
        bits_allocated: 8,
        ..info
    };
    assert!(matches!(
        decode_frame(&jls, &narrow, &o),
        Err(JlsError::PrecisionTooLarge { precision: 12, .. })
    ));
    assert_eq!(
        decode_frame(
            &jls,
            &FrameInfo {
                bits_allocated: 32,
                ..info
            },
            &o
        ),
        Err(JlsError::UnsupportedBitsAllocated(32))
    );
    let mut out = vec![0; 10];
    assert!(matches!(
        decode_frame_into(&jls, &info, &o, &mut out),
        Err(JlsError::Frame(FrameError::OutputSizeMismatch { .. }))
    ));
}

#[test]
fn rejects_other_processes_and_unsupported_features() {
    let (info, jls) = sample();
    let o = DecodeOptions::default();
    let sof = find(&jls, 0xF7);
    let sos = find(&jls, 0xDA);
    let edit = |at: usize, value: u8| {
        let mut j = jls.clone();
        j[at] = value;
        decode_frame(&j, &info, &o)
    };
    // Baseline, lossless Huffman and the T.870 extensions are different processes.
    for m in [0xC0, 0xC3, 0xF9] {
        assert_eq!(edit(sof + 1, m), Err(JlsError::UnsupportedProcess(m)));
    }
    // SOF: precision, sizes, subsampling.
    assert!(matches!(edit(sof + 4, 1), Err(JlsError::InvalidSegment(_))));
    assert!(matches!(
        edit(sof + 4, 17),
        Err(JlsError::InvalidSegment(_))
    ));
    let mut zero_rows = jls.clone();
    zero_rows[sof + 5..sof + 7].copy_from_slice(&[0, 0]);
    assert!(matches!(
        decode_frame(&zero_rows, &info, &o),
        Err(JlsError::Unsupported(_))
    ));
    assert_eq!(
        edit(sof + 11, 0x21),
        Err(JlsError::Unsupported("component subsampling"))
    );
    // SOS: mapping table, NEAR, ILV, point transform, unknown component.
    assert!(matches!(edit(sos + 6, 1), Err(JlsError::Unsupported(_))));
    assert!(matches!(edit(sos + 8, 3), Err(JlsError::InvalidScan(_))));
    assert_eq!(
        edit(sos + 9, 1),
        Err(JlsError::Unsupported("JPEG-LS point transform"))
    );
    assert!(matches!(edit(sos + 9, 0x10), Err(JlsError::InvalidScan(_))));
    assert!(matches!(edit(sos + 5, 9), Err(JlsError::InvalidScan(_))));
    // NEAR may be up to min(255, MAXVAL / 2): 255 is fine at 12 bits, but
    // 128 is too large at 8 bits.
    // (The data was coded losslessly, so it may fail later as InvalidData.)
    assert!(!matches!(edit(sos + 7, 255), Err(JlsError::InvalidScan(_))));
    let info8 = FrameInfo {
        bits_allocated: 8,
        ..info
    };
    let mut j = encode_frame(&[7; 64], &info8, &EncodeOptions::default()).unwrap();
    let sos8 = find(&j, 0xDA);
    j[sos8 + 7] = 127;
    assert!(!matches!(
        decode_frame(&j, &info8, &o),
        Err(JlsError::InvalidScan(_))
    ));
    j[sos8 + 7] = 128;
    assert!(matches!(
        decode_frame(&j, &info8, &o),
        Err(JlsError::InvalidScan(_))
    ));
}

/// Inserts an LSE segment with the given body right after SOF55.
fn with_lse(jls: &[u8], body: &[u8]) -> Vec<u8> {
    let sof = find(jls, 0xF7);
    let sof_end = sof + 2 + u16::from_be_bytes([jls[sof + 2], jls[sof + 3]]) as usize;
    let mut out = jls[..sof_end].to_vec();
    out.extend_from_slice(&[0xFF, 0xF8]);
    out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(&jls[sof_end..]);
    out
}

#[test]
fn rejects_malformed_lse_segments() {
    let (info, jls) = sample();
    let o = DecodeOptions::default();
    let preset = |maxval: u16, t1: u16, t2: u16, t3: u16, reset: u16| {
        let mut b = vec![1];
        for v in [maxval, t1, t2, t3, reset] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        decode_frame(&with_lse(&jls, &b), &info, &o)
    };
    // Valid: all defaults, and explicit values.
    assert!(preset(0, 0, 0, 0, 0).is_ok());
    assert!(preset(4095, 18, 67, 276, 64).is_ok());
    for (args, what) in [
        ((4096, 0, 0, 0, 0), "MAXVAL above 2^P - 1"),
        ((0, 4096, 0, 0, 0), "T1 above MAXVAL"),
        ((0, 30, 20, 0, 0), "T2 below T1"),
        ((0, 0, 0, 10, 0), "T3 below default T2"),
        ((0, 0, 0, 0, 2), "RESET below 3"),
        ((0, 0, 0, 0, 4096), "RESET above MAXVAL"),
    ] {
        let (m, a, b, c, r) = args;
        assert!(
            matches!(preset(m, a, b, c, r), Err(JlsError::InvalidParameters(_))),
            "{what}"
        );
    }
    let bad = |body: &[u8]| decode_frame(&with_lse(&jls, body), &info, &o);
    assert!(matches!(bad(&[1, 0, 0]), Err(JlsError::InvalidSegment(_))));
    assert!(matches!(bad(&[2, 1, 0, 0]), Err(JlsError::Unsupported(_))));
    assert!(matches!(bad(&[3, 1, 0, 0]), Err(JlsError::Unsupported(_))));
    assert!(matches!(
        bad(&[4, 2, 0, 0, 0, 0]),
        Err(JlsError::Unsupported(_))
    ));
    assert!(matches!(bad(&[9]), Err(JlsError::InvalidSegment(_))));
    assert!(matches!(bad(&[]), Err(JlsError::InvalidSegment(_))));
}

#[test]
fn rejects_malformed_markers() {
    let (info, jls) = sample();
    let o = DecodeOptions::default();
    let sof = find(&jls, 0xF7);
    // Segment length below 2, and past the end of the data.
    let mut j = jls.clone();
    j[sof + 2..sof + 4].copy_from_slice(&[0, 1]);
    assert!(matches!(
        decode_frame(&j, &info, &o),
        Err(JlsError::InvalidSegment(_))
    ));
    j[sof + 2..sof + 4].copy_from_slice(&[0xFF, 0xF0]);
    assert!(decode_frame(&j, &info, &o).is_err());
    // A second frame header.
    let mut two = jls[..sof + 13].to_vec();
    two.extend_from_slice(&jls[sof..]);
    assert!(matches!(
        decode_frame(&two, &info, &o),
        Err(JlsError::InvalidSegment(_))
    ));
    // A scan before the frame header, and no frame at all.
    let sos = find(&jls, 0xDA);
    let mut early = vec![0xFF, 0xD8];
    early.extend_from_slice(&jls[sos..]);
    assert_eq!(
        decode_frame(&early, &info, &o),
        Err(JlsError::MissingFrameHeader)
    );
    assert_eq!(
        read_header(&[0xFF, 0xD8, 0xFF, 0xD9]),
        Err(JlsError::MissingFrameHeader)
    );
    // DRI with a bad length; DNL.
    let dri = find(&jls, 0xDD);
    let mut j = jls.clone();
    j[dri + 3] = 7;
    assert!(decode_frame(&j, &info, &o).is_err());
    let mut j = jls.clone();
    j[dri + 1] = 0xDC;
    assert!(matches!(
        decode_frame(&j, &info, &o),
        Err(JlsError::Unsupported(_))
    ));
    // Unknown HP colour transform id, and the lossy ones.
    for (id, ok) in [(9u8, false), (4, false)] {
        let mut j = jls[..2].to_vec();
        j.extend_from_slice(&[0xFF, 0xE8, 0, 7, b'm', b'r', b'f', b'x', id]);
        j.extend_from_slice(&jls[2..]);
        assert_eq!(decode_frame(&j, &info, &o).is_ok(), ok);
    }
    // A colour transform on a grayscale image.
    let mut j = jls[..2].to_vec();
    j.extend_from_slice(&[0xFF, 0xE8, 0, 7, b'm', b'r', b'f', b'x', 1]);
    j.extend_from_slice(&jls[2..]);
    assert!(matches!(
        decode_frame(&j, &info, &o),
        Err(JlsError::Unsupported(_))
    ));
    // A scan decoding a component twice.
    let end = jls.len() - 2;
    let mut twice = jls[..end].to_vec();
    twice.extend_from_slice(&jls[sos..]);
    assert!(matches!(
        decode_frame(&twice, &info, &o),
        Err(JlsError::InvalidScan(_))
    ));
    // Missing scan.
    let no_scan: Vec<u8> = [&jls[..sos], &[0xFF, 0xD9][..]].concat();
    assert_eq!(
        decode_frame(&no_scan, &info, &o),
        Err(JlsError::IncompleteImage)
    );
}

#[test]
fn strict_mode_rejects_missing_eoi_and_bad_restarts() {
    let (info, jls) = sample();
    let strict = DecodeOptions {
        strict: true,
        ..Default::default()
    };
    let lenient = DecodeOptions::default();
    let no_eoi = &jls[..jls.len() - 2];
    assert!(decode_frame(no_eoi, &info, &lenient).is_ok());
    assert!(decode_frame(no_eoi, &info, &strict).is_err());
    // RST0 renumbered to RST5: lenient accepts, strict rejects.
    let mut j = jls.clone();
    let rst = find(&j, 0xD0);
    j[rst + 1] = 0xD5;
    assert!(decode_frame(&j, &info, &lenient).is_ok());
    assert_eq!(
        decode_frame(&j, &info, &strict),
        Err(JlsError::BadRestartMarker)
    );
    // A missing restart marker is an error in both modes.
    let removed: Vec<u8> = [&jls[..rst], &jls[rst + 2..]].concat();
    assert!(decode_frame(&removed, &info, &lenient).is_err());
}

#[test]
fn encoder_rejects_bad_options() {
    let info = info(4, 4, 1, 8);
    let data = vec![0u8; 16];
    let bad = |o: EncodeOptions| encode_frame(&data, &info, &o).is_err();
    assert!(bad(EncodeOptions {
        precision: 9,
        ..Default::default()
    }));
    assert!(bad(EncodeOptions {
        near: 128,
        ..Default::default()
    }));
    assert!(bad(EncodeOptions {
        color_transform: ColorTransform::Hp1,
        ..Default::default()
    }));
    assert!(bad(EncodeOptions {
        preset: Some(PresetParameters {
            reset: 1,
            ..Default::default()
        }),
        ..Default::default()
    }));
    assert!(encode_frame(&data[1..], &info, &EncodeOptions::default()).is_err());
    let rgb = FrameInfo {
        samples_per_pixel: 3,
        ..info
    };
    assert!(encode_frame(
        &[0; 48],
        &rgb,
        &EncodeOptions {
            interleave: InterleaveMode::Line,
            color_transform: ColorTransform::Hp2,
            preset: Some(PresetParameters {
                maxval: 200,
                ..Default::default()
            }),
            ..Default::default()
        }
    )
    .is_err());
    let small = EncodeOptions {
        preset: Some(PresetParameters {
            maxval: 10,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(encode_frame(&[11; 16], &info, &small).is_err());
}

#[test]
fn limits_are_checked_before_allocating() {
    let (_, jls) = sample();
    let huge = info(u16::MAX, u16::MAX, 3, 16); // ~25 GB
    assert!(matches!(
        decode_frame(&jls, &huge, &DecodeOptions::default()),
        Err(JlsError::Frame(FrameError::FrameTooLarge { .. }))
    ));
    let tight = DecodeOptions {
        limits: Limits {
            max_frame_bytes: 64,
        },
        ..Default::default()
    };
    assert!(matches!(
        decode_frame(&jls, &info(8, 8, 1, 16), &tight),
        Err(JlsError::Frame(FrameError::FrameTooLarge { .. }))
    ));
    // A forged 65535 x 65535 header with a matching (huge) FrameInfo fails
    // on the limit, before any decoding or allocation.
    let mut forged = jls.clone();
    let sof = find(&forged, 0xF7);
    forged[sof + 5..sof + 9].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    assert!(matches!(
        decode_frame(
            &forged,
            &info(u16::MAX, u16::MAX, 1, 16),
            &DecodeOptions::default()
        ),
        Err(JlsError::Frame(FrameError::FrameTooLarge { .. }))
    ));
}

#[test]
fn truncation_at_every_byte_is_an_error_in_strict_mode() {
    let mut rng = XorShift(17);
    for (spp, interleave, near) in [
        (1, InterleaveMode::None, 0),
        (3, InterleaveMode::Line, 2),
        (3, InterleaveMode::Sample, 0),
    ] {
        let info = info(9, 11, spp, 16);
        let data = image(&mut rng, &info, 12);
        let options = EncodeOptions {
            precision: 12,
            near,
            interleave,
            restart_interval: 4,
            ..Default::default()
        };
        let jls = encode_frame(&data, &info, &options).unwrap();
        let strict = DecodeOptions {
            strict: true,
            ..Default::default()
        };
        for cut in 0..jls.len() - 2 {
            assert!(
                decode_frame(&jls[..cut], &info, &strict).is_err(),
                "cut at {cut} accepted"
            );
            let _ = decode_frame(&jls[..cut], &info, &DecodeOptions::default());
            // must not panic
        }
    }
}

/// Random mutations must only ever produce `Ok` or `Err`, never a panic.
/// Runs in debug builds too, where arithmetic overflow would panic.
#[test]
fn random_mutations_never_panic() {
    let mut rng = XorShift(1234);
    let (mut ok, mut err) = (0, 0);
    for i in 0..12_000u64 {
        let spp = if i % 3 == 0 { 3 } else { 1 };
        let bits = if i % 2 == 0 { 16 } else { 8 };
        let info = info(
            1 + rng.below(30) as u16,
            1 + rng.below(30) as u16,
            spp,
            bits,
        );
        let precision = if bits == 16 {
            [12, 16][rng.below(2) as usize]
        } else {
            8
        };
        let data = image(&mut rng, &info, precision);
        let options = EncodeOptions {
            precision,
            near: [0, 0, 1, 3][rng.below(4) as usize],
            interleave: MODES[rng.below(3) as usize],
            restart_interval: [0, 1, 4][rng.below(3) as usize],
            preset: (rng.below(4) == 0).then_some(PresetParameters {
                reset: [3, 64, 255][rng.below(3) as usize],
                ..Default::default()
            }),
            color_transform: if spp == 3 && bits == 8 && rng.below(4) == 0 {
                ColorTransform::Hp3
            } else {
                ColorTransform::None
            },
        };
        let options = if options.color_transform != ColorTransform::None
            && options.interleave == InterleaveMode::None
        {
            EncodeOptions {
                interleave: InterleaveMode::Line,
                ..options
            }
        } else {
            options
        };
        let mut jls = encode_frame(&data, &info, &options).unwrap();
        for _ in 0..1 + rng.below(6) {
            let pos = rng.below(jls.len() as u64) as usize;
            match rng.below(5) {
                0 => jls[pos] = rng.next() as u8,
                1 => jls[pos] ^= 1 << rng.below(8),
                2 => jls.truncate(pos.max(2)),
                3 => jls.insert(pos, rng.next() as u8),
                _ => jls[pos] = 0xFF,
            }
        }
        for strict in [false, true] {
            match decode_frame(
                &jls,
                &info,
                &DecodeOptions {
                    strict,
                    ..Default::default()
                },
            ) {
                Ok(out) => {
                    assert_eq!(out.len(), info.frame_size().unwrap());
                    ok += 1;
                }
                Err(_) => err += 1,
            }
        }
        let _ = read_header(&jls);
    }
    assert!(ok > 100 && err > 100, "ok={ok} err={err}");
}

/// Streams of random bits after a valid header drive the context model
/// into states no encoder produces; they must still never panic.
#[test]
fn random_entropy_data_never_panics() {
    let mut rng = XorShift(99);
    for i in 0..3_000u64 {
        let (precision, bits) = [(8u8, 8u16), (12, 16), (16, 16), (2, 8)][i as usize % 4];
        let spp = if i % 5 == 0 { 3 } else { 1 };
        let info = info(
            1 + rng.below(20) as u16,
            1 + rng.below(20) as u16,
            spp,
            bits,
        );
        let data = image(&mut rng, &info, precision);
        let options = EncodeOptions {
            precision,
            near: [0, 1][rng.below(2) as usize],
            interleave: MODES[rng.below(3) as usize],
            preset: (rng.below(2) == 0).then_some(PresetParameters {
                reset: if precision > 8 { 4095 } else { 255 },
                ..Default::default()
            }),
            ..Default::default()
        };
        let jls = encode_frame(&data, &info, &options).unwrap();
        let sos = find(&jls, 0xDA);
        let start = sos + 2 + u16::from_be_bytes([jls[sos + 2], jls[sos + 3]]) as usize;
        let mut forged = jls[..start].to_vec();
        for _ in 0..rng.below(400) {
            // Random bytes, avoiding markers (0xFF then a byte >= 0x80).
            let b = rng.next() as u8;
            forged.push(if forged.last() == Some(&0xFF) {
                b & 0x7F
            } else {
                b
            });
        }
        forged.extend_from_slice(&[0xFF, 0xD9]);
        let _ = decode_frame(&forged, &info, &DecodeOptions::default());
    }
}
