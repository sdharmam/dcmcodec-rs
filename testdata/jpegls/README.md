# JPEG-LS test data

Built by `scripts/make_jpegls_testdata.sh` (about 860 KB in total).
`expected.sha256` holds the SHA-256 of the decoded frames: little-endian,
interleaved, all frames back to back, as `dcmcodec decode` writes them.

## Files

| Prefix | Encoder | What it covers |
|---|---|---|
| `dcmtk_*` | DCMTK 3.6.9 `dcmcjpls` | Lossless and near-lossless (NEAR 1–5); custom thresholds and RESET (LSE segment); line and sample interleave; RGB; 2-, 4-, 8-, 10-, 12- and 16-bit; odd sizes (3×3 RGB, 101×37); 10-frame MR; frames split into 1 KB fragments with and without a Basic Offset Table; the non-standard zero-byte padding (`+pz`) |
| `charls_rgb_hp*` | CharLS 2.4.5 (`bench/charls_bench encode`) | The HP colour transforms 1, 2 and 3 (APP8 `mrfx`), which no DICOM encoder we have writes |
| `public_*` | pydicom's test files (unknown encoders) | 7-bit and 15-bit signed grayscale, 10-frame MR, non-interleaved (ILV 0) near-lossless RGB, small near-lossless 8/16-bit images, line and sample interleave |
| `conformance/*.jls` | HP's reference encoder | The ITU-T T.87 conformance streams (shipped with pyjpegls): colour in all three interleave modes at NEAR 3, the 12-bit image at NEAR 0 and 3, and the non-default-parameter image (T1 = T2 = T3 = 9, RESET = 31) at NEAR 0 and 3 |

Sources: CT_small, MR_small, emri_small, SC_rgb and SC_rgb_small_odd from
pydicom's test files; the 2- to 12-bit and odd-size images are derived from
CT_small by the script.

Left out of `conformance/` to save space: T8C0E0, T8C1E0 and T8C2E0 (8-bit
colour, lossless: covered by the DCMTK files) and T8SSE0/T8SSE3, which use
component subsampling (not allowed in DICOM, and not supported; the decoder
returns `Unsupported("component subsampling")`).

## How the expected output was decided

Each file was decoded by four decoders: CharLS 2.4.5 (via pyjpegls), DCMTK
`dcmdjpls`, libjpeg 9 (Thomas Richter's, via pylibjpeg-libjpeg) and GDCM
3.2.6. The expected output is CharLS's, and at least one other independent
decoder (DCMTK or libjpeg) must agree with it. For the lossless HP-transform
files the expected output is also checked against the source image. The
conformance streams must decode identically in CharLS and libjpeg, and stay
within NEAR of the original test images.

Where decoders disagree with the expected output:

| File | Decoder | What happens | Who is right |
|---|---|---|---|
| `charls_rgb_hp1/2/3.dcm` | libjpeg | Ignores the HP colour transform and returns the transformed samples | CharLS, DCMTK and dcmcodec: they reproduce the source image exactly |
| `public_JLSL_08_07_0_1F.dcm` | DCMTK | Rejects the file ("Invalid compressed image data"): 7-bit precision | CharLS and libjpeg agree |
| `public_JLSL_08_07_0_1F.dcm` | GDCM | Fails to decode | CharLS and libjpeg agree |
| `dcmtk_ct_custom_lse.dcm` | GDCM | Fails to decode (custom thresholds) | CharLS, DCMTK and libjpeg agree |
| `dcmtk_emri_fragments_*.dcm` | GDCM | Fails to decode (frames split across fragments) | CharLS, DCMTK and libjpeg agree |

Two more findings, not in the test set:

- **libjpeg and `MAXVAL = 0` in an LSE segment.** CharLS (and dcmcodec)
  read 0 in any LSE field as "use the default". libjpeg reads `MAXVAL = 0`
  literally and decodes garbage. This was found with dcmcodec's own encoder,
  which now always writes the resolved values.
- **DCMTK pads odd-length pixel data** with one byte when decompressing
  (e.g. the 3×3 RGB file); the script drops it before comparing.

dcmcodec's encoder reproduces the conformance streams bit for bit: the
crate test checks T16E0 and T8NDE0 (the lossless ones shipped here), and all
eight default-parameter streams (T8C0–2 E0/E3, T16E0/E3) were also checked
by hand against the originals.
