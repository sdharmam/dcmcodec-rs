#!/bin/sh
# Builds testdata/jpegll: JPEG Lossless files from three independent
# encoders (DCMTK, GDCM, and the public samples), covering all 7 predictors,
# point transform, colour, odd sizes, multi-frame, and frames split across
# fragments with and without a Basic Offset Table. Then records the expected
# decode, agreed by two independent decoders (GDCM and libjpeg).
#   PYTHON=/path/to/venv/python sh scripts/make_jpegll_testdata.sh
set -e
PY=${PYTHON:-python3}
out=testdata/jpegll
src() { "$PY" -I -c "from pydicom.data import get_testdata_file as g; print(g('$1', download=True))"; }
mkdir -p "$out"

for sv in 1 2 3 4 5 6 7; do
  dcmcjpeg +el +sv $sv "$(src CT_small.dcm)" "$out/dcmtk_ct_sv$sv.dcm"
done
dcmcjpeg +e1 "$(src MR_small.dcm)" "$out/dcmtk_mr_sv1.dcm"
dcmcjpeg +el +sv 4 +pt 2 "$(src MR_small.dcm)" "$out/dcmtk_mr_sv4_pt2.dcm"
dcmcjpeg +e1 "$(src emri_small.dcm)" "$out/dcmtk_emri_10frames.dcm"
dcmcjpeg +e1 +fs 1 +ot "$(src emri_small.dcm)" "$out/dcmtk_emri_fragments_bot.dcm"
dcmcjpeg +e1 +fs 1 -ot "$(src emri_small.dcm)" "$out/dcmtk_emri_fragments_nobot.dcm"
dcmcjpeg +e1 "$(src SC_rgb.dcm)" "$out/dcmtk_rgb_sv1.dcm"
dcmcjpeg +el +sv 7 "$(src SC_rgb_small_odd.dcm)" "$out/dcmtk_rgb_odd_sv7.dcm"

for name in JPEG-LL JPGLosslessP14SV1_1s_1f_8b SC_rgb_jpeg_gdcm; do
  cp "$(src $name.dcm)" "$out/public_$name.dcm"
done

"$PY" -I - "$out" "$(src CT_small.dcm)" <<'PYEOF'
import hashlib, sys
from pathlib import Path
import gdcm, pydicom

out, ct = Path(sys.argv[1]), sys.argv[2]

# A third encoder: GDCM's own JPEG Lossless writer.
reader = gdcm.ImageReader(); reader.SetFileName(ct); assert reader.Read()
change = gdcm.ImageChangeTransferSyntax()
change.SetTransferSyntax(gdcm.TransferSyntax(gdcm.TransferSyntax.JPEGLosslessProcess14_1))
change.SetInput(reader.GetImage()); assert change.Change()
writer = gdcm.ImageWriter(); writer.SetFileName(str(out / "gdcm_ct_sv1.dcm"))
writer.SetFile(reader.GetFile()); writer.SetImage(change.GetOutput()); assert writer.Write()

from pydicom.data import get_testdata_file

def digest(a):
    return hashlib.sha256(a.astype(a.dtype.newbyteorder("<"), copy=False).tobytes()).hexdigest()

# Files where pylibjpeg-libjpeg is known to be wrong: the truth is computed
# from the uncompressed source instead (point transform 2 drops 2 low bits),
# and GDCM must match it.
FROM_SOURCE = {"dcmtk_mr_sv4_pt2.dcm": ("MR_small.dcm", 2)}

lines = []
for f in sorted(out.glob("*.dcm")):
    ds = pydicom.dcmread(f)
    decoded = {p: digest(pydicom.pixels.pixel_array(ds, decoding_plugin=p, as_rgb=False))
               for p in ("gdcm", "pylibjpeg")}
    if f.name in FROM_SOURCE:
        name, pt = FROM_SOURCE[f.name]
        source = pydicom.dcmread(get_testdata_file(name)).pixel_array
        truth = digest((source >> pt) << pt)
        assert decoded["gdcm"] == truth, f"{f.name}: GDCM does not match the source"
        if decoded["pylibjpeg"] != truth:
            print(f"note: pylibjpeg-libjpeg decodes {f.name} incorrectly")
    else:
        assert decoded["gdcm"] == decoded["pylibjpeg"], f"{f.name}: GDCM and libjpeg disagree"
        truth = decoded["gdcm"]
    lines.append(f"{truth}  {f.name}")
    print(f"{f.name}: {ds.Rows}x{ds.Columns}x{ds.get('NumberOfFrames', 1)}, "
          f"{ds.SamplesPerPixel} sample(s), {ds.BitsStored}/{ds.BitsAllocated} bits, "
          f"{len(ds.PixelData)} bytes")
(out / "expected.sha256").write_text("\n".join(lines) + "\n")
PYEOF
