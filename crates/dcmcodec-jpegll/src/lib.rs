//! DICOM JPEG Lossless codec: ITU-T T.81 Annex H, Process 14 (lossless,
//! Huffman-coded, non-hierarchical).
//!
//! Covers the transfer syntaxes
//! - `1.2.840.10008.1.2.4.70`: first-order prediction (selection value 1),
//!   the common one;
//! - `1.2.840.10008.1.2.4.57`: any of the seven predictors.
//!
//! # Format in brief
//!
//! Each sample is predicted from up to three already-decoded neighbours
//! (left `Ra`, above `Rb`, above-left `Rc`). Only the difference from the
//! prediction is stored, Huffman-coded as a size category (`SSSS`) followed
//! by `SSSS` raw bits.
//!
//! # Safety model
//!
//! As with every `dcmcodec` codec, the stream is hostile until proven
//! otherwise:
//! - no `unsafe` code;
//! - every marker segment length, table, and header field is validated, and
//!   the image header must agree with the DICOM header ([`FrameInfo`]);
//! - Huffman tables are checked for overfull code spaces and out-of-range
//!   symbols before use;
//! - frame size is capped by [`Limits`](dcmcodec_core::Limits) before any
//!   allocation;
//! - malformed input returns a [`JpegError`], never panics.
//!
//! # Example
//!
//! ```
//! use dcmcodec_core::FrameInfo;
//! use dcmcodec_jpegll::{decode_frame, encode_frame, DecodeOptions, EncodeOptions};
//!
//! let info = FrameInfo { rows: 2, columns: 3, samples_per_pixel: 1, bits_allocated: 16 };
//! let pixels: Vec<u8> = [0u16, 10, 20, 4095, 4000, 0]
//!     .iter().flat_map(|v| v.to_le_bytes()).collect();
//!
//! let options = EncodeOptions { precision: 12, ..Default::default() };
//! let jpeg = encode_frame(&pixels, &info, &options).unwrap();
//! assert_eq!(decode_frame(&jpeg, &info, &DecodeOptions::default()).unwrap(), pixels);
//! ```

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod decode;
mod encode;
mod huffman;

pub use decode::{decode_frame, decode_frame_into, read_header, DecodeOptions, Header};
pub use encode::{encode_frame, EncodeOptions};

use core::fmt;
use dcmcodec_core::FrameError;

/// JPEG Lossless, Process 14, any selection value.
pub const TRANSFER_SYNTAX_UID: &str = "1.2.840.10008.1.2.4.57";
/// JPEG Lossless, Process 14, selection value 1 (first-order prediction).
pub const TRANSFER_SYNTAX_UID_SV1: &str = "1.2.840.10008.1.2.4.70";

/// Errors from JPEG Lossless decoding or encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JpegError {
    /// The frame description is invalid or too large.
    Frame(FrameError),
    /// Only 8- and 16-bit containers can hold lossless JPEG samples.
    UnsupportedBitsAllocated(u16),
    /// The stream does not start with an SOI marker.
    MissingSoi,
    /// The stream ended inside a marker segment.
    Truncated,
    /// A marker segment is malformed.
    InvalidSegment(&'static str),
    /// The stream uses a JPEG process other than lossless Huffman (SOF3),
    /// e.g. baseline, progressive or arithmetic coding. Carries the marker.
    UnsupportedProcess(u8),
    /// A feature of Process 14 that this decoder does not implement.
    Unsupported(&'static str),
    /// The JPEG header disagrees with the DICOM header.
    HeaderMismatch {
        field: &'static str,
        jpeg: u32,
        dicom: u32,
    },
    /// Sample precision does not fit in Bits Allocated.
    PrecisionTooLarge { precision: u8, bits_allocated: u16 },
    /// A Huffman table is overfull or has an invalid symbol.
    InvalidHuffmanTable,
    /// A scan refers to a Huffman table that was never defined.
    MissingHuffmanTable(u8),
    /// The entropy-coded data contains a code not in the Huffman table.
    InvalidHuffmanCode,
    /// A scan header (SOS) is malformed.
    InvalidScan(&'static str),
    /// A scan appears before the frame header (SOF3).
    MissingFrameHeader,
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

impl From<FrameError> for JpegError {
    fn from(e: FrameError) -> Self {
        JpegError::Frame(e)
    }
}

impl fmt::Display for JpegError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JpegError::Frame(e) => write!(f, "{e}"),
            JpegError::UnsupportedBitsAllocated(b) => {
                write!(f, "lossless JPEG needs Bits Allocated 8 or 16, not {b}")
            }
            JpegError::MissingSoi => write!(f, "data does not start with a JPEG SOI marker"),
            JpegError::Truncated => write!(f, "JPEG stream ends inside a marker segment"),
            JpegError::InvalidSegment(what) => write!(f, "invalid JPEG segment: {what}"),
            JpegError::UnsupportedProcess(m) => write!(
                f,
                "JPEG process with marker 0x{m:02X} is not lossless Huffman (SOF3)"
            ),
            JpegError::Unsupported(what) => write!(f, "unsupported: {what}"),
            JpegError::HeaderMismatch { field, jpeg, dicom } => write!(
                f,
                "JPEG header says {field} = {jpeg} but the DICOM header says {dicom}"
            ),
            JpegError::PrecisionTooLarge {
                precision,
                bits_allocated,
            } => write!(
                f,
                "{precision}-bit samples do not fit in Bits Allocated {bits_allocated}"
            ),
            JpegError::InvalidHuffmanTable => write!(f, "invalid Huffman table"),
            JpegError::MissingHuffmanTable(t) => write!(f, "Huffman table {t} is not defined"),
            JpegError::InvalidHuffmanCode => write!(f, "invalid Huffman code in image data"),
            JpegError::InvalidScan(what) => write!(f, "invalid scan header: {what}"),
            JpegError::MissingFrameHeader => write!(f, "scan appears before the frame header"),
            JpegError::BadRestartMarker => write!(f, "missing or out-of-sequence restart marker"),
            JpegError::PrematureEnd => write!(f, "image data ends before the image is complete"),
            JpegError::IncompleteImage => write!(f, "not every image component was decoded"),
            JpegError::InvalidOptions(what) => write!(f, "invalid encoder options: {what}"),
            JpegError::InputSizeMismatch { expected, actual } => write!(
                f,
                "pixel buffer is {actual} bytes but the frame needs {expected}"
            ),
        }
    }
}

impl core::error::Error for JpegError {}

/// Bytes per output sample for a Bits Allocated value.
pub(crate) fn bytes_per_sample(bits_allocated: u16) -> Result<usize, JpegError> {
    match bits_allocated {
        8 => Ok(1),
        16 => Ok(2),
        other => Err(JpegError::UnsupportedBitsAllocated(other)),
    }
}
