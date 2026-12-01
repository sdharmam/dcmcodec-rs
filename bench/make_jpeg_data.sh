#!/bin/sh
# JPEG baseline/extended benchmark files, encoded by DCMTK (dcmcjpeg) from
# the real WG-04 clinical images and the synthetic 100-slice CT:
# - 12-bit extended (...4.51) for the MR, CRs and CT (DCMTK scales images
#   with more than 12 bits stored to 12 bits);
# - 8-bit baseline (...4.50) for the MR and the Fuji CR;
# - the RGB ultrasound as baseline YCbCr 4:2:2 (DCMTK's default) and 4:4:4.
#   PYTHON=/path/to/venv/python sh bench/make_jpeg_data.sh
# The synthetic CT comes from make_bench_data.py (bench/data/ct_512x512x100.dcm).
set -e
PY=${PYTHON:-python3}
out=bench/data/jpeg; mkdir -p "$out" bench/build
src() { "$PY" -I -c "from pydicom.data import get_testdata_file as g; print(g('$1.dcm', download=True))"; }
for name in MR2_UNCR RG1_UNCR RG3_UNCR; do
  dcmcjpeg +ee "$(src $name)" "$out/$name.ee12.dcm"
done
for name in MR2_UNCR RG3_UNCR; do
  dcmcjpeg +eb "$(src $name)" "$out/$name.eb8.dcm"
done
dcmcjpeg +eb +s2 "$(src US1_UNCR)" "$out/US1_UNCR.eb422.dcm"
dcmcjpeg +eb +s4 "$(src US1_UNCR)" "$out/US1_UNCR.eb444.dcm"
dcmdrle bench/data/ct_512x512x100.dcm bench/build/ct_uncompressed.dcm
dcmcjpeg +ee bench/build/ct_uncompressed.dcm "$out/ct_512x512x100.ee12.dcm"
ls -l "$out"
