#!/bin/sh
# Builds testdata/jpeg: JPEG baseline/extended (DCT, Huffman) files from
# several encoders, and the decode each of them must produce.
#
# - DCMTK 3.6.9 (dcmcjpeg): baseline (+eb) and extended (+ee), qualities
#   10-100, 4:2:2 and 4:4:4, YCbCr and RGB, 8- and 12-bit, odd sizes,
#   multi-frame, frames split across fragments with and without a Basic
#   Offset Table, standard and optimised Huffman tables.
# - libjpeg-turbo 3 (cjpeg), wrapped as DICOM: the sampling factors DCMTK
#   cannot write (4:2:0, 4:4:0, 4:1:1, 4x2, 3x1, 1x4, 2x4, grayscale 2x2),
#   restart intervals in rows and in blocks, frames split into several
#   scans, 16-bit quantisation tables, 12-bit colour, Adobe RGB.
# - pydicom's public baseline/extended samples (DCMTK, GDCM and unknown
#   encoders).
# - streams/: a few raw JPEG streams for the crate's own tests.
#
# The expected output is libjpeg-turbo's (bench/build/turbo_dct_bench:
# accurate integer IDCT, fancy upsampling), in two forms: the stored
# components (no colour conversion, `expected.sha256`) and RGB
# (`expected_rgb.sha256`). DCMTK, GDCM and libjpeg 9 (pylibjpeg-libjpeg)
# are compared with it and every difference is printed at the end; see
# testdata/jpeg/README.md.
#
#   PYTHON=/path/to/venv/python sh scripts/make_jpeg_testdata.sh
# Needs: dcmtk, jpeg-turbo (brew), bench/build/turbo_dct_bench (see
# bench/README.md), and pydicom numpy pylibjpeg pylibjpeg-libjpeg
# python-gdcm in $PYTHON's environment.
set -e
PY=${PYTHON:-python3}
TURBO=${TURBO_BENCH:-bench/build/turbo_dct_bench}
CJPEG=${CJPEG:-/opt/homebrew/opt/jpeg-turbo/bin/cjpeg}
out=testdata/jpeg
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
src() { "$PY" -I -c "from pydicom.data import get_testdata_file as g; print(g('$1', download=True))"; }
rm -rf "$out"
mkdir -p "$out/streams"

ct=$(src CT_small.dcm); mr=$(src MR_small.dcm); emri=$(src emri_small.dcm)
rgb=$(src SC_rgb.dcm); odd=$(src SC_rgb_small_odd.dcm); us=$(src color3d_jpeg_baseline.dcm)

# Derived sources: odd-size grayscale (8 and 12 bit) and an odd-size crop
# of a real ultrasound frame, uncompressed DICOM plus PGM/PPM for cjpeg.
"$PY" -I - "$tmp" "$ct" "$us" <<'PYEOF'
import sys
import numpy as np
import pydicom
from pydicom.uid import ExplicitVRLittleEndian
tmp, ct, us = sys.argv[1:]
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

g12 = (pixels & 0x0FFF)[:37, :101]
save("gray12_odd", g12, 12, 16)
save("gray8_odd", (pixels >> 4 & 0xFF)[:37, :101], 8, 8)

def pnm(name, a, maxval):
    h, w = a.shape[:2]
    kind = "P6" if a.ndim == 3 else "P5"
    dt = ">u2" if maxval > 255 else "u1"
    with open(f"{tmp}/{name}", "wb") as f:
        f.write(f"{kind}\n{w} {h}\n{maxval}\n".encode())
        f.write(a.astype(dt).tobytes())

pnm("ct12.pgm", pixels & 0x0FFF, 4095)
pnm("ct8.pgm", pixels >> 4 & 0xFF, 255)
# A 131x77 crop of the first ultrasound frame, converted to RGB.
ds = pydicom.dcmread(us)
from pydicom.pixels import convert_color_space
frame = ds.pixel_array[0]
if ds.PhotometricInterpretation.startswith("YBR"):
    frame = convert_color_space(frame, "YBR_FULL", "RGB")
crop = frame[200:277, 250:381]
pnm("us.ppm", crop, 255)
pnm("us12.ppm", crop.astype(np.int32) * 16 + 7, 4095)
PYEOF

# --- DCMTK ---
dcmcjpeg +eb "$ct" "$out/dcmtk_ct_eb_q90.dcm"
dcmcjpeg +eb +q 10 "$ct" "$out/dcmtk_ct_eb_q10.dcm"
dcmcjpeg +eb +q 100 -ho "$ct" "$out/dcmtk_ct_eb_q100_stdhuff.dcm"
dcmcjpeg +ee "$ct" "$out/dcmtk_ct_ee12_q90.dcm"
dcmcjpeg +ee +q 50 "$mr" "$out/dcmtk_mr_ee12_q50.dcm"
dcmcjpeg +ee +q 100 "$mr" "$out/dcmtk_mr_ee12_q100.dcm"
dcmcjpeg +ee +be +q 75 "$mr" "$out/dcmtk_mr_ee8_q75.dcm"
dcmcjpeg +ee "$tmp/gray12_odd.dcm" "$out/dcmtk_gray12_odd_ee.dcm"
dcmcjpeg +eb "$tmp/gray8_odd.dcm" "$out/dcmtk_gray8_odd_eb.dcm"
dcmcjpeg +eb "$emri" "$out/dcmtk_emri_eb_10frames.dcm"
dcmcjpeg +ee +fs 1 +ot "$emri" "$out/dcmtk_emri_ee_fragments_bot.dcm"
dcmcjpeg +ee +fs 1 -ot "$emri" "$out/dcmtk_emri_ee_fragments_nobot.dcm"
dcmcjpeg +eb +s2 "$rgb" "$out/dcmtk_rgb_eb_422_q90.dcm"
dcmcjpeg +eb +s4 +q 75 "$rgb" "$out/dcmtk_rgb_eb_444_q75.dcm"
dcmcjpeg +eb +cr +q 95 "$rgb" "$out/dcmtk_rgb_eb_rgb_q95.dcm"
dcmcjpeg +ee +s2 +q 30 "$rgb" "$out/dcmtk_rgb_ee8_422_q30.dcm"
dcmcjpeg +ee +bt +s2 "$rgb" "$out/dcmtk_rgb_ee12_422.dcm"
dcmcjpeg +eb +s2 "$odd" "$out/dcmtk_rgb_odd3x3_eb_422.dcm"
dcmcjpeg +eb +s4 "$odd" "$out/dcmtk_rgb_odd3x3_eb_444.dcm"

# --- libjpeg-turbo cjpeg: raw streams, wrapped as DICOM below ---
cj() { name=$1; shift; "$CJPEG" -outfile "$tmp/$name.jpg" "$@"; }
cj us_420_q90 -quality 90 -sample 2x2,1x1,1x1 "$tmp/us.ppm"
cj us_440_q85 -quality 85 -sample 1x2,1x1,1x1 "$tmp/us.ppm"
cj us_411_q80 -quality 80 -sample 4x1,1x1,1x1 "$tmp/us.ppm"
cj us_4x2_q75 -quality 75 -sample 4x2,1x1,1x1 "$tmp/us.ppm"
cj us_3x1_q90 -quality 90 -sample 3x1,1x1,1x1 "$tmp/us.ppm"
cj us_1x4_q90 -quality 90 -sample 1x4,1x1,1x1 "$tmp/us.ppm"
cj us_2x4_q60 -quality 60 -sample 2x4,1x1,1x1 "$tmp/us.ppm"
cj us_mixed_q90 -quality 90 -sample 2x2,1x1,2x2 "$tmp/us.ppm"
cj us_420_restart_rows -quality 90 -sample 2x2,1x1,1x1 -restart 1 "$tmp/us.ppm"
cj us_422_restart_blocks -quality 90 -sample 2x1,1x1,1x1 -restart 3B "$tmp/us.ppm"
printf '0;\n1;\n2;\n' > "$tmp/three.scans"
cj us_420_3scans -quality 90 -sample 2x2,1x1,1x1 -scans "$tmp/three.scans" "$tmp/us.ppm"
printf '0;\n1,2;\n' > "$tmp/two.scans"
cj us_422_2scans_restart -quality 90 -sample 2x1,1x1,1x1 -restart 2B -scans "$tmp/two.scans" "$tmp/us.ppm"
cj us_444_q1_16bit_dqt -quality 1 -sample 1x1,1x1,1x1 "$tmp/us.ppm"
cj us_rgb_adobe_q90 -quality 90 -rgb "$tmp/us.ppm"
cj us12_420_q90 -precision 12 -quality 90 -sample 2x2,1x1,1x1 "$tmp/us12.ppm"
cj us12_444_q100 -precision 12 -quality 100 -sample 1x1,1x1,1x1 -restart 5B "$tmp/us12.ppm"
cj ct8_gray_2x2_q85 -quality 85 -grayscale -sample 2x2 "$tmp/ct8.pgm"
cj ct12_gray_q75 -precision 12 -quality 75 -grayscale "$tmp/ct12.pgm"
cj ct12_gray_q5_restart -precision 12 -quality 5 -grayscale -restart 1 "$tmp/ct12.pgm"
for s in us_420_q90 us_mixed_q90 us_420_3scans us_422_2scans_restart us12_420_q90 ct12_gray_q75; do
  cp "$tmp/$s.jpg" "$out/streams/$s.jpg"
done

for name in SC_rgb_jpeg_dcmtk "SC_rgb_dcmtk_+eb+cr" "SC_rgb_dcmtk_+eb+cy+n1" "SC_rgb_dcmtk_+eb+cy+np" \
            "SC_rgb_dcmtk_+eb+cy+s2" "SC_rgb_dcmtk_+eb+cy+s4" JPEG-lossy JPGExtended \
            SC_jpeg_no_color_transform SC_jpeg_no_color_transform_2; do
  cp "$(src "$name.dcm")" "$out/public_$name.dcm"
done

"$PY" -I - "$out" "$tmp" "$TURBO" "$rgb" "$us" <<'PYEOF'
import hashlib, subprocess, sys
from pathlib import Path
import numpy as np
import gdcm, libjpeg, pydicom
from pydicom.encaps import encapsulate, generate_frames
from pydicom.uid import JPEGBaseline8Bit, JPEGExtended12Bit, SecondaryCaptureImageStorage, generate_uid

out, tmp, turbo, rgb_src, us_src = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5]

# The first 3 frames only of the 120-frame ultrasound sample (size budget);
# pixel data untouched.
us = pydicom.dcmread(us_src)
frames = [bytes(f) for f in generate_frames(us.PixelData, number_of_frames=int(us.NumberOfFrames))]
us.PixelData = encapsulate(frames[:3])
us.NumberOfFrames = 3
us.save_as(out / "public_color3d_jpeg_baseline_3frames.dcm", enforce_file_format=True)

# Files without a preamble (dicom-rs needs one): re-save, pixel data untouched.
for f in out.glob("public_*.dcm"):
    ds = pydicom.dcmread(f, force=True)
    if f.read_bytes()[128:132] != b"DICM":
        ds.file_meta.MediaStorageSOPClassUID = ds.get("SOPClassUID", SecondaryCaptureImageStorage)
        ds.file_meta.MediaStorageSOPInstanceUID = ds.get(
            "SOPInstanceUID", generate_uid(entropy_srcs=[f.name]))
        ds.save_as(f, enforce_file_format=True)

def jpeg_info(data):
    """(precision, rows, cols, components, sampling, has 16-bit DQT)."""
    i, dqt16 = 2, False
    while i < len(data):
        while data[i] == 0xFF and data[i + 1] == 0xFF:
            i += 1
        m, n = data[i + 1], int.from_bytes(data[i + 2:i + 4], "big")
        seg = data[i + 4:i + 2 + n]
        if m == 0xDB:
            j = 0
            while j < len(seg):
                dqt16 |= seg[j] >> 4 == 1
                j += 1 + (128 if seg[j] >> 4 else 64)
        if m in (0xC0, 0xC1):
            nc = seg[5]
            samp = [seg[6 + 3 * k + 1] for k in range(nc)]
            return seg[0], int.from_bytes(seg[1:3], "big"), int.from_bytes(seg[3:5], "big"), nc, samp, dqt16
        i += 2 + n
    raise ValueError("no SOF")

# Wrap the cjpeg streams as DICOM, from the SC_rgb template.
for jpg in sorted(tmp.glob("*.jpg")):
    data = jpg.read_bytes()
    prec, rows, cols, nc, samp, dqt16 = jpeg_info(data)
    ds = pydicom.dcmread(rgb_src)
    ds.Rows, ds.Columns, ds.SamplesPerPixel = rows, cols, nc
    ds.BitsAllocated = 8 if prec == 8 else 16
    ds.BitsStored, ds.HighBit, ds.PixelRepresentation = prec, prec - 1, 0
    if nc == 1:
        ds.PhotometricInterpretation = "MONOCHROME2"
        del ds.PlanarConfiguration
    elif "rgb" in jpg.stem:
        ds.PhotometricInterpretation = "RGB"
    else:
        ds.PhotometricInterpretation = "YBR_FULL" if len(set(samp)) == 1 else "YBR_FULL_422"
    if nc == 3:
        ds.PlanarConfiguration = 0
    ds.SOPInstanceUID = generate_uid(entropy_srcs=[jpg.name])
    ds.file_meta.MediaStorageSOPInstanceUID = ds.SOPInstanceUID
    ds.LossyImageCompression = "01"
    ds.PixelData = encapsulate([data])
    ds["PixelData"].VR = "OB"
    ds["PixelData"].is_undefined_length = True
    ds.file_meta.TransferSyntaxUID = JPEGBaseline8Bit if prec == 8 and not dqt16 else JPEGExtended12Bit
    ds.save_as(out / f"turbo_{jpg.stem}.dcm", enforce_file_format=True)

def sha(b):
    return hashlib.sha256(bytes(b)).hexdigest()

def frames_of(ds):
    n = int(ds.get("NumberOfFrames", 1))
    return [bytes(f) for f in generate_frames(ds.PixelData, number_of_frames=n)]

def turbo_decode(fr, mode):
    files = []
    for i, f in enumerate(fr):
        p = tmp / f"frame{i}.jpg"
        p.write_bytes(f)
        files.append(str(p))
    subprocess.run([turbo, mode, "0", str(tmp / "turbo.raw"), *files], check=True, capture_output=True)
    return (tmp / "turbo.raw").read_bytes()

def pixel_bytes(path):
    ds = pydicom.dcmread(path)
    n = int(ds.get("NumberOfFrames", 1))
    size = ds.Rows * ds.Columns * ds.SamplesPerPixel * ds.BitsAllocated // 8
    # Odd-length pixel data is padded to an even length: drop the pad byte.
    data = ds.PixelData[: size * n]
    if ds.SamplesPerPixel == 3 and ds.get("PlanarConfiguration", 0) == 1:
        # DCMTK writes some colour files planar: back to interleaved.
        dt = np.uint8 if ds.BitsAllocated == 8 else "<u2"
        a = np.frombuffer(data, dt).reshape(n, 3, ds.Rows, ds.Columns)
        data = a.transpose(0, 2, 3, 1).tobytes()
    return data

def dcmtk(f, opt):
    d = tmp / "dcmtk.dcm"
    subprocess.run(["dcmdjpeg", opt, str(f), str(d)], check=True, capture_output=True)
    return pixel_bytes(d)

def gdcm_decode(f):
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
    return pixel_bytes(tmp / "gdcm.dcm")

def libjpeg_decode(fr, transform):
    parts = []
    for x in fr:
        a = np.asarray(libjpeg.decode(x, colour_transform=transform))
        parts.append(a.astype(a.dtype.newbyteorder("<"), copy=False).tobytes())
    return b"".join(parts)

def compare(ref, got, bits):
    """'=' if identical, else the largest absolute difference."""
    if isinstance(got, Exception):
        return f"error: {type(got).__name__}: {got}"[:70]
    if got == ref:
        return "="
    dt = np.uint8 if bits == 8 else "<u2"
    a, b = np.frombuffer(ref, dt).astype(int), np.frombuffer(got, dt).astype(int)
    if a.size != b.size:
        return f"size {b.size} vs {a.size}"
    d = np.abs(a - b)
    return f"max {d.max()}, {np.count_nonzero(d) / d.size:.1%} of samples"

def attempt(fn):
    try:
        return fn()
    except Exception as e:  # recorded, not fatal
        return e

stored_lines, rgb_lines, table = [], [], []
for f in sorted(out.glob("*.dcm")):
    ds = pydicom.dcmread(f)
    fr = frames_of(ds)
    bits = ds.BitsAllocated
    ref = turbo_decode(fr, "stored")
    ref_rgb = turbo_decode(fr, "rgb")
    stored_lines.append(f"{sha(ref)}  {f.name}")
    rgb_lines.append(f"{sha(ref_rgb)}  {f.name}")
    # GDCM never converts YCbCr: compare with the stored components.
    g = attempt(lambda: gdcm_decode(f))
    row = {
        "DCMTK +cn": compare(ref, attempt(lambda: dcmtk(f, "+cn")), bits),
        "DCMTK +cg (RGB)": compare(ref_rgb, attempt(lambda: dcmtk(f, "+cg")), bits),
        "GDCM": compare(ref, g, bits),
        "libjpeg 9": compare(ref, attempt(lambda: libjpeg_decode(fr, 0)), bits),
        "libjpeg 9 (RGB)": compare(ref_rgb, attempt(lambda: libjpeg_decode(fr, 1)), bits),
    }
    h = jpeg_info(fr[0])
    table.append((f.name, f"{ds.Columns}x{ds.Rows}x{len(fr)}", h[0], h[4], ds.PhotometricInterpretation, row))
    print(f"{f.name}: {ds.Columns}x{ds.Rows}x{len(fr)}, {ds.SamplesPerPixel} sample(s), "
          f"{h[0]}-bit, sampling {['%dx%d' % (s >> 4, s & 15) for s in h[4]]}, "
          f"{ds.PhotometricInterpretation}, {f.stat().st_size} bytes")
(out / "expected.sha256").write_text("\n".join(stored_lines) + "\n")
(out / "expected_rgb.sha256").write_text("\n".join(rgb_lines) + "\n")

print("\nComparison with libjpeg-turbo ('=' is bit-identical):\n")
cols = list(table[0][5])
print("| File | Size | Bits | Photometric | " + " | ".join(cols) + " |")
print("|---|---|---|---|" + "---|" * len(cols))
for name, size, prec, samp, pi, row in table:
    print(f"| `{name}` | {size} | {prec} | {pi} | " + " | ".join(row[c] for c in cols) + " |")
PYEOF
du -sh "$out"
