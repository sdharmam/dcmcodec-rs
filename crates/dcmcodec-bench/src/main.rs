//! In-process comparison of Rust decoders (RLE, JPEG Lossless, JPEG-LS, JPEG
//! baseline/extended, JPEG 2000 / HTJ2K) on the same file.
//!
//!   dcmcodec-bench <file.dcm> <iterations> [dicom-rs-out.raw]
//!
//! Both decoders get the same in-memory frames and reuse their output
//! buffers, and both outputs must be identical. For lossy JPEG, where
//! decoders legitimately differ by rounding, the largest absolute difference
//! from dcmcodec's output (stored components or RGB, whichever is closer) is
//! printed instead (`dicom-rs-maxdiff=N`). Prints one `name=ms` line per
//! decoder (median over the iterations, after a warm-up).
//!
//! JPEG 2000 / HTJ2K (dicom-rs through its `openjpeg-sys` feature) is the
//! exception: lossy outputs may legitimately differ by 1, so the outputs are
//! not asserted equal here; dicom-rs's output is written to the optional
//! third argument and checked by `bench/compare_j2k.py` against OpenJPEG.
//!
//! Assumes one fragment per frame, or a single frame in any number of
//! fragments (true for every benchmark file).

use std::time::Instant;

use dcmcodec_core::FrameInfo;
use dicom_dictionary_std::tags;
use dicom_encoding::adapters::PixelDataObject;
use dicom_object::open_file;
use dicom_transfer_syntax_registry::{TransferSyntaxIndex, TransferSyntaxRegistry};

fn median_ms(iterations: usize, mut f: impl FnMut()) -> f64 {
    f();
    let mut t: Vec<f64> = (0..iterations)
        .map(|_| {
            let s = Instant::now();
            f();
            s.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    t.sort_by(f64::total_cmp);
    t[t.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = &args[1];
    let iterations: usize = args[2].parse().unwrap();
    let obj = open_file(path).expect("readable DICOM file");

    let int = |tag| obj.element(tag).unwrap().to_int::<u16>().unwrap();
    let info = FrameInfo {
        rows: int(tags::ROWS),
        columns: int(tags::COLUMNS),
        samples_per_pixel: int(tags::SAMPLES_PER_PIXEL),
        bits_allocated: int(tags::BITS_ALLOCATED),
    };
    let uid = obj
        .meta()
        .transfer_syntax()
        .trim_end_matches(['\0', ' '])
        .to_string();
    let jpeg = uid != dcmcodec_rle::TRANSFER_SYNTAX_UID;
    let dct = uid == dcmcodec_jpeg::TRANSFER_SYNTAX_UID_BASELINE
        || uid == dcmcodec_jpeg::TRANSFER_SYNTAX_UID_EXTENDED;
    let jpegls = uid == dcmcodec_jpegls::TRANSFER_SYNTAX_UID_LOSSLESS
        || uid == dcmcodec_jpegls::TRANSFER_SYNTAX_UID_NEAR_LOSSLESS;
    let mut fragments = obj
        .element(tags::PIXEL_DATA)
        .unwrap()
        .value()
        .fragments()
        .unwrap()
        .to_vec();
    let frames = obj.number_of_frames().unwrap_or(1) as usize;
    if frames == 1 && fragments.len() > 1 {
        // A single frame split over several fragments (the WG-04 JPEG 2000 files).
        fragments = vec![fragments.concat()];
    }
    assert_eq!(fragments.len(), frames, "one fragment per frame expected");
    let frame_size = info.frame_size().unwrap();
    let j2k = dcmcodec_j2k::TRANSFER_SYNTAX_UIDS.contains(&uid.as_str());

    // dcmcodec
    let mut ours = vec![0u8; frame_size * fragments.len()];
    let mut ours_ok = true;
    let t = median_ms(iterations, || {
        for (f, dst) in fragments.iter().zip(ours.chunks_exact_mut(frame_size)) {
            if dct {
                dcmcodec_jpeg::decode_frame_into(f, &info, &Default::default(), dst).unwrap();
            } else if j2k {
                ours_ok &=
                    dcmcodec_j2k::decode_frame_into(f, &info, &Default::default(), dst).is_ok();
            } else if jpegls {
                dcmcodec_jpegls::decode_frame_into(f, &info, &Default::default(), dst).unwrap();
            } else if jpeg {
                dcmcodec_jpegll::decode_frame_into(f, &info, &Default::default(), dst).unwrap();
            } else {
                dcmcodec_rle::decode_frame_into(f, &info, &Default::default(), dst).unwrap();
            }
        }
    });
    if ours_ok {
        println!("dcmcodec={t:.4}");
    } else {
        println!("dcmcodec=error");
    }

    // dicom-rs (dicom-transfer-syntax-registry's decoder for this syntax)
    let ts = TransferSyntaxRegistry
        .get(&uid)
        .expect("transfer syntax is registered");
    let adapter = ts.pixel_data_reader().expect("dicom-rs decoder enabled");
    let mut theirs = Vec::with_capacity(ours.len());
    let mut supported = true;
    let t = median_ms(iterations, || {
        theirs.clear();
        for frame in 0..fragments.len() as u32 {
            if adapter.decode_frame(&obj, frame, &mut theirs).is_err() {
                supported = false;
                return;
            }
        }
    });
    if supported && dct {
        let rgb_options = dcmcodec_jpeg::DecodeOptions {
            color: dcmcodec_jpeg::ColorOutput::Rgb,
            ..Default::default()
        };
        let mut rgb = vec![0u8; ours.len()];
        for (f, dst) in fragments.iter().zip(rgb.chunks_exact_mut(frame_size)) {
            dcmcodec_jpeg::decode_frame_into(f, &info, &rgb_options, dst).unwrap();
        }
        let max_diff = |a: &[u8], b: &[u8]| -> u32 {
            if a.len() != b.len() {
                return u32::MAX;
            }
            if info.bits_allocated == 8 {
                a.iter()
                    .zip(b)
                    .map(|(&x, &y)| x.abs_diff(y) as u32)
                    .max()
                    .unwrap_or(0)
            } else {
                a.chunks_exact(2)
                    .zip(b.chunks_exact(2))
                    .map(|(x, y)| {
                        let (x, y) = (
                            u16::from_le_bytes([x[0], x[1]]),
                            u16::from_le_bytes([y[0], y[1]]),
                        );
                        x.abs_diff(y) as u32
                    })
                    .max()
                    .unwrap_or(0)
            }
        };
        let diff = max_diff(&theirs, &ours).min(max_diff(&theirs, &rgb));
        println!("dicom-rs={t:.4}");
        println!("dicom-rs-maxdiff={diff}");
    } else if supported {
        if let Some(out) = args.get(3) {
            std::fs::write(out, &theirs).expect("writable output path");
        }
        if !j2k {
            assert!(theirs == ours, "dicom-rs and dcmcodec outputs differ");
        }
        println!("dicom-rs={t:.4}");
    } else {
        println!("dicom-rs=unsupported");
    }
}
