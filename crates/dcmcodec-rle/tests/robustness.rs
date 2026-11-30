//! Round-trip and hostile-input tests for the RLE codec.

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};
use dcmcodec_rle::{decode_frame, decode_frame_into, encode_frame, DecodeOptions, RleError};

/// Small deterministic PRNG so tests need no extra dependencies.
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

/// Image-like data: mostly runs with occasional noise, like real scans.
fn image_like(rng: &mut XorShift, len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    let mut value = 0u8;
    while v.len() < len {
        match rng.below(4) {
            0 => value = rng.next() as u8,
            1 => v.push(rng.next() as u8),
            _ => {
                let run = 1 + rng.below(200) as usize;
                v.extend(std::iter::repeat(value).take(run));
            }
        }
    }
    v.truncate(len);
    v
}

fn opts(layout: PlanarConfiguration, strict: bool) -> DecodeOptions {
    DecodeOptions {
        layout,
        strict,
        limits: Limits::default(),
    }
}

#[test]
fn round_trips_every_supported_shape() {
    let mut rng = XorShift(0x5EED);
    let shapes = [
        (1, 1),
        (1, 7),
        (7, 1),
        (3, 5),
        (16, 16),
        (31, 129),
        (64, 300),
    ];
    for &(rows, columns) in &shapes {
        for &(spp, bits) in &[(1, 8), (1, 16), (1, 32), (1, 64), (3, 8), (3, 16), (3, 32)] {
            for layout in [
                PlanarConfiguration::Interleaved,
                PlanarConfiguration::Planar,
            ] {
                let info = info(rows, columns, spp, bits);
                let size = info.frame_size().unwrap();
                for data in [
                    image_like(&mut rng, size),
                    (0..size).map(|_| rng.next() as u8).collect(),
                ] {
                    let enc = encode_frame(&data, &info, layout).unwrap();
                    assert_eq!(enc.len() % 2, 0);
                    let dec = decode_frame(&enc, &info, &opts(layout, true)).unwrap();
                    assert_eq!(dec, data, "{info:?} {layout:?}");
                }
            }
        }
    }
}

#[test]
fn layouts_are_transposes_of_each_other() {
    let info = info(2, 2, 3, 8);
    let interleaved: Vec<u8> = (1..=12).collect(); // R G B per pixel
    let enc = encode_frame(&interleaved, &info, PlanarConfiguration::Interleaved).unwrap();
    let planar = decode_frame(&enc, &info, &opts(PlanarConfiguration::Planar, true)).unwrap();
    assert_eq!(planar, [1, 4, 7, 10, 2, 5, 8, 11, 3, 6, 9, 12]);
}

#[test]
fn decode_into_reuses_buffers_and_checks_size() {
    let info = info(4, 4, 1, 16);
    let data: Vec<u8> = (0..32).collect();
    let enc = encode_frame(&data, &info, PlanarConfiguration::Interleaved).unwrap();
    let mut out = vec![0u8; 32];
    decode_frame_into(&enc, &info, &DecodeOptions::default(), &mut out).unwrap();
    assert_eq!(out, data);
    let mut wrong = vec![0u8; 31];
    assert_eq!(
        decode_frame_into(&enc, &info, &DecodeOptions::default(), &mut wrong),
        Err(RleError::Frame(FrameError::OutputSizeMismatch {
            expected: 32,
            actual: 31
        }))
    );
}

/// A valid 8-bit 4x4 frame to corrupt.
fn sample() -> (FrameInfo, Vec<u8>) {
    let info = info(4, 4, 1, 8);
    let data: Vec<u8> = (0..16).map(|i| (i / 3) as u8).collect();
    (
        info,
        encode_frame(&data, &info, PlanarConfiguration::Interleaved).unwrap(),
    )
}

fn set_word(buf: &mut [u8], index: usize, value: u32) {
    buf[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn rejects_malformed_headers() {
    let (info, enc) = sample();
    let o = DecodeOptions::default();

    assert_eq!(
        decode_frame(&enc[..10], &info, &o),
        Err(RleError::TruncatedHeader { len: 10 })
    );

    let mut bad = enc.clone();
    set_word(&mut bad, 0, 3);
    assert_eq!(
        decode_frame(&bad, &info, &o),
        Err(RleError::SegmentCountMismatch {
            expected: 1,
            found: 3
        })
    );

    let mut bad = enc.clone();
    set_word(&mut bad, 0, u32::MAX);
    assert!(matches!(
        decode_frame(&bad, &info, &o),
        Err(RleError::SegmentCountMismatch { .. })
    ));

    let mut bad = enc.clone();
    set_word(&mut bad, 1, 10); // inside the header
    assert_eq!(
        decode_frame(&bad, &info, &o),
        Err(RleError::InvalidSegmentOffset {
            segment: 0,
            offset: 10
        })
    );

    let mut bad = enc.clone();
    set_word(&mut bad, 1, u32::MAX); // far beyond the input
    assert!(matches!(
        decode_frame(&bad, &info, &o),
        Err(RleError::InvalidSegmentOffset { .. })
    ));
}

#[test]
fn rejects_out_of_order_offsets() {
    let info = info(2, 2, 3, 8);
    let data: Vec<u8> = (0..12).collect();
    let mut enc = encode_frame(&data, &info, PlanarConfiguration::Interleaved).unwrap();
    let second = u32::from_le_bytes(enc[8..12].try_into().unwrap());
    set_word(&mut enc, 3, second - 1); // third segment before the second
    assert!(matches!(
        decode_frame(&enc, &info, &DecodeOptions::default()),
        Err(RleError::InvalidSegmentOffset { segment: 2, .. })
    ));
}

#[test]
fn rejects_truncated_segments() {
    let (info, enc) = sample();
    let o = DecodeOptions::default();
    // Cut the data short at every possible point: always an error, never a panic.
    for cut in 64..enc.len() - 1 {
        let r = decode_frame(&enc[..cut], &info, &o);
        assert!(
            matches!(
                r,
                Err(RleError::SegmentTooShort { .. }) | Err(RleError::TruncatedLiteral { .. })
            ),
            "cut at {cut}: {r:?}"
        );
    }
}

#[test]
fn strict_mode_rejects_overruns_lenient_mode_clips() {
    let info = info(1, 4, 1, 8);
    let mut enc = vec![0u8; 64];
    set_word(&mut enc, 0, 1);
    set_word(&mut enc, 1, 64);
    enc.extend_from_slice(&[0xF9, 7]); // repeat 7 x8 into a 4-byte plane
    assert_eq!(
        decode_frame(&enc, &info, &opts(PlanarConfiguration::Interleaved, true)),
        Err(RleError::SegmentOverrun { segment: 0 })
    );
    assert_eq!(
        decode_frame(&enc, &info, &DecodeOptions::default()).unwrap(),
        [7; 4]
    );
}

#[test]
fn limits_are_checked_before_allocating() {
    // A forged header asking for a 65535 x 65535 x RGB x 32-bit frame (~51 GB)
    // must fail immediately without trying to allocate it.
    let info = info(u16::MAX, u16::MAX, 3, 32);
    let enc = vec![0u8; 64];
    assert!(matches!(
        decode_frame(&enc, &info, &DecodeOptions::default()),
        Err(RleError::Frame(FrameError::FrameTooLarge { .. }))
    ));
    assert_eq!(
        decode_frame(&enc, &self::info(1, 1, 3, 64), &DecodeOptions::default()),
        Err(RleError::TooManySegments { needed: 24 })
    );
}

/// Poor man's fuzzing: random mutations of valid streams must only ever
/// produce `Ok` or `Err`, never a panic or out-of-bounds access.
#[test]
fn random_mutations_never_panic() {
    let mut rng = XorShift(42);
    let mut ok = 0usize;
    let mut err = 0usize;
    for iteration in 0..20_000u64 {
        let spp = if iteration % 2 == 0 { 1 } else { 3 };
        let bits = [8, 16, 32][rng.below(3) as usize];
        let info = info(
            1 + rng.below(64) as u16,
            1 + rng.below(64) as u16,
            spp,
            bits,
        );
        let data = image_like(&mut rng, info.frame_size().unwrap());
        let mut enc = encode_frame(&data, &info, PlanarConfiguration::Interleaved).unwrap();

        for _ in 0..1 + rng.below(8) {
            let pos = rng.below(enc.len() as u64) as usize;
            match rng.below(4) {
                0 => enc[pos] = rng.next() as u8,
                1 => enc[pos] ^= 1 << rng.below(8),
                2 => enc.truncate(pos.max(1)),
                _ => enc.insert(pos, rng.next() as u8),
            }
        }
        for strict in [false, true] {
            match decode_frame(&enc, &info, &opts(PlanarConfiguration::Interleaved, strict)) {
                Ok(out) => {
                    assert_eq!(out.len(), info.frame_size().unwrap());
                    ok += 1;
                }
                Err(_) => err += 1,
            }
        }
    }
    // Both paths must be exercised for the test to mean anything.
    assert!(ok > 100 && err > 100, "ok={ok} err={err}");
}
