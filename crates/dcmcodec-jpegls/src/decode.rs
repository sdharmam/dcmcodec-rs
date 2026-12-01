use alloc::vec;
use alloc::vec::Vec;

use dcmcodec_core::{FrameError, FrameInfo, Limits, PlanarConfiguration};

use crate::bits::BitReader;
use crate::params::{med, CodingParams, Model, PresetParameters, Quantizer, J};
use crate::{bytes_per_sample, ColorTransform, InterleaveMode, JlsError};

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

/// The JPEG-LS frame header (SOF55) and the parameters of the first scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Sample precision in bits (2..=16).
    pub precision: u8,
    pub rows: u16,
    pub columns: u16,
    pub components: u8,
    /// Maximum error of the first scan (0 = lossless).
    pub near: u8,
    /// Interleave mode of the first scan.
    pub interleave: InterleaveMode,
    /// Preset coding parameters in effect for the first scan (0 = default).
    pub preset: PresetParameters,
    /// HP colour transform, if the stream declares one.
    pub color_transform: ColorTransform,
}

const MAX_COMPONENTS: usize = 4;

struct Frame {
    precision: u8,
    rows: u16,
    columns: u16,
    count: usize,
    ids: [u8; MAX_COMPONENTS],
}

/// Reads the frame header and first scan header without decoding.
pub fn read_header(input: &[u8]) -> Result<Header, JlsError> {
    let mut parser = Parser::new(input)?;
    let mut state = State::default();
    while let Some(marker) = parser.next_marker()? {
        if marker == 0xDA {
            let frame = state.frame.as_ref().ok_or(JlsError::MissingFrameHeader)?;
            let scan = parse_sos(parser.segment()?, frame)?;
            return Ok(Header {
                precision: frame.precision,
                rows: frame.rows,
                columns: frame.columns,
                components: frame.count as u8,
                near: scan.near,
                interleave: scan.interleave,
                preset: state.preset,
                color_transform: state.transform,
            });
        }
        if marker == 0xD9 {
            break;
        }
        state.handle(marker, &mut parser)?;
    }
    Err(match state.frame {
        None => JlsError::MissingFrameHeader,
        Some(_) => JlsError::IncompleteImage,
    })
}

/// Decodes one JPEG-LS frame into a new buffer of little-endian samples
/// (one byte per sample for Bits Allocated 8, two for 16).
pub fn decode_frame(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
) -> Result<Vec<u8>, JlsError> {
    let size = check_info(info, &options.limits)?;
    // Validate the headers before allocating the output.
    let header = read_header(input)?;
    check_header(
        header.precision,
        header.rows,
        header.columns,
        header.components,
        info,
    )?;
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
) -> Result<(), JlsError> {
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

fn check_info(info: &FrameInfo, limits: &Limits) -> Result<usize, JlsError> {
    bytes_per_sample(info.bits_allocated)?;
    Ok(info.validate(limits)?)
}

fn check_header(
    precision: u8,
    rows: u16,
    columns: u16,
    components: u8,
    info: &FrameInfo,
) -> Result<(), JlsError> {
    let checks = [
        ("rows", rows as u32, info.rows as u32),
        ("columns", columns as u32, info.columns as u32),
        (
            "components",
            components as u32,
            info.samples_per_pixel as u32,
        ),
    ];
    for (field, jpeg, dicom) in checks {
        if jpeg != dicom {
            return Err(JlsError::HeaderMismatch { field, jpeg, dicom });
        }
    }
    if precision as u16 > info.bits_allocated {
        return Err(JlsError::PrecisionTooLarge {
            precision,
            bits_allocated: info.bits_allocated,
        });
    }
    Ok(())
}

/// Marker-level state shared by [`read_header`] and the decoder.
#[derive(Default)]
struct State {
    frame: Option<Frame>,
    preset: PresetParameters,
    restart_interval: u32,
    transform: ColorTransform,
}

impl State {
    /// Handles every marker other than SOS and EOI.
    fn handle(&mut self, marker: u8, parser: &mut Parser) -> Result<(), JlsError> {
        match marker {
            0xF7 => {
                if self.frame.is_some() {
                    return Err(JlsError::InvalidSegment("more than one frame header"));
                }
                self.frame = Some(parse_sof(parser.segment()?)?);
            }
            0xF8 => self.preset = parse_lse(parser.segment()?, self.preset)?,
            0xDD => {
                let s = parser.segment()?;
                if s.is_empty() || s.len() > 4 {
                    return Err(JlsError::InvalidSegment("DRI length"));
                }
                self.restart_interval = s.iter().fold(0u32, |v, &b| (v << 8) | b as u32);
            }
            0xE8 => {
                // HP colour transform: APP8 "mrfx" + transform id.
                let s = parser.segment()?;
                if s.len() == 5 && &s[..4] == b"mrfx" {
                    self.transform = match s[4] {
                        0 => ColorTransform::None,
                        1 => ColorTransform::Hp1,
                        2 => ColorTransform::Hp2,
                        3 => ColorTransform::Hp3,
                        4 | 5 => return Err(JlsError::Unsupported("HP lossy colour transform")),
                        _ => return Err(JlsError::InvalidSegment("unknown colour transform")),
                    };
                }
            }
            // The T.870 extensions (SOF57) and every other JPEG process.
            0xC0..=0xCF if marker != 0xC4 && marker != 0xC8 && marker != 0xCC => {
                return Err(JlsError::UnsupportedProcess(marker))
            }
            0xF9 => return Err(JlsError::UnsupportedProcess(marker)),
            0xDC => {
                return Err(JlsError::Unsupported(
                    "DNL marker (image height defined after the scan)",
                ))
            }
            // Stray restart markers or TEM carry no segment.
            0xD0..=0xD7 | 0x01 => {}
            // APPn, COM and anything else with a length: skip.
            _ => {
                parser.segment()?;
            }
        }
        Ok(())
    }
}

fn decode(
    input: &[u8],
    info: &FrameInfo,
    options: &DecodeOptions,
    out: &mut [u8],
) -> Result<(), JlsError> {
    let mut parser = Parser::new(input)?;
    let mut state = State::default();
    let mut decoded = [false; MAX_COMPONENTS];
    let mut saw_eoi = false;

    while let Some(marker) = parser.next_marker()? {
        match marker {
            0xF7 => {
                state.handle(marker, &mut parser)?;
                if let Some(f) = &state.frame {
                    check_header(f.precision, f.rows, f.columns, f.count as u8, info)?;
                }
            }
            0xDA => {
                let frame = state.frame.as_ref().ok_or(JlsError::MissingFrameHeader)?;
                let scan = parse_sos(parser.segment()?, frame)?;
                for &c in &scan.components[..scan.count] {
                    if decoded[c] {
                        return Err(JlsError::InvalidScan("component decoded twice"));
                    }
                    decoded[c] = true;
                }
                let params = CodingParams::new(frame.precision, scan.near, &state.preset)?;

                let layout = Layout {
                    columns: frame.columns as usize,
                    rows: frame.rows as usize,
                    samples: frame.count,
                    bytes: bytes_per_sample(info.bits_allocated)?,
                    planar: options.layout == PlanarConfiguration::Planar,
                };
                let mut scan_decoder = ScanDecoder {
                    reader: BitReader::new(input, parser.pos),
                    model: Model::new(&params),
                    shared: Shared {
                        quantizer: params.quantizer(),
                        p: params,
                    },
                };
                scan_decoder.decode(
                    &scan,
                    state.restart_interval,
                    state.transform,
                    frame.precision,
                    &layout,
                    options.strict,
                    out,
                )?;
                let reader = &mut scan_decoder.reader;
                if options.strict && reader.overran() {
                    return Err(JlsError::PrematureEnd);
                }
                parser.pos = reader.end_position();
            }
            0xD9 => {
                saw_eoi = true;
                break;
            }
            m => state.handle(m, &mut parser)?,
        }
    }

    let frame = state.frame.ok_or(JlsError::MissingFrameHeader)?;
    if !decoded[..frame.count].iter().all(|&d| d) {
        return Err(JlsError::IncompleteImage);
    }
    if options.strict && !saw_eoi {
        return Err(JlsError::InvalidSegment("missing EOI marker"));
    }
    Ok(())
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(data: &'a [u8]) -> Result<Self, JlsError> {
        if data.get(..2) != Some(&[0xFF, 0xD8]) {
            return Err(JlsError::MissingSoi);
        }
        Ok(Parser { data, pos: 2 })
    }

    /// Next marker code, skipping fill bytes and any garbage before it;
    /// `None` at the end of the data.
    fn next_marker(&mut self) -> Result<Option<u8>, JlsError> {
        let mut i = self.pos;
        while i + 1 < self.data.len() {
            if self.data[i] == 0xFF && self.data[i + 1] != 0xFF && self.data[i + 1] != 0x00 {
                self.pos = i + 2;
                return Ok(Some(self.data[i + 1]));
            }
            i += 1;
        }
        self.pos = self.data.len();
        Ok(None)
    }

    /// The body of the marker segment at the current position.
    fn segment(&mut self) -> Result<&'a [u8], JlsError> {
        let len_bytes = self
            .data
            .get(self.pos..self.pos + 2)
            .ok_or(JlsError::Truncated)?;
        let len = u16::from_be_bytes([len_bytes[0], len_bytes[1]]) as usize;
        if len < 2 {
            return Err(JlsError::InvalidSegment("segment length below 2"));
        }
        let body = self
            .data
            .get(self.pos + 2..self.pos + len)
            .ok_or(JlsError::Truncated)?;
        self.pos += len;
        Ok(body)
    }
}

fn parse_sof(s: &[u8]) -> Result<Frame, JlsError> {
    if s.len() < 6 {
        return Err(JlsError::InvalidSegment("SOF too short"));
    }
    let precision = s[0];
    let rows = u16::from_be_bytes([s[1], s[2]]);
    let columns = u16::from_be_bytes([s[3], s[4]]);
    let count = s[5] as usize;
    if !(2..=16).contains(&precision) {
        return Err(JlsError::InvalidSegment("precision outside 2..=16"));
    }
    if rows == 0 || columns == 0 {
        return Err(JlsError::Unsupported(
            "image size defined later (DNL or LSE oversize dimensions)",
        ));
    }
    if count == 0 || count > MAX_COMPONENTS {
        return Err(JlsError::InvalidSegment("component count"));
    }
    if s.len() != 6 + 3 * count {
        return Err(JlsError::InvalidSegment("SOF length"));
    }
    let mut ids = [0u8; MAX_COMPONENTS];
    for (i, c) in s[6..].chunks_exact(3).enumerate() {
        if c[1] != 0x11 {
            return Err(JlsError::Unsupported("component subsampling"));
        }
        if ids[..i].contains(&c[0]) {
            return Err(JlsError::InvalidSegment("duplicate component id"));
        }
        ids[i] = c[0];
    }
    Ok(Frame {
        precision,
        rows,
        columns,
        count,
        ids,
    })
}

/// Parses an LSE segment (T.87 C.2.4.1). Only preset coding parameters
/// (id 1) are supported.
fn parse_lse(s: &[u8], current: PresetParameters) -> Result<PresetParameters, JlsError> {
    match s.first() {
        Some(1) => {
            if s.len() != 11 {
                return Err(JlsError::InvalidSegment("LSE preset parameters length"));
            }
            let v = |i: usize| u16::from_be_bytes([s[i], s[i + 1]]);
            let _ = current;
            // Values are validated against the scan's NEAR when it starts.
            Ok(PresetParameters {
                maxval: v(1),
                t1: v(3),
                t2: v(5),
                t3: v(7),
                reset: v(9),
            })
        }
        Some(2) | Some(3) => Err(JlsError::Unsupported("JPEG-LS mapping tables (palettes)")),
        Some(4) => Err(JlsError::Unsupported("JPEG-LS oversize image dimensions")),
        Some(_) => Err(JlsError::InvalidSegment("unknown LSE id")),
        None => Err(JlsError::InvalidSegment("empty LSE")),
    }
}

struct Scan {
    /// Frame component index of each scan component.
    components: [usize; MAX_COMPONENTS],
    count: usize,
    near: u8,
    interleave: InterleaveMode,
}

fn parse_sos(s: &[u8], frame: &Frame) -> Result<Scan, JlsError> {
    let n = *s.first().ok_or(JlsError::InvalidScan("empty"))? as usize;
    if n == 0 || n > frame.count || s.len() != 4 + 2 * n {
        return Err(JlsError::InvalidScan("component count or length"));
    }
    let mut scan = Scan {
        components: [0; MAX_COMPONENTS],
        count: n,
        near: s[1 + 2 * n],
        interleave: match s[2 + 2 * n] {
            0 => InterleaveMode::None,
            1 => InterleaveMode::Line,
            2 => InterleaveMode::Sample,
            _ => return Err(JlsError::InvalidScan("interleave mode above 2")),
        },
    };
    for (i, c) in s[1..1 + 2 * n].chunks_exact(2).enumerate() {
        let index = frame.ids[..frame.count]
            .iter()
            .position(|&id| id == c[0])
            .ok_or(JlsError::InvalidScan("unknown component id"))?;
        if scan.components[..i].contains(&index) {
            return Err(JlsError::InvalidScan("component listed twice"));
        }
        if c[1] != 0 {
            return Err(JlsError::Unsupported("JPEG-LS mapping tables (palettes)"));
        }
        scan.components[i] = index;
    }
    if n > 1 && scan.interleave == InterleaveMode::None {
        return Err(JlsError::InvalidScan(
            "several components in a non-interleaved scan",
        ));
    }
    match s[3 + 2 * n] {
        0 => {}
        b if b >> 4 != 0 => return Err(JlsError::InvalidScan("Ah not zero")),
        _ => return Err(JlsError::Unsupported("JPEG-LS point transform")),
    }
    Ok(scan)
}

/// Where decoded samples go in the output.
struct Layout {
    columns: usize,
    rows: usize,
    samples: usize,
    bytes: usize,
    planar: bool,
}

impl Layout {
    /// Writes one line of frame component `component`; `line` holds the
    /// samples at indices `1..=columns` (index 0 is edge padding).
    #[inline]
    fn write(&self, out: &mut [u8], component: usize, y: usize, line: &[i32]) {
        let values = &line[1..=self.columns];
        let (start, step) = if self.planar || self.samples == 1 {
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
        let Some(dst) = out.get_mut(start..) else {
            return;
        };
        match (self.bytes, step) {
            (1, 1) => {
                for (d, &v) in dst.iter_mut().zip(values) {
                    *d = v as u8;
                }
            }
            (2, 2) => {
                for (d, &v) in dst.chunks_exact_mut(2).zip(values) {
                    d.copy_from_slice(&(v as u16).to_le_bytes());
                }
            }
            (1, _) => {
                for (d, &v) in dst.iter_mut().step_by(step).zip(values) {
                    *d = v as u8;
                }
            }
            _ => {
                for (d, &v) in dst.chunks_mut(step).zip(values) {
                    d[..2].copy_from_slice(&(v as u16).to_le_bytes());
                }
            }
        }
    }
}

/// Two line buffers (previous and current) for one component, each with
/// one sample of padding on either side.
struct Lines {
    buf: Vec<i32>,
    stride: usize,
}

impl Lines {
    fn new(columns: usize) -> Self {
        Lines {
            buf: vec![0; 2 * (columns + 2)],
            stride: columns + 2,
        }
    }

    /// `(previous, current)` for line `y`, with the edge samples set up
    /// (T.87 A.2.1): `Ra` of the first sample is `Rb`, and `Rd` of the last
    /// sample is `Rb`.
    #[inline(always)]
    fn split(&mut self, y: usize) -> (&mut [i32], &mut [i32]) {
        let (a, b) = self.buf.split_at_mut(self.stride);
        let (prev, cur) = if y % 2 == 0 { (b, a) } else { (a, b) };
        let w = prev.len() - 2;
        prev[w + 1] = prev[w];
        cur[0] = prev[1];
        (prev, cur)
    }

    fn clear(&mut self) {
        self.buf.fill(0);
    }
}

struct ScanDecoder<'a> {
    reader: BitReader<'a>,
    shared: Shared,
    model: Model,
}

/// What the per-sample functions read but never change.
struct Shared {
    p: CodingParams,
    quantizer: Quantizer,
}

// The per-sample work is done by free functions that take the bit reader,
// the model and the shared parameters as separate arguments: that tells
// the compiler they cannot alias, so the bit reader's state stays in
// registers across the stores to line buffers and contexts.
impl ScanDecoder<'_> {
    #[allow(clippy::too_many_arguments)]
    fn decode(
        &mut self,
        scan: &Scan,
        restart_interval: u32,
        transform: ColorTransform,
        precision: u8,
        layout: &Layout,
        strict: bool,
        out: &mut [u8],
    ) -> Result<(), JlsError> {
        let n = scan.count;
        let columns = layout.columns;
        let mut lines: Vec<Lines> = (0..n).map(|_| Lines::new(columns)).collect();
        let mut run_index = [0usize; MAX_COMPONENTS];
        let mut rgb: [Vec<i32>; 3] = Default::default();
        let interleave = if n == 1 {
            InterleaveMode::None
        } else {
            scan.interleave
        };
        if transform != ColorTransform::None {
            if n != 3 || precision != 8 {
                return Err(JlsError::Unsupported(
                    "HP colour transform outside an 8-bit, 3-component interleaved scan",
                ));
            }
            if scan.components[..3] != [0, 1, 2] {
                return Err(JlsError::Unsupported(
                    "HP colour transform with components out of order",
                ));
            }
            rgb = core::array::from_fn(|_| vec![0; columns + 2]);
        }
        let p = &self.shared.p;
        let mode = match (p.near, p.range & (p.range - 1)) {
            (0, 0) => LOSSLESS_POW2,
            (0, _) => LOSSLESS,
            _ => NEAR_LOSSLESS,
        };
        let restart = match restart_interval {
            0 => usize::MAX,
            r => r as usize,
        };
        let mut expected_rst = 0u8;
        let mut in_interval = 0usize;

        for y in 0..layout.rows {
            if in_interval == restart {
                match self.reader.restart() {
                    Some(m) if m == expected_rst => {}
                    Some(_) if !strict => {}
                    _ => return Err(JlsError::BadRestartMarker),
                }
                expected_rst = (expected_rst + 1) & 7;
                in_interval = 0;
                self.model = Model::new(&self.shared.p);
                run_index = [0; MAX_COMPONENTS];
                for l in &mut lines {
                    l.clear();
                }
            }
            let parity = y;
            let (r, m, sh) = (&mut self.reader, &mut self.model, &self.shared);
            match interleave {
                InterleaveMode::None | InterleaveMode::Line => {
                    for (i, l) in lines.iter_mut().enumerate() {
                        let (prev, cur) = l.split(parity);
                        let ri = &mut run_index[i];
                        match mode {
                            LOSSLESS_POW2 => line::<LOSSLESS_POW2>(r, m, sh, prev, cur, ri)?,
                            LOSSLESS => line::<LOSSLESS>(r, m, sh, prev, cur, ri)?,
                            _ => line::<NEAR_LOSSLESS>(r, m, sh, prev, cur, ri)?,
                        }
                    }
                }
                InterleaveMode::Sample => match n {
                    2 => sample_line::<2>(r, m, sh, &mut lines, parity, &mut run_index[0])?,
                    3 => sample_line::<3>(r, m, sh, &mut lines, parity, &mut run_index[0])?,
                    _ => sample_line::<4>(r, m, sh, &mut lines, parity, &mut run_index[0])?,
                },
            }
            if transform != ColorTransform::None {
                // The transform only affects the output: prediction works
                // on the transformed-domain samples.
                inverse_transform(transform, &mut lines, parity, &mut rgb);
                for (i, line) in rgb.iter().enumerate() {
                    layout.write(out, scan.components[i], y, line);
                }
            } else {
                for (i, l) in lines.iter_mut().enumerate() {
                    let (_, cur) = l.split(parity);
                    layout.write(out, scan.components[i], y, cur);
                }
            }
            in_interval += 1;
        }
        Ok(())
    }
}

/// Specialisations of the line decoder.
const NEAR_LOSSLESS: u8 = 0;
const LOSSLESS: u8 = 1;
/// Lossless with RANGE a power of two (the default MAXVAL).
const LOSSLESS_POW2: u8 = 2;

/// Decodes one line of one component in regular and run mode.
#[inline(always)]
fn line<const MODE: u8>(
    reader: &mut BitReader,
    model: &mut Model,
    shared: &Shared,
    prev: &[i32],
    cur: &mut [i32],
    run_index: &mut usize,
) -> Result<(), JlsError> {
    let w = cur.len() - 2;
    let prev = &prev[..w + 2];
    let p = shared.p;
    let quantizer = &shared.quantizer;
    let (range, maxval) = (p.range, p.maxval);
    // The neighbours roll along in registers: the next sample's Ra is
    // the one just decoded, so it never round-trips through memory.
    let (mut ra, mut rb, mut rc) = (cur[0], prev[1], prev[0]);
    // A local copy of the bit reader (see BitReader), written back at the
    // end and around the out-of-line run mode.
    let mut r = *reader;
    let mut x = 1;
    while x <= w {
        let rd = prev[x + 1];
        let ctx = quantizer.context(rd - rb, rb - rc, rc - ra);
        if ctx == 0 {
            *reader = r;
            x = run(reader, model, shared, prev, cur, x, run_index)?;
            r = *reader;
            if x > w {
                break;
            }
            (ra, rb, rc) = (cur[x - 1], prev[x], prev[x - 1]);
            continue;
        }
        // A negative context is coded as its mirror image (sign -1);
        // the context index is |ctx| (1..=364). Conditional negation
        // rather than multiplying by the sign keeps the multiplier off
        // the critical path.
        let negative = ctx < 0;
        let c = &mut model.regular[ctx.unsigned_abs() as usize];
        let correction = if negative { -c.c } else { c.c } as i32;
        let px = (med(ra, rb, rc) + correction).max(0).min(maxval);
        let k = c.k();
        let m = r.golomb(k, p.limit, p.qbpp)?;
        if m > range as u64 + 1 {
            return Err(JlsError::InvalidData);
        }
        let m = m as i32;
        // Unmap (A.5.2): even -> m / 2, odd -> -(m + 1) / 2; lossless
        // k = 0 contexts with a negative bias use the inverted mapping.
        let lossless = MODE != NEAR_LOSSLESS;
        let invert = lossless & (k == 0) & c.invert_map();
        let e = ((m >> 1) ^ -(m & 1)) ^ -(invert as i32);
        c.update(e, if lossless { 0 } else { p.near }, p.reset);
        let signed = if negative { -e } else { e };
        let rx = match MODE {
            // RANGE = 2^P: the modulo reduction is a mask.
            LOSSLESS_POW2 => (px + signed) & (range - 1),
            LOSSLESS => {
                let mut rx = px + signed;
                if rx < 0 {
                    rx += range;
                } else if rx > maxval {
                    rx -= range;
                }
                rx
            }
            _ => p.reconstruct(px, signed),
        };
        cur[x] = rx;
        (ra, rc, rb) = (rx, rb, rd);
        x += 1;
    }
    *reader = r;
    Ok(())
}

/// Run mode starting at buffer index `x`; returns the next index.
#[inline(never)]
fn run(
    reader: &mut BitReader,
    model: &mut Model,
    shared: &Shared,
    prev: &[i32],
    cur: &mut [i32],
    x: usize,
    run_index: &mut usize,
) -> Result<usize, JlsError> {
    let w = cur.len() - 2;
    let ra = cur[x - 1];
    let length = run_length(reader, w + 1 - x, run_index)?;
    cur[x..x + length].fill(ra);
    let x = x + length;
    if x > w {
        return Ok(x);
    }
    // Run interruption sample (T.87 A.7.2).
    let rb = prev[x];
    let p = shared.p;
    let ritype = ((ra - rb).abs() <= p.near) as i32;
    let e = interruption_error(reader, model, shared, ritype, *run_index)?;
    cur[x] = if ritype == 1 {
        p.reconstruct(ra, e)
    } else if rb > ra {
        p.reconstruct(rb, e)
    } else {
        p.reconstruct(rb, -e)
    };
    *run_index = run_index.saturating_sub(1);
    Ok(x + 1)
}

/// Decodes a run length of at most `remaining` samples (T.87 A.7.1).
#[inline(always)]
fn run_length(
    reader: &mut BitReader,
    remaining: usize,
    run_index: &mut usize,
) -> Result<usize, JlsError> {
    let mut count = 0usize;
    while reader.read_bit() {
        let rg = 1usize << J[*run_index];
        let step = rg.min(remaining - count);
        count += step;
        if step == rg {
            *run_index = (*run_index + 1).min(31);
        }
        if count == remaining {
            return Ok(count);
        }
    }
    count += reader.read(J[*run_index] as u32) as usize;
    if count > remaining {
        return Err(JlsError::InvalidData);
    }
    Ok(count)
}

/// Decodes the error of a run interruption sample, in the context's
/// sign convention.
#[inline(always)]
fn interruption_error(
    reader: &mut BitReader,
    model: &mut Model,
    shared: &Shared,
    ritype: i32,
    run_index: usize,
) -> Result<i32, JlsError> {
    let p = &shared.p;
    let ctx = &mut model.run[ritype as usize];
    let k = ctx.k(ritype);
    let limit = p.limit - J[run_index] as u32 - 1;
    let m = reader.golomb(k, limit, p.qbpp)?;
    if m > p.range as u64 + 1 {
        return Err(JlsError::InvalidData);
    }
    let temp = m as i32 + ritype;
    let map = temp & 1 == 1;
    let abs = (temp + map as i32) / 2;
    let e = if (k != 0 || 2 * ctx.nn >= ctx.n) == map {
        -abs
    } else {
        abs
    };
    ctx.update(e, m as u32, ritype, p.reset);
    Ok(e)
}

/// Decodes one line of a sample-interleaved scan with `N` components.
#[inline(always)]
fn sample_line<const N: usize>(
    reader: &mut BitReader,
    model: &mut Model,
    shared: &Shared,
    lines: &mut [Lines],
    parity: usize,
    run_index: &mut usize,
) -> Result<(), JlsError> {
    let mut views: [(&mut [i32], &mut [i32]); N] = {
        let mut it = lines.iter_mut().map(|l| l.split(parity));
        core::array::from_fn(|_| it.next().unwrap_or((&mut [], &mut [])))
    };
    let w = views[0].1.len().saturating_sub(2);
    if views
        .iter()
        .any(|(p, c)| p.len() != w + 2 || c.len() != w + 2)
    {
        return Err(JlsError::InvalidScan("component line sizes differ"));
    }
    let mut x = 1;
    while x <= w {
        let mut ctx = [0i32; N];
        for (i, (prev, cur)) in views.iter().enumerate() {
            let (ra, rb, rc, rd) = (cur[x - 1], prev[x], prev[x - 1], prev[x + 1]);
            ctx[i] = shared.quantizer.context(rd - rb, rb - rc, rc - ra);
        }
        if ctx.iter().all(|&c| c == 0) {
            // Run of whole pixels.
            let length = run_length(reader, w + 1 - x, run_index)?;
            for (_, cur) in views.iter_mut() {
                let ra = cur[x - 1];
                cur[x..x + length].fill(ra);
            }
            x += length;
            if x > w {
                break;
            }
            for (prev, cur) in views.iter_mut() {
                let (ra, rb) = (cur[x - 1], prev[x]);
                let e = interruption_error(reader, model, shared, 0, *run_index)?;
                cur[x] = if rb >= ra {
                    shared.p.reconstruct(rb, e)
                } else {
                    shared.p.reconstruct(rb, -e)
                };
            }
            *run_index = run_index.saturating_sub(1);
            x += 1;
            continue;
        }
        for (i, (prev, cur)) in views.iter_mut().enumerate() {
            let (ra, rb, rc) = (cur[x - 1], prev[x], prev[x - 1]);
            cur[x] = regular(reader, model, shared, ctx[i], ra, rb, rc)?;
        }
        x += 1;
    }
    Ok(())
}

/// Decodes one sample in regular mode with signed context `ctx`.
#[inline(always)]
fn regular(
    reader: &mut BitReader,
    model: &mut Model,
    shared: &Shared,
    ctx: i32,
    ra: i32,
    rb: i32,
    rc: i32,
) -> Result<i32, JlsError> {
    let p = &shared.p;
    let negative = ctx < 0;
    let c = &mut model.regular[ctx.unsigned_abs() as usize];
    let correction = if negative { -c.c } else { c.c } as i32;
    let px = (med(ra, rb, rc) + correction).max(0).min(p.maxval);
    let k = c.k();
    let m = reader.golomb(k, p.limit, p.qbpp)?;
    if m > p.range as u64 + 1 {
        return Err(JlsError::InvalidData);
    }
    let m = m as i32;
    let invert = (p.near == 0) & (k == 0) & c.invert_map();
    let e = ((m >> 1) ^ -(m & 1)) ^ -(invert as i32);
    c.update(e, p.near, p.reset);
    Ok(p.reconstruct(px, if negative { -e } else { e }))
}

/// Inverse HP colour transforms of one decoded line (8-bit samples) into
/// `rgb` (same layout as a line buffer).
fn inverse_transform(
    transform: ColorTransform,
    lines: &mut [Lines],
    parity: usize,
    rgb: &mut [Vec<i32>; 3],
) {
    let [l1, l2, l3] = lines else {
        return;
    };
    let (_, v1) = l1.split(parity);
    let (_, v2) = l2.split(parity);
    let (_, v3) = l3.split(parity);
    const RANGE: i32 = 256;
    let [r_out, g_out, b_out] = rgb;
    let samples = v1.iter().zip(v2.iter()).zip(v3.iter());
    let outputs = r_out.iter_mut().zip(g_out.iter_mut()).zip(b_out.iter_mut());
    for (((&a, &b), &c), ((r_o, g_o), b_o)) in samples.zip(outputs) {
        let (r, g, bl) = match transform {
            ColorTransform::Hp1 => (a + b - RANGE / 2, b, c + b - RANGE / 2),
            ColorTransform::Hp2 => {
                let r = (a + b - RANGE / 2) & 0xFF;
                (r, b, c + ((r + b) >> 1) - RANGE / 2)
            }
            ColorTransform::Hp3 => {
                let g = a - ((c + b) >> 2) + RANGE / 4;
                (c + g - RANGE / 2, g, b + g - RANGE / 2)
            }
            ColorTransform::None => (a, b, c),
        };
        *r_o = r & 0xFF;
        *g_o = g & 0xFF;
        *b_o = bl & 0xFF;
    }
}
