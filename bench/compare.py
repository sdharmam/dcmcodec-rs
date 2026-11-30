"""Time RLE Lossless decoding: dcmcodec (Rust) vs traditional decoders.

Every decoder is timed the same way: the file is already in memory, only the
decode is timed, and the median of N runs is reported. Before timing, each
decoder's output is checked against pydicom's (so a fast but wrong decoder
cannot win).

    python -I bench/compare.py bench/data/*.dcm
"""
import hashlib
import statistics
import subprocess
import sys
import time
from pathlib import Path

import gdcm
import pydicom.pixels
import numpy as np
import pydicom
import rle
from pydicom.encaps import generate_frames

ROOT = Path(__file__).resolve().parent.parent
DCMCODEC = ROOT / "target/release/dcmcodec"
DCMTK = ROOT / "bench/build/dcmtk_bench"
BUILD = ROOT / "bench/build"


def median_ms(fn, iterations):
    fn()  # warm-up (and lets lazy imports/plugins load)
    times = []
    for _ in range(iterations):
        t = time.perf_counter()
        fn()
        times.append((time.perf_counter() - t) * 1e3)
    return statistics.median(times)


def digest(b):
    return hashlib.sha256(bytes(b)).hexdigest()[:16]


def interleave(planar, ds):
    """Convert planar RGB bytes to interleaved, for comparison only."""
    if ds.SamplesPerPixel == 1:
        return bytes(planar)
    dt = np.dtype(f"<u{ds.BitsAllocated // 8}")
    a = np.frombuffer(bytes(planar), dt).reshape(-1, 3, ds.Rows, ds.Columns)
    return a.transpose(0, 2, 3, 1).tobytes()


def run_cmd(args):
    out = subprocess.run(args, check=True, capture_output=True, text=True).stdout
    return float(out.strip().splitlines()[-1].split("=")[1])


def bench(path, iterations):
    ds = pydicom.dcmread(path)
    n = int(getattr(ds, "NumberOfFrames", 1))
    frames = list(generate_frames(ds.PixelData, number_of_frames=n))
    decoded_mb = ds.Rows * ds.Columns * ds.SamplesPerPixel * ds.BitsAllocated // 8 * n / 1e6
    kw = dict(rows=ds.Rows, columns=ds.Columns, samples_per_pixel=ds.SamplesPerPixel,
              bits_allocated=ds.BitsAllocated)

    # Reference: pydicom's own pure-Python decoder. The plugin is forced:
    # otherwise pydicom silently delegates to pylibjpeg when it is installed.
    def pydicom_decode():
        return pydicom.pixels.pixel_array(ds, decoding_plugin="pydicom")
    ref_arr = pydicom_decode()
    ref = digest(ref_arr.astype(ref_arr.dtype.newbyteorder("<"), copy=False).tobytes())
    results = {}

    # --- C++: DCMTK (OFFIS) ---
    raw = BUILD / (path.stem + ".dcmtk.raw")
    t = run_cmd([DCMTK, path, str(iterations), raw])
    results["DCMTK 3.6.9 (C++)"] = (t, digest(raw.read_bytes()) == ref)

    # --- C++: GDCM via its Python binding. GetBuffer() decodes in C++ and
    # then copies the pixels into a Python str. To time only the decode, the
    # same call on an uncompressed copy of the image (copy cost only) is
    # subtracted.
    def gdcm_image(p):
        reader = gdcm.ImageReader(); reader.SetFileName(str(p)); assert reader.Read()
        return reader  # the image is only valid while its reader is alive
    plain = BUILD / (path.stem + ".uncompressed.dcm")
    if not plain.exists():
        d = pydicom.dcmread(path); d.decompress(); d.save_as(plain)
    readers = gdcm_image(path), gdcm_image(plain)
    compressed, uncompressed = (r.GetImage() for r in readers)
    out = compressed.GetBuffer().encode("utf-8", errors="surrogateescape")
    t = median_ms(compressed.GetBuffer, iterations) - median_ms(uncompressed.GetBuffer, iterations)
    results["GDCM 3.2.6 (C++)"] = (t, digest(interleave(out, ds)) == ref or digest(out) == ref)

    # --- Python: pydicom built-in decoder ---
    t = median_ms(pydicom_decode, 3)
    results["pydicom 3.0 (pure Python)"] = (t, True)

    # --- Rust (via Python): pylibjpeg-rle ---
    def plj():
        return [rle.decode_pixel_data(f, version=2, **kw) for f in frames]
    out = b"".join(plj())
    t = median_ms(plj, iterations)
    results["pylibjpeg-rle 2.2 (Rust, Python API)"] = (t, digest(interleave(out, ds)) == ref)

    # --- Rust: dcmcodec ---
    raw = BUILD / (path.stem + ".dcmcodec.raw")
    subprocess.run([DCMCODEC, "decode", path, "-o", raw], check=True, capture_output=True)
    ok = digest(raw.read_bytes()) == ref
    t = run_cmd([DCMCODEC, "bench", path, "--iterations", str(iterations)])
    results["dcmcodec (Rust), 1 thread"] = (t, ok)
    t = run_cmd([DCMCODEC, "bench", path, "--iterations", str(iterations), "--threads", "8"])
    results["dcmcodec (Rust), 8 threads"] = (t, ok)

    print(f"\n## {path.name}: {n} frame(s), {ds.Columns}x{ds.Rows}, "
          f"{ds.SamplesPerPixel} sample(s), {ds.BitsAllocated}-bit, {decoded_mb:.1f} MB decoded\n")
    base = results["DCMTK 3.6.9 (C++)"][0]
    print("| Decoder | Median time | Throughput | vs DCMTK | Output matches pydicom |")
    print("|---|---|---|---|---|")
    for name, (ms, ok) in sorted(results.items(), key=lambda kv: kv[1][0]):
        print(f"| {name} | {ms:,.1f} ms | {decoded_mb / ms * 1e3:,.0f} MB/s | "
              f"{base / ms:.2f}x | {'yes' if ok else '**NO**'} |")


if __name__ == "__main__":
    for p in sys.argv[1:]:
        bench(Path(p), iterations=15)
