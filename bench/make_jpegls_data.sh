#!/bin/sh
# JPEG-LS benchmark files, encoded by DCMTK (dcmcjpls): the real WG-04
# clinical images plus the synthetic 100-slice CT, lossless (...4.80), and
# two of them near-lossless with NEAR = 2 (...4.81).
#   PYTHON=/path/to/venv/python sh bench/make_jpegls_data.sh
# The synthetic CT comes from make_bench_data.py (bench/data/ct_512x512x100.dcm). DCMTK
# refuses near-lossless on signed data, so the CT is lossless only.
set -e
PY=${PYTHON:-python3}
out=bench/data/jpegls; mkdir -p "$out" bench/build
for name in MR2_UNCR RG1_UNCR RG3_UNCR US1_UNCR eCT_Supplemental; do
  src=$("$PY" -I -c "from pydicom.data import get_testdata_file as g; print(g('$name.dcm', download=True))")
  dcmcjpls +el "$src" "$out/$name.jls.dcm"
done
for name in MR2_UNCR RG3_UNCR; do
  src=$("$PY" -I -c "from pydicom.data import get_testdata_file as g; print(g('$name.dcm', download=True))")
  dcmcjpls +en +md 2 "$src" "$out/$name.near2.jls.dcm"
done
# The synthetic CT series, decompressed from its RLE version first.
dcmdrle bench/data/ct_512x512x100.dcm bench/build/ct_uncompressed.dcm
dcmcjpls +el bench/build/ct_uncompressed.dcm "$out/ct_512x512x100.jls.dcm"
ls -l "$out"
