"""Regenerate testdata/*.raw: pydicom's decoded pixels, as an independent oracle.

Each .raw file holds every frame back to back, little-endian, interleaved
(Planar Configuration 0) -- the same layout `dcmcodec decode` writes.

    python3 -I scripts/make_reference.py testdata
"""
import sys
from pathlib import Path

import pydicom

out_dir = Path(sys.argv[1])
for dcm in sorted(out_dir.glob("*.dcm")):
    ds = pydicom.dcmread(dcm)
    arr = ds.pixel_array  # decoded by pydicom's own RLE handler
    data = arr.astype(arr.dtype.newbyteorder("<"), copy=False).tobytes()
    dcm.with_suffix(".raw").write_bytes(data)
    print(f"{dcm.name}: {arr.shape} {arr.dtype} -> {len(data)} bytes")
