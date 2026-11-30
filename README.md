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
bench/            benchmark vs DCMTK, GDCM, pylibjpeg-rle and pydicom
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

Decoding clinical-size RLE files on an Apple M3 Pro, with every decoder's
output verified against pydicom (full method and caveats in
[bench/README.md](bench/README.md)):

| Decoder | 100-slice 512×512 CT (52 MB) | 10-frame 1024×1024 RGB (31 MB) |
|---|---|---|
| **dcmcodec, 8 threads** | **3.5 ms** (31× DCMTK) | **4.4 ms** (15×) |
| **dcmcodec, 1 thread** | **15.4 ms** (7×) | **20.3 ms** (3.3×) |
| pylibjpeg-rle (Rust, via Python) | 33.5 ms | 36.0 ms |
| DCMTK 3.6.9 (C++) | 106.9 ms | 68.0 ms |
| GDCM 3.2.6 (C++) | 410.1 ms | 199.7 ms |
| pydicom 3.0 (pure Python) | 417.6 ms | 874.6 ms |

## Roadmap

1. **Fuzzing in CI:** `cargo fuzz` targets per codec (the mutation test is
   a stand-in).
2. **Benchmarks on real CT/MR series** (the current ones use clinical-size synthetic data).
3. **JPEG-LS** (the CharLS replacement): lossless and near-lossless.
4. **HTJ2K decoder** with multithreaded code-block decoding: the speed
   win for browser viewers and AI pipelines.
5. **WebAssembly package** (`wasm-bindgen`) as a drop-in for Cornerstone3D's
   codec loaders.
6. **Python bindings** (PyO3) as a pydicom pixel-data plugin.

## Licence

MIT OR Apache-2.0. Test data: see `testdata/README.md`.
