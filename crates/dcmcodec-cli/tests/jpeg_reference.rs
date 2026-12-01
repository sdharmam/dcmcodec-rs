//! End-to-end check: `dcmcodec decode` must reproduce libjpeg-turbo's
//! decode (accurate integer IDCT, fancy upsampling) byte for byte, for every
//! file in testdata/jpeg, both as stored components and with `--rgb`, in
//! lenient and strict mode. See scripts/make_jpeg_testdata.sh and
//! testdata/jpeg/README.md.

use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

/// Files strict mode must reject, with the reason it gives.
const STRICT_REJECTS: &[(&str, &str)] = &[
    // Its scan header says Se = 0 instead of 63; libjpeg-turbo, DCMTK and
    // GDCM ignore that, libjpeg 9 rejects it.
    (
        "public_JPEG-lossy.dcm",
        "not a sequential scan (Ss, Se, Ah, Al)",
    ),
];

fn decode(file: &Path, out: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_dcmcodec"))
        .arg("decode")
        .arg(file)
        .arg("-o")
        .arg(out)
        .args(extra)
        .output()
        .unwrap()
}

fn check(manifest: &str, rgb: bool) -> usize {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/jpeg");
    let manifest = std::fs::read_to_string(dir.join(manifest)).unwrap();
    let out_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let mut checked = 0;
    for line in manifest.lines() {
        let (expected, name) = line.split_once("  ").unwrap();
        for strict in [false, true] {
            let out = out_dir.join(format!("{name}.{strict}.{rgb}.raw"));
            let mut extra = Vec::new();
            if strict {
                extra.push("--strict");
            }
            if rgb {
                extra.push("--rgb");
            }
            let result = decode(&dir.join(name), &out, &extra);
            let stderr = String::from_utf8_lossy(&result.stderr);
            if let Some((_, reason)) = STRICT_REJECTS.iter().find(|(n, _)| *n == name) {
                if strict {
                    assert!(!result.status.success(), "{name}: strict mode accepted it");
                    assert!(stderr.contains(reason), "{name}: {stderr}");
                    continue;
                }
            }
            assert!(
                result.status.success(),
                "{name} (strict={strict}, rgb={rgb}): {stderr}"
            );
            let actual = format!("{:x}", Sha256::digest(std::fs::read(&out).unwrap()));
            assert_eq!(
                actual, expected,
                "{name} (strict={strict}, rgb={rgb}) differs from libjpeg-turbo"
            );
        }
        checked += 1;
    }
    checked
}

#[test]
fn matches_libjpeg_turbo_stored_components() {
    assert_eq!(
        check("expected.sha256", false),
        49,
        "expected 49 sample files"
    );
}

#[test]
fn matches_libjpeg_turbo_rgb() {
    assert_eq!(
        check("expected_rgb.sha256", true),
        49,
        "expected 49 sample files"
    );
}

#[test]
fn planar_output_is_the_interleaved_output_rearranged() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/jpeg");
    let out_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    for name in ["turbo_us_420_q90.dcm", "dcmtk_rgb_ee12_422.dcm"] {
        let (a, b) = (out_dir.join("i.raw"), out_dir.join("p.raw"));
        assert!(decode(&dir.join(name), &a, &["--rgb"]).status.success());
        assert!(decode(&dir.join(name), &b, &["--rgb", "--planar"])
            .status
            .success());
        let (i, p) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        let bytes = if name.contains("12") { 2 } else { 1 };
        let pixels = i.len() / 3 / bytes;
        for x in 0..pixels {
            for c in 0..3 {
                let src = &i[(x * 3 + c) * bytes..][..bytes];
                let dst = &p[(c * pixels + x) * bytes..][..bytes];
                assert_eq!(src, dst, "{name}: pixel {x} component {c}");
            }
        }
    }
}

#[test]
fn info_reports_jpeg_parameters() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/jpeg/turbo_us12_420_q90.dcm");
    let result = Command::new(env!("CARGO_BIN_EXE_dcmcodec"))
        .arg("info")
        .arg(file)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success(), "{text}");
    assert!(
        text.contains("JPEG baseline/extended (1.2.840.10008.1.2.4.51)"),
        "{text}"
    );
    assert!(text.contains("Extended, 12 bits"), "{text}");
    assert!(text.contains("2x2, 1x1, 1x1"), "{text}");
    assert!(text.contains("YCbCr"), "{text}");
}
