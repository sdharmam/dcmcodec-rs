# Benchmark: dcmcodec vs traditional RLE decoders

Measured 2026-11-30 on an Apple M3 Pro (11 cores), macOS, release builds.

## Method

- **Same rules for every decoder.** The file is already in memory, only the
  decode is timed, and the result is the median of 15 runs after a warm-up.
- **Correctness first.** Every decoder's output is hashed and compared with
  pydicom's before its time counts. All six matched on both files.
- **Clinical-size inputs**, built by `make_bench_data.py` and compressed
  with an independent encoder (pylibjpeg-rle), so dcmcodec never decodes its
  own output:
  - `ct_512x512x100.dcm`: a 100-slice 512×512 16-bit CT-like series (52 MB
    decoded). It is upsampled from pydicom's real `CT_small.dcm` with added
    scanner-like noise.
  - `rgb_1024x1024x10.dcm`: 10 frames of 1024×1024 8-bit RGB (31 MB decoded).

## Results

### CT series: 100 × 512×512, 16-bit, 52 MB decoded

| Decoder | Median time | Throughput | vs DCMTK |
|---|---|---|---|
| **dcmcodec (Rust), 8 threads** | **3.5 ms** | 15,094 MB/s | **30.8×** |
| **dcmcodec (Rust), 1 thread** | **15.4 ms** | 3,412 MB/s | **7.0×** |
| pylibjpeg-rle 2.2 (Rust, called from Python) | 33.5 ms | 1,565 MB/s | 3.2× |
| DCMTK 3.6.9 (C++) | 106.9 ms | 490 MB/s | 1.0× |
| GDCM 3.2.6 (C++) | 410.1 ms | 128 MB/s | 0.26× |
| pydicom 3.0 (pure Python) | 417.6 ms | 126 MB/s | 0.26× |

### RGB study: 10 × 1024×1024, 8-bit RGB, 31 MB decoded

| Decoder | Median time | Throughput | vs DCMTK |
|---|---|---|---|
| **dcmcodec (Rust), 8 threads** | **4.4 ms** | 7,114 MB/s | **15.4×** |
| **dcmcodec (Rust), 1 thread** | **20.3 ms** | 1,546 MB/s | **3.3×** |
| pylibjpeg-rle 2.2 (Rust, called from Python) | 36.0 ms | 873 MB/s | 1.9× |
| DCMTK 3.6.9 (C++) | 68.0 ms | 463 MB/s | 1.0× |
| GDCM 3.2.6 (C++) | 199.7 ms | 158 MB/s | 0.34× |
| pydicom 3.0 (pure Python) | 874.6 ms | 36 MB/s | 0.08× |

## How the single-thread speed was reached

| Version | CT | RGB |
|---|---|---|
| First version (byte-at-a-time strided writes) | 39 ms | 43 ms |
| + decode planes contiguously, then interleave | 34 ms | 49 ms |
| + fixed 128-byte block copies in the PackBits loop | **15 ms** | **20 ms** |

Noisy images produce many 1–3 byte runs. The fix always copies or fills a
fixed 128-byte block (a few inline vector instructions instead of a `memcpy`
call per run), then advances by the run's real length. It is still 100% safe
Rust: the fast path only runs where 128 bytes of room are guaranteed, and the
existing tests (pydicom match, round trips, 20,000 mutated streams) all pass.

## Caveats

- **Language vs implementation.** Most of the gap comes from implementation
  choices (bulk copies, contiguous planes), not from Rust being faster than
  C++. A C++ decoder could do the same. What Rust adds is doing it with no
  `unsafe` code, and threads that the compiler proves are free of data races.
- **The C++ timings go through each library's normal API**, so they include
  that API's overhead. DCMTK's `chooseRepresentation` allocates a new
  element. GDCM was timed through its Python binding, and the cost of
  copying the pixels into Python was subtracted by timing the same call on
  an uncompressed copy of the file.
- **pylibjpeg-rle** is called once per frame from Python, so it pays Python
  call and allocation overhead on every frame.
- **Multithreading:** DCMTK and GDCM decode one frame at a time in this
  setup. Callers could parallelise them, but you have to work out by hand
  whether that is thread-safe.
- **Data:** the CT series is realistic in size and noise but synthetic. The
  next step is to run this on real CT/MR series.

## Reproduce

```bash
python3 -m venv /tmp/dcmbench && /tmp/dcmbench/bin/pip install python-gdcm pylibjpeg pylibjpeg-rle pydicom numpy
brew install dcmtk
cargo build --release
/tmp/dcmbench/bin/python -I bench/make_bench_data.py bench/data
clang++ -std=c++17 -O3 -DNDEBUG bench/dcmtk_bench.cpp -o bench/build/dcmtk_bench \
  -I/opt/homebrew/include -L/opt/homebrew/lib -ldcmdata -loflog -lofstd -lz
/tmp/dcmbench/bin/python -I bench/compare.py bench/data/*.dcm
```
