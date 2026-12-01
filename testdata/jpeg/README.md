# JPEG baseline/extended test data

Built by `scripts/make_jpeg_testdata.sh` (about 580 KB in total).
`expected.sha256` holds the SHA-256 of the decoded frames as stored
(YCbCr stays YCbCr, chroma upsampled), `expected_rgb.sha256` the same with
YCbCr converted to RGB. Both are little-endian, interleaved, all frames
back to back, as `dcmcodec decode` (and `dcmcodec decode --rgb`) writes
them.

## Files

| Prefix | Encoder | What it covers |
|---|---|---|
| `dcmtk_*` | DCMTK 3.6.9 `dcmcjpeg` | Baseline (`+eb`) and extended (`+ee`); qualities 10, 30, 50, 75, 90, 95 and 100; standard (`-ho`) and optimised Huffman tables; 8- and 12-bit grayscale and colour; YCbCr 4:2:2 and 4:4:4 and RGB-coded colour (`+cr`); odd sizes (101×37 grayscale, 3×3 colour); a 10-frame MR; frames split into 1 KB fragments with and without a Basic Offset Table |
| `turbo_*` | libjpeg-turbo 3.2 `cjpeg`, wrapped as DICOM by the script | What DCMTK cannot write: sampling 4:2:0, 4:4:0 (1×2), 4:1:1 (4×1), 4×2, 3×1, 1×4, 2×4, mixed (Y 2×2, Cb 1×1, Cr 2×2) and a 2×2 grayscale component; restart intervals in MCU rows and in blocks; one scan per component and a two-scan frame with restarts; 16-bit quantisation tables (quality 1); 12-bit colour 4:2:0 and 4:4:4; RGB with an Adobe APP14 marker. All on a 131×77 crop of a real ultrasound frame, so every edge case of partial MCUs is hit |
| `public_*` | pydicom's test files | DCMTK and other encoders' baseline and extended files, including 4:2:0 marked `YBR_FULL`, RGB-coded files with no colour transform, the 12-bit `JPGExtended.dcm` and `JPEG-lossy.dcm`, and 3 frames of the 640×480 4:2:2 ultrasound `color3d_jpeg_baseline.dcm` (cut from 120 frames to save space) |
| `streams/*.jpg` | libjpeg-turbo `cjpeg` | Raw streams for the crate's own tests (`crates/dcmcodec-jpeg/tests/robustness.rs`) |

## Pass criterion

Lossy JPEG decoders legitimately differ by rounding: T.81 only bounds the
IDCT's error, and upsampling is not specified at all. So the criterion is a
specific reference, not "the" right answer: **dcmcodec must be
bit-identical to libjpeg-turbo 3.2 with its default settings** (accurate
integer IDCT `JDCT_ISLOW`, fancy upsampling), driven through the libjpeg
API by `bench/turbo_dct_bench.c`, in both colour modes. It is, on all 49
files, in lenient and strict mode. That decoder was chosen because it is
the most widely deployed, and because DCMTK and GDCM (both built on IJG
libjpeg 6b) agree with it bit for bit on all but one sampling layout (see
below).

The benchmark (`bench/compare_jpeg.py`) uses a looser rule for other
decoders: a decoder's time counts if every sample is within 1 of
libjpeg-turbo's.

## How the other decoders compare

`=` means bit-identical to libjpeg-turbo; otherwise the largest absolute
difference and the share of samples that differ. DCMTK was run as
`dcmdjpeg +cn` (never convert colour) and `dcmdjpeg +cg` (convert to RGB
if the library thinks the stream is YCbCr); GDCM never converts colour;
libjpeg 9 is Thomas Richter's (pylibjpeg-libjpeg 2.5), with
`colour_transform` 0 and 1.

| File | Size | Bits | Photometric | DCMTK `+cn` | DCMTK `+cg` (RGB) | GDCM | libjpeg 9 | libjpeg 9 (RGB) |
|---|---|---|---|---|---|---|---|---|
| `dcmtk_ct_eb_q10.dcm` | 128x128x1 | 8 | MONOCHROME2 | = | = | = | max 1, 0.7% | max 1, 0.7% |
| `dcmtk_ct_eb_q100_stdhuff.dcm` | 128x128x1 | 8 | MONOCHROME2 | = | = | = | max 1, 2.1% | max 1, 2.1% |
| `dcmtk_ct_eb_q90.dcm` | 128x128x1 | 8 | MONOCHROME2 | = | = | = | max 1, 3.0% | max 1, 3.0% |
| `dcmtk_ct_ee12_q90.dcm` | 128x128x1 | 12 | MONOCHROME2 | = | = | = | max 1, 5.9% | max 1, 5.9% |
| `dcmtk_emri_eb_10frames.dcm` | 64x64x10 | 8 | MONOCHROME2 | = | = | = | max 1, 3.3% | max 1, 3.3% |
| `dcmtk_emri_ee_fragments_bot.dcm` | 64x64x10 | 12 | MONOCHROME2 | = | = | = | max 1, 5.1% | max 1, 5.1% |
| `dcmtk_emri_ee_fragments_nobot.dcm` | 64x64x10 | 12 | MONOCHROME2 | = | = | = | max 1, 5.1% | max 1, 5.1% |
| `dcmtk_gray12_odd_ee.dcm` | 101x37x1 | 12 | MONOCHROME2 | = | = | = | max 1, 6.3% | max 1, 6.3% |
| `dcmtk_gray8_odd_eb.dcm` | 101x37x1 | 8 | MONOCHROME2 | = | = | = | max 1, 3.1% | max 1, 3.1% |
| `dcmtk_mr_ee12_q100.dcm` | 64x64x1 | 12 | MONOCHROME2 | = | = | = | max 1, 6.1% | max 1, 6.1% |
| `dcmtk_mr_ee12_q50.dcm` | 64x64x1 | 12 | MONOCHROME2 | = | = | = | max 1, 8.6% | max 1, 8.6% |
| `dcmtk_mr_ee8_q75.dcm` | 64x64x1 | 8 | MONOCHROME2 | = | = | = | max 1, 3.0% | max 1, 3.0% |
| `dcmtk_rgb_eb_422_q90.dcm` | 100x100x1 | 8 | YBR_FULL_422 | = | = | = | = | max 1, 8.3% |
| `dcmtk_rgb_eb_444_q75.dcm` | 100x100x1 | 8 | YBR_FULL | = | = | = | max 1, 2.0% | max 2, 13.3% |
| `dcmtk_rgb_eb_rgb_q95.dcm` | 100x100x1 | 8 | RGB | = | = | = | max 1, 2.0% | max 1, 2.0% |
| `dcmtk_rgb_ee12_422.dcm` | 100x100x1 | 12 | YBR_FULL_422 | = | = | = | max 1, 6.3% | max 2, 14.3% |
| `dcmtk_rgb_ee8_422_q30.dcm` | 100x100x1 | 8 | YBR_FULL_422 | = | = | = | max 1, 0.3% | max 4, 15.7% |
| `dcmtk_rgb_odd3x3_eb_422.dcm` | 3x3x1 | 8 | YBR_FULL_422 | = | = | = | = | max 1, 11.1% |
| `dcmtk_rgb_odd3x3_eb_444.dcm` | 3x3x1 | 8 | YBR_FULL | = | = | = | = | max 1, 11.1% |
| `public_JPEG-lossy.dcm` | 256x1024x1 | 12 | MONOCHROME2 | = | = | = | fails (error -1038) | fails |
| `public_JPGExtended.dcm` | 256x1024x1 | 12 | MONOCHROME2 | = | = | = | max 1, 1.4% | max 1, 1.4% |
| `public_SC_jpeg_no_color_transform.dcm` | 256x256x1 | 8 | RGB | = | = | = | max 1, 0.1% | max 1, 1.7% |
| `public_SC_jpeg_no_color_transform_2.dcm` | 256x256x1 | 8 | RGB | = | = | = | max 1, 0.2% | max 1, 0.2% |
| `public_SC_rgb_dcmtk_+eb+cr.dcm` | 100x100x1 | 8 | RGB | = | = | = | max 1, 0.3% | max 1, 0.3% |
| `public_SC_rgb_dcmtk_+eb+cy+n1.dcm` | 100x100x1 | 8 | YBR_FULL | = | = | = | max 1, 8.7% | max 2, 19.8% |
| `public_SC_rgb_dcmtk_+eb+cy+np.dcm` | 100x100x1 | 8 | YBR_FULL_422 | = | = | = | max 1, 8.7% | max 2, 19.8% |
| `public_SC_rgb_dcmtk_+eb+cy+s2.dcm` | 100x100x1 | 8 | YBR_FULL_422 | = | = | = | = | max 1, 8.3% |
| `public_SC_rgb_dcmtk_+eb+cy+s4.dcm` | 100x100x1 | 8 | YBR_FULL | = | = | = | = | max 1, 8.3% |
| `public_SC_rgb_jpeg_dcmtk.dcm` | 100x100x1 | 8 | YBR_FULL | = | = | = | = | max 1, 8.3% |
| `public_color3d_jpeg_baseline_3frames.dcm` | 640x480x3 | 8 | YBR_FULL_422 | = | = | = | max 3, 1.1% | max 5, 14.3% |
| `turbo_ct12_gray_q5_restart.dcm` | 128x128x1 | 12 | MONOCHROME2 | = | = | = | max 1, 4.4% | max 1, 4.4% |
| `turbo_ct12_gray_q75.dcm` | 128x128x1 | 12 | MONOCHROME2 | = | = | = | max 1, 5.7% | max 1, 5.7% |
| `turbo_ct8_gray_2x2_q85.dcm` | 128x128x1 | 8 | MONOCHROME2 | = | = | = | max 1, 3.2% | max 1, 3.2% |
| `turbo_us12_420_q90.dcm` | 131x77x1 | 12 | YBR_FULL_422 | = | = | = | max 21, 12.0% | max 32, 41.0% |
| `turbo_us12_444_q100.dcm` | 131x77x1 | 12 | YBR_FULL | = | = | = | max 1, 2.7% | max 2, 28.0% |
| `turbo_us_1x4_q90.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 20, 11.8% | max 30, 20.5% |
| `turbo_us_2x4_q60.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 24, 12.0% | max 34, 30.8% |
| `turbo_us_3x1_q90.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 9, 6.7% | max 14, 15.4% |
| `turbo_us_411_q80.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 18, 10.7% | max 31, 23.1% |
| `turbo_us_420_3scans.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 1, 3.6% | max 2, 12.3% |
| `turbo_us_420_q90.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 1, 3.6% | max 2, 12.3% |
| `turbo_us_420_restart_rows.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 1, 3.6% | max 2, 12.3% |
| `turbo_us_422_2scans_restart.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 2, 3.3% | max 3, 11.2% |
| `turbo_us_422_restart_blocks.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 2, 3.3% | max 3, 11.2% |
| `turbo_us_440_q85.dcm` | 131x77x1 | 8 | YBR_FULL_422 | max 13, 8.3% | max 20, 10.8% | max 13, 8.3% | max 1, 3.7% | max 2, 15.8% |
| `turbo_us_444_q1_16bit_dqt.dcm` | 131x77x1 | 8 | YBR_FULL | = | = | = | = | = |
| `turbo_us_4x2_q75.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 17, 12.9% | max 28, 19.7% |
| `turbo_us_mixed_q90.dcm` | 131x77x1 | 8 | YBR_FULL_422 | = | = | = | max 1, 1.8% | max 2, 11.6% |
| `turbo_us_rgb_adobe_q90.dcm` | 131x77x1 | 8 | RGB | = | = | = | max 1, 0.9% | max 1, 0.9% |

## Why they disagree

- **DCMTK and GDCM on 4:4:0 (`turbo_us_440_q85.dcm`).** Both are built on
  IJG libjpeg 6b, which has no "fancy" filter for vertical-only (1×2)
  upsampling and replicates rows instead. libjpeg-turbo added a triangle
  filter for that case (`h1v2_fancy_upsample`). Checked: DCMTK's output is
  bit-identical to libjpeg-turbo's `djpeg -nosmooth`, which uses the same
  replication. Everywhere else, DCMTK and GDCM match libjpeg-turbo exactly
  (same IDCT, same upsampling, same colour conversion), so the choice of
  reference only matters for this layout. 4:4:0 is rare in DICOM.
- **libjpeg 9 (Richter's) everywhere, by 1.** It has its own IDCT, not
  libjpeg's `jpeg_idct_islow`, so most files differ by 1 in a few percent of
  samples. Both are within what T.81 allows.
- **libjpeg 9 on other subsampling layouts.** For factor ratios other than
  2 (3×1, 4×1, 4×2, 1×4, 2×4) libjpeg-turbo, DCMTK and GDCM replicate
  samples (libjpeg's `int_upsample`); libjpeg 9 reconstructs them
  differently, so it differs by up to 24. On 12-bit 4:2:0 it differs by up
  to 21 out of 4095 (about 1.3 on an 8-bit scale). Its RGB output differs
  by a little more than its stored output on every colour file: its colour
  conversion does not round exactly like libjpeg's. We did not dig further
  into libjpeg 9's filters; T.81 leaves upsampling to the decoder.
- **libjpeg 9 fails on `public_JPEG-lossy.dcm`.** The stream's scan header
  says `Se = 0` instead of 63 (a sequential DCT scan must cover all 64
  coefficients). libjpeg-turbo, DCMTK, GDCM and dcmcodec (in lenient mode)
  ignore the field; dcmcodec's strict mode rejects the file, and the
  reference test checks that.
- **DCMTK writes some colour images planar.** `dcmdjpeg` decoded the
  3-frame ultrasound with Planar Configuration 1; the script re-interleaves
  before comparing. The samples are identical.

GDCM also prints `Unsupported JPEG data precision 12` for 12-bit files: it
tries its 8-bit codec first, then decodes the frame correctly with its
12-bit one.
