"""Time JPEG-LS decoding: dcmcodec vs CharLS, DCMTK, GDCM, libjpeg
(pylibjpeg) and dicom-rs.

Same rules as compare.py: the data is already in memory, only the decode is
timed, the median of N runs is reported, and every decoder's output must
match CharLS's before its time counts.

    python -I bench/compare_jpegls.py bench/data/jpegls/*.dcm
"""
import hashlib
import os
import statistics
import subprocess
import sys
import time
from pathlib import Path

import gdcm
import libjpeg
import numpy as np
import pydicom
from pydicom.encaps import generate_frames

ROOT = Path(__file__).resolve().parent.parent
BUILD = ROOT / "bench/build"
DCMCODEC = ROOT / "target/release/dcmcodec"
RUST_BENCH = ROOT / "target/release/dcmcodec-bench"
DCMTK = BUILD / "dcmtk_bench"
CHARLS = BUILD / "charls_bench"
ITERATIONS = int(os.environ.get("ITERATIONS", "15"))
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


def le(a):
    return a.astype(a.dtype.newbyteorder("<"), copy=False).tobytes()


def gdcm_output(path):
    """GDCM's decode, via a transcode to uncompressed (outside the timing)."""
    r = gdcm.ImageReader()
    r.SetFileName(str(path))
    assert r.Read()
    change = gdcm.ImageChangeTransferSyntax()
    change.SetTransferSyntax(gdcm.TransferSyntax(gdcm.TransferSyntax.ExplicitVRLittleEndian))
    change.SetInput(r.GetImage())
    if not change.Change():
        return None
    w = gdcm.ImageWriter()
    out = BUILD / f"{path.stem}.gdcm.dcm"
    w.SetFileName(str(out))
    w.SetFile(r.GetFile())
    w.SetImage(change.GetOutput())
    assert w.Write()
    return pydicom.dcmread(out).PixelData


def bench(path, iterations):
    ds = pydicom.dcmread(path)
    n = int(getattr(ds, "NumberOfFrames", 1))
    frames = list(generate_frames(ds.PixelData, number_of_frames=n))
    frame_bytes = ds.Rows * ds.Columns * ds.SamplesPerPixel * ds.BitsAllocated // 8
    decoded_mb = frame_bytes * n / 1e6
    results = {}

    # --- C++: CharLS 2.4.5 (the reference), raw JPEG-LS frames ---
    jls = []
    for i, f in enumerate(frames):
        p = BUILD / f"{path.stem}.f{i}.jls"
        p.write_bytes(f)
        jls.append(str(p))
    raw = BUILD / f"{path.stem}.charls.raw"
    t = float(last_value([CHARLS, "decode", str(iterations), raw, *jls])["median_ms"])
    ref = digest(raw.read_bytes())
    results["CharLS 2.4.5 (C++)"] = (t, True)

    # --- C++: DCMTK 3.6.9 (its own CharLS 1.0 fork) ---
    raw = BUILD / f"{path.stem}.dcmtk.raw"
    t = float(last_value([DCMTK, path, str(iterations), raw])["median_ms"])
    results["DCMTK 3.6.9 (C++)"] = (t, digest(raw.read_bytes()[: frame_bytes * n]) == ref)

    # --- C++: GDCM 3.2.6 (bundled CharLS); Python copy cost subtracted ---
    out = gdcm_output(path)
    if out is not None:
        plain = BUILD / f"{path.stem}.gdcm.dcm"
        readers = []
        for p in (path, plain):
            r = gdcm.ImageReader()
            r.SetFileName(str(p))
            assert r.Read()
            readers.append(r)
        compressed, uncompressed = (r.GetImage() for r in readers)
        t = median_ms(compressed.GetBuffer, iterations) - median_ms(uncompressed.GetBuffer, iterations)
        results["GDCM 3.2.6 (C++)"] = (max(t, 1e-3), digest(out[: frame_bytes * n]) == ref)

    # --- C++: libjpeg 9 (Thomas Richter's, via pylibjpeg-libjpeg) ---
    def libjpeg_decode():
        return [libjpeg.decode(f) for f in frames]
    out = b"".join(le(np.asarray(a)) for a in libjpeg_decode())
    t = median_ms(libjpeg_decode, iterations)
    results["libjpeg 9 (C++, via Python)"] = (t, digest(out) == ref)

    # --- Rust: dicom-rs (CharLS 2.4.5 inside; asserted identical to dcmcodec) ---
    v = last_value([RUST_BENCH, path, str(iterations)])["dicom-rs"]
    if v != "unsupported":
        results["dicom-rs 0.10 (Rust + CharLS)"] = (float(v), True)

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

    near = ds.file_meta.TransferSyntaxUID == "1.2.840.10008.1.2.4.81"
    print(f"\n## {path.name}: {n} frame(s), {ds.Columns}x{ds.Rows}, {ds.SamplesPerPixel} "
          f"sample(s), {ds.BitsStored}-bit, {'near-lossless' if near else 'lossless'}, "
          f"{decoded_mb:.1f} MB decoded\n")
    base = results["CharLS 2.4.5 (C++)"][0]
    print("| Decoder | Median time | Throughput | vs CharLS | Output matches CharLS |")
    print("|---|---|---|---|---|")
    for name, (ms, ok) in sorted(results.items(), key=lambda kv: kv[1][0]):
        print(f"| {name} | {fmt_ms(ms)} | {decoded_mb / ms * 1e3:,.0f} MB/s | "
              f"{base / ms:.2f}x | {'yes' if ok else '**NO**'} |")
    ours = results["dcmcodec (Rust), 1 thread"][0]
    others = {k: v[0] for k, v in results.items() if not k.startswith("dcmcodec") and v[1]}
    best = min(others, key=others.get)
    SUMMARY.append((path.name, ours, best, others[best], base,
                    all(ok for _, ok in results.values())))


if __name__ == "__main__":
    print(f"load average at start: {os.getloadavg()[0]:.1f}")
    for p in sys.argv[1:]:
        bench(Path(p), iterations=ITERATIONS)
    print(f"\nload average at end: {os.getloadavg()[0]:.1f}")
    print("\n## Summary: dcmcodec (1 thread) vs the fastest other decoder\n")
    print("| File | dcmcodec | Fastest other | Its time | dcmcodec faster by | vs CharLS | All match |")
    print("|---|---|---|---|---|---|---|")
    for name, ours, best, t, charls, ok in SUMMARY:
        print(f"| {name} | {fmt_ms(ours)} | {best} | {fmt_ms(t)} | {t / ours:.2f}x | "
              f"{charls / ours:.2f}x | {'yes' if ok else '**NO**'} |")
