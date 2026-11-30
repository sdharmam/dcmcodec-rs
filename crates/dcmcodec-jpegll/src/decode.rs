use alloc::vec;
use alloc::vec::Vec;

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};

use crate::bits::{find_marker, BitReader};
use crate::huffman::HuffmanTable;
use crate::{bytes_per_sample, JpegError};

/// Options for [`decode_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct DecodeOptions {
    /// Layout of decoded multi-component (colour) frames.
    pub layout: PlanarConfiguration,
    /// Reject streams most decoders tolerate: missing EOI, entropy-coded
    /// data that runs out early, out-of-sequence restart markers.
    pub strict: bool,
    /// Resource limits checked before allocating.
    pub limits: Limits,
}

/// The parts of a lossless JPEG frame header (SOF3) callers care about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Sample precision in bits (2..=16).
    pub precision: u8,
    pub rows: u16,
    pub columns: u16,
    pub components: u8,
}

const MAX_COMPONENTS: usize = 4;

#[derive(Clone, Copy)]
struct Component {
    id: u8,
}

struct Frame {
    header: Header,
    components: [Component; MAX_COMPONENTS],
}

/// Reads the frame header (SOF3) without decoding the image.
pub fn read_header(input: &[u8]) -> Result<Header, JpegError> {
    let mut parser = Parser::new(input)?;
    while let Some(marker) = parser.next_marker()? {
        match marker {
            0xC3 => return Ok(parse_sof(parser.segment()?)?.header),
            0xD9 | 0xDA => break,
            m => check_marker(m, &mut parser)?,
        }
    }
    Err(JpegError::MissingFrameHeader)
}

/// Decodes one JPEG Lossless frame into a new buffer of little-endian
/// samples (one byte per sample for Bits Allocated 8, two for 16).
pub fn decode_frame(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
) -> Result<Vec<u8>, JpegError> {
    let size = check_info(info, &options.limits)?;
    // Validate the headers before allocating the output.
    let header = read_header(input)?;
    check_header(&header, info)?;
    let mut out = vec![0u8; size];
    decode(input, info, options, &mut out)?;
    Ok(out)
}

/// Like [`decode_frame`], but writes into a caller-provided buffer of
/// exactly the decoded frame size.
pub fn decode_frame_into(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), JpegError> {
    let size = check_info(info, &options.limits)?;
    if out.len() != size {
        return Err(FrameError::OutputSizeMismatch {
            expected: size,
            actual: out.len(),
        }
        .into());
    }
    decode(input, info, options, out)
}

fn check_info(info: &FrameInfo, limits: &Limits) -> Result<usize, JpegError> {
    bytes_per_sample(info.bits_allocated)?;
    Ok(info.validate(limits)?)
}

fn check_header(header: &Header, info: &FrameInfo) -> Result<(), JpegError> {
    let checks = [
        ("rows", header.rows as u32, info.rows as u32),
        ("columns", header.columns as u32, info.columns as u32),
        (
            "components",
            header.components as u32,
            info.samples_per_pixel as u32,
        ),
    ];
    for (field, jpeg, dicom) in checks {
        if jpeg != dicom {
            return Err(JpegError::HeaderMismatch { field, jpeg, dicom });
        }
    }
    if header.precision as u16 > info.bits_allocated {
        return Err(JpegError::PrecisionTooLarge {
            precision: header.precision,
            bits_allocated: info.bits_allocated,
        });
    }
    Ok(())
}

fn decode(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), JpegError> {
    let mut parser = Parser::new(input)?;
    let mut frame: Option<Frame> = None;
    let mut tables: [Option<HuffmanTable>; 4] = [None, None, None, None];
    let mut restart_interval = 0u16;
    let mut decoded = [false; MAX_COMPONENTS];
    let mut saw_eoi = false;

    while let Some(marker) = parser.next_marker()? {
        match marker {
            0xC3 => {
                if frame.is_some() {
                    return Err(JpegError::InvalidSegment("more than one frame header"));
                }
                let f = parse_sof(parser.segment()?)?;
                check_header(&f.header, info)?;
                frame = Some(f);
            }
            0xC4 => parse_dht(parser.segment()?, &mut tables)?,
            0xDD => {
                let s = parser.segment()?;
                if s.len() != 2 {
                    return Err(JpegError::InvalidSegment("DRI length"));
                }
                restart_interval = u16::from_be_bytes([s[0], s[1]]);
            }
            0xDA => {
                let frame = frame.as_ref().ok_or(JpegError::MissingFrameHeader)?;
                let scan = parse_sos(parser.segment()?, frame, &tables)?;
                let end = decode_scan(
                    input,
                    parser.pos,
                    frame,
                    &scan,
                    &tables,
                    restart_interval,
                    info,
                    options,
                    out,
                )?;
                for &(component, _) in &scan.components[..scan.count] {
                    decoded[component] = true;
                }
                parser.pos = end;
            }
            0xD9 => {
                saw_eoi = true;
                break;
            }
            m => check_marker(m, &mut parser)?,
        }
    }

    let frame = frame.ok_or(JpegError::MissingFrameHeader)?;
    if !decoded[..frame.header.components as usize]
        .iter()
        .all(|&d| d)
    {
        return Err(JpegError::IncompleteImage);
    }
    if options.strict && !saw_eoi {
        return Err(JpegError::InvalidSegment("missing EOI marker"));
    }
    Ok(())
}

/// Handles markers other than the ones the decoder acts on.
fn check_marker(marker: u8, parser: &mut Parser) -> Result<(), JpegError> {
    match marker {
        // DHT and the reserved JPG marker share the SOF range but are not
        // frame headers: skip them here (the decoder handles DHT itself).
        0xC4 | 0xC8 => parser.segment().map(|_| ()),
        // Other frame types: baseline, extended, progressive, hierarchical,
        // and arithmetic coding (including its DAC tables, 0xCC).
        0xC0..=0xCF => Err(JpegError::UnsupportedProcess(marker)),
        0xDC => Err(JpegError::Unsupported(
            "DNL marker (image height defined after the scan)",
        )),
        // Stray restart markers or TEM carry no segment.
        0xD0..=0xD7 | 0x01 => Ok(()),
        // APPn, COM, DQT and anything else with a length: skip.
        _ => parser.segment().map(|_| ()),
    }
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(data: &'a [u8]) -> Result<Self, JpegError> {
        if data.get(..2) != Some(&[0xFF, 0xD8]) {
            return Err(JpegError::MissingSoi);
        }
        Ok(Parser { data, pos: 2 })
    }

    /// Next marker code, skipping fill bytes; `None` at the end of the data.
    fn next_marker(&mut self) -> Result<Option<u8>, JpegError> {
        let Some(at) = find_marker(self.data, self.pos) else {
            return Ok(None);
        };
        self.pos = at + 2;
        Ok(Some(self.data[at + 1]))
    }

    /// The body of the marker segment at the current position.
    fn segment(&mut self) -> Result<&'a [u8], JpegError> {
        let len_bytes = self
            .data
            .get(self.pos..self.pos + 2)
            .ok_or(JpegError::Truncated)?;
        let len = u16::from_be_bytes([len_bytes[0], len_bytes[1]]) as usize;
        if len < 2 {
            return Err(JpegError::InvalidSegment("segment length below 2"));
        }
        let body = self
            .data
            .get(self.pos + 2..self.pos + len)
            .ok_or(JpegError::Truncated)?;
        self.pos += len;
        Ok(body)
    }
}

fn parse_sof(s: &[u8]) -> Result<Frame, JpegError> {
    if s.len() < 6 {
        return Err(JpegError::InvalidSegment("SOF too short"));
    }
    let header = Header {
        precision: s[0],
        rows: u16::from_be_bytes([s[1], s[2]]),
        columns: u16::from_be_bytes([s[3], s[4]]),
        components: s[5],
    };
    if !(2..=16).contains(&header.precision) {
        return Err(JpegError::InvalidSegment("precision outside 2..=16"));
    }
    if header.rows == 0 {
        return Err(JpegError::Unsupported("image height defined by DNL"));
    }
    if header.columns == 0 {
        return Err(JpegError::InvalidSegment("zero image width"));
    }
    let n = header.components as usize;
    if n == 0 || n > MAX_COMPONENTS {
        return Err(JpegError::InvalidSegment("component count"));
    }
    if s.len() != 6 + 3 * n {
        return Err(JpegError::InvalidSegment("SOF length"));
    }
    let mut components = [Component { id: 0 }; MAX_COMPONENTS];
    for (i, c) in s[6..].chunks_exact(3).enumerate() {
        if c[1] != 0x11 {
            return Err(JpegError::Unsupported(
                "chroma subsampling in lossless JPEG",
            ));
        }
        if components[..i].iter().any(|p| p.id == c[0]) {
            return Err(JpegError::InvalidSegment("duplicate component id"));
        }
        components[i] = Component { id: c[0] };
    }
    Ok(Frame { header, components })
}

fn parse_dht(mut s: &[u8], tables: &mut [Option<HuffmanTable>; 4]) -> Result<(), JpegError> {
    while !s.is_empty() {
        if s.len() < 17 {
            return Err(JpegError::InvalidSegment("DHT too short"));
        }
        let (class, id) = (s[0] >> 4, (s[0] & 0x0F) as usize);
        if id > 3 {
            return Err(JpegError::InvalidSegment("Huffman table id above 3"));
        }
        let counts: [u8; 16] = s[1..17].try_into().unwrap_or([0; 16]);
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        let symbols = s
            .get(17..17 + total)
            .ok_or(JpegError::InvalidSegment("DHT length"))?;
        // Lossless JPEG only uses "DC" (class 0) tables; ignore AC tables.
        if class == 0 {
            tables[id] = Some(HuffmanTable::new(&counts, symbols)?);
        }
        s = &s[17 + total..];
    }
    Ok(())
}

struct Scan {
    /// (frame component index, Huffman table id)
    components: [(usize, usize); MAX_COMPONENTS],
    count: usize,
    predictor: u8,
    point_transform: u8,
}

fn parse_sos(
    s: &[u8],
    frame: &Frame,
    tables: &[Option<HuffmanTable>; 4],
) -> Result<Scan, JpegError> {
    let n = *s.first().ok_or(JpegError::InvalidScan("empty"))? as usize;
    if n == 0 || n > frame.header.components as usize || s.len() != 4 + 2 * n {
        return Err(JpegError::InvalidScan("component count or length"));
    }
    let mut scan = Scan {
        components: [(0, 0); MAX_COMPONENTS],
        count: n,
        predictor: s[1 + 2 * n],
        point_transform: s[3 + 2 * n] & 0x0F,
    };
    for (i, c) in s[1..1 + 2 * n].chunks_exact(2).enumerate() {
        let index = frame.components[..frame.header.components as usize]
            .iter()
            .position(|f| f.id == c[0])
            .ok_or(JpegError::InvalidScan("unknown component id"))?;
        if scan.components[..i].iter().any(|&(p, _)| p == index) {
            return Err(JpegError::InvalidScan("component listed twice"));
        }
        let table = (c[1] >> 4) as usize;
        if table > 3 || tables[table].is_none() {
            return Err(JpegError::MissingHuffmanTable(table as u8));
        }
        scan.components[i] = (index, table);
    }
    if !(1..=7).contains(&scan.predictor) {
        return Err(JpegError::InvalidScan("predictor outside 1..=7"));
    }
    if s[2 + 2 * n] != 0 || s[3 + 2 * n] >> 4 != 0 {
        return Err(JpegError::InvalidScan("Se or Ah not zero"));
    }
    if scan.point_transform >= frame.header.precision {
        return Err(JpegError::InvalidScan("point transform too large"));
    }
    Ok(scan)
}

/// Where decoded samples of each component go in the output.
struct OutputLayout {
    columns: usize,
    rows: usize,
    samples: usize,
    bytes: usize,
    planar: bool,
}

impl OutputLayout {
    /// Writes a decoded row whose components are already in output order
    /// (all components, interleaved output).
    #[inline]
    fn write_pixels(&self, out: &mut [u8], y: usize, row: &[u16], shift: u32) {
        let start = y * row.len() * self.bytes;
        let dst = &mut out[start..start + row.len() * self.bytes];
        if self.bytes == 2 {
            for (d, &v) in dst.chunks_exact_mut(2).zip(row) {
                d.copy_from_slice(&(v << shift).to_le_bytes());
            }
        } else {
            for (d, &v) in dst.iter_mut().zip(row) {
                *d = (v << shift) as u8;
            }
        }
    }

    /// Writes one component of a decoded row.
    fn write_component(
        &self,
        out: &mut [u8],
        component: usize,
        y: usize,
        values: impl Iterator<Item = u16>,
        shift: u32,
    ) {
        let (start, step) = if self.planar {
            (
                (component * self.rows + y) * self.columns * self.bytes,
                self.bytes,
            )
        } else {
            (
                (y * self.columns * self.samples + component) * self.bytes,
                self.samples * self.bytes,
            )
        };
        for (dst, v) in out[start..].chunks_mut(step).zip(values) {
            if self.bytes == 2 {
                dst[..2].copy_from_slice(&(v << shift).to_le_bytes());
            } else {
                dst[0] = (v << shift) as u8;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_scan(
    input: &[u8],
    start: usize,
    frame: &Frame,
    scan: &Scan,
    tables: &[Option<HuffmanTable>; 4],
    restart_interval: u16,
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<usize, JpegError> {
    let columns = frame.header.columns as usize;
    let rows = frame.header.rows as usize;
    let layout = OutputLayout {
        columns,
        rows,
        samples: frame.header.components as usize,
        bytes: bytes_per_sample(info.bits_allocated)?,
        planar: options.layout == PlanarConfiguration::Planar,
    };

    // In lossless JPEG with 1x1 sampling, one MCU is one sample of every
    // scan component, so a restart interval of R MCUs spans R / columns rows.
    let restart_rows = match restart_interval as usize {
        0 => usize::MAX,
        r if r % columns == 0 => r / columns,
        _ => {
            return Err(JpegError::Unsupported(
                "restart interval that is not a whole number of rows",
            ))
        }
    };

    let n = scan.count;
    let pt = scan.point_transform as u32;
    let initial = 1u32 << (frame.header.precision as u32 - pt - 1);
    // Table presence was checked when the scan header was parsed.
    let huff: Vec<&HuffmanTable> = scan.components[..n]
        .iter()
        .map(|&(_, t)| {
            tables[t]
                .as_ref()
                .ok_or(JpegError::MissingHuffmanTable(t as u8))
        })
        .collect::<Result<_, _>>()?;

    // Previous and current row, components interleaved: row[x * n + i].
    let mut prev = vec![0u16; columns * n];
    let mut cur = vec![0u16; columns * n];
    // A row of a scan holding every component, in frame order, is already in
    // interleaved output order and can be copied straight out.
    let whole_pixels = !layout.planar
        && n == layout.samples
        && scan.components[..n]
            .iter()
            .enumerate()
            .all(|(i, &(c, _))| c == i);

    let mut reader = BitReader::new(input, start);
    let mut expected_rst = 0u8;
    let mut rows_in_interval = 0usize;

    for y in 0..rows {
        if rows_in_interval == restart_rows {
            match reader.restart() {
                Some(m) if m == expected_rst => {}
                Some(_) if !options.strict => {}
                _ => return Err(JpegError::BadRestartMarker),
            }
            expected_rst = (expected_rst + 1) & 7;
            rows_in_interval = 0;
        }
        let first_line = rows_in_interval == 0;
        let (p, f, i) = (scan.predictor, first_line, initial);
        match n {
            1 => decode_row::<1>(&mut reader, &[huff[0]], &prev, &mut cur, p, f, i)?,
            2 => decode_row::<2>(&mut reader, &[huff[0], huff[1]], &prev, &mut cur, p, f, i)?,
            3 => decode_row::<3>(
                &mut reader,
                &[huff[0], huff[1], huff[2]],
                &prev,
                &mut cur,
                p,
                f,
                i,
            )?,
            _ => decode_row::<4>(
                &mut reader,
                &[huff[0], huff[1], huff[2], huff[3]],
                &prev,
                &mut cur,
                p,
                f,
                i,
            )?,
        }

        if whole_pixels {
            layout.write_pixels(out, y, &cur, pt);
        } else {
            for (i, &(component, _)) in scan.components[..n].iter().enumerate() {
                let values = cur.iter().skip(i).step_by(n).copied();
                layout.write_component(out, component, y, values, pt);
            }
        }
        core::mem::swap(&mut prev, &mut cur);
        rows_in_interval += 1;
    }

    if options.strict && reader.overran() {
        return Err(JpegError::PrematureEnd);
    }
    Ok(reader.end_position())
}

/// Prediction from left (a), above (b) and above-left (c), T.81 Table H.1.
/// Arithmetic is modulo 2^16, as the standard requires.
#[inline(always)]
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

/// Decodes one row of a scan with `N` interleaved components; `prev` and
/// `cur` hold `row[x * N + i]`. The component count and predictor are
/// compile-time constants in the hot loops, so each combination gets its own
/// tight loop with no per-sample branching.
// Index loops are clearer than iterators here: each step reads three arrays.
#[allow(clippy::needless_range_loop)]
#[inline(always)]
fn decode_row<const N: usize>(
    reader: &mut BitReader,
    tables: &[&HuffmanTable; N],
    prev: &[u16],
    cur: &mut [u16],
    predictor: u8,
    first_line: bool,
    initial: u32,
) -> Result<(), JpegError> {
    let width = cur.len() / N;
    debug_assert!(prev.len() == cur.len() && cur.len() % N == 0 && width > 0);
    // First pixel: the default value on the first line, else the pixel above.
    for i in 0..N {
        let p = if first_line { initial } else { prev[i] as u32 };
        cur[i] = p.wrapping_add(tables[i].decode_difference(reader)?) as u16;
    }
    if first_line {
        // Rest of the first line: predict from the left (predictor 1).
        for x in 1..width {
            for i in 0..N {
                let j = x * N + i;
                let a = cur[j - N] as u32;
                cur[j] = a.wrapping_add(tables[i].decode_difference(reader)?) as u16;
            }
        }
        return Ok(());
    }
    macro_rules! rows {
        ($($p:literal)*) => {
            match predictor {
                $($p => {
                    for x in 1..width {
                        for i in 0..N {
                            let j = x * N + i;
                            let (a, b, c) = (cur[j - N] as u32, prev[j] as u32, prev[j - N] as u32);
                            let d = tables[i].decode_difference(reader)?;
                            cur[j] = predict($p, a, b, c).wrapping_add(d) as u16;
                        }
                    }
                })*
                _ => unreachable!("predictor validated to be 1..=7"),
            }
        };
    }
    rows!(1 2 3 4 5 6 7);
    Ok(())
}
