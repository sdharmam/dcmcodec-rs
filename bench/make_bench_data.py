"""Create realistic-size RLE Lossless files for benchmarking.

The bundled test files are tiny (8-240 KB), so timings would be dominated by
overheads. This builds two clinical-size studies from real pydicom samples:

- ct_512x512x100.dcm : 100-slice 16-bit CT-like series (512x512), upsampled
  from CT_small.dcm with smooth interpolation plus scanner-like noise, so the
  low byte is noisy like real CT (RLE compresses it poorly, as in practice).
- rgb_1024x1024x10.dcm : 10-frame 8-bit RGB secondary capture.

Frames are compressed with pylibjpeg-rle (an independent encoder), not with
dcmcodec, so the decoder under test never sees its own output.

    python -I bench/make_bench_data.py bench/data
"""
import sys
from pathlib import Path

import numpy as np
import pydicom
from pydicom.data import get_testdata_file
from pydicom.uid import RLELossless


def upsample(img, size):
    """Separable linear interpolation to size x size."""
    h, w = img.shape
    ys, xs = np.linspace(0, h - 1, size), np.linspace(0, w - 1, size)
    rows = np.array([np.interp(xs, np.arange(w), r) for r in img.astype(float)])
    return np.array([np.interp(ys, np.arange(h), c) for c in rows.T]).T


def build(template, frames, out, **attrs):
    ds = pydicom.dcmread(get_testdata_file(template))
    for k, v in attrs.items():
        setattr(ds, k, v)
    ds.NumberOfFrames = len(frames)
    arr = np.stack(frames)
    ds.compress(RLELossless, arr, encoding_plugin="pylibjpeg")
    ds.save_as(out)
    raw = arr.nbytes
    print(f"{out.name}: {arr.shape} {arr.dtype}, {raw/1e6:.1f} MB decoded, "
          f"{out.stat().st_size/1e6:.1f} MB on disk")


out_dir = Path(sys.argv[1])
out_dir.mkdir(parents=True, exist_ok=True)
rng = np.random.default_rng(0)

# CT: 512x512, 100 slices, int16-range values stored as uint16-like signed data
ct = pydicom.dcmread(get_testdata_file("CT_small.dcm")).pixel_array
base = upsample(ct, 512)
slices = []
for z in range(100):
    drift = np.roll(base, shift=(z // 10, z % 7), axis=(0, 1))
    noisy = drift + rng.normal(0, 12, drift.shape)
    slices.append(np.clip(noisy, -2048, 4095).astype(ct.dtype))
build("CT_small.dcm", slices, out_dir / "ct_512x512x100.dcm", Rows=512, Columns=512)

# RGB: 1024x1024 photo-like gradient + texture, 10 frames
yy, xx = np.mgrid[0:1024, 0:1024]
frames = []
for f in range(10):
    r = (xx / 4 + f * 10) % 256
    g = (yy / 4) % 256
    b = ((xx + yy) / 8 + 40 * np.sin(xx / 50.0 + f)) % 256
    img = np.stack([r, g, b], axis=-1) + rng.normal(0, 2, (1024, 1024, 3))
    frames.append(np.clip(img, 0, 255).astype(np.uint8))
build("SC_rgb.dcm", frames, out_dir / "rgb_1024x1024x10.dcm", Rows=1024, Columns=1024,
      PlanarConfiguration=0)
