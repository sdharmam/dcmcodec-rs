//! DICOM RLE Lossless codec (transfer syntax `1.2.840.10008.1.2.5`,
//! DICOM PS3.5 Annex G).
//!
//! # Format in brief
//!
//! One compressed frame is a 64-byte header followed by up to 15 *segments*.
//! Each segment holds one byte plane: for 16-bit grayscale, segment 0 holds
//! the high bytes of every pixel and segment 1 the low bytes. For RGB, the
//! planes are ordered R, G, B, and within each colour the most significant
//! byte comes first. Each segment is PackBits-compressed.
//!
//! # Safety model
//!
//! The compressed bytes *and* the header values are treated as hostile:
//!
//! - no `unsafe` code (`#![forbid(unsafe_code)]`);
//! - every offset and length from the header is range-checked before use;
//! - size arithmetic is checked, and the frame size is capped by
//!   [`Limits`](dcmcodec_core::Limits) *before* any allocation;
//! - malformed input returns an [`RleError`], never panics, and never reads
//!   or writes outside its buffers.
//!
//! # Example
//!
//! ```
//! use dcmcodec_core::FrameInfo;
//! use dcmcodec_rle::{decode_frame, encode_frame, DecodeOptions};
//!
//! let info = FrameInfo { rows: 2, columns: 2, samples_per_pixel: 1, bits_allocated: 16 };
//! let pixels: Vec<u8> = [100u16, 100, 4000, 65535]
//!     .iter().flat_map(|v| v.to_le_bytes()).collect();
//!
//! let compressed = encode_frame(&pixels, &info, Default::default()).unwrap();
//! let decoded = decode_frame(&compressed, &info, &DecodeOptions::default()).unwrap();
//! assert_eq!(decoded, pixels);
//! ```

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod decode;
mod encode;
mod packbits;

pub use decode::{decode_frame, decode_frame_into, DecodeOptions};
pub use encode::encode_frame;

use core::fmt;
use dcmcodec_core::{FrameError, FrameInfo, PlanarConfiguration};

/// Transfer syntax UID for RLE Lossless.
pub const TRANSFER_SYNTAX_UID: &str = "1.2.840.10008.1.2.5";

/// Size of the RLE header in bytes.
pub const HEADER_LEN: usize = 64;

/// Maximum number of segments the header can describe.
pub const MAX_SEGMENTS: usize = 15;

/// Errors from RLE decoding or encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RleError {
    /// The frame description is invalid or too large.
    Frame(FrameError),
    /// The frame needs more than 15 segments (e.g. 64-bit RGB).
    TooManySegments { needed: usize },
    /// Input is shorter than the 64-byte header.
    TruncatedHeader { len: usize },
    /// The header's segment count does not match the frame description.
    SegmentCountMismatch { expected: usize, found: u32 },
    /// A segment offset is before the end of the header, out of order, or
    /// beyond the end of the input.
    InvalidSegmentOffset { segment: usize, offset: u32 },
    /// A segment ran out of data before its byte plane was complete.
    SegmentTooShort {
        segment: usize,
        expected: usize,
        decoded: usize,
    },
    /// A literal run claims more bytes than the segment contains.
    TruncatedLiteral { segment: usize },
    /// (Strict mode) a run would write past the end of its byte plane.
    SegmentOverrun { segment: usize },
    /// (Encoder) the input pixel buffer has the wrong length.
    InputSizeMismatch { expected: usize, actual: usize },
    /// (Encoder) the compressed frame would not fit the 32-bit header offsets.
    OutputTooLarge,
}

impl From<FrameError> for RleError {
    fn from(e: FrameError) -> Self {
        RleError::Frame(e)
    }
}

impl fmt::Display for RleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RleError::Frame(e) => write!(f, "{e}"),
            RleError::TooManySegments { needed } => write!(
                f,
                "frame needs {needed} RLE segments; the format allows at most {MAX_SEGMENTS}"
            ),
            RleError::TruncatedHeader { len } => {
                write!(
                    f,
                    "input is {len} bytes, shorter than the {HEADER_LEN}-byte RLE header"
                )
            }
            RleError::SegmentCountMismatch { expected, found } => write!(
                f,
                "RLE header declares {found} segments but the frame needs {expected}"
            ),
            RleError::InvalidSegmentOffset { segment, offset } => {
                write!(f, "segment {segment} has invalid offset {offset}")
            }
            RleError::SegmentTooShort {
                segment,
                expected,
                decoded,
            } => write!(
                f,
                "segment {segment} decoded to {decoded} bytes, expected {expected}"
            ),
            RleError::TruncatedLiteral { segment } => {
                write!(f, "segment {segment} ends in the middle of a literal run")
            }
            RleError::SegmentOverrun { segment } => {
                write!(
                    f,
                    "segment {segment} decodes past the end of its byte plane"
                )
            }
            RleError::InputSizeMismatch { expected, actual } => write!(
                f,
                "pixel buffer is {actual} bytes but the frame needs {expected}"
            ),
            RleError::OutputTooLarge => {
                write!(f, "compressed frame would exceed 4 GiB")
            }
        }
    }
}

impl core::error::Error for RleError {}

/// Validated geometry shared by the decoder and encoder.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Geometry {
    pub pixels: usize,
    pub samples: usize,
    pub bytes_per_sample: usize,
    pub frame_size: usize,
}

impl Geometry {
    pub fn new(info: &FrameInfo, limits: &dcmcodec_core::Limits) -> Result<Self, RleError> {
        let frame_size = info.validate(limits)?;
        let samples = info.samples_per_pixel as usize;
        let bytes_per_sample = info.bytes_per_sample()?;
        let segments = samples * bytes_per_sample; // both tiny: cannot overflow
        if segments > MAX_SEGMENTS {
            return Err(RleError::TooManySegments { needed: segments });
        }
        Ok(Geometry {
            pixels: info.pixel_count()?,
            samples,
            bytes_per_sample,
            frame_size,
        })
    }

    pub fn segments(&self) -> usize {
        self.samples * self.bytes_per_sample
    }

    /// Where byte plane `segment` lives in an uncompressed little-endian
    /// buffer: the index of its first byte and the distance between bytes.
    ///
    /// Segments run most-significant byte first, while DICOM native pixel
    /// data is little-endian, hence `bytes_per_sample - 1 - k`.
    pub fn plane_layout(&self, segment: usize, layout: PlanarConfiguration) -> (usize, usize) {
        let sample = segment / self.bytes_per_sample;
        let byte = self.bytes_per_sample - 1 - segment % self.bytes_per_sample;
        match layout {
            PlanarConfiguration::Interleaved => (
                sample * self.bytes_per_sample + byte,
                self.samples * self.bytes_per_sample,
            ),
            PlanarConfiguration::Planar => (
                sample * self.pixels * self.bytes_per_sample + byte,
                self.bytes_per_sample,
            ),
        }
    }
}
