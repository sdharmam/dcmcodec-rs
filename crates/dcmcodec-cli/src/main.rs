//! `dcmcodec`: decode RLE Lossless DICOM files with the memory-safe codec.
//!
//! ```text
//! dcmcodec info   <file.dcm>
//! dcmcodec decode <file.dcm> -o <out.raw> [--planar] [--strict]
//! dcmcodec bench  <file.dcm> [--iterations N]
//! ```

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use dcmcodec_core::{FrameInfo, PlanarConfiguration};
use dcmcodec_rle::{decode_frame_into, DecodeOptions, TRANSFER_SYNTAX_UID};
use dicom_dictionary_std::tags;
use dicom_object::{open_file, DefaultDicomObject};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "\
usage:
  dcmcodec info   <file.dcm>
  dcmcodec decode <file.dcm> -o <out.raw> [--planar] [--strict]
  dcmcodec bench  <file.dcm> [--iterations N]

decode writes every frame, back to back, as raw little-endian samples
(interleaved unless --planar is given).";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<()> {
    let (command, rest) = args.split_first().ok_or(USAGE)?;
    let mut file = None;
    let mut output = None;
    let mut options = DecodeOptions::default();
    let mut iterations = 200usize;

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-o" | "--output" => output = Some(PathBuf::from(it.next().ok_or("-o needs a path")?)),
            "--planar" => options.layout = PlanarConfiguration::Planar,
            "--strict" => options.strict = true,
            "--iterations" => {
                iterations = it.next().ok_or("--iterations needs a number")?.parse()?
            }
            "-h" | "--help" => return Err(USAGE.into()),
            other if file.is_none() && !other.starts_with('-') => file = Some(PathBuf::from(other)),
            other => return Err(format!("unexpected argument `{other}`\n\n{USAGE}").into()),
        }
    }
    let file = file.ok_or(USAGE)?;

    match command.as_str() {
        "info" => info(&file),
        "decode" => decode(&file, &output.ok_or("decode needs -o <out.raw>")?, &options),
        "bench" => bench(&file, iterations, &options),
        _ => Err(USAGE.into()),
    }
}

/// The parts of a DICOM file the codec needs.
struct RleImage {
    frame: FrameInfo,
    frames: Vec<Vec<u8>>,
}

fn load(path: &Path) -> Result<RleImage> {
    let obj = open_file(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let ts = obj.meta().transfer_syntax().trim_end_matches(['\0', ' ']);
    if ts != TRANSFER_SYNTAX_UID {
        return Err(
            format!("transfer syntax is {ts}, not RLE Lossless ({TRANSFER_SYNTAX_UID})").into(),
        );
    }

    let frame = FrameInfo {
        rows: int(&obj, tags::ROWS)?,
        columns: int(&obj, tags::COLUMNS)?,
        samples_per_pixel: int(&obj, tags::SAMPLES_PER_PIXEL)?,
        bits_allocated: int(&obj, tags::BITS_ALLOCATED)?,
    };
    let number_of_frames: usize = match obj.get(tags::NUMBER_OF_FRAMES) {
        Some(e) => e.to_int()?,
        None => 1,
    };

    let fragments = obj
        .element(tags::PIXEL_DATA)?
        .value()
        .fragments()
        .ok_or("Pixel Data is not encapsulated")?;
    // PS3.5 Annex G: each RLE frame is exactly one fragment.
    if fragments.len() != number_of_frames {
        return Err(format!(
            "file has {number_of_frames} frame(s) but {} fragment(s); RLE needs one fragment per frame",
            fragments.len()
        )
        .into());
    }
    Ok(RleImage {
        frame,
        frames: fragments.to_vec(),
    })
}

fn int(obj: &DefaultDicomObject, tag: dicom_core::Tag) -> Result<u16> {
    Ok(obj.element(tag)?.to_int::<u16>()?)
}

fn info(path: &Path) -> Result<()> {
    let image = load(path)?;
    let f = &image.frame;
    let compressed: usize = image.frames.iter().map(Vec::len).sum();
    let decoded = f.frame_size()? * image.frames.len();
    println!("file:              {}", path.display());
    println!("transfer syntax:   RLE Lossless ({TRANSFER_SYNTAX_UID})");
    println!(
        "size:              {} x {} x {} frame(s)",
        f.columns,
        f.rows,
        image.frames.len()
    );
    println!("samples per pixel: {}", f.samples_per_pixel);
    println!("bits allocated:    {}", f.bits_allocated);
    println!("compressed:        {compressed} bytes");
    println!(
        "decoded:           {decoded} bytes ({:.2}:1)",
        decoded as f64 / compressed as f64
    );
    Ok(())
}

fn decode_all(image: &RleImage, options: &DecodeOptions, out: &mut [u8]) -> Result<()> {
    let size = image.frame.frame_size()?;
    for (index, (fragment, dst)) in image
        .frames
        .iter()
        .zip(out.chunks_exact_mut(size))
        .enumerate()
    {
        decode_frame_into(fragment, &image.frame, options, dst)
            .map_err(|e| format!("frame {index}: {e}"))?;
    }
    Ok(())
}

fn decode(path: &Path, output: &Path, options: &DecodeOptions) -> Result<()> {
    let image = load(path)?;
    let mut out = vec![0u8; image.frame.frame_size()? * image.frames.len()];
    decode_all(&image, options, &mut out)?;
    std::fs::write(output, &out)?;
    println!(
        "wrote {} bytes ({} frame(s)) to {}",
        out.len(),
        image.frames.len(),
        output.display()
    );
    Ok(())
}

fn bench(path: &Path, iterations: usize, options: &DecodeOptions) -> Result<()> {
    let image = load(path)?;
    let mut out = vec![0u8; image.frame.frame_size()? * image.frames.len()];
    decode_all(&image, options, &mut out)?; // warm up
    let start = Instant::now();
    for _ in 0..iterations {
        decode_all(&image, options, &mut out)?;
    }
    let seconds = start.elapsed().as_secs_f64();
    let mb = (out.len() * iterations) as f64 / 1e6;
    println!(
        "{iterations} decodes in {:.1} ms: {:.1} µs per file, {:.0} MB/s decoded",
        seconds * 1e3,
        seconds * 1e6 / iterations as f64,
        mb / seconds
    );
    Ok(())
}
