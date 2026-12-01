//! DICOM JPEG baseline and extended decoder: ITU-T T.81 sequential DCT with
//! Huffman coding (Processes 1, 2 and 4).
//!
//! Covers the transfer syntaxes
//! - `1.2.840.10008.1.2.4.50`: JPEG Baseline (Process 1), 8-bit;
//! - `1.2.840.10008.1.2.4.51`: JPEG Extended (Processes 2 and 4), 8- and
//!   12-bit.
//!
//! Supported: SOF0 and SOF1 frames, 8- and 12-bit samples, grayscale and
//! three-component images, any legal sampling factors (1–4) whose ratios to
//! the largest factor are whole numbers (4:4:4, 4:2:2, 4:2:0, 4:4:0, 4:1:1,
//! ...), restart intervals, a frame split over several sequential scans,
//! and quantisation tables with 8- or 16-bit entries.
//!
//! Not supported, with a clear error: progressive (SOF2, SOF6, SOF10,
//! SOF14) and lossless (SOF3, use `dcmcodec-jpegll`) frames, arithmetic
//! coding (SOF9–SOF15, DAC), hierarchical mode (SOF5–SOF7, DHP, EXP), the
//! DNL marker, and sampling factor ratios that are not whole numbers.
//!
//! # Output
//!
//! Little-endian samples: one byte each for Bits Allocated 8, two for 16.
//! Colour images are interleaved by default, planar on request.
//!
//! **Colour space.** DICOM lossy JPEG colour images are normally stored as
//! YCbCr and labelled `YBR_FULL_422` (or `YBR_FULL`). By default
//! ([`ColorOutput::Stored`]) the decoder returns the components exactly as
//! stored, subsampled chroma upsampled to full resolution, with no colour
//! conversion: the same bytes DCMTK (`dcmdjpeg +cn`), GDCM and pydicom
//! return when told not to convert. [`ColorOutput::Rgb`] converts YCbCr to
//! RGB with libjpeg's integer formulas (ITU-R BT.601, full range), but only
//! if the stream is YCbCr according to libjpeg's rules: a JFIF APP0 marker
//! means YCbCr; otherwise an Adobe APP14 marker's transform flag decides
//! (0 = RGB, anything else = YCbCr); otherwise component ids `R`, `G`, `B`
//! mean RGB and anything else YCbCr. [`Header::color_space`] reports the
//! result.
//!
//! **Accuracy.** The inverse DCT is libjpeg's accurate integer IDCT
//! (`JDCT_ISLOW`) and the upsampling is libjpeg's default "fancy"
//! (triangle-filter) upsampling, reproduced operation for operation, so the
//! output is bit-identical to libjpeg-turbo with its default settings. See
//! `testdata/jpeg/README.md` for how that was checked.
//!
//! # Safety model
//!
//! As with every `dcmcodec` codec, the stream is hostile until proven
//! otherwise:
//! - no `unsafe` code;
//! - every marker segment length, table and header field is validated, and
//!   the frame header must agree with the DICOM header ([`FrameInfo`]);
//! - Huffman tables are checked for overfull code spaces before use;
//! - frame size is capped by [`Limits`](dcmcodec_core::Limits) before any
//!   allocation;
//! - malformed input returns a [`JpegError`], never panics.
//!
//! # Example
//!
//! ```no_run
//! use dcmcodec_core::FrameInfo;
//! use dcmcodec_jpeg::{decode_frame, ColorOutput, DecodeOptions};
//!
//! # let fragment: &[u8] = &[];
//! let info = FrameInfo { rows: 480, columns: 640, samples_per_pixel: 3, bits_allocated: 8 };
//! let ybr = decode_frame(fragment, &info, &DecodeOptions::default())?;
//! let rgb = decode_frame(
//!     fragment,
//!     &info,
//!     &DecodeOptions { color: ColorOutput::Rgb, ..Default::default() },
//! )?;
//! # Ok::<(), dcmcodec_jpeg::JpegError>(())
//! ```

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bits;
mod decode;
mod huffman;
mod idct;
mod output;

pub use decode::{
    decode_frame, decode_frame_into, read_header, ColorOutput, ColorSpace, DecodeOptions, Header,
    Process,
};

use core::fmt;
use dcmcodec_core::FrameError;

/// JPEG Baseline (Process 1): 8-bit, Huffman-coded sequential DCT.
pub const TRANSFER_SYNTAX_UID_BASELINE: &str = "1.2.840.10008.1.2.4.50";
/// JPEG Extended (Processes 2 and 4): 8- or 12-bit, Huffman-coded
/// sequential DCT.
pub const TRANSFER_SYNTAX_UID_EXTENDED: &str = "1.2.840.10008.1.2.4.51";

/// Errors from JPEG baseline/extended decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JpegError {
    /// The frame description is invalid or too large.
    Frame(FrameError),
    /// Only 8- and 16-bit containers can hold the samples.
    UnsupportedBitsAllocated(u16),
    /// The stream does not start with an SOI marker.
    MissingSoi,
    /// The stream ended inside a marker segment.
    Truncated,
    /// A marker segment is malformed.
    InvalidSegment(&'static str),
    /// The stream uses a JPEG process other than Huffman-coded sequential
    /// DCT (SOF0/SOF1): progressive, lossless, hierarchical or arithmetic
    /// coding. Carries the marker.
    UnsupportedProcess(u8),
    /// A feature this decoder does not implement.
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
    /// A scan refers to a quantisation table that was never defined.
    MissingQuantTable(u8),
    /// The entropy-coded data contains a code not in the Huffman table.
    InvalidHuffmanCode,
    /// A scan header (SOS) is malformed.
    InvalidScan(&'static str),
    /// A scan appears before the frame header.
    MissingFrameHeader,
    /// (Strict mode) a restart marker is missing or out of sequence.
    BadRestartMarker,
    /// (Strict mode) the entropy-coded data ran out before the scan was
    /// complete.
    PrematureEnd,
    /// The stream ended before every component was decoded.
    IncompleteImage,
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
                write!(f, "JPEG needs Bits Allocated 8 or 16, not {b}")
            }
            JpegError::MissingSoi => write!(f, "data does not start with a JPEG SOI marker"),
            JpegError::Truncated => write!(f, "JPEG stream ends inside a marker segment"),
            JpegError::InvalidSegment(what) => write!(f, "invalid JPEG segment: {what}"),
            JpegError::UnsupportedProcess(m) => write!(
                f,
                "JPEG process with marker 0x{m:02X} is not baseline or extended sequential \
                 Huffman (SOF0/SOF1)"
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
            JpegError::MissingQuantTable(t) => {
                write!(f, "quantisation table {t} is not defined")
            }
            JpegError::InvalidHuffmanCode => write!(f, "invalid Huffman code in image data"),
            JpegError::InvalidScan(what) => write!(f, "invalid scan header: {what}"),
            JpegError::MissingFrameHeader => write!(f, "scan appears before the frame header"),
            JpegError::BadRestartMarker => write!(f, "missing or out-of-sequence restart marker"),
            JpegError::PrematureEnd => write!(f, "image data ends before the image is complete"),
            JpegError::IncompleteImage => write!(f, "not every image component was decoded"),
        }
    }
}

impl core::error::Error for JpegError {}
