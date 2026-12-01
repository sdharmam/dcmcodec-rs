//! Hostile-input and API tests for the JPEG baseline/extended decoder.
//!
//! The streams in testdata/jpeg/streams come from libjpeg-turbo's cjpeg (see
//! scripts/make_jpeg_testdata.sh); their decodes are checked against
//! libjpeg-turbo by the CLI's reference test. Here they are the raw material
//! for malformed, truncated and mutated input.

use std::path::PathBuf;

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};
use dcmcodec_jpeg::{
    decode_frame, decode_frame_into, read_header, ColorOutput, ColorSpace, DecodeOptions,
    JpegError, Process,
};

fn stream(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/jpeg/streams")
        .join(name);
    std::fs::read(path).unwrap()
}

const STREAMS: [&str; 6] = [
    "us_420_q90.jpg",
    "us_mixed_q90.jpg",
    "us_420_3scans.jpg",
    "us_422_2scans_restart.jpg",
    "us12_420_q90.jpg",
    "ct12_gray_q75.jpg",
];

/// The DICOM description matching a stream's own header.
fn info_for(jpeg: &[u8]) -> FrameInfo {
    let h = read_header(jpeg).unwrap();
    FrameInfo {
        rows: h.rows,
        columns: h.columns,
        samples_per_pixel: h.components as u16,
        bits_allocated: if h.precision == 8 { 8 } else { 16 },
    }
}

fn strict() -> DecodeOptions {
    DecodeOptions {
        strict: true,
        ..Default::default()
    }
}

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

/// A stream split into its marker segments before the first scan, and
/// everything from the first SOS on.
struct Parts {
    segments: Vec<(u8, Vec<u8>)>,
    rest: Vec<u8>,
}

fn split(jpeg: &[u8]) -> Parts {
    let mut i = 2;
    let mut segments = Vec::new();
    loop {
        assert_eq!(jpeg[i], 0xFF);
        let m = jpeg[i + 1];
        if m == 0xDA {
            return Parts {
                segments,
                rest: jpeg[i..].to_vec(),
            };
        }
        let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        segments.push((m, jpeg[i + 4..i + 2 + len].to_vec()));
        i += 2 + len;
    }
}

impl Parts {
    fn join(&self) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        for (m, body) in &self.segments {
            v.extend_from_slice(&[0xFF, *m]);
            v.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
            v.extend_from_slice(body);
        }
        v.extend_from_slice(&self.rest);
        v
    }

    fn segment(&mut self, marker: u8) -> &mut Vec<u8> {
        &mut self
            .segments
            .iter_mut()
            .find(|(m, _)| *m == marker)
            .unwrap_or_else(|| panic!("no marker {marker:02X}"))
            .1
    }

    /// The first SOS segment's body.
    fn sos(&mut self) -> &mut [u8] {
        let len = u16::from_be_bytes([self.rest[2], self.rest[3]]) as usize;
        &mut self.rest[4..2 + len]
    }
}

/// Applies `edit` to the first stream and decodes it with the stream's own
/// description.
fn edited(name: &str, edit: impl FnOnce(&mut Parts)) -> Result<Vec<u8>, JpegError> {
    let original = stream(name);
    let info = info_for(&original);
    let mut parts = split(&original);
    edit(&mut parts);
    decode_frame(&parts.join(), &info, &DecodeOptions::default())
}

#[test]
fn every_stream_decodes_in_strict_mode() {
    for name in STREAMS {
        let jpeg = stream(name);
        let info = info_for(&jpeg);
        let lenient = decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap();
        assert_eq!(
            decode_frame(&jpeg, &info, &strict()).unwrap(),
            lenient,
            "{name}"
        );
        let mut out = vec![0u8; lenient.len()];
        decode_frame_into(&jpeg, &info, &DecodeOptions::default(), &mut out).unwrap();
        assert_eq!(out, lenient, "{name}");
    }
}

#[test]
fn header_is_reported() {
    let h = read_header(&stream("us12_420_q90.jpg")).unwrap();
    assert_eq!(h.process, Process::Extended);
    assert_eq!(
        (h.precision, h.rows, h.columns, h.components),
        (12, 77, 131, 3)
    );
    assert_eq!(&h.sampling[..3], &[(2, 2), (1, 1), (1, 1)]);
    assert_eq!(h.color_space, ColorSpace::YCbCr);
    assert!(h.jfif);
    assert_eq!(h.adobe_transform, None);
    let h = read_header(&stream("ct12_gray_q75.jpg")).unwrap();
    assert_eq!((h.components, h.color_space), (1, ColorSpace::Grayscale));
}

#[test]
fn one_scan_per_component_matches_one_interleaved_scan() {
    // Same encoder settings, so the same quantised coefficients.
    let a = stream("us_420_q90.jpg");
    let b = stream("us_420_3scans.jpg");
    let info = info_for(&a);
    for color in [ColorOutput::Stored, ColorOutput::Rgb] {
        let o = DecodeOptions {
            color,
            ..Default::default()
        };
        assert_eq!(
            decode_frame(&a, &info, &o).unwrap(),
            decode_frame(&b, &info, &o).unwrap()
        );
    }
}

#[test]
fn colour_space_follows_jfif_adobe_and_component_ids() {
    let name = "us_420_q90.jpg";
    let base = stream(name);
    let info = info_for(&base);
    let rgb_opts = DecodeOptions {
        color: ColorOutput::Rgb,
        ..Default::default()
    };
    let stored = decode_frame(&base, &info, &DecodeOptions::default()).unwrap();
    let converted = decode_frame(&base, &info, &rgb_opts).unwrap();
    assert_ne!(stored, converted);

    type Variant = (&'static str, fn(&mut Parts), ColorSpace);
    let variants: [Variant; 4] = [
        // No JFIF marker, ids 1, 2, 3: YCbCr.
        (
            "no JFIF",
            |p| p.segments.retain(|(m, _)| *m != 0xE0),
            ColorSpace::YCbCr,
        ),
        // No JFIF marker and ids R, G, B: RGB.
        (
            "ids RGB",
            |p| {
                p.segments.retain(|(m, _)| *m != 0xE0);
                rename_components(p, *b"RGB");
            },
            ColorSpace::Rgb,
        ),
        // Adobe APP14 with transform 0: RGB, whatever the ids say.
        (
            "Adobe 0",
            |p| {
                p.segments.retain(|(m, _)| *m != 0xE0);
                p.segments.insert(0, (0xEE, adobe(0)));
            },
            ColorSpace::Rgb,
        ),
        // JFIF wins over Adobe transform 0.
        (
            "JFIF + Adobe 0",
            |p| p.segments.insert(1, (0xEE, adobe(0))),
            ColorSpace::YCbCr,
        ),
    ];
    for (what, edit, expected) in variants {
        let mut parts = split(&base);
        edit(&mut parts);
        let jpeg = parts.join();
        assert_eq!(read_header(&jpeg).unwrap().color_space, expected, "{what}");
        let s = decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap();
        let r = decode_frame(&jpeg, &info, &rgb_opts).unwrap();
        // The stored components never depend on the markers.
        assert_eq!(s, stored, "{what}");
        if expected == ColorSpace::Rgb {
            assert_eq!(r, stored, "{what}: an RGB stream must not be converted");
        } else {
            assert_eq!(r, converted, "{what}");
        }
    }
    // Adobe transform 1 (YCbCr) without JFIF.
    let mut parts = split(&base);
    parts.segments.retain(|(m, _)| *m != 0xE0);
    rename_components(&mut parts, *b"RGB");
    parts.segments.insert(0, (0xEE, adobe(1)));
    let h = read_header(&parts.join()).unwrap();
    assert_eq!(
        (h.color_space, h.adobe_transform),
        (ColorSpace::YCbCr, Some(1))
    );
}

fn adobe(transform: u8) -> Vec<u8> {
    let mut v = b"Adobe".to_vec();
    v.extend_from_slice(&[0, 100, 0, 0, 0, 0, transform]);
    v
}

fn rename_components(p: &mut Parts, ids: [u8; 3]) {
    let sof = p.segment(0xC0);
    for (i, id) in ids.iter().enumerate() {
        sof[6 + 3 * i] = *id;
    }
    let sos = p.sos();
    for (i, id) in ids.iter().enumerate() {
        sos[1 + 2 * i] = *id;
    }
}

#[test]
fn planar_layout_rearranges_the_samples() {
    for name in ["us_mixed_q90.jpg", "us12_420_q90.jpg"] {
        let jpeg = stream(name);
        let info = info_for(&jpeg);
        let bytes = info.bits_allocated as usize / 8;
        let i = decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap();
        let p = decode_frame(
            &jpeg,
            &info,
            &DecodeOptions {
                layout: PlanarConfiguration::Planar,
                ..Default::default()
            },
        )
        .unwrap();
        let n = i.len() / 3 / bytes;
        for x in 0..n {
            for c in 0..3 {
                assert_eq!(
                    i[(x * 3 + c) * bytes..][..bytes],
                    p[(c * n + x) * bytes..][..bytes]
                );
            }
        }
    }
}

#[test]
fn eight_bit_samples_widen_into_sixteen_bit_containers() {
    let jpeg = stream("us_420_q90.jpg");
    let mut info = info_for(&jpeg);
    let narrow = decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap();
    info.bits_allocated = 16;
    let wide = decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap();
    let widened: Vec<u8> = narrow.iter().flat_map(|&b| [b, 0]).collect();
    assert_eq!(wide, widened);
}

#[test]
fn dicom_header_must_match() {
    let jpeg = stream("us_420_q90.jpg");
    let info = info_for(&jpeg);
    let o = DecodeOptions::default();
    let cases = [
        (FrameInfo { rows: 78, ..info }, "rows"),
        (
            FrameInfo {
                columns: 130,
                ..info
            },
            "columns",
        ),
        (
            FrameInfo {
                samples_per_pixel: 1,
                ..info
            },
            "components",
        ),
    ];
    for (bad, field) in cases {
        assert!(
            matches!(decode_frame(&jpeg, &bad, &o), Err(JpegError::HeaderMismatch { field: f, .. }) if f == field),
            "{field}"
        );
    }
    let jpeg12 = stream("us12_420_q90.jpg");
    let narrow = FrameInfo {
        bits_allocated: 8,
        ..info_for(&jpeg12)
    };
    assert_eq!(
        decode_frame(&jpeg12, &narrow, &o),
        Err(JpegError::PrecisionTooLarge {
            precision: 12,
            bits_allocated: 8
        })
    );
    let odd = FrameInfo {
        bits_allocated: 12,
        ..info
    };
    assert_eq!(
        decode_frame(&jpeg, &odd, &o),
        Err(JpegError::UnsupportedBitsAllocated(12))
    );
}

#[test]
fn limits_are_checked_before_allocating() {
    let jpeg = stream("us_420_q90.jpg");
    let info = info_for(&jpeg);
    let tight = DecodeOptions {
        limits: Limits {
            max_frame_bytes: 1000,
        },
        ..Default::default()
    };
    assert!(matches!(
        decode_frame(&jpeg, &info, &tight),
        Err(JpegError::Frame(FrameError::FrameTooLarge { .. }))
    ));
    // A forged 65535 x 65535 colour frame is refused up front, even with a
    // matching (equally forged) DICOM header.
    let mut parts = split(&jpeg);
    let sof = parts.segment(0xC0);
    sof[1..5].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    let huge = FrameInfo {
        rows: u16::MAX,
        columns: u16::MAX,
        ..info
    };
    let o = DecodeOptions {
        limits: Limits {
            max_frame_bytes: 64 << 20,
        },
        ..Default::default()
    };
    assert!(matches!(
        decode_frame(&parts.join(), &huge, &o),
        Err(JpegError::Frame(FrameError::FrameTooLarge { .. }))
    ));
    let mut small = vec![0u8; 10];
    assert!(matches!(
        decode_frame_into(&jpeg, &info, &DecodeOptions::default(), &mut small),
        Err(JpegError::Frame(FrameError::OutputSizeMismatch { .. }))
    ));
}

#[test]
fn other_processes_are_rejected() {
    for marker in [
        0xC2u8, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF,
    ] {
        let r = edited("us_420_q90.jpg", |p| {
            p.segments.iter_mut().find(|(m, _)| *m == 0xC0).unwrap().0 = marker;
        });
        assert_eq!(
            r,
            Err(JpegError::UnsupportedProcess(marker)),
            "{marker:02X}"
        );
        let mut parts = split(&stream("us_420_q90.jpg"));
        parts
            .segments
            .iter_mut()
            .find(|(m, _)| *m == 0xC0)
            .unwrap()
            .0 = marker;
        assert_eq!(
            read_header(&parts.join()),
            Err(JpegError::UnsupportedProcess(marker))
        );
    }
    // Arithmetic-coding tables, DNL and hierarchical markers.
    let r = edited("us_420_q90.jpg", |p| {
        p.segments.push((0xCC, vec![0x00, 0x10]))
    });
    assert_eq!(r, Err(JpegError::UnsupportedProcess(0xCC)));
    let r = edited("us_420_q90.jpg", |p| p.segments.push((0xDC, vec![0, 77])));
    assert!(matches!(r, Err(JpegError::Unsupported(_))));
    let r = edited("us_420_q90.jpg", |p| {
        p.segments.insert(0, (0xDE, vec![8, 0, 77, 0, 131, 3]))
    });
    assert!(matches!(r, Err(JpegError::Unsupported(_))));
}

#[test]
fn malformed_frame_headers_are_rejected() {
    type Edit = fn(&mut Vec<u8>);
    let cases: [(&str, Edit); 11] = [
        ("precision 9", |s| s[0] = 9),
        ("precision 16", |s| s[0] = 16),
        ("zero rows (DNL)", |s| s[1..3].copy_from_slice(&[0, 0])),
        ("zero columns", |s| s[3..5].copy_from_slice(&[0, 0])),
        ("zero components", |s| s[5] = 0),
        ("five components", |s| s[5] = 5),
        ("short", |s| s.truncate(10)),
        ("sampling 0", |s| s[7] = 0x01),
        ("sampling 5", |s| s[7] = 0x51),
        ("quant table 4", |s| s[8] = 4),
        ("duplicate id", |s| s[9] = s[6]),
    ];
    for (what, edit) in cases {
        let r = edited("us_420_q90.jpg", |p| edit(p.segment(0xC0)));
        assert!(r.is_err(), "{what}: {r:?}");
        let mut parts = split(&stream("us_420_q90.jpg"));
        edit(parts.segment(0xC0));
        assert!(read_header(&parts.join()).is_err(), "{what}");
    }
    // Y 3x1 with chroma 2x1: upsampling by 3/2 is not supported.
    let r = edited("us_420_q90.jpg", |p| {
        let s = p.segment(0xC0);
        s[7] = 0x31;
        s[10] = 0x21;
    });
    assert!(matches!(r, Err(JpegError::Unsupported(_))), "{r:?}");
    // 12-bit SOF0 is accepted leniently, refused in strict mode.
    let jpeg = stream("us12_420_q90.jpg");
    let info = info_for(&jpeg);
    let mut parts = split(&jpeg);
    parts
        .segments
        .iter_mut()
        .find(|(m, _)| *m == 0xC1)
        .unwrap()
        .0 = 0xC0;
    let baseline12 = parts.join();
    assert_eq!(
        decode_frame(&baseline12, &info, &DecodeOptions::default()),
        decode_frame(&jpeg, &info, &DecodeOptions::default())
    );
    assert!(decode_frame(&baseline12, &info, &strict()).is_err());
    // Two frame headers.
    let r = edited("us_420_q90.jpg", |p| {
        let sof = p.segment(0xC0).clone();
        p.segments.push((0xC0, sof));
    });
    assert!(matches!(r, Err(JpegError::InvalidSegment(_))));
}

#[test]
fn malformed_tables_are_rejected() {
    // DQT: bad precision, bad id, short, empty.
    let dqt_cases: [fn(&mut Vec<u8>); 4] = [
        |s| s[0] = 0x20,
        |s| s[0] = 0x04,
        |s| s.truncate(40),
        |s| s.clear(),
    ];
    for (i, edit) in dqt_cases.into_iter().enumerate() {
        let r = edited("us_420_q90.jpg", |p| edit(p.segment(0xDB)));
        assert!(r.is_err(), "DQT case {i}: {r:?}");
    }
    // DHT: overfull, bad class, bad id, short, symbol count past the end,
    // DC symbol above 15.
    let dht_cases: [fn(&mut Vec<u8>); 6] = [
        |s| s[1] = 3,
        |s| s[0] = 0x20,
        |s| s[0] = 0x04,
        |s| s.truncate(10),
        |s| s[16] = 200,
        |s| {
            s[0] = 0x00;
            let total: usize = s[1..17].iter().map(|&c| c as usize).sum();
            s[17 + total - 1] = 16;
        },
    ];
    for (i, edit) in dht_cases.into_iter().enumerate() {
        let r = edited("us_420_q90.jpg", |p| edit(p.segment(0xC4)));
        assert!(r.is_err(), "DHT case {i}: {r:?}");
    }
    // Segment lengths: below 2, and past the end of the data.
    let jpeg = stream("us_420_q90.jpg");
    let info = info_for(&jpeg);
    let mut bad = jpeg.clone();
    bad[4..6].copy_from_slice(&[0, 1]);
    assert!(decode_frame(&bad, &info, &DecodeOptions::default()).is_err());
    bad[4..6].copy_from_slice(&[0xFF, 0xF0]);
    assert_eq!(
        decode_frame(&bad, &info, &DecodeOptions::default()),
        Err(JpegError::Truncated)
    );
    assert_eq!(
        decode_frame(&[0xFF, 0xD9], &info, &DecodeOptions::default()),
        Err(JpegError::MissingSoi)
    );
    // A DRI with the wrong length.
    let r = edited("us_420_q90.jpg", |p| p.segments.push((0xDD, vec![0, 1, 2])));
    assert!(matches!(r, Err(JpegError::InvalidSegment(_))));
    // Missing tables.
    let r = edited("us_420_q90.jpg", |p| p.segments.retain(|(m, _)| *m != 0xDB));
    assert!(matches!(r, Err(JpegError::MissingQuantTable(_))), "{r:?}");
    let r = edited("us_420_q90.jpg", |p| p.segments.retain(|(m, _)| *m != 0xC4));
    assert!(matches!(r, Err(JpegError::MissingHuffmanTable(_))), "{r:?}");
    let r = edited("us_420_q90.jpg", |p| p.segments.retain(|(m, _)| *m != 0xC0));
    assert_eq!(r, Err(JpegError::MissingFrameHeader));
}

#[test]
fn sixteen_bit_quant_tables_decode_like_eight_bit_ones() {
    let jpeg = stream("us_420_q90.jpg");
    let info = info_for(&jpeg);
    let mut parts = split(&jpeg);
    for (m, body) in parts.segments.iter_mut() {
        if *m != 0xDB {
            continue;
        }
        let mut wide = Vec::new();
        let mut i = 0;
        while i < body.len() {
            wide.push(0x10 | (body[i] & 0x0F));
            for &q in &body[i + 1..i + 65] {
                wide.extend_from_slice(&(q as u16).to_be_bytes());
            }
            i += 65;
        }
        *body = wide;
    }
    assert_eq!(
        decode_frame(&parts.join(), &info, &DecodeOptions::default()).unwrap(),
        decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap()
    );
}

#[test]
fn malformed_scan_headers_are_rejected() {
    type Edit = fn(&mut [u8]);
    let cases: [(&str, Edit); 6] = [
        ("zero components", |s| s[0] = 0),
        ("four components", |s| s[0] = 4),
        ("unknown component", |s| s[1] = 99),
        ("component twice", |s| s[3] = s[1]),
        ("DC table 3 undefined", |s| s[2] = 0x30),
        ("AC table 7", |s| s[2] = 0x07),
    ];
    for (what, edit) in cases {
        let r = edited("us_420_q90.jpg", |p| edit(p.sos()));
        assert!(r.is_err(), "{what}: {r:?}");
    }
    // More than 10 blocks per MCU: Y 4x3 + 2 chroma blocks.
    let r = edited("us_420_q90.jpg", |p| p.segment(0xC0)[7] = 0x43);
    assert_eq!(
        r,
        Err(JpegError::InvalidScan("MCU has more than 10 blocks"))
    );
    // A component decoded twice (the 3-scan stream with scan 2 naming Y).
    let jpeg = stream("us_420_3scans.jpg");
    let info = info_for(&jpeg);
    let mut bad = jpeg.clone();
    let second = find_sos(&jpeg, 1);
    bad[second + 5] = bad[find_sos(&jpeg, 0) + 5];
    assert_eq!(
        decode_frame(&bad, &info, &DecodeOptions::default()),
        Err(JpegError::InvalidScan(
            "component already decoded by an earlier scan"
        ))
    );
    // A scan missing: every component must be decoded.
    let third = find_sos(&jpeg, 2);
    let mut cut = jpeg[..third].to_vec();
    cut.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(
        decode_frame(&cut, &info, &DecodeOptions::default()),
        Err(JpegError::IncompleteImage)
    );
    // Non-sequential scan parameters: tolerated leniently, refused strictly.
    let jpeg = stream("us_420_q90.jpg");
    let info = info_for(&jpeg);
    let mut parts = split(&jpeg);
    let sos = parts.sos();
    let n = sos.len();
    sos[n - 2] = 0; // Se = 0
    let se0 = parts.join();
    assert_eq!(
        decode_frame(&se0, &info, &DecodeOptions::default()),
        decode_frame(&jpeg, &info, &DecodeOptions::default())
    );
    assert!(matches!(
        decode_frame(&se0, &info, &strict()),
        Err(JpegError::InvalidScan(_))
    ));
}

/// Offset of the `n`th SOS marker.
fn find_sos(jpeg: &[u8], n: usize) -> usize {
    (0..jpeg.len() - 1)
        .filter(|&i| jpeg[i] == 0xFF && jpeg[i + 1] == 0xDA)
        .nth(n)
        .unwrap()
}

#[test]
fn restart_markers_are_checked() {
    let jpeg = stream("us_422_2scans_restart.jpg");
    let info = info_for(&jpeg);
    let good = decode_frame(&jpeg, &info, &strict()).unwrap();
    let rst: Vec<usize> = (0..jpeg.len() - 1)
        .filter(|&i| jpeg[i] == 0xFF && (0xD0..=0xD7).contains(&jpeg[i + 1]))
        .collect();
    assert!(rst.len() > 10, "stream should have restart markers");
    // Out of sequence: lenient decodes it the same, strict refuses.
    let mut bad = jpeg.clone();
    bad[rst[3] + 1] = 0xD0 + (bad[rst[3] + 1] - 0xD0 + 1) % 8;
    assert_eq!(
        decode_frame(&bad, &info, &DecodeOptions::default()).unwrap(),
        good
    );
    assert_eq!(
        decode_frame(&bad, &info, &strict()),
        Err(JpegError::BadRestartMarker)
    );
    // Missing altogether.
    let mut gone = jpeg[..rst[3]].to_vec();
    gone.extend_from_slice(&jpeg[rst[3] + 2..]);
    assert!(decode_frame(&gone, &info, &strict()).is_err());
    assert!(decode_frame(&gone, &info, &DecodeOptions::default()).is_err());
}

#[test]
fn missing_eoi_and_early_end_are_tolerated_unless_strict() {
    let jpeg = stream("us_420_q90.jpg");
    let info = info_for(&jpeg);
    let eoi = jpeg.windows(2).rposition(|w| w == [0xFF, 0xD9]).unwrap();
    let no_eoi = &jpeg[..eoi];
    let good = decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap();
    assert_eq!(
        decode_frame(no_eoi, &info, &DecodeOptions::default()).unwrap(),
        good
    );
    assert!(decode_frame(no_eoi, &info, &strict()).is_err());
    // Half the entropy-coded data: lenient pads with zero bits, as libjpeg
    // does; strict refuses.
    let half = &jpeg[..jpeg.len() / 2 + 200];
    assert!(decode_frame(half, &info, &DecodeOptions::default()).is_ok());
    assert_eq!(
        decode_frame(half, &info, &strict()),
        Err(JpegError::PrematureEnd)
    );
}

#[test]
fn truncation_at_every_byte_never_panics() {
    for name in STREAMS {
        let jpeg = stream(name);
        let info = info_for(&jpeg);
        for len in 0..jpeg.len() {
            for o in [DecodeOptions::default(), strict()] {
                let _ = decode_frame(&jpeg[..len], &info, &o);
            }
            let _ = read_header(&jpeg[..len]);
        }
    }
}

#[test]
fn random_mutations_never_panic() {
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
    let streams: Vec<(Vec<u8>, FrameInfo)> = STREAMS
        .iter()
        .map(|n| {
            let s = stream(n);
            let i = info_for(&s);
            (s, i)
        })
        .collect();
    let mut decoded = 0;
    for round in 0..12_000 {
        let (base, info) = &streams[round % streams.len()];
        let mut data = base.clone();
        for _ in 0..1 + rng.below(4) {
            // Mostly the headers, where the interesting checks are.
            let limit = if rng.below(2) == 0 {
                700.min(data.len())
            } else {
                data.len()
            };
            let at = rng.below(limit as u64) as usize;
            match rng.below(5) {
                0 => data[at] = rng.next() as u8,
                1 => data[at] ^= 1 << rng.below(8),
                2 => data[at] = [0x00, 0xFF, 0x01, 0x10, 0x11][rng.below(5) as usize],
                3 => {
                    data.remove(at);
                }
                _ => data.insert(at, rng.next() as u8),
            }
        }
        let o = DecodeOptions {
            strict: round % 3 == 0,
            color: if round % 2 == 0 {
                ColorOutput::Rgb
            } else {
                ColorOutput::Stored
            },
            ..Default::default()
        };
        if let Ok(h) = read_header(&data) {
            // Decode with the mutated header's own size too, so that
            // mutations of the dimensions and sampling factors are decoded
            // rather than rejected by the DICOM check.
            let own = FrameInfo {
                rows: h.rows,
                columns: h.columns,
                samples_per_pixel: h.components as u16,
                bits_allocated: 16,
            };
            let small = DecodeOptions {
                limits: Limits {
                    max_frame_bytes: 4 << 20,
                },
                ..o
            };
            if decode_frame(&data, &own, &small).is_ok() {
                decoded += 1;
            }
        }
        let _ = decode_frame(&data, info, &o);
    }
    // Most single-byte changes in entropy-coded data still decode.
    assert!(decoded > 1000, "only {decoded} mutated streams decoded");
}

#[test]
fn random_entropy_data_never_panics() {
    // Valid headers followed by random bytes: exercises the Huffman decoder
    // and coefficient handling (including runs past the end of a block).
    let mut rng = XorShift(0xDEAD_BEEF_CAFE_F00D);
    for name in STREAMS {
        let jpeg = stream(name);
        let info = info_for(&jpeg);
        let sos = find_sos(&jpeg, 0);
        let len = u16::from_be_bytes([jpeg[sos + 2], jpeg[sos + 3]]) as usize;
        let header = &jpeg[..sos + 2 + len];
        for round in 0..300 {
            let mut data = header.to_vec();
            for _ in 0..rng.below(4000) {
                let b = rng.next() as u8;
                data.push(b);
                if b == 0xFF && round % 2 == 0 {
                    data.push(0);
                }
            }
            let _ = decode_frame(&data, &info, &DecodeOptions::default());
        }
    }
}
