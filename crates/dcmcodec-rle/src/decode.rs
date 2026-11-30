use alloc::vec;
use alloc::vec::Vec;

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};

use crate::packbits::{decode_strided, PackBitsError};
use crate::{Geometry, RleError, HEADER_LEN, MAX_SEGMENTS};

/// Options for [`decode_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct DecodeOptions {
    /// Layout of the decoded samples. Defaults to interleaved
    /// (Planar Configuration 0), which is what most consumers expect.
    pub layout: PlanarConfiguration,
    /// Reject input that real-world decoders usually tolerate: a first
    /// segment that does not start at byte 64, or a run that spills past the
    /// end of its byte plane. Off by default.
    pub strict: bool,
    /// Resource limits checked before allocating.
    pub limits: Limits,
}

/// Decodes one RLE-compressed frame into a new buffer of little-endian
/// samples.
///
/// `input` is the frame's single encapsulated fragment, exactly as stored in
/// Pixel Data. The header is fully validated before the output is allocated.
pub fn decode_frame(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
) -> Result<Vec<u8>, RleError> {
    let geometry = Geometry::new(info, &options.limits)?;
    let segments = parse_header(input, &geometry, options.strict)?;
    let mut out = vec![0u8; geometry.frame_size];
    decode_segments(input, &segments, &geometry, options, &mut out)?;
    Ok(out)
}

/// Like [`decode_frame`], but writes into a caller-provided buffer, which
/// must be exactly the decoded frame size. Useful to reuse memory across
/// frames.
pub fn decode_frame_into(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), RleError> {
    let geometry = Geometry::new(info, &options.limits)?;
    if out.len() != geometry.frame_size {
        return Err(FrameError::OutputSizeMismatch {
            expected: geometry.frame_size,
            actual: out.len(),
        }
        .into());
    }
    let segments = parse_header(input, &geometry, options.strict)?;
    decode_segments(input, &segments, &geometry, options, out)
}

/// Byte ranges of each segment within the input.
struct Segments {
    ranges: [(usize, usize); MAX_SEGMENTS],
    count: usize,
}

fn parse_header(input: &[u8], geometry: &Geometry, strict: bool) -> Result<Segments, RleError> {
    let Some(header) = input.get(..HEADER_LEN) else {
        return Err(RleError::TruncatedHeader { len: input.len() });
    };
    let mut words = [0u32; 16];
    for (word, bytes) in words.iter_mut().zip(header.chunks_exact(4)) {
        *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }

    let expected = geometry.segments();
    let found = words[0];
    if found as usize != expected {
        return Err(RleError::SegmentCountMismatch { expected, found });
    }

    let mut ranges = [(0usize, 0usize); MAX_SEGMENTS];
    let mut previous = HEADER_LEN;
    for segment in 0..expected {
        let offset = words[1 + segment];
        let start = offset as usize;
        let misplaced_first = strict && segment == 0 && start != HEADER_LEN;
        if start < previous || start > input.len() || misplaced_first {
            return Err(RleError::InvalidSegmentOffset { segment, offset });
        }
        ranges[segment].0 = start;
        if segment > 0 {
            ranges[segment - 1].1 = start;
        }
        previous = start;
    }
    ranges[expected - 1].1 = input.len();

    Ok(Segments {
        ranges,
        count: expected,
    })
}

fn decode_segments(
    input: &[u8],
    segments: &Segments,
    geometry: &Geometry,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), RleError> {
    let count = segments.count;
    let pixels = geometry.pixels;
    let interleave = options.layout == PlanarConfiguration::Interleaved && count > 1;

    if !interleave {
        // Each plane is contiguous (8-bit grayscale, planar 8-bit colour) or
        // a simple stride (planar multi-byte): write it in place.
        for segment in 0..count {
            let (base, stride) = geometry.plane_layout(segment, options.layout);
            decode_segment(
                input,
                segments,
                segment,
                out,
                base,
                stride,
                pixels,
                options.strict,
            )?;
        }
        return Ok(());
    }

    // Interleaved multi-byte or colour output. Writing byte by byte with a
    // stride is slow, so decode every plane contiguously into scratch space
    // (fast memcpy/fill), then interleave in one pass.
    let mut scratch = vec![0u8; geometry.frame_size];
    for segment in 0..count {
        decode_segment(
            input,
            segments,
            segment,
            &mut scratch,
            segment * pixels,
            1,
            pixels,
            options.strict,
        )?;
    }
    let mut bases = [0usize; MAX_SEGMENTS];
    for (segment, base) in bases[..count].iter_mut().enumerate() {
        *base = geometry
            .plane_layout(segment, PlanarConfiguration::Interleaved)
            .0;
    }
    // A fixed pixel size per call lets the compiler unroll and vectorise.
    macro_rules! dispatch {
        ($($n:literal)*) => {
            match count {
                $($n => interleave_planes::<$n>(&scratch, pixels, &bases, out),)*
                _ => unreachable!("segment count is validated to be 2..=15"),
            }
        };
    }
    dispatch!(2 3 4 5 6 7 8 9 10 11 12 13 14 15);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn decode_segment(
    input: &[u8],
    segments: &Segments,
    segment: usize,
    out: &mut [u8],
    base: usize,
    stride: usize,
    pixels: usize,
    strict: bool,
) -> Result<(), RleError> {
    let (start, end) = segments.ranges[segment];
    decode_strided(&input[start..end], out, base, stride, pixels, strict).map_err(|e| match e {
        PackBitsError::Short(decoded) => RleError::SegmentTooShort {
            segment,
            expected: pixels,
            decoded,
        },
        PackBitsError::TruncatedLiteral => RleError::TruncatedLiteral { segment },
        PackBitsError::Overrun => RleError::SegmentOverrun { segment },
    })
}

/// Scatters `N` contiguous byte planes into `N`-byte pixels. `bases[s]` is
/// where plane `s` goes within each pixel.
fn interleave_planes<const N: usize>(
    scratch: &[u8],
    pixels: usize,
    bases: &[usize; MAX_SEGMENTS],
    out: &mut [u8],
) {
    let planes: [&[u8]; N] = core::array::from_fn(|s| &scratch[s * pixels..(s + 1) * pixels]);
    let bases: [usize; N] = core::array::from_fn(|s| bases[s] % N);
    for (i, pixel) in out.chunks_exact_mut(N).enumerate().take(pixels) {
        for s in 0..N {
            pixel[bases[s]] = planes[s][i];
        }
    }
}
