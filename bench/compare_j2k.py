"""Time JPEG 2000 / HTJ2K decoding: dcmcodec vs OpenJPEG, OpenJPH, GDCM,
pylibjpeg-openjpeg and dicom-rs.

Same rules as compare_jpegls.py: the data is already in memory, only the
decode is timed, the median of N runs after a warm-up is reported, and every
decoder's output is checked against OpenJPEG's before its time counts:
bit-identical for reversible (5/3) codestreams, at most 1 off for
irreversible (9/7) ones (the number of differing samples is printed).

    # once: the native harnesses and the Rust binaries
    clang -O2 bench/openjpeg_bench.c -o bench/build/openjpeg_bench \
      -I/opt/homebrew/include/openjpeg-2.5 -L/opt/homebrew/lib -lopenjp2
    clang++ -std=c++17 -O2 -DNDEBUG bench/openjph_bench.cpp -o bench/build/openjph_bench \
      -I/opt/homebrew/include -L/opt/homebrew/lib -lopenjph
    cargo build --release -p dcmcodec-cli -p dcmcodec-bench

    python -I bench/compare_j2k.py            # default file set (below)
    python -I bench/compare_j2k.py a.dcm ...  # any JPEG 2000 / HTJ2K files

The default set is the WG-04 JPEG 2000 images from pydicom's test data
(~/.pydicom/data, fetched with get_testdata_file(name, download=True)),
HTJ2K versions of the same pixels made with OpenJPH's ojph_compress
(lossless and lossy, written to $J2K_BENCH_DIR, default /tmp/j2k-bench, on
first use), and pydicom's two HTJ2K RGB files.

Environment: ITERATIONS (default 20), J2K_BENCH_DIR, MAX_LOAD (default 5:
timings only start while the 1-minute load average is below it, waiting up
to 20 minutes in total), QSTEP (ojph_compress step size for the lossy HTJ2K
files, default 0.005).

GDCM always decodes JPEG 2000 with all cores (it calls
opj_codec_set_threads itself, and neither OPJ_NUM_THREADS nor a user codec
changes that from Python), so its column is wall time on all threads; its
CPU time is printed alongside.
"""
import os
import statistics
import subprocess
import sys
import time
from pathlib import Path

import gdcm
import numpy as np
import openjpeg
import pydicom
from pydicom.encaps import encapsulate, generate_frames
from pydicom.uid import UID

ROOT = Path(__file__).resolve().parent.parent
BUILD = ROOT / "bench/build"
DCMCODEC = ROOT / "target/release/dcmcodec"
RUST_BENCH = ROOT / "target/release/dcmcodec-bench"
OPENJPEG = BUILD / "openjpeg_bench"
OPENJPH = BUILD / "openjph_bench"
WORK = Path(os.environ.get("J2K_BENCH_DIR", "/tmp/j2k-bench"))
TESTDATA = Path.home() / ".pydicom/data"
ITERATIONS = int(os.environ.get("ITERATIONS", "20"))
MAX_LOAD = float(os.environ.get("MAX_LOAD", "5"))
QSTEP = os.environ.get("QSTEP", "0.005")
LOAD_BUDGET_S = 20 * 60

HT_UIDS = {"1.2.840.10008.1.2.4.201", "1.2.840.10008.1.2.4.202", "1.2.840.10008.1.2.4.203"}
WG04 = ["RG1_J2KR", "RG1_J2KI", "RG3_J2KR", "RG3_J2KI", "MR2_J2KR", "MR2_J2KI",
        "US1_J2KR", "US1_J2KI"]
HT_SOURCES = ["RG1_J2KR", "RG3_J2KR", "MR2_J2KR", "US1_J2KR"]
PYDICOM_HT = ["HTJ2KLossless_08_RGB", "HTJ2K_08_RGB"]

COLUMNS = ["dcmcodec", "OpenJPEG 1T", "OpenJPEG MT", "OpenJPH", "pylibjpeg-openjpeg",
           "dicom-rs", "GDCM MT"]
_waited = 0.0


def wait_for_quiet():
    """Blocks until the 1-minute load average is below MAX_LOAD (20 min budget)."""
    global _waited
    while os.getloadavg()[0] >= MAX_LOAD and _waited < LOAD_BUDGET_S:
        print(f"  (load average {os.getloadavg()[0]:.1f} >= {MAX_LOAD}; waiting)", file=sys.stderr)
        time.sleep(30)
        _waited += 30
    if os.getloadavg()[0] >= MAX_LOAD:
        print(f"  WARNING: load average still {os.getloadavg()[0]:.1f}; timing anyway", file=sys.stderr)
    return os.getloadavg()[0]


def median_ms(fn, iterations, setup=None):
    """Median wall and CPU ms of fn(state) where state = setup() (not timed)."""
    fn(setup() if setup else None)
    wall, cpu = [], []
    for _ in range(iterations):
        state = setup() if setup else None
        t, c = time.perf_counter(), time.process_time()
        fn(state)
        cpu.append((time.process_time() - c) * 1e3)
        wall.append((time.perf_counter() - t) * 1e3)
    return statistics.median(wall), statistics.median(cpu)


def run_kv(cmd):
    out = subprocess.run([str(c) for c in cmd], check=True, capture_output=True, text=True).stdout
    return dict(tok.split("=", 1) for tok in out.split() if "=" in tok)


# --- test data --------------------------------------------------------------

def frames_of(ds):
    """One codestream per frame, starting at SOC (pydicom's HTJ2K_08_RGB.dcm
    has 4 zero bytes before it, which only the native harnesses mind)."""
    n = int(getattr(ds, "NumberOfFrames", 1) or 1)
    if n == 1:
        frames = [b"".join(pydicom.encaps.generate_fragments(ds.PixelData))]
    else:
        frames = list(generate_frames(ds.PixelData, number_of_frames=n))
    return [f[max(f.find(b"\xff\x4f\xff\x51"), 0):] for f in frames]


def make_ht(src_name, lossless):
    """HTJ2K version of a WG-04 image (same pixels), wrapped as DICOM."""
    suffix = "HTR" if lossless else "HTI"
    out = WORK / f"{src_name.split('_')[0]}_{suffix}.dcm"
    if out.exists():
        return out
    ds = pydicom.dcmread(TESTDATA / f"{src_name}.dcm")
    pixels = openjpeg.decode(frames_of(ds)[0])
    rgb = ds.SamplesPerPixel == 3
    img = WORK / f"{out.stem}.{'ppm' if rgb else 'pgm'}"
    with open(img, "wb") as f:
        if rgb:
            f.write(f"P6\n{ds.Columns} {ds.Rows}\n255\n".encode())
            f.write(pixels.astype(np.uint8).tobytes())
        else:
            assert ds.PixelRepresentation == 0, "PGM input is unsigned only"
            maxval = (1 << ds.BitsStored) - 1
            f.write(f"P5\n{ds.Columns} {ds.Rows}\n{maxval}\n".encode())
            f.write(pixels.astype(">u2" if maxval > 255 else np.uint8).tobytes())
    j2c = WORK / f"{out.stem}.j2c"
    cmd = ["ojph_compress", "-i", img, "-o", j2c]
    cmd += ["-reversible", "true"] if lossless else ["-qstep", QSTEP]
    subprocess.run([str(c) for c in cmd], check=True, capture_output=True)
    if lossless:  # round trip must be exact
        back = openjpeg.decode(j2c.read_bytes())
        assert np.array_equal(back.reshape(pixels.shape), pixels), out
    ds.PixelData = encapsulate([j2c.read_bytes()])
    ds["PixelData"].VR = "OB"
    ds.file_meta.TransferSyntaxUID = UID("1.2.840.10008.1.2.4.201" if lossless else
                                         "1.2.840.10008.1.2.4.203")
    if rgb:
        ds.PhotometricInterpretation = "YBR_RCT" if lossless else "YBR_ICT"
        ds.PlanarConfiguration = 0
    if not lossless:
        ds.LossyImageCompression = "01"
        ds.LossyImageCompressionMethod = "ISO_15444_15"
    ds.save_as(out, enforce_file_format=True)
    img.unlink()
    return out


def default_files():
    WORK.mkdir(parents=True, exist_ok=True)
    files = [TESTDATA / f"{n}.dcm" for n in WG04]
    for n in HT_SOURCES:
        files += [make_ht(n, True), make_ht(n, False)]
    files += [TESTDATA / f"{n}.dcm" for n in PYDICOM_HT]
    return files


# --- verification -----------------------------------------------------------

def reversible(codestream):
    """True if the COD marker selects the 5/3 reversible wavelet."""
    i = 2  # after SOC; walk the main-header marker segments
    while i + 4 <= len(codestream):
        marker = codestream[i:i + 2]
        if marker == b"\xff\x52":
            return codestream[i + 13] == 1
        if marker == b"\xff\x90":  # SOT: no COD in the main header
            break
        i += 2 + int.from_bytes(codestream[i + 2:i + 4], "big")
    raise ValueError("no COD marker in the main header")


def values(raw, ds, bytes_per_sample):
    signed = ds.PixelRepresentation == 1
    dt = {1: "i1" if signed else "u1", 2: "<i2" if signed else "<u2"}[bytes_per_sample]
    return np.frombuffer(raw, dt).astype(np.int64)


def verify(ref, got, exact):
    """'' if got matches ref, else a short failure note; also detail text."""
    if got is None:
        return "no output", ""
    if got.size != ref.size:
        return f"size {got.size} != {ref.size}", ""
    diff = np.abs(got - ref)
    n, mx = int(np.count_nonzero(diff)), int(diff.max(initial=0))
    detail = f"{n} differing samples, max |diff| {mx}"
    if exact:
        return ("" if n == 0 else f"FAIL ({detail})"), detail
    return ("" if mx <= 1 else f"FAIL ({detail})"), detail


# --- decoders ---------------------------------------------------------------

def gdcm_setup(path):
    def setup():
        r = gdcm.ImageReader()
        r.SetFileName(str(path))
        assert r.Read()
        c = gdcm.ImageChangeTransferSyntax()
        c.SetTransferSyntax(gdcm.TransferSyntax(gdcm.TransferSyntax.ExplicitVRLittleEndian))
        c.SetInput(r.GetImage())
        return r, c
    return setup


def gdcm_output(path):
    """GDCM's decoded pixels (outside the timing). GetBuffer() hands the bytes
    over as a surrogate-escaped str, as in pydicom's GDCM handler."""
    _, c = gdcm_setup(path)()
    if not c.Change():
        return None
    return c.GetOutput().GetBuffer().encode("utf-8", "surrogateescape")


def fmt(ms):
    return f"{ms:,.1f}" if ms >= 10 else f"{ms:.2f}"


def bench(path, iterations):
    ds = pydicom.dcmread(path)
    uid = str(ds.file_meta.TransferSyntaxUID)
    ht = uid in HT_UIDS
    frames = frames_of(ds)
    exact = all(reversible(f) for f in frames)
    alloc = ds.BitsAllocated // 8
    tmp = WORK / "out"
    tmp.mkdir(parents=True, exist_ok=True)
    stem = path.stem
    cells, notes = {}, []
    load = wait_for_quiet()

    # --- reference: OpenJPEG (C), one thread, raw codestreams in memory ---
    cs = []
    for i, f in enumerate(frames):
        p = tmp / f"{stem}.f{i}.j2k"
        p.write_bytes(f)
        cs.append(p)
    t1 = tmt = 0.0
    raw = b""
    for p in cs:
        r = run_kv([OPENJPEG, p, iterations, tmp / f"{stem}.openjpeg.raw"])
        t1 += float(r["median_ms"])
        tmt += float(r.get("median_ms_threads", "nan"))
        raw += (tmp / f"{stem}.openjpeg.raw").read_bytes()
    samples = ds.Rows * ds.Columns * ds.SamplesPerPixel * len(frames)
    ref = values(raw, ds, len(raw) // samples)
    cells["OpenJPEG 1T"] = fmt(t1)
    cells["OpenJPEG MT"] = fmt(tmt)

    def record(name, ms, got, extra=""):
        status, detail = verify(ref, got, exact)
        if not exact and detail:
            notes.append(f"{name}: {detail}")
        cells[name] = (f"**{status}**" if status else fmt(ms)) + extra

    # --- C++: OpenJPH (HTJ2K only) ---
    if ht:
        try:
            t = 0.0
            raw = b""
            for p in cs:
                t += float(run_kv([OPENJPH, p, iterations, tmp / f"{stem}.openjph.raw"])["median_ms"])
                raw += (tmp / f"{stem}.openjph.raw").read_bytes()
            record("OpenJPH", t, values(raw, ds, len(raw) // samples))
        except subprocess.CalledProcessError as e:
            cells["OpenJPH"] = f"**error** ({e.stderr.strip()[:60]})"
    else:
        cells["OpenJPH"] = "n/a"

    # --- C: OpenJPEG 2.5 via pylibjpeg-openjpeg (in-process) ---
    try:
        got = np.concatenate([openjpeg.decode(f).reshape(-1) for f in frames]).astype(np.int64)
        t, _ = median_ms(lambda _: [openjpeg.decode(f) for f in frames], iterations)
        record("pylibjpeg-openjpeg", t, got)
    except Exception as e:  # noqa: BLE001
        cells["pylibjpeg-openjpeg"] = f"**error** ({e})"

    # --- C++: GDCM (bundled OpenJPEG, all threads) ---
    try:
        out = gdcm_output(path)
        if out is None:
            cells["GDCM MT"] = "**error**"
        else:
            t, cpu = median_ms(lambda s: s[1].Change(), iterations, gdcm_setup(path))
            record("GDCM MT", t, values(out[: samples * alloc], ds, alloc), f" (CPU {fmt(cpu)})")
    except Exception as e:  # noqa: BLE001
        cells["GDCM MT"] = f"**error** ({e})"

    # --- Rust: dicom-rs (openjpeg-sys), in-process from Rust ---
    if RUST_BENCH.exists():
        try:
            dr = tmp / f"{stem}.dicomrs.raw"
            v = run_kv([RUST_BENCH, path, iterations, dr]).get("dicom-rs", "unsupported")
            if v == "unsupported":
                cells["dicom-rs"] = "**unsupported**"
            else:
                record("dicom-rs", float(v), values(dr.read_bytes(), ds, alloc))
        except subprocess.CalledProcessError as e:
            cells["dicom-rs"] = f"**error** ({e.stderr.strip().splitlines()[-1][:60]})"
    else:
        cells["dicom-rs"] = "not built"

    # --- Rust: dcmcodec ---
    try:
        raw = tmp / f"{stem}.dcmcodec.raw"
        subprocess.run([str(DCMCODEC), "decode", str(path), "-o", str(raw)], check=True,
                       capture_output=True, text=True)
        got = values(raw.read_bytes(), ds, alloc)
        t = float(run_kv([DCMCODEC, "bench", path, "--iterations", iterations])["median_ms"])
        record("dcmcodec", t, got)
    except subprocess.CalledProcessError as e:
        cells["dcmcodec"] = f"**error** ({e.stderr.strip()[:60]})"

    kind = ("HTJ2K" if ht else "J2K") + (" lossless" if exact else " lossy")
    label = (f"{stem} ({ds.Columns}x{ds.Rows}x{ds.SamplesPerPixel}, {ds.BitsStored}-bit, "
             f"{kind})")
    print(f"{label}: load {load:.1f}" + "".join(f"\n    {n}" for n in notes), file=sys.stderr)
    return label, cells


if __name__ == "__main__":
    files = [Path(p) for p in sys.argv[1:]] or default_files()
    start = os.getloadavg()
    rows = [bench(p, ITERATIONS) for p in files]
    end = os.getloadavg()
    print(f"\nMedian decode time in ms, {ITERATIONS} iterations after a warm-up. "
          f"1T = one thread, MT = all cores. Load average (1/5/15 min) at start "
          f"{start[0]:.1f}/{start[1]:.1f}/{start[2]:.1f}, at end "
          f"{end[0]:.1f}/{end[1]:.1f}/{end[2]:.1f}.\n")
    print("| Image | " + " | ".join(COLUMNS) + " |")
    print("|---" * (len(COLUMNS) + 1) + "|")
    for label, cells in rows:
        print(f"| {label} | " + " | ".join(cells.get(c, "") for c in COLUMNS) + " |")
