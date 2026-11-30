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
| JPEG-LS | 1.2.840.10008.1.2.4.80 / .81 | planned |
| HTJ2K | 1.2.840.10008.1.2.4.201–203 | planned |
| JPEG 2000 | 1.2.840.10008.1.2.4.90 / .91 | planned |

## Layout

```
crates/
  dcmcodec-core   FrameInfo, Limits, shared errors (no_std)
  dcmcodec-rle    RLE Lossless decoder/encoder (no_std)
  dcmcodec-cli    `dcmcodec` command-line tool (uses dicom-rs to read files)
testdata/         sample RLE files + pydicom-decoded reference output
scripts/          make_reference.py: regenerates the reference output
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
target/release/dcmcodec bench  testdata/SC_rgb_rle_32bit_2frame.dcm
```

`DecodeOptions` lets you choose:
- `layout`: interleaved (default) or planar output;
- `strict`: reject quirks most decoders tolerate (first segment not at
  byte 64, runs that spill past the end of a byte plane);
- `limits.max_frame_bytes`: largest frame to allocate (default 1 GiB).

## Testing

```bash
cargo test --workspace
```

- **Reference check:** all 9 sample files decode byte-for-byte identical to
  pydicom's independent RLE decoder, in lenient and strict mode.
- **Round trips:** every supported shape (8/16/32/64-bit, grayscale and
  RGB, both layouts, odd sizes) on run-heavy and noisy data.
- **Hostile input:** truncated headers, wrong segment counts, offsets
  inside the header, past the end or out of order, truncation at every byte,
  forged huge sizes, and 20,000 randomly mutated streams. All of them return
  errors, with no panics or out-of-bounds access.

## Performance

Measured on an Apple Silicon Mac with `dcmcodec bench` (release build, one
thread, file parsing excluded):

| File | Decoded size | Time per file | Throughput |
|---|---|---|---|
| SC_rgb_rle_32bit_2frame (100×100 RGB, 32-bit, 2 frames) | 240 KB | ~108 µs | ~2.2 GB/s |
| MR_small_RLE (64×64, 16-bit) | 8 KB | ~4.4 µs | ~1.9 GB/s |

For context, pure-Python pydicom took ~830 µs and ~500 µs for the same
files. Its time includes reading the file, so this is not a like-for-like
codec benchmark. A fair comparison against GDCM/DCMTK is on the roadmap.

## Roadmap

1. **Fuzzing in CI:** `cargo fuzz` targets per codec (the mutation test is
   a stand-in).
2. **Benchmarks against GDCM, DCMTK and pylibjpeg-rle** on real CT/MR series.
3. **JPEG-LS** (the CharLS replacement): lossless and near-lossless.
4. **HTJ2K decoder** with multithreaded code-block decoding: the speed
   win for browser viewers and AI pipelines.
5. **WebAssembly package** (`wasm-bindgen`) as a drop-in for Cornerstone3D's
   codec loaders.
6. **Python bindings** (PyO3) as a pydicom pixel-data plugin.

## Licence

MIT OR Apache-2.0. Test data: see `testdata/README.md`.
