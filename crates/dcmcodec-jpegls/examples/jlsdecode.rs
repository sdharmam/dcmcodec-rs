//! Decodes a raw JPEG-LS stream (.jls) to raw little-endian samples.
//!
//!   jlsdecode <in.jls> <out.raw> [--planar]
use dcmcodec_core::{FrameInfo, Limits, PlanarConfiguration};
use dcmcodec_jpegls::{decode_frame, read_header, DecodeOptions};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).expect("readable input");
    let h = read_header(&data).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(1)
    });
    let info = FrameInfo {
        rows: h.rows,
        columns: h.columns,
        samples_per_pixel: h.components as u16,
        bits_allocated: if h.precision > 8 { 16 } else { 8 },
    };
    let options = DecodeOptions {
        layout: if args.iter().any(|a| a == "--planar") {
            PlanarConfiguration::Planar
        } else {
            PlanarConfiguration::Interleaved
        },
        strict: args.iter().any(|a| a == "--strict"),
        limits: Limits::default(),
    };
    match decode_frame(&data, &info, &options) {
        Ok(out) => {
            std::fs::write(&args[2], out).expect("writable output");
            println!("{h:?}");
        }
        Err(e) => {
            eprintln!("error: {e} ({h:?})");
            std::process::exit(1)
        }
    }
}
