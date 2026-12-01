# Test data

The `.dcm` files are RLE Lossless samples copied from pydicom's test suite
(`pydicom/data/test_files`, MIT licence). `MR_small_RLE.dcm` is derived from
the public NEMA WG-04 sample set.

Each `.raw` file is the same image decoded by **pydicom's own RLE decoder**,
used as an independent oracle. Regenerate with:

    python3 -I scripts/make_reference.py testdata

JPEG-LS samples, their sources, and how their expected output was agreed
by independent decoders, are described in `jpegls/README.md`.

JPEG baseline/extended samples, the pass criterion (bit-identical to
libjpeg-turbo) and how other decoders compare, are described in
`jpeg/README.md`.
