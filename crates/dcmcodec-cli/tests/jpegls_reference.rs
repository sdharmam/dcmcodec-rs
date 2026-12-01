//! End-to-end check: `dcmcodec decode` must reproduce, byte for byte, the
//! decode that CharLS and at least one other independent decoder (DCMTK or
//! libjpeg) agree on, for every file in testdata/jpegls, in lenient and
//! strict mode. See scripts/make_jpegls_testdata.sh.

use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};

#[test]
fn matches_reference_decoders_on_all_samples() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/jpegls");
    let manifest = std::fs::read_to_string(dir.join("expected.sha256")).unwrap();
    let out_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let mut checked = 0;
    for line in manifest.lines() {
        let (expected, name) = line.split_once("  ").unwrap();
        for strict in [false, true] {
            let out = out_dir.join(format!("{name}.{strict}.raw"));
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcmcodec"));
            cmd.arg("decode").arg(dir.join(name)).arg("-o").arg(&out);
            if strict {
                cmd.arg("--strict");
            }
            let result = cmd.output().unwrap();
            assert!(
                result.status.success(),
                "{name} (strict={strict}): {}",
                String::from_utf8_lossy(&result.stderr)
            );
            let actual = format!("{:x}", Sha256::digest(std::fs::read(&out).unwrap()));
            assert_eq!(
                actual, expected,
                "{name} (strict={strict}) differs from the reference"
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 34, "expected 34 sample files");
}

#[test]
fn info_reports_jpegls_parameters() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/jpegls/dcmtk_rgb_near4_sample.dcm");
    let result = Command::new(env!("CARGO_BIN_EXE_dcmcodec"))
        .arg("info")
        .arg(file)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success(), "{text}");
    assert!(text.contains("JPEG-LS (1.2.840.10008.1.2.4.81)"), "{text}");
    assert!(text.contains("jpeg-ls NEAR:      4"), "{text}");
    assert!(text.contains("Sample"), "{text}");
}
