//! Encodes raw interleaved little-endian samples as a JPEG-LS stream.
//!
//!   jlsencode <in.raw> <out.jls> <rows> <columns> <samples> <bits_allocated>
//!             [precision] [near] [ilv 0|1|2] [restart_lines] [hp 0-3] [t1 t2 t3 reset]
use dcmcodec_core::FrameInfo;
use dcmcodec_jpegls::{
    encode_frame, ColorTransform, EncodeOptions, InterleaveMode, PresetParameters,
};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let n = |i: usize| a.get(i).map_or(0, |s| s.parse::<u16>().expect("number"));
    let info = FrameInfo {
        rows: n(3),
        columns: n(4),
        samples_per_pixel: n(5),
        bits_allocated: n(6),
    };
    let options = EncodeOptions {
        precision: n(7) as u8,
        near: n(8) as u8,
        interleave: [
            InterleaveMode::None,
            InterleaveMode::Line,
            InterleaveMode::Sample,
        ][n(9) as usize],
        restart_interval: n(10),
        color_transform: [
            ColorTransform::None,
            ColorTransform::Hp1,
            ColorTransform::Hp2,
            ColorTransform::Hp3,
        ][n(11) as usize],
        preset: (a.len() > 12).then(|| PresetParameters {
            maxval: 0,
            t1: n(12),
            t2: n(13),
            t3: n(14),
            reset: n(15),
        }),
    };
    let data = std::fs::read(&a[1]).expect("readable input");
    let jls = encode_frame(&data, &info, &options).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(&a[2], jls).expect("writable output");
}
