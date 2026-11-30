//! Shared types for `dcmcodec` codecs.
//!
//! Every codec in this workspace decodes *untrusted* bytes. This crate holds
//! the pieces they share so that the same safety rules apply everywhere:
//!
//! - [`FrameInfo`] describes the image the caller expects (it comes from the
//!   DICOM header, which is also untrusted, so it is validated too).
//! - [`Limits`] caps how much memory a single frame may claim.
//! - All size arithmetic is checked: an overflow is an error, never a wrap.
//!
//! The crate is `no_std` (with `alloc`) so codecs build for WebAssembly.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

/// How samples of a multi-sample (e.g. RGB) image are arranged in memory.
///
/// Mirrors DICOM Planar Configuration (0028,0006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlanarConfiguration {
    /// `R1 G1 B1 R2 G2 B2 ...` (Planar Configuration = 0).
    #[default]
    Interleaved,
    /// `R1 R2 ... G1 G2 ... B1 B2 ...` (Planar Configuration = 1).
    Planar,
}

/// Description of one image frame, taken from the DICOM header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInfo {
    /// Rows (0028,0010).
    pub rows: u16,
    /// Columns (0028,0011).
    pub columns: u16,
    /// Samples per Pixel (0028,0002): 1 for grayscale, 3 for color.
    pub samples_per_pixel: u16,
    /// Bits Allocated (0028,0100): 8, 16, 32 or 64.
    pub bits_allocated: u16,
}

impl FrameInfo {
    /// Number of bytes used to store one sample.
    pub fn bytes_per_sample(&self) -> Result<usize, FrameError> {
        match self.bits_allocated {
            8 => Ok(1),
            16 => Ok(2),
            32 => Ok(4),
            64 => Ok(8),
            other => Err(FrameError::UnsupportedBitsAllocated(other)),
        }
    }

    /// Number of pixels (rows × columns) in the frame.
    pub fn pixel_count(&self) -> Result<usize, FrameError> {
        (self.rows as usize)
            .checked_mul(self.columns as usize)
            .ok_or(FrameError::SizeOverflow)
    }

    /// Size in bytes of the decoded frame.
    pub fn frame_size(&self) -> Result<usize, FrameError> {
        self.pixel_count()?
            .checked_mul(self.samples_per_pixel as usize)
            .and_then(|v| v.checked_mul(self.bytes_per_sample().ok()?))
            .ok_or(FrameError::SizeOverflow)
    }

    /// Checks the description is usable and the frame fits within `limits`.
    /// Returns the decoded frame size in bytes.
    pub fn validate(&self, limits: &Limits) -> Result<usize, FrameError> {
        if self.rows == 0 || self.columns == 0 {
            return Err(FrameError::EmptyFrame);
        }
        if self.samples_per_pixel != 1 && self.samples_per_pixel != 3 {
            return Err(FrameError::UnsupportedSamplesPerPixel(
                self.samples_per_pixel,
            ));
        }
        self.bytes_per_sample()?;
        let size = self.frame_size()?;
        if size > limits.max_frame_bytes {
            return Err(FrameError::FrameTooLarge {
                size,
                limit: limits.max_frame_bytes,
            });
        }
        Ok(size)
    }
}

/// Resource limits applied before any memory is allocated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest decoded frame, in bytes, that a codec will produce.
    pub max_frame_bytes: usize,
}

impl Default for Limits {
    /// 1 GiB per frame: far above real CT/MR/X-ray frames, small enough that a
    /// forged header cannot ask for an absurd allocation.
    fn default() -> Self {
        Limits {
            max_frame_bytes: 1 << 30,
        }
    }
}

/// Problems with the frame description itself (shared by all codecs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// Rows or columns is zero.
    EmptyFrame,
    /// Bits Allocated is not 8, 16, 32 or 64.
    UnsupportedBitsAllocated(u16),
    /// Samples per Pixel is not 1 or 3.
    UnsupportedSamplesPerPixel(u16),
    /// A size calculation overflowed.
    SizeOverflow,
    /// The decoded frame would exceed [`Limits::max_frame_bytes`].
    FrameTooLarge { size: usize, limit: usize },
    /// The output buffer length does not match the frame size.
    OutputSizeMismatch { expected: usize, actual: usize },
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::EmptyFrame => write!(f, "frame has zero rows or columns"),
            FrameError::UnsupportedBitsAllocated(b) => {
                write!(f, "unsupported Bits Allocated: {b}")
            }
            FrameError::UnsupportedSamplesPerPixel(s) => {
                write!(f, "unsupported Samples per Pixel: {s}")
            }
            FrameError::SizeOverflow => write!(f, "frame size calculation overflowed"),
            FrameError::FrameTooLarge { size, limit } => {
                write!(f, "frame of {size} bytes exceeds the {limit}-byte limit")
            }
            FrameError::OutputSizeMismatch { expected, actual } => write!(
                f,
                "output buffer is {actual} bytes but the frame needs {expected}"
            ),
        }
    }
}

impl core::error::Error for FrameError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(rows: u16, columns: u16, spp: u16, bits: u16) -> FrameInfo {
        FrameInfo {
            rows,
            columns,
            samples_per_pixel: spp,
            bits_allocated: bits,
        }
    }

    #[test]
    fn frame_size_is_computed() {
        assert_eq!(
            info(512, 512, 1, 16).validate(&Limits::default()),
            Ok(524_288)
        );
        assert_eq!(info(2, 3, 3, 8).validate(&Limits::default()), Ok(18));
    }

    #[test]
    fn rejects_bad_descriptions() {
        let l = Limits::default();
        assert_eq!(info(0, 10, 1, 8).validate(&l), Err(FrameError::EmptyFrame));
        assert_eq!(
            info(10, 10, 2, 8).validate(&l),
            Err(FrameError::UnsupportedSamplesPerPixel(2))
        );
        assert_eq!(
            info(10, 10, 1, 12).validate(&l),
            Err(FrameError::UnsupportedBitsAllocated(12))
        );
    }

    #[test]
    fn enforces_limits() {
        // 65535 x 65535 x 3 x 8 bytes would be ~100 GB.
        let huge = info(u16::MAX, u16::MAX, 3, 64);
        assert!(matches!(
            huge.validate(&Limits::default()),
            Err(FrameError::FrameTooLarge { .. }) | Err(FrameError::SizeOverflow)
        ));
        let tight = Limits {
            max_frame_bytes: 100,
        };
        assert_eq!(
            info(10, 11, 1, 8).validate(&tight),
            Err(FrameError::FrameTooLarge {
                size: 110,
                limit: 100
            })
        );
    }
}
