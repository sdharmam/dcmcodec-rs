//! The ITU-T T.87 conformance streams (made by HP's reference encoder):
//! every one must decode to the output CharLS and libjpeg agree on, and
//! for the lossless ones our encoder must reproduce the stream bit for bit.

use std::path::PathBuf;

use dcmcodec_core::FrameInfo;
use dcmcodec_jpegls::{
    decode_frame, encode_frame, read_header, DecodeOptions, EncodeOptions, InterleaveMode,
};
use sha2::{Digest, Sha256};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/jpegls/conformance")
}

fn info_for(jls: &[u8]) -> FrameInfo {
    let h = read_header(jls).unwrap();
    FrameInfo {
        rows: h.rows,
        columns: h.columns,
        samples_per_pixel: h.components as u16,
        bits_allocated: if h.precision > 8 { 16 } else { 8 },
    }
}

#[test]
fn decodes_every_conformance_stream() {
    let manifest = std::fs::read_to_string(dir().join("expected.sha256")).unwrap();
    let mut checked = 0;
    for line in manifest.lines() {
        let (expected, name) = line.split_once("  ").unwrap();
        let jls = std::fs::read(dir().join(name)).unwrap();
        let info = info_for(&jls);
        for strict in [false, true] {
            let o = DecodeOptions {
                strict,
                ..Default::default()
            };
            let out = decode_frame(&jls, &info, &o).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(format!("{:x}", Sha256::digest(&out)), expected, "{name}");
        }
        checked += 1;
    }
    assert_eq!(checked, 7);
}

#[test]
fn encoder_reproduces_lossless_conformance_streams() {
    for name in ["T16E0.jls", "T8NDE0.jls"] {
        let jls = std::fs::read(dir().join(name)).unwrap();
        let header = read_header(&jls).unwrap();
        let info = info_for(&jls);
        let pixels = decode_frame(&jls, &info, &DecodeOptions::default()).unwrap();
        let options = EncodeOptions {
            precision: header.precision,
            interleave: InterleaveMode::None,
            preset: (header.preset != Default::default()).then_some(header.preset),
            ..Default::default()
        };
        let ours = encode_frame(&pixels, &info, &options).unwrap();
        assert!(
            ours == jls,
            "{name}: our encoding differs from the reference stream"
        );
    }
}
