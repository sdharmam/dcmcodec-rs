#!/bin/sh
# JPEG Lossless (SV1, transfer syntax ...4.70) benchmark files, encoded by
# DCMTK: real WG-04 clinical images plus the synthetic 100-slice CT.
#   PYTHON=/path/to/venv/python sh bench/make_jpegll_data.sh
set -e
PY=${PYTHON:-python3}
out=bench/data/jpegll; mkdir -p "$out"
for name in MR2_UNCR RG1_UNCR RG3_UNCR US1_UNCR eCT_Supplemental; do
  src=$("$PY" -I -c "from pydicom.data import get_testdata_file as g; print(g('$name.dcm', download=True))")
  dcmcjpeg +e1 "$src" "$out/$name.jpegll.dcm"
done
# The synthetic CT series, decompressed from its RLE version first.
dcmdrle bench/data/ct_512x512x100.dcm bench/build/ct_uncompressed.dcm
dcmcjpeg +e1 bench/build/ct_uncompressed.dcm "$out/ct_512x512x100.jpegll.dcm"
ls -l "$out"
