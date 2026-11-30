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
| JPEG-LS | 1.2.840.10008.1.2.4.80 / .81 | planned |
| HTJ2K | 1.2.840.10008.1.2.4.201–203 | planned |
| JPEG 2000 | 1.2.840.10008.1.2.4.90 / .91 | planned |

## Layout

```
crates/
  dcmcodec-core   FrameInfo, Limits, shared errors (no_std)
  dcmcodec-rle    RLE Lossless decoder/encoder (no_std)
  dcmcodec-jpegll JPEG Lossless (Process 14) decoder/encoder (no_std)
  dcmcodec-cli    `dcmcodec` command-line tool (uses dicom-rs to read files)
  dcmcodec-bench  in-process timing against dicom-rs's decoders
testdata/         RLE samples + pydicom-decoded reference output
testdata/jpegll/  JPEG Lossless samples from 3 encoders + expected hashes
scripts/          regenerate reference output and JPEG Lossless test data
bench/            benchmarks vs DCMTK, GDCM, libjpeg-turbo, libjpeg,
                  pylibjpeg-rle, dicom-rs and pydicom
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

The CLI picks the codec from the file's transfer syntax, and handles JPEG
frames split across several fragments (with or without a Basic Offset
Table).

Each codec's `DecodeOptions` lets you choose:
- `layout`: interleaved (default) or planar output;
- `strict`: reject quirks most decoders tolerate. For RLE: a first segment
  not at byte 64, or runs that spill past a byte plane. For JPEG: a missing
  EOI, data that runs out early, or out-of-sequence restart markers;
- `limits.max_frame_bytes`: largest frame to allocate (default 1 GiB).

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
- **Round trips:** RLE in every supported shape (8/16/32/64-bit, grayscale
  and RGB, both layouts, odd sizes). JPEG with every predictor, precisions
  2–16, grayscale and RGB, interleaved and per-component scans, and restart
  intervals.
- **Hostile input:** truncated headers, wrong segment counts, offsets
  inside the header, past the end or out of order, truncation at every byte,
  forged huge sizes, and 20,000 randomly mutated RLE streams. For JPEG:
  malformed markers and tables, header/DICOM mismatches, other JPEG
  processes, truncation at every byte, and 10,000 mutated streams. All of
  them return errors, with no panics or out-of-bounds access.

## Performance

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
3. **JPEG-LS** (the CharLS replacement): lossless and near-lossless.
   **JPEG Lossless quirks:** opt-in workarounds for the known
   "predictor 6" and "Cornell" encoder bugs that DCMTK supports.
4. **HTJ2K decoder** with multithreaded code-block decoding: the speed
   win for browser viewers and AI pipelines.
5. **WebAssembly package** (`wasm-bindgen`) as a drop-in for Cornerstone3D's
   codec loaders.
6. **Python bindings** (PyO3) as a pydicom pixel-data plugin.

## Licence

MIT OR Apache-2.0. Test data: see `testdata/README.md`.
