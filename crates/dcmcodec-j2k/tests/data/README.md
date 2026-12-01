# JPEG 2000 / HTJ2K robustness fixtures

Small raw codestreams used by `../robustness.rs` (loaded with
`include_bytes!`). Lossless fixtures are checked against the SHA-256 of the
source image; lossy ones only for lenient/strict agreement. Their purpose
is to give the hostile-input tests valid starting points, not to test
decoding accuracy.

| File | Size | Source | Command |
|---|---|---|---|
| `gray_53.j2k` | 612 | `gray.pgm` | `opj_compress -i gray.pgm -o gray_53.j2k -n 4` (lossless 5/3) |
| `gray_97.j2k` | 168 | `gray.pgm` | `opj_compress -i gray.pgm -o gray_97.j2k -n 4 -I -r 10` (9/7, 10:1) |
| `gray_m63.j2k` | 738 | `gray.pgm` | `opj_compress -i gray.pgm -o gray_m63.j2k -n 4 -M 63` (all code-block style flags) |
| `gray64_sop_eph_layers_tiles.j2k` | 2744 | `gray64.pgm` | `opj_compress -i gray64.pgm -o gray64_sop_eph_layers_tiles.j2k -SOP -EPH -r 4,1 -t 32,32` (2 layers, 4 tiles, SOP/EPH, lossless last layer) |
| `rgb_rct.j2k` | 1575 | `rgb.ppm` | `opj_compress -i rgb.ppm -o rgb_rct.j2k -n 4` (lossless, RCT) |
| `rgb_ict.j2k` | 302 | `rgb.ppm` | `opj_compress -i rgb.ppm -o rgb_ict.j2k -n 4 -I -r 8` (9/7, ICT) |
| `s12_signed.j2k` | 862 | `s12.raw` | `opj_compress -i s12.raw -o s12_signed.j2k -n 4 -F 32,24,1,12,s` (signed 12-bit, lossless) |
| `ht_rev.j2c` | 875 | `gray12.pgm` | `ojph_compress -i gray12.pgm -o ht_rev.j2c -reversible true -num_decomps 4` (HTJ2K lossless, 12-bit, RPCL) |
| `ht_lossy.j2c` | 334 | `gray.pgm` | `ojph_compress -i gray.pgm -o ht_lossy.j2c -qstep 0.02 -num_decomps 4` (HTJ2K 9/7) |
| `ht_rgb_rev.j2c` | 1710 | `rgb.ppm` | `ojph_compress -i rgb.ppm -o ht_rgb_rev.j2c -reversible true -num_decomps 4` (HTJ2K lossless, RCT) |

Tools: OpenJPEG `opj_compress` 2.5.4 and OpenJPH `ojph_compress` 0.33.0
(Homebrew). `-n 4` / `-num_decomps 4` keep the decomposition within the
32 x 24 images (OpenJPEG's default of 6 resolutions refuses them).

## Source images

All 32 x 24 except `gray64.pgm` (64 x 48): smooth gradients plus noise.
They were made with this script (Python 3) and are not kept:

```python
import random, struct
random.seed(1)
W,H=32,24
def clamp(v,lo,hi): return max(lo,min(hi,v))
g=bytes(clamp(int(x*4+y*3+random.randint(-6,6)),0,255) for y in range(H) for x in range(W))
open('gray.pgm','wb').write(b'P5\n%d %d\n255\n'%(W,H)+g)
rgb=bytearray()
for y in range(H):
    for x in range(W):
        rgb+=bytes([clamp(x*7+random.randint(-5,5),0,255),clamp(y*9+random.randint(-5,5),0,255),clamp(128+x*2-y*3+random.randint(-5,5),0,255)])
open('rgb.ppm','wb').write(b'P6\n%d %d\n255\n'%(W,H)+bytes(rgb))
W2,H2=64,48
g2=bytes(clamp(int(x*3+y*2+random.randint(-8,8)),0,255) for y in range(H2) for x in range(W2))
open('gray64.pgm','wb').write(b'P5\n%d %d\n255\n'%(W2,H2)+g2)
# signed 12-bit, big-endian raw
raw=bytearray()
for y in range(H):
    for x in range(W):
        v=clamp((x-16)*100+(y-12)*60+random.randint(-30,30),-2048,2047)
        raw+=struct.pack('>h',v)
open('s12.raw','wb').write(bytes(raw))
# 12-bit values in a 16-bit PGM
g3=bytearray()
for y in range(H):
    for x in range(W):
        g3+=struct.pack('>H',clamp(x*90+y*50+random.randint(-20,20),0,4095))
open('gray12.pgm','wb').write(b'P5\n%d %d\n4095\n'%(W,H)+bytes(g3))
```
