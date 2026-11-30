#!/bin/sh
# Convert real clinical sample images (DICOM WG-04 / pydicom-data, public)
# to RLE Lossless with DCMTK's encoder, the most widely deployed one.
#   PYTHON=/path/to/venv/python sh bench/make_real_data.sh bench/data/real
set -e
out=${1:-bench/data/real}; mkdir -p "$out"
for name in MR2_UNCR RG1_UNCR RG3_UNCR US1_UNCR eCT_Supplemental; do
  src=$("${PYTHON:-python3}" -I -c "from pydicom.data import get_testdata_file as g; print(g('$name.dcm', download=True))")
  dcmcrle "$src" "$out/$name.rle.dcm"
done
ls -l "$out"
# Already RLE in the wild (encoder unknown): copy as-is.
cp "$("${PYTHON:-python3}" -I -c "from pydicom.data import get_testdata_file as g; print(g('emri_small_RLE.dcm', download=True))")" "$out/"
