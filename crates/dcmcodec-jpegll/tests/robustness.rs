//! Round-trip and hostile-input tests for the JPEG Lossless codec.

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};
use dcmcodec_jpegll::{
    decode_frame, encode_frame, read_header, DecodeOptions, EncodeOptions, JpegError,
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

/// Smooth image-like data with noise, `precision` bits per sample.
fn image(rng: &mut XorShift, info: &FrameInfo, precision: u8) -> Vec<u8> {
    let max = (1u32 << precision) - 1;
    let n = info.rows as usize * info.columns as usize * info.samples_per_pixel as usize;
    let mut v = Vec::new();
    let mut level = rng.below(max as u64 + 1) as i64;
    for i in 0..n {
        level += rng.below(9) as i64 - 4;
        if rng.below(50) == 0 || i % 97 == 0 {
            level = rng.below(max as u64 + 1) as i64; // edges
        }
        let s = level.clamp(0, max as i64) as u16;
        if info.bits_allocated == 16 {
            v.extend_from_slice(&s.to_le_bytes());
        } else {
            v.push(s as u8);
        }
    }
    v
}

#[test]
fn round_trips_every_predictor_precision_and_layout() {
    let mut rng = XorShift(7);
    let shapes = [(1, 1), (1, 9), (9, 1), (5, 7), (33, 64)];
    for &(rows, columns) in &shapes {
        for &(spp, bits) in &[(1u16, 8u16), (1, 16), (3, 8), (3, 16)] {
            for predictor in 1..=7 {
                for precision in [2u8, 7, 8, 12, 16] {
                    if precision as u16 > bits {
                        continue;
                    }
                    for (restart_rows, interleaved) in
                        [(0, true), (2, true), (0, false), (3, false)]
                    {
                        let info = info(rows, columns, spp, bits);
                        let data = image(&mut rng, &info, precision);
                        let options = EncodeOptions {
                            predictor,
                            precision,
                            restart_rows,
                            interleaved,
                            ..Default::default()
                        };
                        let jpeg = encode_frame(&data, &info, &options).unwrap();
                        for strict in [false, true] {
                            let o = DecodeOptions {
                                strict,
                                ..Default::default()
                            };
                            let out = decode_frame(&jpeg, &info, &o)
                                .unwrap_or_else(|e| panic!("{info:?} {options:?}: {e}"));
                            assert_eq!(out, data, "{info:?} {options:?}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn point_transform_drops_low_bits() {
    let mut rng = XorShift(9);
    let info = info(16, 16, 1, 16);
    let data = image(&mut rng, &info, 12);
    for pt in 1..4u8 {
        let options = EncodeOptions {
            predictor: 4,
            precision: 12,
            point_transform: pt,
            ..Default::default()
        };
        let jpeg = encode_frame(&data, &info, &options).unwrap();
        let out = decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap();
        let expected: Vec<u8> = data
            .chunks_exact(2)
            .flat_map(|b| ((u16::from_le_bytes([b[0], b[1]]) >> pt) << pt).to_le_bytes())
            .collect();
        assert_eq!(out, expected);
    }
}

#[test]
fn planar_layout_for_colour() {
    let info = info(1, 2, 3, 8);
    let data = vec![1, 2, 3, 4, 5, 6]; // RGB RGB
    let jpeg = encode_frame(&data, &info, &EncodeOptions::default()).unwrap();
    let o = DecodeOptions {
        layout: PlanarConfiguration::Planar,
        ..Default::default()
    };
    assert_eq!(decode_frame(&jpeg, &info, &o).unwrap(), [1, 4, 2, 5, 3, 6]);
}

fn sample() -> (FrameInfo, Vec<u8>) {
    let info = info(8, 8, 1, 16);
    let data: Vec<u8> = (0..64u16).flat_map(|i| (i * 50).to_le_bytes()).collect();
    let options = EncodeOptions {
        precision: 12,
        ..Default::default()
    };
    (info, encode_frame(&data, &info, &options).unwrap())
}

#[test]
fn reads_header() {
    let (_, jpeg) = sample();
    let h = read_header(&jpeg).unwrap();
    assert_eq!(
        (h.precision, h.rows, h.columns, h.components),
        (12, 8, 8, 1)
    );
}

#[test]
fn rejects_mismatched_and_unsupported_streams() {
    let (info, jpeg) = sample();
    let o = DecodeOptions::default();
    assert_eq!(
        decode_frame(&jpeg[2..], &info, &o),
        Err(JpegError::MissingSoi)
    );
    let wrong = FrameInfo { rows: 9, ..info };
    assert!(matches!(
        decode_frame(&jpeg, &wrong, &o),
        Err(JpegError::HeaderMismatch { field: "rows", .. })
    ));
    let narrow = FrameInfo {
        bits_allocated: 8,
        ..info
    };
    assert!(matches!(
        decode_frame(&jpeg, &narrow, &o),
        Err(JpegError::Frame(_))
            | Err(JpegError::HeaderMismatch { .. })
            | Err(JpegError::PrecisionTooLarge { .. })
    ));
    assert_eq!(
        decode_frame(
            &jpeg,
            &FrameInfo {
                bits_allocated: 32,
                ..info
            },
            &o
        ),
        Err(JpegError::UnsupportedBitsAllocated(32))
    );

    // Baseline JPEG (SOF0) is a different process.
    let mut baseline = jpeg.clone();
    let sof = baseline.windows(2).position(|w| w == [0xFF, 0xC3]).unwrap();
    baseline[sof + 1] = 0xC0;
    assert_eq!(
        decode_frame(&baseline, &info, &o),
        Err(JpegError::UnsupportedProcess(0xC0))
    );
}

#[test]
fn limits_are_checked_before_allocating() {
    let (_, jpeg) = sample();
    let huge = info(u16::MAX, u16::MAX, 3, 16); // ~25 GB
    assert!(matches!(
        decode_frame(&jpeg, &huge, &DecodeOptions::default()),
        Err(JpegError::Frame(FrameError::FrameTooLarge { .. }))
    ));
    let tight = DecodeOptions {
        limits: Limits {
            max_frame_bytes: 64,
        },
        ..Default::default()
    };
    assert!(matches!(
        decode_frame(&jpeg, &info(8, 8, 1, 16), &tight),
        Err(JpegError::Frame(_))
    ));
}

#[test]
fn truncation_at_every_byte_is_an_error_in_strict_mode() {
    let (info, jpeg) = sample();
    let strict = DecodeOptions {
        strict: true,
        ..Default::default()
    };
    for cut in 0..jpeg.len() - 2 {
        assert!(
            decode_frame(&jpeg[..cut], &info, &strict).is_err(),
            "cut at {cut} accepted"
        );
        let _ = decode_frame(&jpeg[..cut], &info, &DecodeOptions::default()); // must not panic
    }
}

/// Random mutations must only ever produce `Ok` or `Err`, never a panic.
#[test]
fn random_mutations_never_panic() {
    let mut rng = XorShift(1234);
    let (mut ok, mut err) = (0, 0);
    for i in 0..10_000u64 {
        let spp = if i % 3 == 0 { 3 } else { 1 };
        let bits = if i % 2 == 0 { 16 } else { 8 };
        let info = info(
            1 + rng.below(40) as u16,
            1 + rng.below(40) as u16,
            spp,
            bits,
        );
        let precision = if bits == 16 { 12 } else { 8 };
        let data = image(&mut rng, &info, precision);
        let options = EncodeOptions {
            predictor: 1 + rng.below(7) as u8,
            precision,
            restart_rows: [0, 1, 4][rng.below(3) as usize],
            interleaved: rng.below(2) == 0,
            ..Default::default()
        };
        let mut jpeg = encode_frame(&data, &info, &options).unwrap();
        for _ in 0..1 + rng.below(6) {
            let pos = rng.below(jpeg.len() as u64) as usize;
            match rng.below(4) {
                0 => jpeg[pos] = rng.next() as u8,
                1 => jpeg[pos] ^= 1 << rng.below(8),
                2 => jpeg.truncate(pos.max(2)),
                _ => jpeg.insert(pos, rng.next() as u8),
            }
        }
        for strict in [false, true] {
            match decode_frame(
                &jpeg,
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
    }
    assert!(ok > 100 && err > 100, "ok={ok} err={err}");
}
