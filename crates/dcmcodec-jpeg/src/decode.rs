use alloc::vec;
use alloc::vec::Vec;

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};

use crate::bits::{find_marker, BitReader};
use crate::huffman::{Class, HuffmanTable, FAST_12BIT, FAST_8BIT};
use crate::idct::{idct_block, Sample};
use crate::output::{write_output, Plane};
use crate::JpegError;

/// Colour space of the decoded samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorOutput {
    /// The components as stored in the stream (for DICOM colour images
    /// normally YCbCr, i.e. `YBR_FULL_422` / `YBR_FULL`), upsampled to full
    /// resolution, with no colour conversion. What DCMTK and GDCM return
    /// when told not to convert.
    #[default]
    Stored,
    /// Convert YCbCr to RGB if the stream is YCbCr (see
    /// [`Header::color_space`]); RGB and grayscale streams are unchanged.
    Rgb,
}

/// Options for [`decode_frame`].
#[derive(Debug, Clone, Copy, Default)]
pub struct DecodeOptions {
    /// Layout of decoded multi-component (colour) frames.
    pub layout: PlanarConfiguration,
    /// Reject streams most decoders tolerate: missing EOI, entropy-coded
    /// data that runs out early, missing or out-of-sequence restart
    /// markers, a 12-bit SOF0 frame, and scan parameters other than
    /// `Ss = 0, Se = 63, Ah = Al = 0`.
    pub strict: bool,
    /// Resource limits checked before allocating.
    pub limits: Limits,
    /// Colour space of the output.
    pub color: ColorOutput,
}

/// The JPEG process of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Process {
    /// SOF0: baseline sequential DCT (Process 1).
    Baseline,
    /// SOF1: extended sequential DCT, Huffman-coded (Processes 2 and 4).
    Extended,
}

/// Colour space of a stream's components, decided the way libjpeg does
/// (see the crate documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSpace {
    Grayscale,
    YCbCr,
    Rgb,
    /// Two or four components.
    Other,
}

/// The parts of a JPEG frame header callers care about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub process: Process,
    /// Sample precision in bits: 8 or 12.
    pub precision: u8,
    pub rows: u16,
    pub columns: u16,
    pub components: u8,
    /// Horizontal and vertical sampling factors of each component, in
    /// frame order (unused entries are `(0, 0)`).
    pub sampling: [(u8, u8); MAX_COMPONENTS],
    pub color_space: ColorSpace,
    /// The stream has a JFIF APP0 marker.
    pub jfif: bool,
    /// The transform flag of an Adobe APP14 marker, if there is one.
    pub adobe_transform: Option<u8>,
}

pub(crate) const MAX_COMPONENTS: usize = 4;

#[derive(Clone, Copy, Default)]
pub(crate) struct Component {
    pub id: u8,
    pub h: usize,
    pub v: usize,
    pub tq: usize,
}

pub(crate) struct Frame {
    pub header: Header,
    pub components: [Component; MAX_COMPONENTS],
    pub h_max: usize,
    pub v_max: usize,
    /// MCUs per row and column of an interleaved scan.
    pub mcus_x: usize,
    pub mcus_y: usize,
}

impl Frame {
    fn count(&self) -> usize {
        self.header.components as usize
    }

    /// Width and height of component `c` in samples (T.81 A.1.1).
    pub fn component_size(&self, c: usize) -> (usize, usize) {
        let comp = &self.components[c];
        let w = (self.header.columns as usize * comp.h).div_ceil(self.h_max);
        let h = (self.header.rows as usize * comp.v).div_ceil(self.v_max);
        (w, h)
    }
}

/// Markers seen before the first scan that decide the colour space.
#[derive(Default)]
struct Markers {
    jfif: bool,
    adobe_transform: Option<u8>,
}

impl Markers {
    /// Records APP0 (JFIF) and APP14 (Adobe) markers, as libjpeg does.
    fn note(&mut self, marker: u8, segment: &[u8]) {
        if marker == 0xE0 && segment.len() >= 14 && segment.starts_with(b"JFIF\0") {
            self.jfif = true;
        }
        if marker == 0xEE && segment.len() >= 12 && segment.starts_with(b"Adobe") {
            self.adobe_transform = Some(segment[11]);
        }
    }

    /// libjpeg-turbo's `default_decompress_parms` rules.
    fn color_space(&self, frame: &Frame) -> ColorSpace {
        match frame.count() {
            1 => ColorSpace::Grayscale,
            3 => {
                let ids = [
                    frame.components[0].id,
                    frame.components[1].id,
                    frame.components[2].id,
                ];
                if self.jfif {
                    ColorSpace::YCbCr
                } else if let Some(t) = self.adobe_transform {
                    if t == 0 {
                        ColorSpace::Rgb
                    } else {
                        ColorSpace::YCbCr
                    }
                } else if ids == *b"RGB" {
                    ColorSpace::Rgb
                } else {
                    ColorSpace::YCbCr
                }
            }
            _ => ColorSpace::Other,
        }
    }
}

/// Reads the frame header (and the markers before the first scan that
/// decide the colour space) without decoding the image.
pub fn read_header(input: &[u8]) -> Result<Header, JpegError> {
    let mut parser = Parser::new(input)?;
    let mut markers = Markers::default();
    let mut frame: Option<Frame> = None;
    while let Some(marker) = parser.next_marker()? {
        match marker {
            0xC0 | 0xC1 => {
                if frame.is_some() {
                    return Err(JpegError::InvalidSegment("more than one frame header"));
                }
                frame = Some(parse_sof(marker, parser.segment()?, false)?);
            }
            0xDA | 0xD9 => break,
            0xE0..=0xEF => {
                let s = parser.segment()?;
                markers.note(marker, s);
            }
            m => check_marker(m, &mut parser)?,
        }
    }
    let mut frame = frame.ok_or(JpegError::MissingFrameHeader)?;
    frame.header.color_space = markers.color_space(&frame);
    frame.header.jfif = markers.jfif;
    frame.header.adobe_transform = markers.adobe_transform;
    Ok(frame.header)
}

/// Decodes one JPEG baseline/extended frame into a new buffer of
/// little-endian samples (one byte per sample for Bits Allocated 8, two
/// for 16).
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
    decode_checked(input, &header, info, options, &mut out)?;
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
    let header = read_header(input)?;
    check_header(&header, info)?;
    decode_checked(input, &header, info, options, out)
}

fn decode_checked(
    input: &[u8],
    header: &Header,
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), JpegError> {
    if header.precision == 8 {
        decode::<u8, FAST_8BIT>(input, info, options, out)
    } else {
        decode::<u16, FAST_12BIT>(input, info, options, out)
    }
}

fn check_info(info: &FrameInfo, limits: &Limits) -> Result<usize, JpegError> {
    if info.bits_allocated != 8 && info.bits_allocated != 16 {
        return Err(JpegError::UnsupportedBitsAllocated(info.bits_allocated));
    }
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

/// Tables defined so far.
struct Tables<const N: usize> {
    dc: [Option<HuffmanTable<N>>; 4],
    ac: [Option<HuffmanTable<N>>; 4],
    /// Quantisation tables in natural order.
    quant: [Option<[i32; 64]>; 4],
}

/// Decoder state carried from marker to marker.
struct State<S: Sample, const N: usize> {
    frame: Option<Frame>,
    tables: Tables<N>,
    restart_interval: u16,
    markers: Markers,
    planes: Vec<Plane<S>>,
    decoded: [bool; MAX_COMPONENTS],
}

fn decode<S: Sample, const N: usize>(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), JpegError> {
    let mut parser = Parser::new(input)?;
    let mut st = State::<S, N> {
        frame: None,
        tables: Tables {
            dc: [None, None, None, None],
            ac: [None, None, None, None],
            quant: [None; 4],
        },
        restart_interval: 0,
        markers: Markers::default(),
        planes: Vec::new(),
        decoded: [false; MAX_COMPONENTS],
    };
    let mut saw_eoi = false;

    while let Some(marker) = parser.next_marker()? {
        match marker {
            0xC0 | 0xC1 => {
                if st.frame.is_some() {
                    return Err(JpegError::InvalidSegment("more than one frame header"));
                }
                let f = parse_sof(marker, parser.segment()?, options.strict)?;
                check_header(&f.header, info)?;
                if f.header.precision != if S::MAX == 255 { 8 } else { 12 } {
                    return Err(JpegError::InvalidSegment("precision changed"));
                }
                st.frame = Some(f);
            }
            0xC4 => parse_dht(parser.segment()?, &mut st.tables.dc, &mut st.tables.ac)?,
            0xDB => parse_dqt(parser.segment()?, &mut st.tables.quant)?,
            0xDD => {
                let s = parser.segment()?;
                if s.len() != 2 {
                    return Err(JpegError::InvalidSegment("DRI length"));
                }
                st.restart_interval = u16::from_be_bytes([s[0], s[1]]);
            }
            0xE0..=0xEF => {
                let s = parser.segment()?;
                if st.planes.is_empty() {
                    st.markers.note(marker, s);
                }
            }
            0xDA => {
                let segment = parser.segment()?;
                let frame = st.frame.as_ref().ok_or(JpegError::MissingFrameHeader)?;
                let scan = parse_sos(segment, frame, &st.tables, &st.decoded, options.strict)?;
                if st.planes.is_empty() {
                    st.planes = allocate_planes(frame, &options.limits)?;
                }
                let end = decode_scan(
                    input,
                    parser.pos,
                    frame,
                    &scan,
                    &st.tables,
                    st.restart_interval,
                    &mut st.planes,
                    options,
                )?;
                for sc in &scan.components[..scan.count] {
                    st.decoded[sc.index] = true;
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

    let frame = st.frame.as_ref().ok_or(JpegError::MissingFrameHeader)?;
    if !st.decoded[..frame.count()].iter().all(|&d| d) {
        return Err(JpegError::IncompleteImage);
    }
    if options.strict && !saw_eoi {
        return Err(JpegError::InvalidSegment("missing EOI marker"));
    }
    let convert =
        options.color == ColorOutput::Rgb && st.markers.color_space(frame) == ColorSpace::YCbCr;
    write_output(frame, &st.planes, convert, options.layout, info, out)
}

/// One plane per component, at the component's resolution, padded to whole
/// MCUs.
fn allocate_planes<S: Sample>(frame: &Frame, limits: &Limits) -> Result<Vec<Plane<S>>, JpegError> {
    let mut planes = Vec::with_capacity(frame.count());
    let mut total = 0usize;
    for c in 0..frame.count() {
        let comp = &frame.components[c];
        let stride = frame.mcus_x * comp.h * 8;
        let rows = frame.mcus_y * comp.v * 8;
        let (width, height) = frame.component_size(c);
        let len = stride.checked_mul(rows).ok_or(FrameError::SizeOverflow)?;
        total = total
            .checked_add(
                len.checked_mul(core::mem::size_of::<S>())
                    .ok_or(FrameError::SizeOverflow)?,
            )
            .ok_or(FrameError::SizeOverflow)?;
        // The planes are at most the frame size plus MCU padding; still,
        // never allocate past the caller's limit.
        if total > limits.max_frame_bytes.saturating_mul(2) {
            return Err(FrameError::FrameTooLarge {
                size: total,
                limit: limits.max_frame_bytes,
            }
            .into());
        }
        planes.push(Plane {
            data: vec![S::default(); len],
            stride,
            width,
            height,
        });
    }
    Ok(planes)
}

/// Handles markers other than the ones the decoder acts on.
fn check_marker(marker: u8, parser: &mut Parser) -> Result<(), JpegError> {
    match marker {
        // DQT, DHT, DRI and the reserved JPG marker: skip (the decoder
        // handles the first three itself).
        0xC4 | 0xC8 | 0xDB | 0xDD => parser.segment().map(|_| ()),
        // Other frame types (progressive, lossless, hierarchical,
        // arithmetic) and the arithmetic-coding tables (DAC, 0xCC).
        0xC2..=0xCF => Err(JpegError::UnsupportedProcess(marker)),
        0xDC => Err(JpegError::Unsupported(
            "DNL marker (image height defined after the scan)",
        )),
        0xDE | 0xDF => Err(JpegError::Unsupported("hierarchical mode (DHP/EXP)")),
        // Stray restart markers or TEM carry no segment.
        0xD0..=0xD7 | 0x01 => Ok(()),
        // APPn, COM and anything else with a length: skip.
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

fn parse_sof(marker: u8, s: &[u8], strict: bool) -> Result<Frame, JpegError> {
    if s.len() < 6 {
        return Err(JpegError::InvalidSegment("SOF too short"));
    }
    let process = if marker == 0xC0 {
        Process::Baseline
    } else {
        Process::Extended
    };
    let precision = s[0];
    if precision != 8 && precision != 12 {
        return Err(JpegError::InvalidSegment("precision is not 8 or 12"));
    }
    if strict && process == Process::Baseline && precision != 8 {
        return Err(JpegError::InvalidSegment(
            "baseline (SOF0) frame is not 8-bit",
        ));
    }
    let rows = u16::from_be_bytes([s[1], s[2]]);
    let columns = u16::from_be_bytes([s[3], s[4]]);
    let n = s[5] as usize;
    if rows == 0 {
        return Err(JpegError::Unsupported("image height defined by DNL"));
    }
    if columns == 0 {
        return Err(JpegError::InvalidSegment("zero image width"));
    }
    if n == 0 || n > MAX_COMPONENTS {
        return Err(JpegError::InvalidSegment("component count"));
    }
    if s.len() != 6 + 3 * n {
        return Err(JpegError::InvalidSegment("SOF length"));
    }
    let mut components = [Component::default(); MAX_COMPONENTS];
    let mut sampling = [(0u8, 0u8); MAX_COMPONENTS];
    for (i, c) in s[6..].chunks_exact(3).enumerate() {
        let (h, v) = (c[1] >> 4, c[1] & 0x0F);
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
            return Err(JpegError::InvalidSegment("sampling factor outside 1..=4"));
        }
        if c[2] > 3 {
            return Err(JpegError::InvalidSegment("quantisation table id above 3"));
        }
        if components[..i].iter().any(|p| p.id == c[0]) {
            return Err(JpegError::InvalidSegment("duplicate component id"));
        }
        components[i] = Component {
            id: c[0],
            h: h as usize,
            v: v as usize,
            tq: c[2] as usize,
        };
        sampling[i] = (h, v);
    }
    let h_max = components[..n].iter().map(|c| c.h).max().unwrap_or(1);
    let v_max = components[..n].iter().map(|c| c.v).max().unwrap_or(1);
    // Upsampling by a fraction (e.g. factors 3 and 2) is legal in T.81 but
    // supported by no common decoder (libjpeg rejects it too).
    if components[..n]
        .iter()
        .any(|c| h_max % c.h != 0 || v_max % c.v != 0)
    {
        return Err(JpegError::Unsupported(
            "sampling factors that are not whole-number ratios of the largest",
        ));
    }
    Ok(Frame {
        header: Header {
            process,
            precision,
            rows,
            columns,
            components: n as u8,
            sampling,
            color_space: ColorSpace::Other,
            jfif: false,
            adobe_transform: None,
        },
        components,
        h_max,
        v_max,
        mcus_x: (columns as usize).div_ceil(8 * h_max),
        mcus_y: (rows as usize).div_ceil(8 * v_max),
    })
}

fn parse_dht<const N: usize>(
    mut s: &[u8],
    dc: &mut [Option<HuffmanTable<N>>; 4],
    ac: &mut [Option<HuffmanTable<N>>; 4],
) -> Result<(), JpegError> {
    if s.is_empty() {
        return Err(JpegError::InvalidSegment("empty DHT"));
    }
    while !s.is_empty() {
        if s.len() < 17 {
            return Err(JpegError::InvalidSegment("DHT too short"));
        }
        let (class, id) = (s[0] >> 4, (s[0] & 0x0F) as usize);
        if class > 1 || id > 3 {
            return Err(JpegError::InvalidSegment("Huffman table class or id"));
        }
        let counts: [u8; 16] = s[1..17].try_into().unwrap_or([0; 16]);
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        let symbols = s
            .get(17..17 + total)
            .ok_or(JpegError::InvalidSegment("DHT length"))?;
        if class == 0 {
            dc[id] = Some(HuffmanTable::new(Class::Dc, &counts, symbols)?);
        } else {
            ac[id] = Some(HuffmanTable::new(Class::Ac, &counts, symbols)?);
        }
        s = &s[17 + total..];
    }
    Ok(())
}

/// Zigzag index to natural (row-major) index, padded so that runs past the
/// end of a block land harmlessly on the last coefficient (as in libjpeg).
pub(crate) const NATURAL: [u8; 128] = {
    const ZZ: [u8; 64] = [
        0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27,
        20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
        58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
    ];
    let mut t = [63u8; 128];
    let mut i = 0;
    while i < 64 {
        t[i] = ZZ[i];
        i += 1;
    }
    t
};

fn parse_dqt(mut s: &[u8], quant: &mut [Option<[i32; 64]>; 4]) -> Result<(), JpegError> {
    if s.is_empty() {
        return Err(JpegError::InvalidSegment("empty DQT"));
    }
    while !s.is_empty() {
        let (pq, tq) = (s[0] >> 4, (s[0] & 0x0F) as usize);
        if pq > 1 || tq > 3 {
            return Err(JpegError::InvalidSegment(
                "quantisation table precision or id",
            ));
        }
        let len = if pq == 0 { 64 } else { 128 };
        let body = s
            .get(1..1 + len)
            .ok_or(JpegError::InvalidSegment("DQT length"))?;
        let mut table = [0i32; 64];
        for k in 0..64 {
            let q = if pq == 0 {
                body[k] as u16
            } else {
                u16::from_be_bytes([body[2 * k], body[2 * k + 1]])
            };
            // libjpeg-turbo keeps the IDCT multipliers as 16-bit signed
            // values; mirror that so even absurd tables decode identically.
            table[NATURAL[k] as usize] = q as i16 as i32;
        }
        quant[tq] = Some(table);
        s = &s[1 + len..];
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct ScanComponent {
    /// Index in the frame.
    index: usize,
    dc: usize,
    ac: usize,
}

struct Scan {
    components: [ScanComponent; MAX_COMPONENTS],
    count: usize,
}

fn parse_sos<const N: usize>(
    s: &[u8],
    frame: &Frame,
    st: &Tables<N>,
    decoded: &[bool; MAX_COMPONENTS],
    strict: bool,
) -> Result<Scan, JpegError> {
    let n = *s.first().ok_or(JpegError::InvalidScan("empty"))? as usize;
    if n == 0 || n > frame.count() || s.len() != 4 + 2 * n {
        return Err(JpegError::InvalidScan("component count or length"));
    }
    let mut scan = Scan {
        components: [ScanComponent::default(); MAX_COMPONENTS],
        count: n,
    };
    let mut blocks = 0;
    for (i, c) in s[1..1 + 2 * n].chunks_exact(2).enumerate() {
        let index = frame.components[..frame.count()]
            .iter()
            .position(|f| f.id == c[0])
            .ok_or(JpegError::InvalidScan("unknown component id"))?;
        if scan.components[..i].iter().any(|p| p.index == index) {
            return Err(JpegError::InvalidScan("component listed twice"));
        }
        if decoded[index] {
            return Err(JpegError::InvalidScan(
                "component already decoded by an earlier scan",
            ));
        }
        let (dc, ac) = ((c[1] >> 4) as usize, (c[1] & 0x0F) as usize);
        if dc > 3 || st.dc[dc].is_none() {
            return Err(JpegError::MissingHuffmanTable(dc as u8));
        }
        if ac > 3 || st.ac[ac].is_none() {
            return Err(JpegError::MissingHuffmanTable(ac as u8));
        }
        let comp = &frame.components[index];
        if st.quant[comp.tq].is_none() {
            return Err(JpegError::MissingQuantTable(comp.tq as u8));
        }
        blocks += comp.h * comp.v;
        scan.components[i] = ScanComponent { index, dc, ac };
    }
    if n > 1 && blocks > 10 {
        return Err(JpegError::InvalidScan("MCU has more than 10 blocks"));
    }
    let (ss, se, a) = (s[1 + 2 * n], s[2 + 2 * n], s[3 + 2 * n]);
    if strict && (ss != 0 || se != 63 || a != 0) {
        return Err(JpegError::InvalidScan(
            "not a sequential scan (Ss, Se, Ah, Al)",
        ));
    }
    Ok(scan)
}

/// Per-component state of a scan, with the tables resolved.
struct BlockCoder<'t, const N: usize> {
    dc: &'t HuffmanTable<N>,
    ac: &'t HuffmanTable<N>,
    quant: [i32; 64],
    pred: i32,
}

#[allow(clippy::too_many_arguments)]
fn decode_scan<S: Sample, const N: usize>(
    input: &[u8],
    start: usize,
    frame: &Frame,
    scan: &Scan,
    st: &Tables<N>,
    restart_interval: u16,
    planes: &mut [Plane<S>],
    options: &DecodeOptions,
) -> Result<usize, JpegError> {
    let n = scan.count;
    let mut coders: Vec<BlockCoder<N>> = Vec::with_capacity(n);
    for sc in &scan.components[..n] {
        let comp = &frame.components[sc.index];
        // Presence was checked when the scan header was parsed.
        coders.push(BlockCoder {
            dc: st.dc[sc.dc]
                .as_ref()
                .ok_or(JpegError::MissingHuffmanTable(sc.dc as u8))?,
            ac: st.ac[sc.ac]
                .as_ref()
                .ok_or(JpegError::MissingHuffmanTable(sc.ac as u8))?,
            quant: st.quant[comp.tq].ok_or(JpegError::MissingQuantTable(comp.tq as u8))?,
            pred: 0,
        });
    }

    let restart = restart_interval as usize;
    let mut reader = BitReader::new(input, start);
    let mut expected_rst = 0u8;
    let mut left = restart;
    let mut coef = [0i32; 64];

    // Restart handling before an MCU; returns false if the scan is done.
    let mut before_mcu = |reader: &mut BitReader, coders: &mut [BlockCoder<N>]| {
        if restart == 0 {
            return Ok(());
        }
        if left == 0 {
            match reader.restart() {
                Some(m) if m == expected_rst => {}
                Some(_) if !options.strict => {}
                _ => return Err(JpegError::BadRestartMarker),
            }
            expected_rst = (expected_rst + 1) & 7;
            left = restart;
            for c in coders.iter_mut() {
                c.pred = 0;
            }
        }
        left -= 1;
        Ok(())
    };

    if n == 1 {
        // Non-interleaved: one block per MCU, covering only the
        // component's own blocks (T.81 A.2.2).
        let index = scan.components[0].index;
        let (w, h) = frame.component_size(index);
        let plane = &mut planes[index];
        let stride = plane.stride;
        for by in 0..h.div_ceil(8) {
            for bx in 0..w.div_ceil(8) {
                before_mcu(&mut reader, &mut coders)?;
                let last = decode_block(&mut reader, &mut coders[0], &mut coef)?;
                let at = by * 8 * stride + bx * 8;
                idct_block(&coef, last, &mut plane.data[at..], stride);
                clear(&mut coef, last);
            }
        }
    } else {
        for my in 0..frame.mcus_y {
            for mx in 0..frame.mcus_x {
                before_mcu(&mut reader, &mut coders)?;
                for (i, sc) in scan.components[..n].iter().enumerate() {
                    let comp = &frame.components[sc.index];
                    let plane = &mut planes[sc.index];
                    let stride = plane.stride;
                    for v in 0..comp.v {
                        for h in 0..comp.h {
                            let last = decode_block(&mut reader, &mut coders[i], &mut coef)?;
                            let at = ((my * comp.v + v) * stride + mx * comp.h + h) * 8;
                            idct_block(&coef, last, &mut plane.data[at..], stride);
                            clear(&mut coef, last);
                        }
                    }
                }
            }
        }
    }

    if options.strict && reader.overran() {
        return Err(JpegError::PrematureEnd);
    }
    Ok(reader.end_position())
}

/// Zeroes the coefficients a block wrote.
#[inline(always)]
fn clear(coef: &mut [i32; 64], last: usize) {
    if last == 0 {
        coef[0] = 0;
    } else {
        *coef = [0; 64];
    }
}

/// Decodes one block's coefficients, dequantised, into `coef` (natural
/// order, all zero on entry). Returns the zigzag index of the last
/// non-zero coefficient.
#[inline(always)]
fn decode_block<const N: usize>(
    reader_ref: &mut BitReader<'_>,
    coder: &mut BlockCoder<N>,
    coef: &mut [i32; 64],
) -> Result<usize, JpegError> {
    // Work on a local copy so the bit buffer stays in registers.
    let mut reader = *reader_ref;

    // DC.
    reader.fill();
    let e = coder.dc.fast_entry(&reader);
    let diff = if e != 0 {
        reader.consume((e & 0xFF) as u32);
        e >> 16
    } else {
        let (r, _, value) = coder.dc.decode_slow(reader)?;
        reader = r;
        value
    };
    coder.pred = coder.pred.wrapping_add(diff);
    // libjpeg stores coefficients as 16-bit values.
    coef[0] = (coder.pred as i16 as i32).wrapping_mul(coder.quant[0]);

    // AC.
    let ac = coder.ac;
    let quant = &coder.quant;
    let mut k = 1usize;
    let mut last = 0usize;
    while k < 64 {
        reader.fill();
        let e = ac.fast_entry(&reader);
        let (run, value) = if e != 0 {
            reader.consume((e & 0xFF) as u32);
            (((e >> 8) & 0xFF) as usize, e >> 16)
        } else {
            let (r, run, value) = ac.decode_slow(reader)?;
            reader = r;
            (run as usize, value)
        };
        // End of block jumps past 63 and ZRL writes a zero; a run past the
        // end lands on coefficient 63, as in libjpeg.
        k += run;
        let z = NATURAL[k & 127] as usize;
        coef[z] = (value as i16 as i32).wrapping_mul(quant[z]);
        if value != 0 {
            last = k;
        }
        k += 1;
    }
    *reader_ref = reader;
    Ok(last)
}
