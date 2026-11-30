# Benchmarks

- [JPEG Lossless](#jpeg-lossless-process-14): dcmcodec was fastest of 6
  decoders on all 6 files, 1.1–1.7× faster than libjpeg-turbo on one thread.
- [RLE Lossless](#rle-lossless): dcmcodec was fastest of 6 decoders on 8 of
  9 files.

# JPEG Lossless (Process 14)

Measured 2026-11-30 on an Apple M3 Pro, release builds. The run started
once the system load average had dropped to about 4. An earlier run, taken
while security agents were scanning the disk, was discarded.

**Files:** the real WG-04 clinical images (Philips MR and CR, Fuji CR, GE
ultrasound, multi-frame CT) and the synthetic 100-slice CT, all encoded by
DCMTK with first-order prediction (`1.2.840.10008.1.2.4.70`, the variant
most common in archives). Built by `make_jpegll_data.sh`.

**Decoders:** dcmcodec; libjpeg-turbo 3.2 through a native C harness
(`turbo_bench.c`, TurboJPEG API); DCMTK 3.6.9 through a native C++ harness;
GDCM 3.2.6 (Python binding, with the cost of copying into Python
subtracted); libjpeg 9 by Thomas Richter (via pylibjpeg-libjpeg); and
dicom-rs 0.10, called in-process from Rust. Every decoder's output was
checked against GDCM's on every file, and all matched.

## Results: median decode time, one thread

| File | **dcmcodec** | libjpeg-turbo 3.2 (C) | DCMTK (C++) | GDCM (C++) | dicom-rs (Rust) | libjpeg 9 (C++) |
|---|---|---|---|---|---|---|
| Philips MR 1024², 12-bit | **3.17 ms** | 4.84 ms | 7.68 ms | 7.83 ms | 10.2 ms | 20.3 ms |
| Philips CR 1841×1955, 15-bit | **17.0 ms** | 19.0 ms | 34.4 ms | 37.9 ms | 37.5 ms | 76.0 ms |
| Fuji CR 1760², 10-bit | **8.60 ms** | 14.5 ms | 18.8 ms | 18.4 ms | 28.6 ms | 53.8 ms |
| GE ultrasound 640×480 RGB | **2.79 ms** | 3.60 ms | 4.01 ms | 4.10 ms | 7.21 ms | 12.9 ms |
| Multi-frame CT, 2 × 512² | **1.35 ms** | 2.18 ms | 2.55 ms | 2.41 ms | 4.04 ms | 9.18 ms |
| 100-slice CT 512², 16-bit | **76.5 ms** | 133.0 ms | 209.9 ms | 225.5 ms | 283.3 ms | 517.8 ms |
| *dcmcodec vs libjpeg-turbo* | | *1.12–1.74× faster* | | | | |

With 8 threads, the 100-slice CT decodes in **15.1 ms**, 8.8× faster than
libjpeg-turbo.

**Smallest margin:** the 15-bit Philips CR, at 1.12×. Noisy high-precision
data produces long codes that miss the combined lookup table (below), so
more samples take the slower path.

## How it got there

| Version | Philips MR | 100-slice CT |
|---|---|---|
| First version | 4.97 ms | 108 ms |
| + one 11-bit table decoding code *and* extra bits in a single lookup | 4.25 ms | 90 ms |
| + per-predictor, per-component-count loops (const generics) | **~3.0 ms** | **~77 ms** |
| (tried: carrying neighbours in registers. Slower, so reverted.) | 3.56 ms | 92 ms |

## A bug found in another decoder

On the point-transform test file (`testdata/jpegll/dcmtk_mr_sv4_pt2.dcm`),
**libjpeg 9 (pylibjpeg-libjpeg 2.x) returns -1 for every pixel**. GDCM and
dcmcodec both return the original image with its 2 low bits cleared, which
is the correct result.

## Reproduce

```bash
PYTHON=/tmp/dcmbench/bin/python sh bench/make_jpegll_data.sh
clang -O3 bench/turbo_bench.c -o bench/build/turbo_bench \
  -I/opt/homebrew/opt/jpeg-turbo/include -L/opt/homebrew/opt/jpeg-turbo/lib -lturbojpeg
clang++ -std=c++17 -O3 bench/dcmtk_bench.cpp -o bench/build/dcmtk_bench -I/opt/homebrew/include \
  -L/opt/homebrew/lib -ldcmjpeg -lijg8 -lijg12 -lijg16 -ldcmimgle -ldcmdata -loflog -lofstd -lz
/tmp/dcmbench/bin/pip install pylibjpeg-libjpeg
/tmp/dcmbench/bin/python -I bench/compare_jpegll.py bench/data/jpegll/*.dcm
```

# RLE Lossless

Measured 2026-11-30 on an Apple M3 Pro (11 cores), macOS, release builds.

**Result:** on a single thread, dcmcodec was the fastest of the six RLE
decoders tested on every image of meaningful size (8 of 9 files). It was
1.6–2.4× faster than the next fastest (pylibjpeg-rle, also Rust),
2.5–3.6× faster than dicom-rs, 3–9× faster than DCMTK and 4–33× faster than
GDCM. Every decoder's output matched pydicom byte for byte on every file.

## Decoders

| Decoder | Language | How it was called |
|---|---|---|
| **dcmcodec** (this project) | Rust | `dcmcodec bench` |
| dicom-rs 0.10 (`dicom-transfer-syntax-registry`) | Rust | In-process from Rust (`dcmcodec-bench`); output asserted identical to dcmcodec |
| pylibjpeg-rle 2.2 | Rust core, Python API | Once per frame from Python; measured call overhead (~1 µs per frame) subtracted |
| DCMTK 3.6.9 | C++ | Native C++ harness (`dcmtk_bench.cpp`) through `chooseRepresentation` |
| GDCM 3.2.6 | C++ | Python binding; the cost of copying pixels into Python subtracted |
| pydicom 3.0 | Python | Built-in decoder, forced with `decoding_plugin="pydicom"` |

**Same rules for all of them:** the file is already in memory, only the
decode is timed, and the median of 30 runs after a warm-up is reported.

## Test images

**Real clinical images.** The DICOM WG-04 public sample set, via
pydicom-data, converted to RLE with DCMTK's `dcmcrle` encoder:

| File | Source | Size |
|---|---|---|
| MR2_UNCR | Philips MR | 1024×1024, 16-bit |
| RG1_UNCR | Philips computed radiograph | 1841×1955, 16-bit |
| RG3_UNCR | Fuji computed radiograph | 1760×1760, 16-bit |
| US1_UNCR | GE ultrasound | 640×480 RGB, 8-bit |
| eCT_Supplemental | Enhanced multi-frame CT | 2 × 512×512, 16-bit |
| emri_small_RLE | MR, already RLE-encoded in the wild (unknown encoder) | 10 × 64×64, 16-bit |

**Clinical-size synthetic images** (`make_bench_data.py`, encoded with
pylibjpeg-rle):

| File | Size |
|---|---|
| ct_512x512x100 | 100 × 512×512, 16-bit CT-like series (52 MB decoded) |
| rgb_1024x1024x10 | 10 × 1024×1024, 8-bit RGB (31 MB decoded) |

**Edge case:** `rtdose_rle` (RT dose, 15 × 10×10, 32-bit).

These cover three different encoders (DCMTK, pylibjpeg-rle and an unknown
one), so no decoder is tuned to a single encoder's output.

## Results: median decode time, one thread

| File | **dcmcodec** | dicom-rs | pylibjpeg-rle | DCMTK | GDCM | pydicom |
|---|---|---|---|---|---|---|
| MR2 (Philips MR) | **0.44 ms** | 1.24 ms | 0.96 ms | 4.38 ms | 14.3 ms | 6.49 ms |
| RG1 (Philips CR) | **2.72 ms** | 9.84 ms | 6.51 ms | 16.4 ms | 63.3 ms | 95.5 ms |
| RG3 (Fuji CR) | **1.17 ms** | 3.37 ms | 2.58 ms | 12.5 ms | 39.1 ms | 16.8 ms |
| US1 (GE ultrasound) | **0.20 ms** | 0.51 ms | 0.40 ms | 1.86 ms | 0.91 ms | 3.40 ms |
| eCT (multi-frame CT) | **0.24 ms** | 0.64 ms | 0.46 ms | 2.13 ms | 7.31 ms | 4.92 ms |
| emri (real RLE MR) | **22 µs** | 58 µs | 35 µs | 190 µs | 610 µs | 500 µs |
| CT 100 slices (synthetic) | **15.2 ms** | 53.1 ms | 33.4 ms | 106.5 ms | 405.1 ms | 412.5 ms |
| RGB 10 frames (synthetic) | **20.2 ms** | 66.5 ms | 36.1 ms | 65.9 ms | 196.4 ms | 881.5 ms |
| RT dose (6 KB, 32-bit) | 5 µs | not supported | 3 µs | 19 µs | 78 µs | 260 µs |

**Multithreading:** dcmcodec can decode frames in parallel (`--threads`),
which brings the 100-slice CT down to 3.5 ms (about 30× DCMTK). Parallel
decoding only helps multi-frame files: on tiny files, starting the threads
costs more than the decode.

## What we can and can't claim

**Can claim:** among dcmcodec, dicom-rs, pylibjpeg-rle, DCMTK, GDCM and
pydicom, dcmcodec is the fastest single-threaded RLE decoder on real
clinical images (MR, CR, US, CT) and on clinical-size series, with
byte-identical output and no `unsafe` code. It also supports 32-bit images,
which dicom-rs rejects.

**Can't claim (yet):**
- **"Fastest in the world."** We have not tested dcm4che (Java), fo-dicom
  (C#), Orthanc, commercial SDKs (LEADTOOLS, Accusoft), Intel IPP, or GPU
  decoders.
- **Tiny files.** On the 6 KB RT dose file, all three Rust decoders take
  3–5 µs. That is within timer noise and the per-call overhead correction,
  so it is a tie at best.
- **Other machines.** Only an Apple M3 Pro was tested. Linux x86 servers,
  where most PACS run, are untested.

## Why it is faster

| Version | 100-slice CT | 10-frame RGB |
|---|---|---|
| First version (byte-at-a-time strided writes) | 39 ms | 43 ms |
| + decode planes contiguously, then interleave | 34 ms | 49 ms |
| + fixed 128-byte block copies in the PackBits loop | **15 ms** | **20 ms** |

Noisy medical images produce many 1–3 byte runs. dcmcodec always copies or
fills a fixed 128-byte block (a few inline vector instructions instead of a
`memcpy` call per run), then advances by the run's real length. This is an
implementation choice, not a property of Rust: a C++ decoder could do the
same. What Rust adds is doing it with no `unsafe` code, and multithreading
that the compiler checks for data races.

## Reproduce

```bash
python3 -m venv /tmp/dcmbench && /tmp/dcmbench/bin/pip install python-gdcm pylibjpeg pylibjpeg-rle pydicom numpy
brew install dcmtk
cargo build --release
/tmp/dcmbench/bin/python -I bench/make_bench_data.py bench/data
PYTHON=/tmp/dcmbench/bin/python sh bench/make_real_data.sh bench/data/real
clang++ -std=c++17 -O3 -DNDEBUG bench/dcmtk_bench.cpp -o bench/build/dcmtk_bench \
  -I/opt/homebrew/include -L/opt/homebrew/lib -ldcmjpeg -lijg8 -lijg12 -lijg16 -ldcmimgle -ldcmdata -loflog -lofstd -lz
/tmp/dcmbench/bin/python -I bench/compare.py bench/data/real/*.dcm bench/data/*.dcm testdata/rtdose_rle.dcm
```
