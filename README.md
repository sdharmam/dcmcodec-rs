# dcmcodec

Memory-safe DICOM image codecs in Rust.

Image codecs parse untrusted bytes from scanners, PACS, research shares and
email attachments. In C and C++ that has meant a steady stream of heap
overflows (OpenJPEG, DCMTK, GDCM, MicroDicom, RadiAnt). `dcmcodec` aims to
provide drop-in decoders where that class of bug cannot happen:

- **No `unsafe`.** Every crate has `#![forbid(unsafe_code)]`.
- **Hostile input is the default assumption.** Header values (segment counts,
  offsets, image sizes) are range-checked before use, size arithmetic is
  checked, and frame size is capped *before* allocating.
- **Errors, not panics.** Malformed data returns a typed error describing
  what was wrong.
- **Portable.** Codec crates are `no_std` + `alloc` and build for
  `wasm32-unknown-unknown`, for browser viewers such as OHIF/Cornerstone.

## Status

| Codec | Transfer syntax | Status |
|---|---|---|
| RLE Lossless | 1.2.840.10008.1.2.5 | ✅ decode + encode |
| JPEG Lossless, Process 14 (all 7 predictors) | 1.2.840.10008.1.2.4.57 / .70 | ✅ decode + encode |
| JPEG-LS, lossless and near-lossless (all interleave modes, LSE, HP colour transforms) | 1.2.840.10008.1.2.4.80 / .81 | ✅ decode + encode |
| JPEG baseline and extended (8/12-bit DCT, Huffman; any whole-number subsampling) | 1.2.840.10008.1.2.4.50 / .51 | ✅ decode (bit-identical to libjpeg-turbo) |
| JPEG 2000, lossless and lossy (all progression orders, tiles, layers, precincts, POC, PPM/PPT, ROI, every code-block style) | 1.2.840.10008.1.2.4.90 / .91 | ✅ decode |
| HTJ2K (cleanup, SigProp and MagRef passes) | 1.2.840.10008.1.2.4.201 / .202 / .203 | ✅ decode |

## Layout

```
crates/
  dcmcodec-core   FrameInfo, Limits, shared errors (no_std)
  dcmcodec-rle    RLE Lossless decoder/encoder (no_std)
  dcmcodec-jpegll JPEG Lossless (Process 14) decoder/encoder (no_std)
  dcmcodec-jpegls JPEG-LS (T.87) decoder/encoder (no_std)
  dcmcodec-jpeg   JPEG baseline/extended (T.81 sequential DCT) decoder (no_std)
  dcmcodec-j2k    JPEG 2000 (T.800) and HTJ2K (T.814) decoder (no_std;
                  optional `std` feature for multithreaded code-blocks)
  dcmcodec-cli    `dcmcodec` command-line tool (uses dicom-rs to read files)
  dcmcodec-bench  in-process timing against dicom-rs's decoders
testdata/         RLE samples + pydicom-decoded reference output
testdata/jpegll/  JPEG Lossless samples from 3 encoders + expected hashes
testdata/jpegls/  JPEG-LS samples from 3+ encoders, T.87 conformance streams
testdata/jpeg/    JPEG baseline/extended samples from 3+ encoders + expected hashes
testdata/j2k/     JPEG 2000 / HTJ2K samples from 4 encoders + expected hashes
scripts/          regenerate reference output and JPEG Lossless / JPEG-LS /
                  lossy JPEG / JPEG 2000 test data
bench/            benchmarks vs DCMTK, GDCM, CharLS, libjpeg-turbo, libjpeg,
                  OpenJPEG, OpenJPH, pylibjpeg-rle, dicom-rs and pydicom
```

## Usage

```rust
use dcmcodec_core::FrameInfo;
use dcmcodec_rle::{decode_frame, DecodeOptions};

let info = FrameInfo { rows: 512, columns: 512, samples_per_pixel: 1, bits_allocated: 16 };
let pixels = decode_frame(fragment, &info, &DecodeOptions::default())?;
```

Command line:

```bash
cargo build --release
target/release/dcmcodec info   testdata/MR_small_RLE.dcm
target/release/dcmcodec decode testdata/MR_small_RLE.dcm -o out.raw
target/release/dcmcodec bench  testdata/SC_rgb_rle_32bit_2frame.dcm --threads 8
```

The CLI picks the codec from the file's transfer syntax, and handles JPEG,
JPEG-LS and JPEG 2000 frames split across several fragments (with or without a
Basic Offset Table). For a single-frame JPEG 2000 file, `--threads N` decodes
the code-blocks on N threads; for multi-frame files it decodes frames in
parallel.

**Lossy JPEG colour.** DICOM stores lossy JPEG colour as YCbCr
(`YBR_FULL_422` or `YBR_FULL`). `dcmcodec-jpeg` returns the components as
stored, chroma upsampled to full resolution, by default (what DCMTK and
GDCM return when not asked to convert); `ColorOutput::Rgb` (CLI: `--rgb`)
converts YCbCr to RGB, following JFIF, the Adobe APP14 transform flag and
the component ids as libjpeg does. Progressive, arithmetic-coded,
hierarchical and lossless (SOF3) streams are refused with
`UnsupportedProcess`.

Each codec's `DecodeOptions` lets you choose:
- `layout`: interleaved (default) or planar output;
- `strict`: reject quirks most decoders tolerate. For RLE: a first segment
  not at byte 64, or runs that spill past a byte plane. For JPEG: a missing
  EOI, data that runs out early, or out-of-sequence restart markers (and,
  for lossy JPEG, a 12-bit baseline frame or scan fields other than
  `Ss = 0, Se = 63`). For JPEG 2000: a missing EOC, truncated tile-parts
  or packets, missing EPH markers, unknown markers;
- `limits.max_frame_bytes`: largest frame to allocate (default 1 GiB).
  JPEG 2000 also caps tiles, precincts, code-blocks and quality layers
  (`j2k_limits`), so a forged header cannot ask for huge structures.

## Testing

```bash
cargo test --workspace
```

- **Reference check, RLE:** all 9 sample files decode byte-for-byte
  identical to pydicom's independent RLE decoder, in lenient and strict
  mode.
- **Reference check, JPEG Lossless:** 18 files from three encoders (DCMTK,
  GDCM and public samples) cover all 7 predictors, point transform, 8/12/16
  bits, colour, odd sizes, multi-frame, and fragmented frames with and
  without an offset table. All of them decode identically to GDCM *and*
  libjpeg. The one exception is the point-transform file, which libjpeg
  decodes incorrectly; there the truth is taken from the uncompressed
  source image.
- **Reference check, JPEG-LS:** 34 DICOM files from DCMTK, CharLS and
  pydicom's samples (lossless and near-lossless, all three interleave
  modes, custom LSE parameters, HP colour transforms, 2–16 bits, colour,
  odd sizes, multi-frame, fragmented frames), plus 7 ITU-T T.87
  conformance streams. All decode identically to CharLS and at least one
  other independent decoder (DCMTK or libjpeg); the files where DCMTK,
  libjpeg or GDCM fail are listed in `testdata/jpegls/README.md`. The
  encoder reproduces the T.87 conformance streams bit for bit.
- **Reference check, JPEG baseline/extended:** 49 files from DCMTK,
  libjpeg-turbo's `cjpeg` and pydicom's samples (qualities 1–100, 8 and
  12 bits, grayscale, YCbCr and RGB, sampling 4:4:4, 4:2:2, 4:2:0, 4:4:0,
  4:1:1, 3×1, 4×2, 1×4, 2×4 and mixed, restart intervals, one scan per
  component, 16-bit quantisation tables, odd sizes down to 3×3,
  multi-frame, fragmented frames). All decode bit-identically to
  libjpeg-turbo 3.2 (accurate integer IDCT, fancy upsampling), both as
  stored components and as RGB. DCMTK and GDCM match it too, except on
  4:4:0; `testdata/jpeg/README.md` explains every difference.
- **Reference check, JPEG 2000 / HTJ2K:** 58 DICOM files from OpenJPEG,
  GDCM, OpenJPH and pydicom's samples (5/3 and 9/7, 8–16 bits signed and
  unsigned, RGB with and without RCT/ICT, tiles, layers, precincts, all
  five progression orders, POC, ROI, every code-block style flag, SOP/EPH,
  tile-parts, odd sizes, multi-frame, fragmented frames; HTJ2K lossless,
  lossy and RPCL). Lossless files decode identically to OpenJPEG and a
  second check (GDCM, OpenJPH or the source image); lossy files are within
  1 of OpenJPEG at every sample (most are identical), as listed in
  `testdata/j2k/README.md`. The ISO T.803 conformance streams within
  DICOM's scope and Kakadu's HTJ2K test streams (with refinement passes)
  were also checked.
- **Round trips:** RLE in every supported shape (8/16/32/64-bit, grayscale
  and RGB, both layouts, odd sizes). JPEG with every predictor, precisions
  2–16, grayscale and RGB, interleaved and per-component scans, and restart
  intervals. JPEG-LS at every precision 2–16, NEAR 0–20, all interleave
  modes, custom presets, restart intervals and HP transforms.
- **Hostile input:** truncated headers, wrong segment counts, offsets
  inside the header, past the end or out of order, truncation at every byte,
  forged huge sizes, and 20,000 randomly mutated RLE streams. For JPEG:
  malformed markers and tables, header/DICOM mismatches, other JPEG
  processes, truncation at every byte, and 10,000 mutated streams. For
  JPEG-LS: malformed markers and LSE segments, out-of-range preset
  parameters, header mismatches, truncation at every byte, 12,000 mutated
  streams and 3,000 streams of random entropy-coded data (run in debug
  builds, where arithmetic overflow would panic). For lossy JPEG:
  malformed SOF, DQT, DHT, SOS and DRI segments, bad sampling factors,
  header mismatches, forged sizes, other processes, truncation at every
  byte of 6 streams, 12,000 mutated streams and 1,800 streams of random
  entropy-coded data. For JPEG 2000: 64 tests
  with malformed and forged marker segments (sizes, tile counts,
  decomposition levels, code-block and precinct sizes against the limits),
  header mismatches, truncation at every byte, and about 30,000 mutated,
  randomly structured or random-data streams per run (1.5 million more in
  longer runs). All of
  them return errors, with no panics or out-of-bounds access.

## Performance

### JPEG baseline/extended

On a single thread, dcmcodec was the fastest of six lossy JPEG decoders on
7 of 8 files, 1.15–1.49× faster than libjpeg-turbo 3.2 (hand-written NEON),
and tied with it on the eighth (an 8-bit CR, 1.89 vs 1.88 ms). It was
1.7–3.5× faster than DCMTK and GDCM (comparing RGB with RGB where DCMTK
converts colour), with output bit-identical to all three. The margin is
largest on 12-bit images, where libjpeg-turbo has no SIMD code.
Converting YCbCr to RGB, it is also 1.05× faster than libjpeg-turbo's NEON
colour conversion.

| Image | **dcmcodec** | libjpeg-turbo (C) | DCMTK (C++) | GDCM (C++) | dicom-rs |
|---|---|---|---|---|---|
| Fuji CR 1760², 8-bit | 1.89 ms | **1.88 ms** | 4.61 ms | 3.18 ms | 2.03 ms |
| Philips CR 1841×1955, 12-bit | **10.7 ms** | 15.1 ms | 31.5 ms | 22.3 ms | unsupported |
| GE ultrasound 640×480, 4:2:2 | **0.54 ms** | 0.75 ms | 2.16 ms | 1.50 ms | fails (off by 3) |
| 100-slice CT 512², 12-bit | **74.5 ms** | 106.2 ms | 175.2 ms | 151.6 ms | unsupported |

With 8 threads, the 100-slice CT decodes in 14.6 ms.

### JPEG 2000 and HTJ2K

On a single thread, dcmcodec was the fastest of six decoders on 7 of 10
HTJ2K files (1.12–1.94× faster than OpenJPEG; OpenJPH was faster on two
lossless files). On classic JPEG 2000 it is competitive but **not**
faster: fastest on 1 of 8 files, and up to 15% slower than OpenJPEG on
lossless ones. Every decoder's output was checked against OpenJPEG's
(lossless identical, lossy within 1).

| Image | **dcmcodec** | OpenJPEG | OpenJPH | dicom-rs |
|---|---|---|---|---|
| Philips CR 1841×1955, J2K lossless | 419 ms | 373 ms | – | **363 ms** |
| Fuji CR 1760², J2K lossy | **29.7 ms** | 30.9 ms | – | 31.8 ms |
| Philips MR 1024², J2K lossless | 68.0 ms | 64.9 ms | – | **64.3 ms** |
| Fuji CR 1760², HTJ2K lossless | **14.1 ms** | 20.5 ms | 16.0 ms | 20.2 ms |
| Philips MR 1024², HTJ2K lossless | **6.25 ms** | 12.1 ms | 6.44 ms | 12.2 ms |

With `--threads 11` the Philips CR (lossless) decodes in 62 ms, but
OpenJPEG's own multithreading (52 ms) is better on large frames because it
also parallelises the wavelet. Details in [bench/README.md](bench/README.md).

### JPEG-LS

On a single thread, dcmcodec was the fastest of six JPEG-LS decoders on 7
of 8 files, 1.17–1.9× faster than CharLS 2.4.5 (the library most DICOM
toolkits use). On the eighth, a near-lossless CR, it tied with CharLS
(17.0 vs 16.8 ms). Across all 8 files it was 1.15–2.4× faster than DCMTK
and 1.06–2.3× faster than GDCM. Every decoder's output matched CharLS's.

| Image | **dcmcodec** | CharLS (C++) | DCMTK (C++) | GDCM (C++) | dicom-rs |
|---|---|---|---|---|---|
| Philips MR 1024² | **7.26 ms** | 10.0 ms | 12.0 ms | 11.4 ms | 10.8 ms |
| Philips CR 1841×1955 | **30.7 ms** | 58.5 ms | 74.7 ms | 71.9 ms | 57.8 ms |
| Fuji CR 1760², near-lossless | 17.0 ms | **16.8 ms** | 19.5 ms | 18.0 ms | 19.8 ms |
| 100-slice CT 512² | **221 ms** | 281 ms | 331 ms | 327 ms | 321 ms |

With 8 threads, the 100-slice CT decodes in 40 ms.

### JPEG Lossless

On a single thread, dcmcodec was the fastest of six JPEG Lossless decoders
on all six files: 1.1–1.7× faster than libjpeg-turbo 3.2, about 2.5× faster
than DCMTK and GDCM, and about 3.5× faster than dicom-rs. Every decoder's
output matched GDCM's.

| Image | **dcmcodec** | libjpeg-turbo (C) | DCMTK (C++) | GDCM (C++) | dicom-rs |
|---|---|---|---|---|---|
| Philips MR 1024² | **3.2 ms** | 4.8 ms | 7.7 ms | 7.8 ms | 10.2 ms |
| Fuji CR 1760² | **8.6 ms** | 14.5 ms | 18.8 ms | 18.4 ms | 28.6 ms |
| 100-slice 512² CT | **76.5 ms** | 133 ms | 210 ms | 226 ms | 283 ms |

With 8 threads, the 100-slice CT decodes in 15.1 ms.

### RLE Lossless

On a single thread, dcmcodec was the fastest of six RLE decoders on every
image of meaningful size: real Philips/Fuji/GE MR, CR, ultrasound and CT
images, plus clinical-size series. Every decoder's output matched pydicom.
Full method, results and limits are in [bench/README.md](bench/README.md).

| Image | **dcmcodec** | dicom-rs | pylibjpeg-rle | DCMTK (C++) | GDCM (C++) |
|---|---|---|---|---|---|
| Philips CR, 1841×1955 | **2.7 ms** | 9.8 ms | 6.5 ms | 16.4 ms | 63.3 ms |
| Philips MR, 1024×1024 | **0.44 ms** | 1.24 ms | 0.96 ms | 4.38 ms | 14.3 ms |
| 100-slice 512×512 CT | **15.2 ms** | 53.1 ms | 33.4 ms | 106.5 ms | 405.1 ms |

With `--threads 8`, the 100-slice CT decodes in 3.5 ms.

## Roadmap

1. **Fuzzing in CI:** `cargo fuzz` targets per codec (the mutation test is
   a stand-in).
2. **Wider benchmarks:** dcm4che, fo-dicom, Orthanc, and Linux x86 servers.
3. **JPEG Lossless quirks:** opt-in workarounds for the known
   "predictor 6" and "Cornell" encoder bugs that DCMTK supports.
4. **JPEG 2000 speed:** close the remaining single-thread gap to OpenJPEG
   on noisy high-bit-depth lossless images; parallelise the wavelet.
5. **WebAssembly package** (`wasm-bindgen`) as a drop-in for Cornerstone3D's
   codec loaders.
6. **Python bindings** (PyO3) as a pydicom pixel-data plugin.
7. **Lossy JPEG extras:** progressive and arithmetic-coded decoding, and
   an encoder.

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution you
intentionally submit for inclusion in this work, as defined in the
Apache-2.0 license, shall be dual licensed as above, without any additional
terms or conditions.

Test data comes from public sources under their own terms; see
`testdata/README.md` and the READMEs in its subfolders.
