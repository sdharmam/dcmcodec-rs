//! End-to-end check: `dcmcodec decode` must reproduce, byte for byte, the
//! expected decode of every file in testdata/j2k, in lenient and strict
//! mode. For lossless files that is the decode OpenJPEG and a second
//! decoder (GDCM or OpenJPH) or the source image agree on; for lossy (9/7)
//! files it is a decode within 1 of OpenJPEG's at every sample. See
//! scripts/make_j2k_testdata.sh and testdata/j2k/README.md.

use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};

/// Files that strict mode must reject, and why. OpenJPEG's encoder, given
/// `-POC`, writes fewer packets than its progression order changes promise
/// (every decoder agrees on the lenient decode).
const STRICT_REJECTS: [(&str, &str); 1] =
    [("opj_poc.dcm", "tile data ends before every packet was read")];

#[test]
fn matches_reference_decoders_on_all_samples() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/j2k");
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
            if let Some((_, why)) = STRICT_REJECTS.iter().find(|(n, _)| strict && *n == name) {
                let err = String::from_utf8_lossy(&result.stderr);
                assert!(
                    !result.status.success() && err.contains(why),
                    "{name}: {err}"
                );
                continue;
            }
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
    assert_eq!(checked, 58, "expected 58 sample files");
}

#[test]
fn planar_output_is_a_permutation_of_interleaved() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/j2k/opj_rgb_rct.dcm");
    let out_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let decode = |planar: bool| {
        let out = out_dir.join(format!("rgb_planar_{planar}.raw"));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcmcodec"));
        cmd.arg("decode").arg(&file).arg("-o").arg(&out);
        if planar {
            cmd.arg("--planar");
        }
        assert!(cmd.output().unwrap().status.success());
        std::fs::read(out).unwrap()
    };
    let (inter, planar) = (decode(false), decode(true));
    let n = inter.len() / 3;
    for i in 0..n {
        for c in 0..3 {
            assert_eq!(inter[3 * i + c], planar[c * n + i]);
        }
    }
}

#[test]
fn info_reports_j2k_parameters() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/j2k");
    for (name, needles) in [
        (
            "opj_gray12_97.dcm",
            &[
                "JPEG 2000 (1.2.840.10008.1.2.4.91)",
                "classic",
                "9/7 irreversible",
            ][..],
        ),
        (
            "ojph_rpcl_precincts.dcm",
            &["JPEG 2000 (1.2.840.10008.1.2.4.202)", "HT", "Rpcl"][..],
        ),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_dcmcodec"))
            .arg("info")
            .arg(dir.join(name))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success(), "{text}");
        for n in needles {
            assert!(text.contains(n), "{name}: missing {n} in\n{text}");
        }
    }
}
