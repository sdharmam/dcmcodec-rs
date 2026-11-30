use alloc::vec;
use alloc::vec::Vec;

use dcmcodec_core::{FrameInfo, Limits, PlanarConfiguration};

use crate::packbits::encode_row;
use crate::{Geometry, RleError, HEADER_LEN};

/// Encodes one frame of little-endian samples as an RLE Lossless fragment.
///
/// `layout` describes how `pixels` is arranged. Each image row is encoded
/// separately, as PS3.5 Annex G requires, and each segment is padded to an
/// even length.
pub fn encode_frame(
    pixels: &[u8],
    info: &FrameInfo,
    layout: PlanarConfiguration,
) -> Result<Vec<u8>, RleError> {
    // The caller owns this data, so no allocation cap is needed here.
    let limits = Limits {
        max_frame_bytes: usize::MAX,
    };
    let geometry = Geometry::new(info, &limits)?;
    if pixels.len() != geometry.frame_size {
        return Err(RleError::InputSizeMismatch {
            expected: geometry.frame_size,
            actual: pixels.len(),
        });
    }

    let segments = geometry.segments();
    let columns = info.columns as usize;
    let mut out = vec![0u8; HEADER_LEN];
    out[..4].copy_from_slice(&(segments as u32).to_le_bytes());

    let mut row = Vec::with_capacity(columns);
    for segment in 0..segments {
        let offset = u32::try_from(out.len()).map_err(|_| RleError::OutputTooLarge)?;
        out[4 + 4 * segment..8 + 4 * segment].copy_from_slice(&offset.to_le_bytes());

        let (base, stride) = geometry.plane_layout(segment, layout);
        let mut plane = pixels[base..].iter().step_by(stride).take(geometry.pixels);
        for _ in 0..info.rows {
            row.clear();
            row.extend((&mut plane).take(columns));
            encode_row(&row, &mut out);
        }
        if out.len() % 2 == 1 {
            out.push(0);
        }
    }
    u32::try_from(out.len()).map_err(|_| RleError::OutputTooLarge)?;
    Ok(out)
}
