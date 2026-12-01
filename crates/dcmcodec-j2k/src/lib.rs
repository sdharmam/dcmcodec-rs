//! DICOM JPEG 2000 and HTJ2K decoder: ITU-T T.800 | ISO/IEC 15444-1
//! (Part 1) and ITU-T T.814 | ISO/IEC 15444-15 (Part 15, High-Throughput
//! JPEG 2000).
//!
//! Covers the transfer syntaxes
//! - `1.2.840.10008.1.2.4.90`: JPEG 2000 Image Compression (Lossless Only);
//! - `1.2.840.10008.1.2.4.91`: JPEG 2000 Image Compression;
//! - `1.2.840.10008.1.2.4.201`: HTJ2K Lossless;
//! - `1.2.840.10008.1.2.4.202`: HTJ2K Lossless RPCL;
//! - `1.2.840.10008.1.2.4.203`: HTJ2K.
//!
//! One decoder handles all five: the codestream itself says whether its
//! code-blocks use the classic (EBCOT/MQ) or the HT block coder.
//!
//! # Format in brief
//!
//! The image is split into tiles. Each tile component goes through a
//! discrete wavelet transform (reversible 5/3 or irreversible 9/7), whose
//! sub-bands are split into code-blocks. Each code-block is coded
//! independently, bit-plane by bit-plane, either with the MQ arithmetic coder
//! (Part 1) or with the HT block coder (Part 15). Packets gather the coded
//! data of the code-blocks of one precinct for one quality layer; the
//! progression order says in which order packets appear.
//!
//! Supported: raw codestreams (a JP2 file wrapper is skipped if present);
//! any number of tiles and tile-parts; all five progression orders and
//! progression order changes (POC); quality layers; precincts; packed packet
//! headers (PPM and PPT); SOP and EPH markers; 5/3 and 9/7 wavelets with up
//! to 32 decomposition levels; RCT and ICT colour transforms; scalar
//! derived and expounded quantisation; region of interest (RGN, max-shift);
//! every code-block style flag of Part 1 (bypass, reset, termination,
//! vertically causal, predictable termination, segmentation symbols); HT
//! code-blocks with cleanup, SigProp and MagRef passes; 1–16-bit signed and
//! unsigned samples.
//!
//! Not supported (each returns [`J2kError::Unsupported`]): component
//! subsampling (`XRsiz`/`YRsiz` ≠ 1, not used by DICOM), sample precision
//! above 16 bits, Part 2 extensions (arbitrary wavelets, multi-component
//! transforms), mixed HT/classic code-blocks in one tile component, and HT
//! code-blocks with more than one HT set (placeholder passes).
//!
//! # Threads
//!
//! The crate is `no_std`. With the `std` feature, [`DecodeOptions::threads`]
//! decodes the code-blocks of a tile on several threads (scoped threads, each
//! decoding a disjoint set of blocks into its own buffer; still no `unsafe`).
//!
//! # Safety model
//!
//! - no `unsafe` code;
//! - every marker segment, length, count and index is validated, and the
//!   image header must agree with the DICOM header ([`FrameInfo`]);
//! - frame size is capped by [`Limits`](dcmcodec_core::Limits), and the
//!   number of tiles, precincts, code-blocks, layers and decomposition
//!   levels by [`J2kLimits`], before anything is allocated, so a forged
//!   header cannot ask for huge amounts of memory or work;
//! - malformed input returns a [`J2kError`], never panics.
//!
//! [`FrameInfo`]: dcmcodec_core::FrameInfo

#![no_std]
#![forbid(unsafe_code)]

#[cfg(feature = "std")]
extern crate std;

extern crate alloc;

mod codestream;
mod decode;
mod dwt;
mod ht;
mod ht_tables;
mod t1;
mod tile;

pub use decode::{
    decode_frame, decode_frame_into, read_header, DecodeOptions, Header, J2kLimits, Progression,
};

use core::fmt;
use dcmcodec_core::FrameError;

/// JPEG 2000 Image Compression (Lossless Only).
pub const TRANSFER_SYNTAX_UID_LOSSLESS: &str = "1.2.840.10008.1.2.4.90";
/// JPEG 2000 Image Compression (lossless or lossy).
pub const TRANSFER_SYNTAX_UID: &str = "1.2.840.10008.1.2.4.91";
/// High-Throughput JPEG 2000 Image Compression (Lossless Only).
pub const TRANSFER_SYNTAX_UID_HTJ2K_LOSSLESS: &str = "1.2.840.10008.1.2.4.201";
/// High-Throughput JPEG 2000 with RPCL Options Image Compression (Lossless
/// Only).
pub const TRANSFER_SYNTAX_UID_HTJ2K_LOSSLESS_RPCL: &str = "1.2.840.10008.1.2.4.202";
/// High-Throughput JPEG 2000 Image Compression.
pub const TRANSFER_SYNTAX_UID_HTJ2K: &str = "1.2.840.10008.1.2.4.203";

/// All transfer syntaxes this crate decodes.
pub const TRANSFER_SYNTAX_UIDS: [&str; 5] = [
    TRANSFER_SYNTAX_UID_LOSSLESS,
    TRANSFER_SYNTAX_UID,
    TRANSFER_SYNTAX_UID_HTJ2K_LOSSLESS,
    TRANSFER_SYNTAX_UID_HTJ2K_LOSSLESS_RPCL,
    TRANSFER_SYNTAX_UID_HTJ2K,
];

/// Errors from JPEG 2000 decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum J2kError {
    /// The frame description is invalid or too large.
    Frame(FrameError),
    /// Only 8- and 16-bit containers can hold the decoded samples.
    UnsupportedBitsAllocated(u16),
    /// The data does not start with a codestream (SOC marker) or a JP2
    /// file holding one.
    MissingSoc,
    /// The codestream ended inside a marker segment or header.
    Truncated,
    /// A marker segment is malformed.
    InvalidSegment(&'static str),
    /// A required marker segment is missing.
    MissingSegment(&'static str),
    /// A feature this decoder does not implement.
    Unsupported(&'static str),
    /// The codestream header disagrees with the DICOM header.
    HeaderMismatch {
        field: &'static str,
        codestream: u32,
        dicom: u32,
    },
    /// Sample precision does not fit in Bits Allocated.
    PrecisionTooLarge { precision: u8, bits_allocated: u16 },
    /// A resource limit in [`J2kLimits`] would be exceeded.
    LimitExceeded(&'static str),
    /// A packet header or code-block holds data no valid encoder produces.
    InvalidData(&'static str),
    /// (Strict mode) the tile data ends before every packet was read.
    PrematureEnd,
    /// (Strict mode) the codestream does not end with an EOC marker.
    MissingEoc,
}

impl From<FrameError> for J2kError {
    fn from(e: FrameError) -> Self {
        J2kError::Frame(e)
    }
}

impl fmt::Display for J2kError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            J2kError::Frame(e) => write!(f, "{e}"),
            J2kError::UnsupportedBitsAllocated(b) => {
                write!(f, "JPEG 2000 output needs Bits Allocated 8 or 16, not {b}")
            }
            J2kError::MissingSoc => write!(f, "data is not a JPEG 2000 codestream (no SOC marker)"),
            J2kError::Truncated => write!(f, "JPEG 2000 codestream ends inside a header"),
            J2kError::InvalidSegment(what) => write!(f, "invalid JPEG 2000 marker segment: {what}"),
            J2kError::MissingSegment(what) => write!(f, "missing JPEG 2000 marker segment: {what}"),
            J2kError::Unsupported(what) => write!(f, "unsupported: {what}"),
            J2kError::HeaderMismatch {
                field,
                codestream,
                dicom,
            } => write!(
                f,
                "JPEG 2000 header says {field} = {codestream} but the DICOM header says {dicom}"
            ),
            J2kError::PrecisionTooLarge {
                precision,
                bits_allocated,
            } => write!(
                f,
                "{precision}-bit samples do not fit in Bits Allocated {bits_allocated}"
            ),
            J2kError::LimitExceeded(what) => write!(f, "decoding limit exceeded: {what}"),
            J2kError::InvalidData(what) => write!(f, "invalid JPEG 2000 data: {what}"),
            J2kError::PrematureEnd => write!(f, "tile data ends before every packet was read"),
            J2kError::MissingEoc => write!(f, "codestream does not end with an EOC marker"),
        }
    }
}

impl core::error::Error for J2kError {}
