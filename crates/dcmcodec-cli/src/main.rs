//! `dcmcodec`: decode compressed DICOM files with memory-safe codecs.
//!
//! Supported transfer syntaxes: RLE Lossless, JPEG Lossless Process 14
//! (any predictor, and selection value 1), JPEG-LS (lossless and
//! near-lossless), JPEG baseline/extended (8- and 12-bit lossy), and JPEG 2000 /
//! HTJ2K (lossless and lossy).
//!
//! ```text
//! dcmcodec info   <file.dcm>
//! dcmcodec decode <file.dcm> -o <out.raw> [--planar] [--strict] [--rgb] [--threads N]
//! dcmcodec bench  <file.dcm> [--iterations N] [--threads N]
//! ```

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use dcmcodec_core::{FrameInfo, Limits, PlanarConfiguration};
use dicom_dictionary_std::tags;
use dicom_object::{open_file, DefaultDicomObject};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const USAGE: &str = "\
usage:
  dcmcodec info   <file.dcm>
  dcmcodec decode <file.dcm> -o <out.raw> [--planar] [--strict] [--rgb] [--threads N]
  dcmcodec bench  <file.dcm> [--iterations N] [--threads N]

Supports RLE Lossless, JPEG Lossless (Process 14), JPEG-LS, JPEG
baseline/extended, JPEG 2000 and HTJ2K files. Lossy JPEG colour is returned as
stored (normally YCbCr) unless --rgb is given.

decode writes every frame, back to back, as raw little-endian samples
(interleaved unless --planar is given). bench times decoding only (the file
is read once up front) and reports the median of all iterations; --threads
decodes frames in parallel (or, for a single JPEG 2000 frame, its
code-blocks).";

/// Options shared by every codec.
#[derive(Debug, Clone, Copy, Default)]
struct Options {
    layout: PlanarConfiguration,
    strict: bool,
    /// JPEG baseline/extended only: convert YCbCr to RGB.
    rgb: bool,
    /// Threads inside one frame (JPEG 2000 code-blocks); used when frames
    /// are not decoded in parallel.
    block_threads: usize,
}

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
    let mut options = Options::default();
    let mut iterations = 200usize;
    let mut threads = 1usize;

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-o" | "--output" => output = Some(PathBuf::from(it.next().ok_or("-o needs a path")?)),
            "--planar" => options.layout = PlanarConfiguration::Planar,
            "--strict" => options.strict = true,
            "--rgb" => options.rgb = true,
            "--iterations" => {
                iterations = it.next().ok_or("--iterations needs a number")?.parse()?
            }
            "--threads" => threads = it.next().ok_or("--threads needs a number")?.parse()?,
            "-h" | "--help" => return Err(USAGE.into()),
            other if file.is_none() && !other.starts_with('-') => file = Some(PathBuf::from(other)),
            other => return Err(format!("unexpected argument `{other}`\n\n{USAGE}").into()),
        }
    }
    let file = file.ok_or(USAGE)?;

    match command.as_str() {
        "info" => info(&file),
        "decode" => {
            options.block_threads = threads.max(1);
            decode(&file, &output.ok_or("decode needs -o <out.raw>")?, &options)
        }
        "bench" => bench(&file, iterations, threads.max(1), &options),
        _ => Err(USAGE.into()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    Rle,
    JpegLossless,
    JpegLs,
    Jpeg,
    Jpeg2000,
}

impl Codec {
    fn from_uid(uid: &str) -> Option<Self> {
        match uid {
            dcmcodec_rle::TRANSFER_SYNTAX_UID => Some(Codec::Rle),
            dcmcodec_jpegll::TRANSFER_SYNTAX_UID | dcmcodec_jpegll::TRANSFER_SYNTAX_UID_SV1 => {
                Some(Codec::JpegLossless)
            }
            dcmcodec_jpegls::TRANSFER_SYNTAX_UID_LOSSLESS
            | dcmcodec_jpegls::TRANSFER_SYNTAX_UID_NEAR_LOSSLESS => Some(Codec::JpegLs),
            dcmcodec_jpeg::TRANSFER_SYNTAX_UID_BASELINE
            | dcmcodec_jpeg::TRANSFER_SYNTAX_UID_EXTENDED => Some(Codec::Jpeg),
            uid if dcmcodec_j2k::TRANSFER_SYNTAX_UIDS.contains(&uid) => Some(Codec::Jpeg2000),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Codec::Rle => "RLE Lossless",
            Codec::JpegLossless => "JPEG Lossless (Process 14)",
            Codec::JpegLs => "JPEG-LS",
            Codec::Jpeg => "JPEG baseline/extended",
            Codec::Jpeg2000 => "JPEG 2000",
        }
    }

    fn decode_into(
        self,
        input: &[u8],
        info: &FrameInfo,
        options: &Options,
        out: &mut [u8],
    ) -> Result<()> {
        match self {
            Codec::Rle => {
                let o = dcmcodec_rle::DecodeOptions {
                    layout: options.layout,
                    strict: options.strict,
                    limits: Limits::default(),
                };
                dcmcodec_rle::decode_frame_into(input, info, &o, out)?
            }
            Codec::JpegLossless => {
                let o = dcmcodec_jpegll::DecodeOptions {
                    layout: options.layout,
                    strict: options.strict,
                    limits: Limits::default(),
                };
                dcmcodec_jpegll::decode_frame_into(input, info, &o, out)?
            }
            Codec::JpegLs => {
                let o = dcmcodec_jpegls::DecodeOptions {
                    layout: options.layout,
                    strict: options.strict,
                    limits: Limits::default(),
                };
                dcmcodec_jpegls::decode_frame_into(input, info, &o, out)?
            }
            Codec::Jpeg => {
                let o = dcmcodec_jpeg::DecodeOptions {
                    layout: options.layout,
                    strict: options.strict,
                    limits: Limits::default(),
                    color: if options.rgb {
                        dcmcodec_jpeg::ColorOutput::Rgb
                    } else {
                        dcmcodec_jpeg::ColorOutput::Stored
                    },
                };
                dcmcodec_jpeg::decode_frame_into(input, info, &o, out)?
            }
            Codec::Jpeg2000 => {
                let o = dcmcodec_j2k::DecodeOptions {
                    layout: options.layout,
                    strict: options.strict,
                    threads: options.block_threads,
                    ..Default::default()
                };
                dcmcodec_j2k::decode_frame_into(input, info, &o, out)?
            }
        }
        Ok(())
    }
}

/// The parts of a DICOM file the codecs need.
struct Image {
    codec: Codec,
    uid: String,
    frame: FrameInfo,
    /// One compressed stream per frame.
    frames: Vec<Vec<u8>>,
}

fn load(path: &Path) -> Result<Image> {
    let obj = open_file(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let uid = obj
        .meta()
        .transfer_syntax()
        .trim_end_matches(['\0', ' '])
        .to_string();
    let codec = Codec::from_uid(&uid).ok_or_else(|| {
        format!(
            "transfer syntax {uid} is not supported (RLE Lossless, JPEG Lossless, JPEG-LS, \
             JPEG baseline/extended, JPEG 2000 or HTJ2K only)"
        )
    })?;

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

    let value = obj.element(tags::PIXEL_DATA)?.value();
    let fragments = value.fragments().ok_or("Pixel Data is not encapsulated")?;
    let offsets = value.offset_table().unwrap_or(&[]);
    let frames = split_frames(codec, fragments, offsets, number_of_frames)?;
    Ok(Image {
        codec,
        uid,
        frame,
        frames,
    })
}

/// Groups encapsulated fragments into one byte stream per frame
/// (PS3.5 A.4). RLE always uses one fragment per frame; JPEG frames may
/// span several fragments.
fn split_frames(
    codec: Codec,
    fragments: &[Vec<u8>],
    offsets: &[u32],
    frames: usize,
) -> Result<Vec<Vec<u8>>> {
    if fragments.len() == frames {
        return Ok(fragments.to_vec());
    }
    if codec == Codec::Rle {
        return Err(format!(
            "file has {frames} frame(s) but {} fragment(s); RLE needs one fragment per frame",
            fragments.len()
        )
        .into());
    }
    if frames == 1 {
        return Ok(vec![fragments.concat()]);
    }
    let mut grouped: Vec<Vec<u8>> = Vec::with_capacity(frames);
    if offsets.len() == frames {
        // Basic Offset Table: byte offsets of each frame's first fragment,
        // counting the 8-byte item header of every fragment.
        let mut position = 0u64;
        let mut frame = 0usize;
        for fragment in fragments {
            while frame < frames && offsets[frame] as u64 == position {
                grouped.push(Vec::new());
                frame += 1;
            }
            grouped
                .last_mut()
                .ok_or("offset table does not start at 0")?
                .extend_from_slice(fragment);
            position += 8 + fragment.len() as u64;
        }
    } else {
        // No usable offset table: each frame starts with a JPEG SOI marker
        // (or a JPEG 2000 SOC marker).
        let start: &[u8] = if codec == Codec::Jpeg2000 {
            &[0xFF, 0x4F]
        } else {
            &[0xFF, 0xD8]
        };
        for fragment in fragments {
            if fragment.starts_with(start) || grouped.is_empty() {
                grouped.push(Vec::new());
            }
            grouped
                .last_mut()
                .unwrap_or_else(|| unreachable!())
                .extend_from_slice(fragment);
        }
    }
    if grouped.len() != frames {
        return Err(format!(
            "could not split {} fragment(s) into {frames} frame(s)",
            fragments.len()
        )
        .into());
    }
    Ok(grouped)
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
    println!("transfer syntax:   {} ({})", image.codec.name(), image.uid);
    println!(
        "size:              {} x {} x {} frame(s)",
        f.columns,
        f.rows,
        image.frames.len()
    );
    println!("samples per pixel: {}", f.samples_per_pixel);
    println!("bits allocated:    {}", f.bits_allocated);
    if image.codec == Codec::JpegLossless {
        if let Some(first) = image.frames.first() {
            let h = dcmcodec_jpegll::read_header(first)?;
            println!("jpeg precision:    {} bits", h.precision);
        }
    }
    if image.codec == Codec::JpegLs {
        if let Some(first) = image.frames.first() {
            let h = dcmcodec_jpegls::read_header(first)?;
            println!("jpeg-ls precision: {} bits", h.precision);
            println!("jpeg-ls NEAR:      {}", h.near);
            println!("jpeg-ls interleave: {:?}", h.interleave);
            if h.color_transform != dcmcodec_jpegls::ColorTransform::None {
                println!("jpeg-ls transform: {:?}", h.color_transform);
            }
        }
    }
    if image.codec == Codec::Jpeg {
        if let Some(first) = image.frames.first() {
            let h = dcmcodec_jpeg::read_header(first)?;
            let sampling: Vec<String> = h.sampling[..h.components as usize]
                .iter()
                .map(|(x, y)| format!("{x}x{y}"))
                .collect();
            println!("jpeg process:      {:?}, {} bits", h.process, h.precision);
            println!("jpeg sampling:     {}", sampling.join(", "));
            println!("jpeg colour space: {:?}", h.color_space);
        }
    }
    if image.codec == Codec::Jpeg2000 {
        if let Some(first) = image.frames.first() {
            let h = dcmcodec_j2k::read_header(first)?;
            let coder = if h.high_throughput { "HT" } else { "classic" };
            let wavelet = if h.reversible {
                "5/3 reversible"
            } else {
                "9/7 irreversible"
            };
            println!(
                "j2k precision:     {} bits{}",
                h.precision,
                if h.signed { " signed" } else { "" }
            );
            println!("j2k block coder:   {coder}");
            println!(
                "j2k wavelet:       {wavelet}, {} levels",
                h.decomposition_levels
            );
            println!("j2k layers:        {} ({:?})", h.layers, h.progression);
            println!("j2k tiles:         {}", h.tiles);
        }
    }
    println!("compressed:        {compressed} bytes");
    println!(
        "decoded:           {decoded} bytes ({:.2}:1)",
        decoded as f64 / compressed as f64
    );
    Ok(())
}

fn decode_all(image: &Image, options: &Options, out: &mut [u8]) -> Result<()> {
    let size = image.frame.frame_size()?;
    for (index, (stream, dst)) in image
        .frames
        .iter()
        .zip(out.chunks_exact_mut(size))
        .enumerate()
    {
        image
            .codec
            .decode_into(stream, &image.frame, options, dst)
            .map_err(|e| format!("frame {index}: {e}"))?;
    }
    Ok(())
}

fn decode(path: &Path, output: &Path, options: &Options) -> Result<()> {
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

fn bench(path: &Path, iterations: usize, threads: usize, options: &Options) -> Result<()> {
    let image = load(path)?;
    // A single JPEG 2000 frame is split by code-block instead of by frame.
    let mut options = *options;
    let threads = if image.frames.len() == 1 && image.codec == Codec::Jpeg2000 {
        options.block_threads = threads;
        1
    } else {
        threads
    };
    let options = &options;
    let frame_size = image.frame.frame_size()?;
    let mut out = vec![0u8; frame_size * image.frames.len()];
    let mut times = Vec::with_capacity(iterations);

    for i in 0..=iterations {
        let start = Instant::now();
        if threads == 1 {
            decode_all(&image, options, &mut out)?;
        } else {
            decode_parallel(&image, options, &mut out, threads)?;
        }
        if i > 0 {
            // iteration 0 is a warm-up
            times.push(start.elapsed().as_secs_f64());
        }
    }
    times.sort_by(f64::total_cmp);
    let median = times[times.len() / 2];
    println!(
        "{} frame(s), {iterations} iterations, {threads} thread(s): median {:.3} ms per file, {:.0} MB/s decoded",
        image.frames.len(),
        median * 1e3,
        out.len() as f64 / 1e6 / median
    );
    println!("median_ms={:.4}", median * 1e3);
    Ok(())
}

/// Decodes frames on `threads` OS threads. Each thread owns a disjoint slice
/// of the output, so the compiler guarantees there are no data races.
fn decode_parallel(image: &Image, options: &Options, out: &mut [u8], threads: usize) -> Result<()> {
    let size = image.frame.frame_size()?;
    let per_thread = image.frames.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let workers: Vec<_> = image
            .frames
            .chunks(per_thread)
            .zip(out.chunks_mut(per_thread * size))
            .map(|(streams, dst)| {
                scope.spawn(move || -> Result<()> {
                    for (stream, frame_out) in streams.iter().zip(dst.chunks_exact_mut(size)) {
                        image
                            .codec
                            .decode_into(stream, &image.frame, options, frame_out)?;
                    }
                    Ok(())
                })
            })
            .collect();
        for w in workers {
            w.join().map_err(|_| "decoder thread panicked")??;
        }
        Ok(())
    })
}
