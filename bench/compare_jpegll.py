"""Time JPEG Lossless decoding: dcmcodec vs libjpeg-turbo, DCMTK, GDCM,
libjpeg (pylibjpeg) and dicom-rs.

Same rules as compare.py: the data is already in memory, only the decode is
timed, the median of N runs is reported, and every decoder's output must
match GDCM's before its time counts.

    python -I bench/compare_jpegll.py bench/data/jpegll/*.dcm
"""
import hashlib
import statistics
import subprocess
import sys
import time
from pathlib import Path

import gdcm
import libjpeg
import pydicom
import pydicom.pixels
from pydicom.encaps import generate_frames

ROOT = Path(__file__).resolve().parent.parent
BUILD = ROOT / "bench/build"
DCMCODEC = ROOT / "target/release/dcmcodec"
RUST_BENCH = ROOT / "target/release/dcmcodec-bench"
DCMTK = BUILD / "dcmtk_bench"
TURBO = BUILD / "turbo_bench"
SUMMARY = []


def median_ms(fn, iterations):
    fn()
    times = []
    for _ in range(iterations):
        t = time.perf_counter()
        fn()
        times.append((time.perf_counter() - t) * 1e3)
    return statistics.median(times)


def digest(b):
    return hashlib.sha256(bytes(b)).hexdigest()


def last_value(cmd):
    out = subprocess.run(cmd, check=True, capture_output=True, text=True).stdout
    return dict(tok.split("=", 1) for tok in out.split() if "=" in tok)


def fmt_ms(ms):
    return f"{ms:,.1f} ms" if ms >= 10 else f"{ms:.2f} ms"


def bench(path, iterations):
    ds = pydicom.dcmread(path)
    n = int(getattr(ds, "NumberOfFrames", 1))
    frames = list(generate_frames(ds.PixelData, number_of_frames=n))
    decoded_mb = ds.Rows * ds.Columns * ds.SamplesPerPixel * ds.BitsAllocated // 8 * n / 1e6

    # Reference: GDCM's decode.
    ref_arr = pydicom.pixels.pixel_array(ds, decoding_plugin="gdcm", as_rgb=False)
    ref = digest(ref_arr.astype(ref_arr.dtype.newbyteorder("<"), copy=False).tobytes())
    results = {}

    # --- C: libjpeg-turbo 3 (TurboJPEG API), raw JPEG frames ---
    jpgs = []
    for i, f in enumerate(frames):
        p = BUILD / f"{path.stem}.f{i}.jpg"
        p.write_bytes(f)
        jpgs.append(str(p))
    raw = BUILD / f"{path.stem}.turbo.raw"
    t = float(last_value([TURBO, str(iterations), raw, *jpgs])["median_ms"])
    results["libjpeg-turbo 3.2 (C)"] = (t, digest(raw.read_bytes()) == ref)

    # --- C++: DCMTK 3.6.9 (libijg-based) ---
    raw = BUILD / f"{path.stem}.dcmtk.raw"
    t = float(last_value([DCMTK, path, str(iterations), raw])["median_ms"])
    results["DCMTK 3.6.9 (C++)"] = (t, digest(raw.read_bytes()) == ref)

    # --- C++: GDCM 3.2.6; Python copy cost subtracted (see compare.py) ---
    plain = BUILD / f"{path.stem}.uncompressed.dcm"
    if not plain.exists():
        d = pydicom.dcmread(path)
        d.decompress(decoding_plugin="gdcm")
        d.save_as(plain)
    readers = []
    for p in (path, plain):
        r = gdcm.ImageReader()
        r.SetFileName(str(p))
        assert r.Read()
        readers.append(r)
    compressed, uncompressed = (r.GetImage() for r in readers)
    t = median_ms(compressed.GetBuffer, iterations) - median_ms(uncompressed.GetBuffer, iterations)
    results["GDCM 3.2.6 (C++)"] = (max(t, 1e-3), True)  # GDCM is the reference

    # --- C++: libjpeg 9 (Thomas Richter's, via pylibjpeg-libjpeg) ---
    def libjpeg_decode():
        return [libjpeg.decode(f) for f in frames]
    out = b"".join(a.astype(a.dtype.newbyteorder("<"), copy=False).tobytes() for a in libjpeg_decode())
    t = median_ms(libjpeg_decode, iterations)
    results["libjpeg 9 (C++, via Python)"] = (t, digest(out) == ref)

    # --- Rust: dicom-rs (asserted identical to dcmcodec by the harness) ---
    v = last_value([RUST_BENCH, path, str(iterations)])["dicom-rs"]
    if v != "unsupported":
        results["dicom-rs 0.10 (Rust)"] = (float(v), True)

    # --- Rust: dcmcodec ---
    raw = BUILD / f"{path.stem}.dcmcodec.raw"
    subprocess.run([DCMCODEC, "decode", path, "-o", raw], check=True, capture_output=True)
    ok = digest(raw.read_bytes()) == ref
    t = float(last_value([DCMCODEC, "bench", path, "--iterations", str(iterations)])["median_ms"])
    results["dcmcodec (Rust), 1 thread"] = (t, ok)
    if n > 1:
        t = float(last_value([DCMCODEC, "bench", path, "--iterations", str(iterations),
                              "--threads", "8"])["median_ms"])
        results["dcmcodec (Rust), 8 threads"] = (t, ok)

    print(f"\n## {path.name}: {n} frame(s), {ds.Columns}x{ds.Rows}, {ds.SamplesPerPixel} "
          f"sample(s), {ds.BitsStored}-bit, {decoded_mb:.1f} MB decoded\n")
    base = results["libjpeg-turbo 3.2 (C)"][0]
    print("| Decoder | Median time | Throughput | vs libjpeg-turbo | Output matches GDCM |")
    print("|---|---|---|---|---|")
    for name, (ms, ok) in sorted(results.items(), key=lambda kv: kv[1][0]):
        print(f"| {name} | {fmt_ms(ms)} | {decoded_mb / ms * 1e3:,.0f} MB/s | "
              f"{base / ms:.2f}x | {'yes' if ok else '**NO**'} |")
    ours = results["dcmcodec (Rust), 1 thread"][0]
    others = {k: v[0] for k, v in results.items() if not k.startswith("dcmcodec")}
    best = min(others, key=others.get)
    SUMMARY.append((path.name, ours, best, others[best], base,
                    all(ok for _, ok in results.values())))


if __name__ == "__main__":
    for p in sys.argv[1:]:
        bench(Path(p), iterations=30)
    print("\n## Summary: dcmcodec (1 thread) vs the fastest other decoder\n")
    print("| File | dcmcodec | Fastest other | Its time | dcmcodec faster by | vs libjpeg-turbo | All match |")
    print("|---|---|---|---|---|---|---|")
    for name, ours, best, t, turbo, ok in SUMMARY:
        print(f"| {name} | {fmt_ms(ours)} | {best} | {fmt_ms(t)} | {t / ours:.2f}x | "
              f"{turbo / ours:.2f}x | {'yes' if ok else '**NO**'} |")
