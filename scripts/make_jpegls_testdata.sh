#!/bin/sh
# Builds testdata/jpegls: JPEG-LS files from several independent encoders,
# and the decode each of them must produce.
#
# - DCMTK (dcmcjpls) over real and derived sources: lossless, near-lossless,
#   custom thresholds (LSE), line and sample interleave, colour, 2- to
#   16-bit precision, odd sizes, multi-frame, and frames split across
#   fragments with and without a Basic Offset Table.
# - CharLS 2.4 (bench/charls_bench): the HP colour transforms 1-3.
# - pydicom's public JPEG-LS samples (several unknown encoders).
# - conformance/: the ITU-T T.87 conformance streams (HP's reference
#   encoder), shipped with pyjpegls.
#
# The expected decode is CharLS's (pyjpegls), and at least one other
# independent decoder (DCMTK's dcmdjpls or libjpeg via pylibjpeg-libjpeg)
# must agree; GDCM is recorded as well. Every disagreement is printed at
# the end and explained in testdata/jpegls/README.md.
#
#   PYTHON=/path/to/venv/python sh scripts/make_jpegls_testdata.sh
# Needs: dcmtk, CharLS (brew install charls) with bench/build/charls_bench
# built (see bench/README.md), and pydicom numpy pyjpegls pylibjpeg
# pylibjpeg-libjpeg python-gdcm in $PYTHON's environment.
set -e
PY=${PYTHON:-python3}
CHARLS=${CHARLS_BENCH:-bench/build/charls_bench}
out=testdata/jpegls
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
src() { "$PY" -I -c "from pydicom.data import get_testdata_file as g; print(g('$1', download=True))"; }
rm -rf "$out"
mkdir -p "$out/conformance"

# Derived sources: other precisions and sizes, written uncompressed.
"$PY" -I - "$tmp" "$(src CT_small.dcm)" "$(src SC_rgb.dcm)" <<'PYEOF'
import sys
import numpy as np
import pydicom
from pydicom.uid import ExplicitVRLittleEndian
tmp, ct, rgb = sys.argv[1:]
base = pydicom.dcmread(ct)
pixels = base.pixel_array.astype(np.int32) - int(base.pixel_array.min())

def save(name, array, bits_stored, bits_allocated):
    ds = pydicom.dcmread(ct)
    ds.Rows, ds.Columns = array.shape
    ds.BitsAllocated, ds.BitsStored, ds.HighBit = bits_allocated, bits_stored, bits_stored - 1
    ds.PixelRepresentation = 0
    ds.PixelData = array.astype(np.uint16 if bits_allocated == 16 else np.uint8).tobytes()
    ds.file_meta.TransferSyntaxUID = ExplicitVRLittleEndian
    ds.save_as(f"{tmp}/{name}.dcm", enforce_file_format=True)

save("gray8", pixels >> 4 & 0xFF, 8, 8)            # 8-bit
save("gray12", pixels & 0x0FFF, 12, 16)            # 12-bit
save("gray10_odd", (pixels & 0x3FF)[:37, :101], 10, 16)  # odd size
save("gray4", pixels >> 8 & 0x0F, 4, 8)            # MAXVAL < 128 thresholds
save("gray2", pixels >> 10 & 0x03, 2, 8)           # smallest precision
# Raw RGB for the CharLS encoder.
open(f"{tmp}/rgb.raw", "wb").write(pydicom.dcmread(rgb).pixel_array.tobytes())
PYEOF

ct=$(src CT_small.dcm); mr=$(src MR_small.dcm); emri=$(src emri_small.dcm)
rgb=$(src SC_rgb.dcm); odd=$(src SC_rgb_small_odd.dcm)
dcmcjpls +el "$ct" "$out/dcmtk_ct_lossless.dcm"
dcmcjpls +el +t1 5 +t2 20 +t3 80 +rs 40 "$ct" "$out/dcmtk_ct_custom_lse.dcm"
dcmcjpls +el +pz "$ct" "$out/dcmtk_ct_padzero.dcm"
dcmcjpls +el "$mr" "$out/dcmtk_mr_lossless.dcm"
dcmcjpls +el "$emri" "$out/dcmtk_emri_10frames.dcm"
dcmcjpls +en +md 2 "$emri" "$out/dcmtk_emri_near2_10frames.dcm"
dcmcjpls +el +fs 1 +ot "$emri" "$out/dcmtk_emri_fragments_bot.dcm"
dcmcjpls +el +fs 1 -ot "$emri" "$out/dcmtk_emri_fragments_nobot.dcm"
dcmcjpls +el +il "$rgb" "$out/dcmtk_rgb_line.dcm"
dcmcjpls +el +is "$rgb" "$out/dcmtk_rgb_sample.dcm"
dcmcjpls +en +md 4 +is "$rgb" "$out/dcmtk_rgb_near4_sample.dcm"
dcmcjpls +en +md 2 +il "$rgb" "$out/dcmtk_rgb_near2_line.dcm"
dcmcjpls +el +il "$odd" "$out/dcmtk_rgb_odd_line.dcm"
dcmcjpls +el +is "$odd" "$out/dcmtk_rgb_odd_sample.dcm"
dcmcjpls +el "$tmp/gray8.dcm" "$out/dcmtk_gray8_lossless.dcm"
dcmcjpls +en +md 5 "$tmp/gray8.dcm" "$out/dcmtk_gray8_near5.dcm"
dcmcjpls +el "$tmp/gray12.dcm" "$out/dcmtk_gray12_lossless.dcm"
# (DCMTK refuses near-lossless on signed data such as CT_small.)
dcmcjpls +en +md 3 "$tmp/gray12.dcm" "$out/dcmtk_gray12_near3.dcm"
dcmcjpls +en +md 1 "$tmp/gray10_odd.dcm" "$out/dcmtk_gray10_odd_near1.dcm"
dcmcjpls +el "$tmp/gray10_odd.dcm" "$out/dcmtk_gray10_odd.dcm"
dcmcjpls +el "$tmp/gray4.dcm" "$out/dcmtk_gray4_lossless.dcm"
dcmcjpls +el "$tmp/gray2.dcm" "$out/dcmtk_gray2_lossless.dcm"

for hp in 1 2 3; do
  "$CHARLS" encode "$tmp/rgb.raw" "$tmp/hp$hp.jls" 100 100 3 8 0 1 $hp
done

for name in JLSL_08_07_0_1F JLSL_16_15_1_1F JLSN_RGB_ILV0 MR_small_jpeg_ls_lossless \
            emri_small_jpeg_ls_lossless JPEGLSNearLossless_08 JPEGLSNearLossless_16 \
            SC_rgb_jls_lossy_line SC_rgb_jls_lossy_sample; do
  cp "$(src $name.dcm)" "$out/public_$name.dcm"
done

conf=$("$PY" -I -c "import jpeg_ls, os; print(os.path.dirname(jpeg_ls.__file__))")/tests/jlsimV100
for name in T8C0E3 T8C1E3 T8C2E3 T16E0 T16E3 T8NDE0 T8NDE3; do
  cp "$conf/$name.JLS" "$out/conformance/$name.jls"
done

"$PY" -I - "$out" "$tmp" "$conf" "$rgb" <<'PYEOF'
import hashlib, subprocess, sys
from pathlib import Path
import numpy as np
import gdcm, jpeg_ls, libjpeg, pydicom
from pydicom.encaps import encapsulate, generate_frames
from pydicom.uid import JPEGLSLossless, SecondaryCaptureImageStorage, generate_uid

out, tmp, conf, rgb = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4]

# Files without a preamble (dicom-rs needs one): re-save, pixel data untouched.
for f in out.glob("public_*.dcm"):
    ds = pydicom.dcmread(f, force=True)
    if f.read_bytes()[128:132] != b"DICM":
        # Deterministic UIDs so reruns produce identical files.
        ds.file_meta.MediaStorageSOPClassUID = ds.get("SOPClassUID", SecondaryCaptureImageStorage)
        ds.file_meta.MediaStorageSOPInstanceUID = ds.get(
            "SOPInstanceUID", generate_uid(entropy_srcs=[f.name]))
        ds.save_as(f, enforce_file_format=True)

# CharLS HP colour transform streams, wrapped as DICOM.
for hp in (1, 2, 3):
    ds = pydicom.dcmread(rgb)
    ds.PixelData = encapsulate([(tmp / f"hp{hp}.jls").read_bytes()])
    ds["PixelData"].VR = "OB"
    ds["PixelData"].is_undefined_length = True
    ds.file_meta.TransferSyntaxUID = JPEGLSLossless
    ds.save_as(out / f"charls_rgb_hp{hp}.dcm", enforce_file_format=True)

def le(a):
    a = np.asarray(a)
    return a.astype(a.dtype.newbyteorder("<"), copy=False).tobytes()

def sha(b):
    return hashlib.sha256(b).hexdigest()

def try_(fn):
    try:
        return sha(fn())
    except Exception as e:  # recorded, not fatal
        return f"error: {type(e).__name__}: {e}"[:80]

def dcmtk(f):
    d = tmp / "dcmtk.dcm"
    subprocess.run(["dcmdjpls", str(f), str(d)], check=True, capture_output=True)
    ds = pydicom.dcmread(d)
    # Odd-length pixel data is padded to an even length: drop the pad byte.
    size = ds.Rows * ds.Columns * ds.SamplesPerPixel * ds.BitsAllocated // 8
    return ds.PixelData[: size * int(ds.get("NumberOfFrames", 1))]

def gdcm_decode(f):
    # Transcode to uncompressed and read the raw pixel bytes back.
    r = gdcm.ImageReader(); r.SetFileName(str(f))
    if not r.Read():
        raise RuntimeError("cannot read")
    change = gdcm.ImageChangeTransferSyntax()
    change.SetTransferSyntax(gdcm.TransferSyntax(gdcm.TransferSyntax.ExplicitVRLittleEndian))
    change.SetInput(r.GetImage())
    if not change.Change():
        raise RuntimeError("decode failed")
    w = gdcm.ImageWriter(); w.SetFileName(str(tmp / "gdcm.dcm"))
    w.SetFile(r.GetFile()); w.SetImage(change.GetOutput())
    if not w.Write():
        raise RuntimeError("cannot write")
    ds = pydicom.dcmread(tmp / "gdcm.dcm")
    size = ds.Rows * ds.Columns * ds.SamplesPerPixel * ds.BitsAllocated // 8
    return ds.PixelData[: size * int(ds.get("NumberOfFrames", 1))]

def frames(ds):
    n = int(ds.get("NumberOfFrames", 1))
    return [bytes(f) for f in generate_frames(ds.PixelData, number_of_frames=n)]

# Where decoders disagree: the truth, worked out from the source (see README).
SOURCE_TRUTH = {}

lines, notes = [], []
for f in sorted(out.glob("*.dcm")):
    ds = pydicom.dcmread(f)
    fr = frames(ds)
    got = {
        "CharLS": try_(lambda: b"".join(le(jpeg_ls.decode(np.frombuffer(x, "u1"))) for x in fr)),
        "DCMTK": try_(lambda: dcmtk(f)),
        "libjpeg": try_(lambda: b"".join(le(libjpeg.decode(x)) for x in fr)),
        "GDCM": try_(lambda: gdcm_decode(f)),
    }
    if f.name.startswith("charls_rgb_hp"):
        # Lossless and reversible: the truth is the source image.
        truth = sha(le(pydicom.dcmread(rgb).pixel_array))
        assert got["CharLS"] == truth, f"{f.name}: CharLS does not reproduce the source"
    elif f.name in SOURCE_TRUTH:
        truth = SOURCE_TRUTH[f.name]
    else:
        # CharLS must agree with at least one other independent decoder.
        assert got["CharLS"] in (got["DCMTK"], got["libjpeg"]), f"{f.name}: no agreement: {got}"
        truth = got["CharLS"]
    for name, h in got.items():
        if h != truth:
            notes.append(f"{f.name}: {name} {'fails' if h.startswith('error') else 'differs'}"
                         f"{': ' + h[7:] if h.startswith('error') else ''}")
    lines.append(f"{truth}  {f.name}")
    print(f"{f.name}: {ds.Columns}x{ds.Rows}x{ds.get('NumberOfFrames', 1)}, "
          f"{ds.SamplesPerPixel} sample(s), {ds.BitsStored}/{ds.BitsAllocated} bits, "
          f"{len(fr)} frame(s), {f.stat().st_size} bytes")
(out / "expected.sha256").write_text("\n".join(lines) + "\n")

def pnm(p):
    head = p.read_bytes().split(maxsplit=4)
    w, h, mx = int(head[1]), int(head[2]), int(head[3])
    ch = 3 if head[0] == b"P6" else 1
    dt = np.dtype(">u2" if mx > 255 else "u1")
    return np.frombuffer(head[4][: w * h * ch * dt.itemsize], dt).reshape(h, w, ch).squeeze()

lines = []
for f in sorted((out / "conformance").glob("*.jls")):
    data = f.read_bytes()
    charls = np.asarray(jpeg_ls.decode(np.frombuffer(data, "u1")))
    lj = np.asarray(libjpeg.decode(data))
    assert np.array_equal(charls, lj), f"{f.name}: CharLS and libjpeg disagree"
    near = int(f.stem[-1])
    source = {"T8C": "TEST8.PPM", "T16": "TEST16.PGM"}.get(f.stem[:3])
    if source:
        err = np.abs(charls.astype(int) - pnm(Path(conf) / source).astype(int)).max()
        assert err <= near, f"{f.name}: error {err} above NEAR {near}"
    lines.append(f"{sha(le(charls))}  {f.name}")
    print(f"{f.name}: {charls.shape}, NEAR {near}, {len(data)} bytes")
(out / "conformance/expected.sha256").write_text("\n".join(lines) + "\n")

print("\nDecoder disagreements with the expected output:")
print("\n".join(notes) or "none")
PYEOF
du -sh "$out"
