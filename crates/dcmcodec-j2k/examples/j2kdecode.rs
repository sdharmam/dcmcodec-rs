//! Decodes a raw JPEG 2000 / HTJ2K codestream to raw little-endian samples.
//!
//! ```text
//! cargo run --release --example j2kdecode -- in.j2k out.raw [--planar] [--strict]
//! ```

use dcmcodec_core::{FrameInfo, PlanarConfiguration};
use dcmcodec_j2k::{decode_frame, read_header, DecodeOptions};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: j2kdecode in.j2k out.raw [--planar] [--strict]");
        std::process::exit(2);
    }
    let input = std::fs::read(&args[0]).expect("read input");
    let h = match read_header(&input) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    let info = FrameInfo {
        rows: h.rows as u16,
        columns: h.columns as u16,
        samples_per_pixel: h.components,
        bits_allocated: if h.precision > 8 { 16 } else { 8 },
    };
    let mut options = DecodeOptions::default();
    if args.iter().any(|a| a == "--planar") {
        options.layout = PlanarConfiguration::Planar;
    }
    options.strict = args.iter().any(|a| a == "--strict");
    match decode_frame(&input, &info, &options) {
        Ok(out) => std::fs::write(&args[1], out).expect("write output"),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
    eprintln!("{h:?}");
}
