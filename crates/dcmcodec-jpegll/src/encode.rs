use alloc::vec::Vec;

use dcmcodec_core::{FrameInfo, Limits};

use crate::{bytes_per_sample, JpegError};

/// Options for [`encode_frame`].
#[derive(Debug, Clone, Copy)]
pub struct EncodeOptions {
    /// Predictor (selection value) 1..=7. 1 is DICOM's `...4.70` syntax.
    pub predictor: u8,
    /// Sample precision in bits (2..=16), usually Bits Stored.
    /// 0 means "same as Bits Allocated".
    pub precision: u8,
    /// Point transform: low bits dropped before coding (0 = truly lossless).
    pub point_transform: u8,
    /// Insert a restart marker every this many rows (0 = none).
    pub restart_rows: u16,
    /// For colour: one interleaved scan (true) or one scan per component.
    pub interleaved: bool,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        EncodeOptions {
            predictor: 1,
            precision: 0,
            point_transform: 0,
            restart_rows: 0,
            interleaved: true,
        }
    }
}

/// A fixed Huffman table covering all 17 difference categories, with short
/// codes for small differences. Not optimal, but valid for any image.
const COUNTS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0];
const SYMBOLS: [u8; 17] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

/// Encodes one frame of interleaved little-endian samples as a JPEG
/// Lossless (Process 14) stream.
pub fn encode_frame(
    pixels: &[u8],
    info: &FrameInfo,
    options: &EncodeOptions,
) -> Result<Vec<u8>, JpegError> {
    let bytes = bytes_per_sample(info.bits_allocated)?;
    let size = info.validate(&Limits {
        max_frame_bytes: usize::MAX,
    })?;
    if pixels.len() != size {
        return Err(JpegError::InputSizeMismatch {
            expected: size,
            actual: pixels.len(),
        });
    }
    let precision = match options.precision {
        0 => info.bits_allocated as u8,
        p => p,
    };
    if !(2..=16).contains(&precision) || precision as u16 > info.bits_allocated {
        return Err(JpegError::InvalidOptions("precision"));
    }
    if !(1..=7).contains(&options.predictor) {
        return Err(JpegError::InvalidOptions("predictor must be 1..=7"));
    }
    if options.point_transform >= precision {
        return Err(JpegError::InvalidOptions("point transform too large"));
    }
    let columns = info.columns as usize;
    let rows = info.rows as usize;
    let samples = info.samples_per_pixel as usize;
    let restart_mcus = options.restart_rows as usize * columns;
    if restart_mcus > u16::MAX as usize {
        return Err(JpegError::InvalidOptions(
            "restart interval exceeds 65535 samples",
        ));
    }

    // Codes for each category, from the fixed table.
    let mut codes = [(0u16, 0u8); 17];
    let mut code = 0u16;
    let mut k = 0;
    for (length, &count) in COUNTS.iter().enumerate() {
        for _ in 0..count {
            codes[SYMBOLS[k] as usize] = (code, length as u8 + 1);
            code += 1;
            k += 1;
        }
        code <<= 1;
    }

    // Samples per component, already reduced by the point transform.
    let mask = ((1u32 << precision) - 1) as u16;
    let pt = options.point_transform;
    let sample = |pixel: usize, c: usize| -> u16 {
        let i = (pixel * samples + c) * bytes;
        let v = if bytes == 2 {
            u16::from_le_bytes([pixels[i], pixels[i + 1]])
        } else {
            pixels[i] as u16
        };
        (v & mask) >> pt
    };

    let mut out = Vec::with_capacity(size / 2 + 1024);
    out.extend_from_slice(&[0xFF, 0xD8]);

    // SOF3
    out.extend_from_slice(&[0xFF, 0xC3]);
    out.extend_from_slice(&(8 + 3 * samples as u16).to_be_bytes());
    out.push(precision);
    out.extend_from_slice(&info.rows.to_be_bytes());
    out.extend_from_slice(&info.columns.to_be_bytes());
    out.push(samples as u8);
    for c in 0..samples {
        out.extend_from_slice(&[c as u8 + 1, 0x11, 0]);
    }

    // DHT: table 0
    out.extend_from_slice(&[0xFF, 0xC4]);
    out.extend_from_slice(&(2 + 1 + 16 + SYMBOLS.len() as u16).to_be_bytes());
    out.push(0x00);
    out.extend_from_slice(&COUNTS);
    out.extend_from_slice(&SYMBOLS);

    if restart_mcus > 0 {
        out.extend_from_slice(&[0xFF, 0xDD, 0, 4]);
        out.extend_from_slice(&(restart_mcus as u16).to_be_bytes());
    }

    let scans: Vec<Vec<usize>> = if options.interleaved || samples == 1 {
        alloc::vec![(0..samples).collect()]
    } else {
        (0..samples).map(|c| alloc::vec![c]).collect()
    };

    let initial = 1u32 << (precision - pt - 1);
    for scan in &scans {
        // SOS
        out.extend_from_slice(&[0xFF, 0xDA]);
        out.extend_from_slice(&(6 + 2 * scan.len() as u16).to_be_bytes());
        out.push(scan.len() as u8);
        for &c in scan {
            out.extend_from_slice(&[c as u8 + 1, 0x00]);
        }
        out.extend_from_slice(&[options.predictor, 0, pt]);

        let mut writer = BitWriter::new(&mut out);
        let mut rst = 0u8;
        for y in 0..rows {
            let interval_row = match options.restart_rows {
                0 => y,
                r => y % r as usize,
            };
            if options.restart_rows > 0 && y > 0 && interval_row == 0 {
                writer.restart(rst);
                rst = (rst + 1) & 7;
            }
            for x in 0..columns {
                for &c in scan {
                    let here = y * columns + x;
                    let a = || sample(here - 1, c) as u32;
                    let b = || sample(here - columns, c) as u32;
                    let prediction = match (interval_row == 0, x) {
                        (true, 0) => initial,
                        (true, _) => a(),
                        (false, 0) => b(),
                        (false, _) => {
                            let cc = sample(here - columns - 1, c) as u32;
                            predict(options.predictor, a(), b(), cc)
                        }
                    };
                    let diff = (sample(here, c) as u32).wrapping_sub(prediction) & 0xFFFF;
                    writer.difference(diff, &codes);
                }
            }
        }
        writer.flush();
    }

    out.extend_from_slice(&[0xFF, 0xD9]);
    Ok(out)
}

fn predict(p: u8, a: u32, b: u32, c: u32) -> u32 {
    match p {
        1 => a,
        2 => b,
        3 => c,
        4 => a.wrapping_add(b).wrapping_sub(c),
        5 => a.wrapping_add(((b as i32 - c as i32) >> 1) as u32),
        6 => b.wrapping_add(((a as i32 - c as i32) >> 1) as u32),
        _ => (a + b) >> 1,
    }
}

struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    acc: u32,
    bits: u32,
}

impl<'a> BitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        BitWriter {
            out,
            acc: 0,
            bits: 0,
        }
    }

    fn put(&mut self, value: u32, n: u32) {
        for i in (0..n).rev() {
            self.acc = (self.acc << 1) | ((value >> i) & 1);
            self.bits += 1;
            if self.bits == 8 {
                let byte = self.acc as u8;
                self.out.push(byte);
                if byte == 0xFF {
                    self.out.push(0x00); // byte stuffing
                }
                self.acc = 0;
                self.bits = 0;
            }
        }
    }

    /// Writes a difference (0..=65535, modulo 2^16) as category + bits.
    fn difference(&mut self, diff: u32, codes: &[(u16, u8); 17]) {
        // Interpret modulo 2^16 as a signed value in -32768..=32767.
        let d = if diff >= 0x8000 {
            diff as i32 - 0x10000
        } else {
            diff as i32
        };
        if d == -32768 {
            let (code, len) = codes[16];
            self.put(code as u32, len as u32);
            return;
        }
        let magnitude = d.unsigned_abs();
        let ssss = 32 - magnitude.leading_zeros();
        let (code, len) = codes[ssss as usize];
        self.put(code as u32, len as u32);
        if ssss > 0 {
            let bits = if d < 0 { (d - 1) as u32 } else { d as u32 };
            self.put(bits & ((1 << ssss) - 1), ssss);
        }
    }

    /// Pads the last byte with 1-bits.
    fn flush(&mut self) {
        if self.bits > 0 {
            let n = 8 - self.bits;
            self.put((1 << n) - 1, n);
        }
    }

    fn restart(&mut self, n: u8) {
        self.flush();
        self.out.extend_from_slice(&[0xFF, 0xD0 + n]);
    }
}
