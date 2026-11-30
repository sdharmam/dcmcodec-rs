//! End-to-end check: `dcmcodec decode` must match pydicom byte for byte on
//! every sample file, in both lenient and strict mode.

use std::path::PathBuf;
use std::process::Command;

fn testdata() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata")
}

#[test]
fn matches_pydicom_on_all_samples() {
    let out_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let mut checked = 0;
    for entry in std::fs::read_dir(testdata()).unwrap() {
        let dcm = entry.unwrap().path();
        if dcm.extension().is_none_or(|e| e != "dcm") {
            continue;
        }
        let expected = std::fs::read(dcm.with_extension("raw")).unwrap();
        for strict in [false, true] {
            let out = out_dir.join(dcm.with_extension("out").file_name().unwrap());
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcmcodec"));
            cmd.arg("decode").arg(&dcm).arg("-o").arg(&out);
            if strict {
                cmd.arg("--strict");
            }
            let status = cmd.output().unwrap();
            assert!(
                status.status.success(),
                "{}: {}",
                dcm.display(),
                String::from_utf8_lossy(&status.stderr)
            );
            let actual = std::fs::read(&out).unwrap();
            assert!(
                actual == expected,
                "{} (strict={strict}) differs from pydicom",
                dcm.display()
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 9, "expected 9 sample files");
}

#[test]
fn rejects_non_rle_files_cleanly() {
    let out = Command::new(env!("CARGO_BIN_EXE_dcmcodec"))
        .arg("info")
        .arg(testdata().join("README.md"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("error:"));
}
