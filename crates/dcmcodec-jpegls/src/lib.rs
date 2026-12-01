//! DICOM JPEG-LS codec: ITU-T T.87 | ISO/IEC 14495-1 (LOCO-I).
//!
//! Covers the transfer syntaxes
//! - `1.2.840.10008.1.2.4.80`: JPEG-LS lossless;
//! - `1.2.840.10008.1.2.4.81`: JPEG-LS near-lossless (`NEAR` > 0).
//!
//! # Format in brief
//!
//! Each sample is predicted from its left (`Ra`), upper (`Rb`), upper-left
//! (`Rc`) and upper-right (`Rd`) neighbours with the median edge detector.
//! The three local gradients select one of 365 contexts, each of which
//! learns a bias correction and the statistics of its prediction errors.
//! Errors are Golomb-Rice coded with a parameter derived from those
//! statistics. Flat regions switch to a run mode that codes run lengths
//! instead of samples. In near-lossless mode every reconstructed sample is
//! within `NEAR` of the original.
//!
//! Supported: precision 2–16 bits, `NEAR` 0–255, grayscale and colour with
//! every interleave mode (none, line, sample), default and custom preset
//! coding parameters (LSE marker), restart markers, and the HP colour
//! transforms 1–3 (APP8 `mrfx`) for 8-bit images in line or sample
//! interleave mode.
//!
//! Not supported (each returns [`JlsError::Unsupported`]): mapping tables
//! (palettes), component subsampling, point transform, oversize-dimension
//! (LSE id 4) headers, the T.870 extensions, and colour transforms on
//! non-interleaved or non-8-bit images.
//!
//! # Safety model
//!
//! As with every `dcmcodec` codec, the stream is hostile until proven
//! otherwise:
//! - no `unsafe` code;
//! - every marker segment length, preset parameter and header field is
//!   validated, and the image header must agree with the DICOM header
//!   ([`FrameInfo`]);
//! - decoded Golomb codes are range-checked before use, so corrupt data
//!   cannot drive the context statistics out of range;
//! - frame size is capped by [`Limits`](dcmcodec_core::Limits) before any
//!   allocation;
//! - malformed input returns a [`JlsError`], never panics.
//!
//! # Example
//!
//! ```
//! use dcmcodec_core::FrameInfo;
//! use dcmcodec_jpegls::{decode_frame, encode_frame, DecodeOptions, EncodeOptions};
//!
//! let info = FrameInfo { rows: 2, columns: 3, samples_per_pixel: 1, bits_allocated: 16 };
//! let pixels: Vec<u8> = [0u16, 10, 20, 4095, 4000, 0]
//!     .iter().flat_map(|v| v.to_le_bytes()).collect();
//!
//! let options = EncodeOptions { precision: 12, ..Default::default() };
//! let jls = encode_frame(&pixels, &info, &options).unwrap();
//! assert_eq!(decode_frame(&jls, &info, &DecodeOptions::default()).unwrap(), pixels);
//! ```
//!
//! [`FrameInfo`]: dcmcodec_core::FrameInfo

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod decode;
mod encode;
mod params;

pub use decode::{decode_frame, decode_frame_into, read_header, DecodeOptions, Header};
pub use encode::{encode_frame, EncodeOptions};
pub use params::PresetParameters;

use core::fmt;
use dcmcodec_core::FrameError;

/// JPEG-LS Lossless Image Compression.
pub const TRANSFER_SYNTAX_UID_LOSSLESS: &str = "1.2.840.10008.1.2.4.80";
/// JPEG-LS Lossy (Near-Lossless) Image Compression.
pub const TRANSFER_SYNTAX_UID_NEAR_LOSSLESS: &str = "1.2.840.10008.1.2.4.81";

/// How the components of a colour image are arranged in a scan (`ILV`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InterleaveMode {
    /// One scan per component (`ILV = 0`).
    #[default]
    None,
    /// One line of each component in turn (`ILV = 1`).
    Line,
    /// Whole pixels, one sample of each component in turn (`ILV = 2`).
    Sample,
}

/// Reversible colour transforms defined by HP and used by some encoders
/// (signalled by an APP8 `mrfx` segment). They are not part of T.87.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorTransform {
    /// No transform.
    #[default]
    None,
    /// HP1: `R-G`, `G`, `B-G`.
    Hp1,
    /// HP2: `R-G`, `G`, `B-(R+G)/2`.
    Hp2,
    /// HP3: a reversible luma/chroma transform.
    Hp3,
}

/// Errors from JPEG-LS decoding or encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JlsError {
    /// The frame description is invalid or too large.
    Frame(FrameError),
    /// Only 8- and 16-bit containers can hold JPEG-LS samples.
    UnsupportedBitsAllocated(u16),
    /// The stream does not start with an SOI marker.
    MissingSoi,
    /// The stream ended inside a marker segment.
    Truncated,
    /// A marker segment is malformed.
    InvalidSegment(&'static str),
    /// The stream is a JPEG process other than JPEG-LS (e.g. baseline,
    /// lossless Huffman, or the T.870 JPEG-LS extensions). Carries the
    /// frame marker.
    UnsupportedProcess(u8),
    /// A JPEG-LS feature this decoder does not implement.
    Unsupported(&'static str),
    /// The JPEG-LS header disagrees with the DICOM header.
    HeaderMismatch {
        field: &'static str,
        jpeg: u32,
        dicom: u32,
    },
    /// Sample precision does not fit in Bits Allocated.
    PrecisionTooLarge { precision: u8, bits_allocated: u16 },
    /// Preset coding parameters (LSE) are out of range.
    InvalidParameters(&'static str),
    /// A scan header (SOS) is malformed.
    InvalidScan(&'static str),
    /// A scan appears before the frame header (SOF55).
    MissingFrameHeader,
    /// The entropy-coded data holds a code no valid encoder produces.
    InvalidData,
    /// (Strict mode) a restart marker is missing or out of sequence.
    BadRestartMarker,
    /// (Strict mode) the entropy-coded data ran out before the image was
    /// complete.
    PrematureEnd,
    /// The stream ended before every component was decoded.
    IncompleteImage,
    /// (Encoder) invalid options.
    InvalidOptions(&'static str),
    /// (Encoder) the input pixel buffer has the wrong length.
    InputSizeMismatch { expected: usize, actual: usize },
}

impl From<FrameError> for JlsError {
    fn from(e: FrameError) -> Self {
        JlsError::Frame(e)
    }
}

impl fmt::Display for JlsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JlsError::Frame(e) => write!(f, "{e}"),
            JlsError::UnsupportedBitsAllocated(b) => {
                write!(f, "JPEG-LS needs Bits Allocated 8 or 16, not {b}")
            }
            JlsError::MissingSoi => write!(f, "data does not start with a JPEG SOI marker"),
            JlsError::Truncated => write!(f, "JPEG-LS stream ends inside a marker segment"),
            JlsError::InvalidSegment(what) => write!(f, "invalid JPEG-LS segment: {what}"),
            JlsError::UnsupportedProcess(m) => {
                write!(f, "frame marker 0x{m:02X} is not JPEG-LS (SOF55, 0xF7)")
            }
            JlsError::Unsupported(what) => write!(f, "unsupported: {what}"),
            JlsError::HeaderMismatch { field, jpeg, dicom } => write!(
                f,
                "JPEG-LS header says {field} = {jpeg} but the DICOM header says {dicom}"
            ),
            JlsError::PrecisionTooLarge {
                precision,
                bits_allocated,
            } => write!(
                f,
                "{precision}-bit samples do not fit in Bits Allocated {bits_allocated}"
            ),
            JlsError::InvalidParameters(what) => {
                write!(f, "invalid JPEG-LS coding parameters: {what}")
            }
            JlsError::InvalidScan(what) => write!(f, "invalid scan header: {what}"),
            JlsError::MissingFrameHeader => write!(f, "scan appears before the frame header"),
            JlsError::InvalidData => write!(f, "invalid code in JPEG-LS image data"),
            JlsError::BadRestartMarker => write!(f, "missing or out-of-sequence restart marker"),
            JlsError::PrematureEnd => write!(f, "image data ends before the image is complete"),
            JlsError::IncompleteImage => write!(f, "not every image component was decoded"),
            JlsError::InvalidOptions(what) => write!(f, "invalid encoder options: {what}"),
            JlsError::InputSizeMismatch { expected, actual } => write!(
                f,
                "pixel buffer is {actual} bytes but the frame needs {expected}"
            ),
        }
    }
}

impl core::error::Error for JlsError {}

/// Bytes per output sample for a Bits Allocated value.
pub(crate) fn bytes_per_sample(bits_allocated: u16) -> Result<usize, JlsError> {
    match bits_allocated {
        8 => Ok(1),
        16 => Ok(2),
        other => Err(JlsError::UnsupportedBitsAllocated(other)),
    }
}
