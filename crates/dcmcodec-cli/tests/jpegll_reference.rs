//! End-to-end check: `dcmcodec decode` must reproduce, byte for byte, the
//! decode that GDCM and libjpeg agree on (or that the uncompressed source
//! dictates) for every file in testdata/jpegll, in lenient and strict mode.

use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};

#[test]
fn matches_reference_decoders_on_all_samples() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/jpegll");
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
    assert_eq!(checked, 18, "expected 18 sample files");
}
