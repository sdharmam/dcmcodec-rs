# Benchmarks

- [JPEG 2000 and HTJ2K](#jpeg-2000-and-htj2k): on HTJ2K dcmcodec was the
  fastest of 6 decoders on 7 of 10 files (1.12–1.94× faster than OpenJPEG);
  on classic JPEG 2000 it is competitive but not faster: fastest on 1 of 8
  files, up to 15% slower than OpenJPEG on lossless ones.
- [JPEG-LS](#jpeg-ls): dcmcodec was fastest of 6 decoders on 7 of 8 files,
  1.17–1.9× faster than CharLS 2.4.5, and tied with CharLS on the eighth.
- [JPEG Lossless](#jpeg-lossless-process-14): dcmcodec was fastest of 6
  decoders on all 6 files, 1.1–1.7× faster than libjpeg-turbo on one thread.
- [RLE Lossless](#rle-lossless): dcmcodec was fastest of 6 decoders on 8 of
  9 files.

# JPEG 2000 and HTJ2K

Measured 2026-12-01 on an Apple M3 Pro, release builds, one run of every
decoder per file, interleaved file by file, each file timed only once the
1-minute load average was below 5 (it was 2.9–4.2 for every file; 4.0 at the
start, 3.4 at the end).

**Files:** the real WG-04 images from pydicom's test data: Philips CR
1841×1955 (15-bit), Fuji CR 1760² (10-bit), Philips MR 1024² (12-bit) and a GE
ultrasound 640×480 RGB, each as JPEG 2000 lossless (`J2KR`, `.4.90`) and lossy
(`J2KI`, `.4.91`). For HTJ2K the same pixels were re-encoded with OpenJPH
(`ojph_compress -reversible true`, and `-qstep 0.005` for lossy; the lossless
round trip is checked) and wrapped as `.4.201`/`.4.203`; plus pydicom's two
HTJ2K samples. All are single-tile, single-layer, 5 decomposition levels.

**Decoders:**

| Decoder | Language | How it was called |
|---|---|---|
| **dcmcodec** | Rust | `dcmcodec bench` (one thread unless noted) |
| OpenJPEG 2.5.4 (Homebrew) | C | Native harness `openjpeg_bench.c`, codestream in memory, `opj_codec_set_threads(1)`; also with all cores |
| OpenJPH 0.33 (Homebrew) | C++ | Native harness `openjph_bench.cpp` (HTJ2K only), `mem_infile` |
| pylibjpeg-openjpeg 2.6 (OpenJPEG 2.5.2) | C | `openjpeg.decode` in-process from Python |
| dicom-rs 0.10 (`openjpeg-sys`, OpenJPEG 2.5.3 built from source) | Rust + C | In-process from Rust (`dcmcodec-bench`) |
| GDCM 3.2.6 | C++ (OpenJPEG inside) | Python binding, `ImageChangeTransferSyntax`; multithreaded and not limitable from Python, so its column is wall time on all cores, with its CPU time in brackets |

**Same rules for all of them:** the file is in memory, only the decode is
timed, median of 20 runs after a warm-up. Every decoder's output was checked
before its time counted: lossless outputs must be bit-identical to
OpenJPEG's (all were); lossy outputs within 1 of OpenJPEG's at every sample
(all were; the number of differing samples is below).

## Results: median decode time (ms), one thread

| Image | **dcmcodec** | OpenJPEG | OpenJPH | pylibjpeg-openjpeg | dicom-rs | GDCM (all cores) |
|---|---|---|---|---|---|---|
| Philips CR 1841×1955, J2K lossless | 419.2 | 372.6 | – | 366.2 | **363.3** | 49.3 (CPU 473) |
| Philips CR, J2K lossy | 81.0 | 78.9 | – | 76.3 | **74.4** | 15.7 (CPU 99) |
| Fuji CR 1760², J2K lossless | 98.3 | **89.3** | – | 91.1 | 90.2 | 14.7 (CPU 120) |
| Fuji CR, J2K lossy | **29.7** | 30.9 | – | 33.1 | 31.8 | 9.31 (CPU 41) |
| Philips MR 1024², J2K lossless | 68.0 | 64.9 | – | 64.5 | **64.3** | 10.5 (CPU 84) |
| Philips MR, J2K lossy | 15.7 | **15.4** | – | 16.4 | 15.9 | 4.60 (CPU 21) |
| GE US 640×480 RGB, J2K lossless | 22.4 | 21.6 | – | 21.4 | **21.3** | 5.41 (CPU 32) |
| GE US, J2K lossy | 10.5 | 10.5 | – | **10.0** | 10.6 | 4.17 (CPU 16) |
| Philips CR, HTJ2K lossless | 26.0 | 31.2 | **24.1** | 29.5 | 30.0 | 8.76 (CPU 42) |
| Philips CR, HTJ2K lossy | **24.4** | 29.8 | 28.2 | 30.6 | 29.7 | 10.2 (CPU 40) |
| Fuji CR, HTJ2K lossless | **14.1** | 20.5 | 16.0 | 21.3 | 20.2 | 6.28 (CPU 29) |
| Fuji CR, HTJ2K lossy | **12.7** | 17.4 | 17.7 | 19.2 | 18.5 | 7.49 (CPU 25) |
| Philips MR, HTJ2K lossless | **6.25** | 12.1 | 6.44 | 12.5 | 12.2 | 3.51 (CPU 18) |
| Philips MR, HTJ2K lossy | **5.10** | 6.91 | 6.53 | 7.56 | 7.37 | 3.14 (CPU 10) |
| GE US, HTJ2K lossless | **3.60** | 5.62 | 4.19 | 4.78 | 5.59 | 3.03 (CPU 11) |
| GE US, HTJ2K lossy | **4.75** | 5.53 | 6.04 | 5.01 | 5.59 | 3.25 (CPU 10) |
| pydicom `HTJ2KLossless_08_RGB` | 6.87 | 8.74 | **6.71** | 7.76 | 8.20 | 3.38 (CPU 14) |
| pydicom `HTJ2K_08_RGB` (lossy) | **6.36** | 7.14 | 7.30 | **6.36** | 7.16 | 3.40 (CPU 11) |

**HTJ2K:** dcmcodec was the fastest single-thread decoder on 7 of 10 files
and tied on an eighth, 1.12–1.94× faster than OpenJPEG on all ten. OpenJPH
was faster on two lossless files (the 15-bit CR, 24.1 vs 26.0 ms, and the
8-bit RGB sample, 6.71 vs 6.87 ms). Caveat: Homebrew's OpenJPH on Apple
Silicon appears to run without its SIMD paths (they target x86), so on x86
with AVX2 OpenJPH would very likely be faster than here.

**Classic JPEG 2000: dcmcodec does not win.** It was fastest on 1 of 8 files
(the lossy Fuji CR) and level with OpenJPEG on the lossy MR and US. It is
2–15% slower than the fastest OpenJPEG build on the rest. The worst is the
noisy 15-bit lossless CR (419 vs 363 ms): almost all of its time is spent
in MQ-coded refinement passes, ~36 million decisions for 3.6 million
samples, where each decision is a serial dependency chain of table loads
and arithmetic. dcmcodec's MQ decoder already keeps its registers in
locals and has no data-dependent branches in the refinement pass. We did
not find the last 15%.

## Multithreaded

With `--threads 11` (code-blocks decoded in parallel, one frame):

| Image | **dcmcodec** 11 threads | OpenJPEG all cores | GDCM all cores |
|---|---|---|---|
| Philips CR, J2K lossless | 62.3 | 52.2 | 49.3 |
| Philips CR, J2K lossy | 20.6 | 13.8 | 15.7 |
| Fuji CR, J2K lossless | 17.3 | 14.4 | 14.7 |
| Philips MR, J2K lossless | 10.7 | 10.7 | 10.5 |
| Philips CR, HTJ2K lossless | 10.8 | 7.79 | 8.76 |
| Philips MR, HTJ2K lossless | **2.66** | 3.36 | 3.51 |

OpenJPEG's own multithreading is better on large frames: it also
parallelises the inverse wavelet, which dcmcodec still runs on one thread
(that is why the lossy CR gains only 4×). For multi-frame series the CLI
decodes frames in parallel instead.

## Lossy differences from OpenJPEG

All within 1. Samples that differ (pylibjpeg-openjpeg, GDCM and dicom-rs
differ in none):

| Image | dcmcodec | OpenJPH |
|---|---|---|
| Philips CR, J2K lossy | 13,702 of 3.6 M | – |
| Fuji CR, J2K lossy | 246 of 3.1 M | – |
| Philips MR, J2K lossy | 707 of 1.0 M | – |
| GE US, J2K lossy | 39 of 0.9 M | – |
| Philips CR, HTJ2K lossy | 13,606 | 55,550 |
| Fuji CR, HTJ2K lossy | 209 | 1,255 |
| Philips MR, HTJ2K lossy | 799 | 1,170 |
| GE US, HTJ2K lossy | 17 | 557 |
| `HTJ2K_08_RGB` | 20 | 680 |

dcmcodec uses OpenJPEG's 9/7 constants, step-size convention and rounding;
the remaining differences come from floating-point evaluation order (and on
arm64 the C compiler may fuse multiply-adds, which Rust does not).

## How it got there

- **Stripe columns as one word.** The classic coder's per-sample flags
  live in one `u64` per column of four samples, so a pass tests and skips a
  whole column with one load and a mask.
- **MQ decoder in registers.** The decoder state is a `Copy` struct copied
  into locals for each pass (explicit loops, no closures capturing it).
  Predictable passes (significance, cleanup) use a branchy decision; the
  refinement pass a branch-free one. Together ~15%.
- **Lifting in place.** The horizontal wavelet lifts the low and high halves
  in place (contiguous, vectorisable) before interleaving; the vertical pass
  works on strips of 32 columns.
- **HT decoder** follows the structure of OpenJPEG's and OpenJPH's (quad
  pairs, 64-bit bit readers), written without pointer arithmetic.

## What we can and can't claim

- **HTJ2K:** fastest of six on 7 of 10 files on this machine, but against
  an OpenJPH build without SIMD.
- **Classic JPEG 2000:** competitive, not faster; OpenJPEG (all three builds)
  is up to 15% faster on lossless images, and faster multithreaded.
- **Kakadu**, the fastest commercial decoder, was not available.
- **Only Apple M3 Pro**, no Linux x86 numbers.

## Reproduce

```bash
mkdir -p bench/build
clang -O2 bench/openjpeg_bench.c -o bench/build/openjpeg_bench \
  -I/opt/homebrew/include/openjpeg-2.5 -L/opt/homebrew/lib -lopenjp2
clang++ -std=c++17 -O2 -DNDEBUG bench/openjph_bench.cpp -o bench/build/openjph_bench \
  -I/opt/homebrew/include -L/opt/homebrew/lib -lopenjph
cargo build --release -p dcmcodec-cli -p dcmcodec-bench
# Needs pydicom numpy python-gdcm pylibjpeg pylibjpeg-openjpeg; builds the
# HTJ2K files in /tmp/j2k-bench on first use.
ITERATIONS=20 python -I bench/compare_j2k.py
```

# JPEG-LS

Measured 2026-12-01 on an Apple M3 Pro, release builds, one run of every
decoder per file, interleaved file by file. The load average was 3.0 at the
start and 4.5 at the end (earlier attempts, at a load average above 20
while security agents scanned the disk, were discarded).

**Files:** the real WG-04 clinical images (Philips MR and CR, Fuji CR, GE
ultrasound, multi-frame CT) and the synthetic 100-slice CT, encoded by
DCMTK's `dcmcjpls`: all of them lossless (`...4.80`), and the MR and the
Fuji CR also near-lossless with NEAR = 2 (`...4.81`). DCMTK refuses
near-lossless coding of signed data, so the CTs are lossless only. Built by
`make_jpegls_data.sh`. DCMTK writes lossless files with a JPEG-LS precision
of 16 bits even when Bits Stored is smaller; that affects every decoder the
same way. The US image is line-interleaved RGB (DCMTK's default).

**Decoders:**

| Decoder | Language | How it was called |
|---|---|---|
| **dcmcodec** | Rust | `dcmcodec bench` |
| CharLS 2.4.5 (Homebrew) | C++ | Native harness `charls_bench.cpp`, raw JPEG-LS frames in memory |
| DCMTK 3.6.9 (its own CharLS 1.0 fork) | C++ | Native harness `dcmtk_bench.cpp`, `chooseRepresentation` |
| GDCM 3.2.6 (bundled CharLS) | C++ | Python binding; the cost of copying the pixels into Python subtracted |
| dicom-rs 0.10 (`charls` crate: CharLS 2.4.5 built from source) | Rust + C++ | In-process from Rust (`dcmcodec-bench`); output asserted identical to dcmcodec |
| libjpeg 9 (Thomas Richter's, pylibjpeg-libjpeg 2.5) | C++ | Once per frame from Python |

**Same rules for all of them:** the file is already in memory, only the
decode is timed, and the median of 15 runs after a warm-up is reported.
Every decoder's output was compared with CharLS's on every file before its
time counted; all of them matched.

## Results: median decode time, one thread

| File | **dcmcodec** | CharLS 2.4.5 (C++) | DCMTK (C++) | GDCM (C++) | dicom-rs (Rust + CharLS) | libjpeg 9 (C++) |
|---|---|---|---|---|---|---|
| Philips MR 1024², 12-bit | **7.26 ms** | 10.0 ms | 12.0 ms | 11.4 ms | 10.8 ms | 37.3 ms |
| Philips MR 1024², NEAR 2 | **8.19 ms** | 10.5 ms | 12.3 ms | 11.5 ms | 11.6 ms | 33.7 ms |
| Philips CR 1841×1955, 15-bit | **30.7 ms** | 58.5 ms | 74.7 ms | 71.9 ms | 57.8 ms | 210.4 ms |
| Fuji CR 1760², 10-bit | **15.9 ms** | 18.9 ms | 22.0 ms | 20.9 ms | 22.0 ms | 70.6 ms |
| Fuji CR 1760², NEAR 2 | 17.0 ms | **16.8 ms** | 19.5 ms | 18.0 ms | 19.8 ms | 52.6 ms |
| GE ultrasound 640×480 RGB | **4.09 ms** | 4.78 ms | 5.62 ms | 5.65 ms | 5.71 ms | 18.5 ms |
| Multi-frame CT, 2 × 512² | **1.58 ms** | 2.39 ms | 2.54 ms | 2.47 ms | 2.43 ms | 7.36 ms |
| 100-slice CT 512², 16-bit | **220.6 ms** | 280.7 ms | 330.9 ms | 326.8 ms | 321.4 ms | 1,123 ms |
| *dcmcodec vs CharLS* | | *0.99–1.90×* | | | | |

With 8 threads (frame-level), the 100-slice CT decodes in **40.3 ms**, 7.0×
faster than CharLS on one thread.

**Where dcmcodec does not win:** the near-lossless Fuji CR, a tie with
CharLS (17.0 vs 16.8 ms, within run-to-run noise). The near-lossless path
spends more time in run mode and in reconstruction, which needs a multiply
(by `2·NEAR + 1`) and a clamp on the critical path; the cheap mask-based
modulo of the lossless path does not apply to it. Two attempts to close the gap (branch-free reconstruction,
inlining run mode) made no difference and were reverted.

**Largest margin:** the 15-bit Philips CR (1.9×). It is noisy, so most
samples are coded in regular mode, where the shorter dependency chain
(below) matters most.

## How it got there

JPEG-LS decoding is one long serial dependency chain per sample: the left
neighbour selects the context, the context gives the Golomb parameter `k`,
`k` is needed to read the code, and the code gives the sample, which is the
next sample's left neighbour. At about 25 cycles per sample the first
version was bound by that chain's latency, not by throughput, so every
gain came from taking work off the chain.

| Version | Philips MR | Fuji CR |
|---|---|---|
| First version (correct, bit-exact with the T.87 conformance streams) | 12.2 ms | 24.0 ms |
| + `k` from leading-zero counts instead of a loop; branch-free context update | 10.9 ms | 23.4 ms |
| + neighbours carried in registers (the left one never goes through memory) | 9.3 ms | 20.0 ms |
| + one quantizer table over the whole gradient range (no clamps) | 9.0 ms | 19.3 ms |
| + conditional negation instead of multiplying by the context sign | 8.5 ms | 19.4 ms |
| (tried: bit reader by value / `noalias` arguments, branch-free MED: no change, kept as cleaner) | 8.7 ms | 19.1 ms |
| + `k` computed when a context is updated and stored in it; lossless modulo as a mask when RANGE = 2^P; no saturation in the Golomb fast path | **7.3 ms** | **15.6 ms** |

(A/B timings, best of 3 runs, on a quieter machine than the first table;
they are comparable with each other, not across tables.)

## A finding about another decoder

**libjpeg 9 reads `MAXVAL = 0` in an LSE segment literally.** CharLS and
dcmcodec treat a 0 in any LSE field as "use the default"; libjpeg decodes
such streams to garbage. dcmcodec's encoder therefore always writes the
resolved values. Other decoder failures on the test set (DCMTK on 7-bit
data; GDCM on custom thresholds and on fragmented frames; libjpeg on the
HP colour transforms) are listed in `testdata/jpegls/README.md`.

## What we can and can't claim

**Can claim:** among dcmcodec, CharLS, DCMTK, GDCM, dicom-rs and libjpeg,
dcmcodec is the fastest single-threaded JPEG-LS decoder on real lossless
clinical images (MR, CR, US, CT), with byte-identical output, no `unsafe`
code, and a decoder that rejects hostile input instead of crashing.

**Can't claim (yet):**
- **Near-lossless in general:** one near-lossless file was faster, one was
  a tie.
- **Other machines:** only an Apple M3 Pro was tested; no Linux x86 numbers.
- **Other builds of CharLS:** we used Homebrew's bottle. A CharLS build with
  `-march=native` or profile-guided optimisation might be faster.
- **The encoder** is not optimised or benchmarked; it exists for round-trip
  tests and is bit-exact with HP's reference encoder.

## Reproduce

```bash
brew install dcmtk charls cmake
python3 -m venv /tmp/jpegls-venv
/tmp/jpegls-venv/bin/pip install pydicom numpy python-gdcm pylibjpeg pylibjpeg-libjpeg pylibjpeg-rle pyjpegls
cargo build --release
/tmp/jpegls-venv/bin/python -I bench/make_bench_data.py bench/data   # the synthetic CT
PYTHON=/tmp/jpegls-venv/bin/python sh bench/make_jpegls_data.sh
clang++ -std=c++17 -O3 -DNDEBUG bench/charls_bench.cpp -o bench/build/charls_bench \
  -I/opt/homebrew/opt/charls/include -L/opt/homebrew/opt/charls/lib -lcharls
clang++ -std=c++17 -O3 -DNDEBUG bench/dcmtk_bench.cpp -o bench/build/dcmtk_bench -I/opt/homebrew/include \
  -L/opt/homebrew/lib -ldcmjpls -ldcmtkcharls -ldcmjpeg -lijg8 -lijg12 -lijg16 -ldcmimgle -ldcmdata -loflog -lofstd -lz
/tmp/jpegls-venv/bin/python -I bench/compare_jpegls.py bench/data/jpegls/*.dcm
```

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
  -L/opt/homebrew/lib -ldcmjpls -ldcmtkcharls -ldcmjpeg -lijg8 -lijg12 -lijg16 -ldcmimgle -ldcmdata -loflog -lofstd -lz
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
  -I/opt/homebrew/include -L/opt/homebrew/lib -ldcmjpls -ldcmtkcharls -ldcmjpeg -lijg8 -lijg12 -lijg16 -ldcmimgle -ldcmdata -loflog -lofstd -lz
/tmp/dcmbench/bin/python -I bench/compare.py bench/data/real/*.dcm bench/data/*.dcm testdata/rtdose_rle.dcm
```
