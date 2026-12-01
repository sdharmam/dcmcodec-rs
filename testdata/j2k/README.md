# JPEG 2000 and HTJ2K test data

Built by `scripts/make_j2k_testdata.sh` (58 DICOM files, about 1.4 MB).
`expected.sha256` holds the SHA-256 of the decoded frames: little-endian,
interleaved, all frames back to back, as `dcmcodec decode` writes them.
Signed samples are sign-extended to the container (two's complement).

## Files

| Prefix | Encoder | What it covers |
|---|---|---|
| `opj_*` | OpenJPEG 2.5 `opj_compress` | Lossless 5/3 and lossy 9/7; 8-, 10-, 12- and 16-bit unsigned, 12- and 16-bit signed; RGB with and without RCT/ICT; 3×3 RGB and 101×37 odd sizes; tiles (48×40); quality layers (lossless and lossy); precincts with 16×16 code-blocks; all five progression orders (with tiles, precincts and layers); progression order change (POC); region of interest (max-shift RGN); all six code-block style flags at once (`-M 63`: bypass, reset, termination, vertically causal, predictable termination, segmentation symbols) in 5/3 and 9/7; SOP and EPH markers with one tile-part per resolution; 10-frame MR; frames split into 3 fragments with and without a Basic Offset Table |
| `gdcm_*` | GDCM 3.2.6 (python-gdcm), transcoding whole files | Lossless CT, MR, RGB and 10-frame MR; lossy (rate 10) CT and RGB |
| `ojph_*` | OpenJPH 0.33 `ojph_compress` | HTJ2K lossless 8-, 10-, 12-, 16-bit and signed 12-bit, RGB with RCT, lossy 9/7 grayscale and RGB (ICT), RPCL with precincts (transfer syntax .202), tiles, 16×32 code-blocks, odd sizes, 10-frame MR |
| `public_*` | pydicom's test files (other encoders, including Kakadu-style HTJ2K) | 16-bit signed CT, lossy RGB ultrasound, 64×64 MR, 10-frame MR, 1024×256 signed lossy, small lossy RGB, a codestream whose signedness disagrees with Pixel Representation (`J2K_pixelrep_mismatch`), lossy HTJ2K RGB |

Sources: CT_small, MR_small, emri_small, SC_rgb and SC_rgb_small_odd from
pydicom's test files; the other bit depths and sizes are derived from
CT_small by the script.

Left out to stay under 1.5 MB: the large pydicom samples (RG1/RG3/MR2
`J2KR`/`J2KI`, `HTJ2KLossless_08_RGB`), which are used by the benchmarks
instead and were all checked by hand (lossless bit-identical to OpenJPEG,
lossy within 1).

## How the expected output was decided

**Lossless files:** the expected output is OpenJPEG's decode (via
pylibjpeg-openjpeg). At least one more independent check must agree with
it: GDCM's decode, OpenJPH's (`ojph_expand`, HTJ2K files), or the source
image the script encoded. For every file the script made, OpenJPEG's
decode is also compared with the source. dcmcodec must match exactly.

**Lossy (9/7) files: the pass criterion is a maximum absolute difference
of 1 from OpenJPEG at every sample.** Decoders compute the 9/7 wavelet and
ICT in floating point, and differ in the order of operations (and, on
arm64, in whether the compiler fuses multiply-adds), so the last bit of a
rounded sample can differ. dcmcodec uses OpenJPEG's lifting constants,
step-size convention and round-half-to-even, so most lossy files decode
bit-identically to OpenJPEG; the expected hash is dcmcodec's own output,
recorded only after the script has checked the criterion against OpenJPEG
(and compared GDCM and OpenJPH too).

Samples that differ by 1 from dcmcodec (out of all samples in the file):

| File | OpenJPEG | GDCM | OpenJPH |
|---|---|---|---|
| `opj_gray12_97` | 6 / 16,384 | 6 | – |
| `opj_signed12_97` | 13 / 16,384 | 13 | – |
| `opj_layers_97` | 6 / 16,384 | 6 | – |
| `gdcm_ct_lossy` | 6 / 16,384 | 6 | – |
| `ojph_gray12_97` | 8 / 16,384 | – | 91 |
| `public_US1_J2KI` | 39 / 921,600 | 39 | – |
| `public_HTJ2K_08_RGB` | 20 / 921,600 | – | 676 |
| all other lossy files | 0 | 0 | 0 |

GDCM uses OpenJPEG internally, so it always agrees with OpenJPEG. OpenJPH
differs from both OpenJPEG and dcmcodec by 1 on more samples (it uses its
own float pipeline). No decoder differs from another by more than 1.

## Disagreements and findings

| File | Decoder | What happens | Who is right |
|---|---|---|---|
| `opj_emri_fragments_bot`, `opj_emri_fragments_nobot` | GDCM | Fails to decode frames split across several fragments | OpenJPEG and dcmcodec agree, and match the source image |
| `opj_poc` | (encoder) | OpenJPEG's encoder, given `-POC`, writes fewer packets than its progression order changes promise, so no decoder reproduces the source (max error 197) | OpenJPEG, GDCM and dcmcodec agree on the decode. dcmcodec's strict mode rejects the file ("tile data ends before every packet was read"), which the reference test expects |
| `ojph_signed12` | OpenJPH | Not checked: `ojph_expand` cannot write signed PGM | OpenJPEG, GDCM and the source agree |

Two more findings, not in the test set:

- **pylibjpeg-openjpeg mis-crops images with a non-zero origin.** For a
  codestream whose image area starts at `XOsiz`/`YOsiz` ≠ 0, it returns an
  array the size of the whole reference grid, with rows shifted. OpenJPEG's
  own `opj_decompress` and dcmcodec decode such images correctly (checked
  with `opj_compress -d 13,7`). DICOM files rarely use an origin offset.
- **ISO conformance streams.** The ITU-T T.803 conformance codestreams
  `p0_01`–`p0_16` and `p1_01`–`p1_07` (from OpenJPEG's test data) were
  checked by hand: every one within DICOM's scope (1 or 3 components, no
  subsampling, at most 16 bits) decodes identically to OpenJPEG, or within
  1 for the lossy ones (`p0_04`, `p1_02`, `p1_04`, `p1_05`). They cover
  PPM, PPT, POC in tile-part headers, 257 tile-parts, odd tile grids and
  image offsets. The others are rejected with `Unsupported` (subsampling)
  or a Samples per Pixel error (2, 4 or 257 components). So are Kakadu's
  HTJ2K test streams from OpenJPH's test suite (`simple_dec_irv97_*`, with
  SigProp and MagRef passes, all within 1 of OpenJPEG; `rev53` exact).
  They are not shipped, for size and licence reasons.
