"""Time JPEG baseline/extended (DCT) decoding: dcmcodec vs libjpeg-turbo,
DCMTK, GDCM, libjpeg 9 (pylibjpeg) and dicom-rs.

Same rules as compare_jpegls.py: the data is already in memory, only the
decode is timed, and the median of N runs is reported. Lossy decoders may
legitimately differ by rounding, so a decoder's time only counts if its
output is within 1 of libjpeg-turbo's (accurate integer IDCT, fancy
upsampling) in every sample, compared in the same colour space: stored
components, or RGB for decoders that always convert (DCMTK's default,
dicom-rs). The table says whether each output is bit-identical.

    python -I bench/compare_jpeg.py bench/data/jpeg/*.dcm
"""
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
TURBO = BUILD / "turbo_dct_bench"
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


def values(cmd):
    out = subprocess.run(cmd, check=True, capture_output=True, text=True).stdout
    return dict(tok.split("=", 1) for tok in out.split() if "=" in tok)


def fmt_ms(ms):
    return f"{ms:,.1f} ms" if ms >= 10 else f"{ms:.2f} ms"


def samples(b, bits):
    return np.frombuffer(bytes(b), np.uint8 if bits == 8 else "<u2").astype(np.int32)


def max_diff(a, b, bits):
    a, b = samples(a, bits), samples(b, bits)
    return int(np.abs(a - b).max()) if a.size == b.size else 10**9


def verdict(d):
    return "identical" if d == 0 else (f"within {d}" if d <= 1 else f"**off by up to {d}**")


def interleave(data, ds, frames):
    """DCMTK writes some colour images planar: back to interleaved."""
    if ds.SamplesPerPixel == 3 and ds.get("PlanarConfiguration", 0) == 1:
        a = np.frombuffer(data, np.uint8 if ds.BitsAllocated == 8 else "<u2")
        a = a.reshape(frames, 3, ds.Rows, ds.Columns).transpose(0, 2, 3, 1)
        return a.tobytes()
    return data


def bench(path, iterations):
    ds = pydicom.dcmread(path)
    n = int(getattr(ds, "NumberOfFrames", 1))
    frames = [bytes(f) for f in generate_frames(ds.PixelData, number_of_frames=n)]
    bits = ds.BitsAllocated
    frame_bytes = ds.Rows * ds.Columns * ds.SamplesPerPixel * bits // 8
    decoded_mb = frame_bytes * n / 1e6
    colour = ds.SamplesPerPixel == 3
    results = {}

    jpgs = []
    for i, f in enumerate(frames):
        p = BUILD / f"{path.stem}.f{i}.jpg"
        p.write_bytes(f)
        jpgs.append(str(p))

    # --- C: libjpeg-turbo 3.2 (the reference): stored, and RGB ---
    ref = {}
    for mode in ("stored", "rgb") if colour else ("stored",):
        raw = BUILD / f"{path.stem}.turbo.{mode}.raw"
        t = float(values([TURBO, mode, str(iterations), raw, *jpgs])["median_ms"])
        ref[mode] = raw.read_bytes()
        label = "libjpeg-turbo 3.2 (C, NEON)" + (" → RGB" if mode == "rgb" else "")
        results[label] = (t, 0)
    ref.setdefault("rgb", ref["stored"])

    # --- C++: DCMTK 3.6.9 (IJG 6b); converts YCbCr to RGB by default ---
    raw = BUILD / f"{path.stem}.dcmtk.raw"
    t = float(values([DCMTK, path, str(iterations), raw])["median_ms"])
    out = raw.read_bytes()[: frame_bytes * n]
    # The harness does not record the planar configuration DCMTK chose:
    # accept either layout.
    d = max_diff(out, ref["rgb"], bits)
    if colour and d:
        a = samples(out, bits).reshape(n, 3, ds.Rows, ds.Columns).transpose(0, 2, 3, 1)
        d = min(d, max_diff(a.astype("<u2" if bits > 8 else np.uint8).tobytes(), ref["rgb"], bits))
    results["DCMTK 3.6.9 (C++)" + (" → RGB" if colour else "")] = (t, d)

    # --- C++: GDCM 3.2.6 (IJG 6b); no colour conversion ---
    r = gdcm.ImageReader()
    r.SetFileName(str(path))
    assert r.Read()
    image = r.GetImage()
    change = gdcm.ImageChangeTransferSyntax()
    change.SetTransferSyntax(gdcm.TransferSyntax(gdcm.TransferSyntax.ExplicitVRLittleEndian))
    change.SetInput(image)
    if change.Change():
        w = gdcm.ImageWriter()
        plain = BUILD / f"{path.stem}.gdcm.dcm"
        w.SetFileName(str(plain))
        w.SetFile(r.GetFile())
        w.SetImage(change.GetOutput())
        assert w.Write()
        pds = pydicom.dcmread(plain)
        out = interleave(pds.PixelData[: frame_bytes * n], pds, n)
        # GetBuffer on an image already decoded is cached, so time a fresh
        # read and decode, minus reading and copying the uncompressed copy.
        def fresh(p):
            def run():
                rr = gdcm.ImageReader()
                rr.SetFileName(str(p))
                rr.Read()
                return rr.GetImage().GetBuffer()
            return run
        t = median_ms(fresh(path), iterations) - median_ms(fresh(plain), iterations)
        results["GDCM 3.2.6 (C++)"] = (max(t, 1e-3), max_diff(out, ref["stored"], bits))

    # --- C++: libjpeg 9 (Thomas Richter's, via pylibjpeg-libjpeg) ---
    def lj():
        return [libjpeg.decode(f, colour_transform=0) for f in frames]
    try:
        out = b"".join(np.asarray(a).astype(np.asarray(a).dtype.newbyteorder("<")).tobytes() for a in lj())
        results["libjpeg 9 (C++, via Python)"] = (median_ms(lj, iterations), max_diff(out, ref["stored"], bits))
    except RuntimeError:
        pass

    # --- Rust: dicom-rs 0.10 (jpeg-decoder crate) ---
    v = values([RUST_BENCH, path, str(iterations)])
    if v["dicom-rs"] != "unsupported":
        results["dicom-rs 0.10 (Rust, jpeg-decoder)"] = (float(v["dicom-rs"]), int(v["dicom-rs-maxdiff"]))

    # --- Rust: dcmcodec ---
    for mode, extra in (("stored", []), ("rgb", ["--rgb"])) if colour else (("stored", []),):
        raw = BUILD / f"{path.stem}.dcmcodec.{mode}.raw"
        subprocess.run([DCMCODEC, "decode", path, "-o", raw, *extra], check=True, capture_output=True)
        d = max_diff(raw.read_bytes(), ref[mode], bits)
        suffix = " → RGB" if mode == "rgb" else ""
        t = float(values([DCMCODEC, "bench", path, "--iterations", str(iterations), *extra])["median_ms"])
        results[f"dcmcodec (Rust), 1 thread{suffix}"] = (t, d)
        if n > 1:
            t = float(values([DCMCODEC, "bench", path, "--iterations", str(iterations), "--threads", "8",
                              *extra])["median_ms"])
            results[f"dcmcodec (Rust), 8 threads{suffix}"] = (t, d)

    print(f"\n## {path.name}: {n} frame(s), {ds.Columns}x{ds.Rows}, {ds.SamplesPerPixel} sample(s), "
          f"{ds.file_meta.TransferSyntaxUID.name}, {decoded_mb:.1f} MB decoded\n")
    base = results["libjpeg-turbo 3.2 (C, NEON)"][0]
    print("| Decoder | Median time | Throughput | vs libjpeg-turbo | Output vs libjpeg-turbo |")
    print("|---|---|---|---|---|")
    for name, (ms, d) in sorted(results.items(), key=lambda kv: kv[1][0]):
        shown = fmt_ms(ms) if d <= 1 else f"({fmt_ms(ms)})"
        print(f"| {name} | {shown} | {decoded_mb / ms * 1e3:,.0f} MB/s | {base / ms:.2f}x | {verdict(d)} |")
    ours = results["dcmcodec (Rust), 1 thread"][0]
    others = {k: v[0] for k, v in results.items()
              if not k.startswith("dcmcodec") and v[1] <= 1 and not k.endswith("RGB")}
    best = min(others, key=others.get)
    SUMMARY.append((path.name, ours, best, others[best], base))


if __name__ == "__main__":
    print(f"load average at start: {os.getloadavg()[0]:.1f}")
    for p in sys.argv[1:]:
        bench(Path(p), iterations=ITERATIONS)
    print(f"\nload average at end: {os.getloadavg()[0]:.1f}")
    print("\n## Summary: dcmcodec (1 thread, stored components) vs the fastest other decoder "
          "that passes\n")
    print("| File | dcmcodec | Fastest other | Its time | dcmcodec faster by | vs libjpeg-turbo |")
    print("|---|---|---|---|---|---|")
    for name, ours, best, t, turbo in SUMMARY:
        print(f"| {name} | {fmt_ms(ours)} | {best} | {fmt_ms(t)} | {t / ours:.2f}x | {turbo / ours:.2f}x |")
