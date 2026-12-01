#!/bin/sh
# Builds testdata/j2k: JPEG 2000 and HTJ2K DICOM files from several
# encoders, and the decode each must produce (expected.sha256).
#
# - OpenJPEG 2.5 (opj_compress): lossless 5/3 and lossy 9/7; 8-, 10-, 12-
#   and 16-bit, signed and unsigned; RGB with and without RCT/ICT; tiles;
#   quality layers; precincts; all five progression orders; POC; ROI;
#   every code-block style flag; SOP/EPH; tile-parts; odd sizes;
#   multi-frame; frames split into fragments with and without a Basic
#   Offset Table.
# - GDCM 3.2 (python-gdcm, transcoding whole DICOM files): lossless and
#   lossy, grayscale, RGB and multi-frame.
# - OpenJPH 0.33 (ojph_compress): HTJ2K lossless, lossy, RPCL with
#   precincts, tiles, odd sizes, signed, multi-frame.
# - pydicom's public JPEG 2000 / HTJ2K samples (other encoders).
#
# Expected output (little-endian, interleaved, all frames back to back, as
# `dcmcodec decode` writes it):
# - lossless: the decode of OpenJPEG (pylibjpeg-openjpeg), which must also
#   match GDCM, and OpenJPH for HTJ2K, and the source image where the
#   script made it;
# - lossy (9/7): dcmcodec's own decode, accepted only if it is within 1 of
#   OpenJPEG's at every sample (decoders legitimately differ by float
#   rounding). The script prints every disagreement; they are listed in
#   testdata/j2k/README.md.
#
#   PYTHON=/path/to/venv/python sh scripts/make_j2k_testdata.sh
# Needs: openjpeg (opj_compress), openjph (ojph_compress, ojph_expand),
# target/release/dcmcodec (cargo build --release -p dcmcodec-cli), and
# pydicom numpy pylibjpeg pylibjpeg-openjpeg python-gdcm in $PYTHON's
# environment.
set -e
PY=${PYTHON:-python3}
exec "$PY" -I - "$@" <<'PYEOF'
import hashlib, os, shutil, subprocess, sys, tempfile
import numpy as np
import pydicom, gdcm
from pydicom.data import get_testdata_file
from pydicom.encaps import encapsulate, generate_fragments
from pydicom.uid import ExplicitVRLittleEndian, UID
import openjpeg

OUT = "testdata/j2k"
DCMCODEC = "target/release/dcmcodec"
TS_J2K_LOSSLESS = "1.2.840.10008.1.2.4.90"
TS_J2K = "1.2.840.10008.1.2.4.91"
TS_HT_LOSSLESS = "1.2.840.10008.1.2.4.201"
TS_HT_RPCL = "1.2.840.10008.1.2.4.202"
TS_HT = "1.2.840.10008.1.2.4.203"

tmp = tempfile.mkdtemp()
shutil.rmtree(OUT, ignore_errors=True)
os.makedirs(OUT)
problems = []      # disagreements to report
manifest = []      # (sha256, name)
lossy_notes = []   # (name, samples differing from OpenJPEG by 1)

def src(name):
    return get_testdata_file(name, download=True)

def run(*args):
    r = subprocess.run(args, capture_output=True, text=True)
    if r.returncode:
        sys.exit(f"command failed: {' '.join(args)}\n{r.stdout}{r.stderr}")
    return r

# ---------------------------------------------------------------- sources
ct = pydicom.dcmread(src("CT_small.dcm"))
mr = pydicom.dcmread(src("MR_small.dcm"))
emri = pydicom.dcmread(src("emri_small.dcm"))
rgb_ds = pydicom.dcmread(src("SC_rgb.dcm"))
odd_ds = pydicom.dcmread(src("SC_rgb_small_odd.dcm"))
ct_px = ct.pixel_array.astype(np.int32)                 # signed 16-bit
u = ct_px - ct_px.min()
images = {
    "gray8": (((u >> 4) & 0xFF), 8, False),
    "gray10_odd": ((u & 0x3FF)[:37, :101], 10, False),
    "gray12": ((u & 0xFFF), 12, False),
    "gray16": ((mr.pixel_array.astype(np.int32) - mr.pixel_array.min()) * 13, 16, False),
    "signed12": ((u & 0xFFF) - 2048, 12, True),
    "signed16": (ct_px, 16, True),
    "rgb": (rgb_ds.pixel_array.astype(np.int32), 8, False),
    "rgb_odd": (odd_ds.pixel_array.astype(np.int32), 8, False),
}
emri_frames = emri.pixel_array.astype(np.int32)        # 10 x 64 x 64, 16-bit

def write_input(name, a, prec, signed):
    """Writes PGM/PPM (unsigned) or raw big-endian (signed) for the encoders."""
    h, w = a.shape[:2]
    c = 1 if a.ndim == 2 else a.shape[2]
    if signed:
        path = f"{tmp}/{name}.raw"
        a.astype(">i2" if prec > 8 else "i1").tofile(path)
        return path, f"{w},{h},{c},{prec},s"
    path = f"{tmp}/{name}.{'pgm' if c == 1 else 'ppm'}"
    maxval = (1 << prec) - 1
    with open(path, "wb") as f:
        f.write(b"P%d\n%d %d\n%d\n" % (5 if c == 1 else 6, w, h, maxval))
        f.write(a.astype(">u2" if maxval > 255 else "u1").tobytes())
    return path, None

def container(prec):
    return 16 if prec > 8 else 8

def layout(a, prec, signed):
    """Bytes as dcmcodec writes them."""
    dt = ("<i" if signed else "<u") + ("2" if prec > 8 else "1")
    return np.asarray(a).astype(dt).tobytes()

def make_dicom(name, frames, rows, cols, spp, prec, signed, ts, photometric,
               fragments=1, bot=True):
    ds = pydicom.dcmread(src("CT_small.dcm"))
    ds.file_meta.TransferSyntaxUID = UID(ts)
    ds.Rows, ds.Columns = rows, cols
    ds.SamplesPerPixel = spp
    ds.PhotometricInterpretation = photometric
    if spp == 3:
        ds.PlanarConfiguration = 0
    ds.BitsAllocated = container(prec)
    ds.BitsStored = prec
    ds.HighBit = prec - 1
    ds.PixelRepresentation = 1 if signed else 0
    for tag in ("WindowCenter", "WindowWidth", "RescaleIntercept", "RescaleSlope", "SmallestImagePixelValue", "LargestImagePixelValue"):
        if tag in ds:
            delattr(ds, tag)
    if len(frames) > 1:
        ds.NumberOfFrames = len(frames)
    elif "NumberOfFrames" in ds:
        del ds.NumberOfFrames
    if fragments == 1:
        ds.PixelData = encapsulate(frames, has_bot=bot)
    else:
        # Split each codestream into `fragments` pieces of even length.
        pieces = []
        offsets = []
        pos = 0
        for fr in frames:
            offsets.append(pos)
            n = len(fr)
            step = (n // fragments + 1) & ~1
            for k in range(0, n, step):
                p = fr[k:k + step]
                if len(p) % 2:
                    p += b"\x00"
                pieces.append(p)
                pos += 8 + len(p)
        item = lambda d: b"\xfe\xff\x00\xe0" + len(d).to_bytes(4, "little") + d
        bot_item = b"".join(o.to_bytes(4, "little") for o in offsets) if bot else b""
        ds.PixelData = item(bot_item) + b"".join(item(p) for p in pieces)
    ds["PixelData"].VR = "OB"
    ds["PixelData"].is_undefined_length = True
    path = f"{OUT}/{name}.dcm"
    ds.save_as(path, enforce_file_format=True)
    return path

def photometric_for(spp, mct, reversible):
    if spp == 1:
        return "MONOCHROME2"
    if not mct:
        return "RGB"
    return "YBR_RCT" if reversible else "YBR_ICT"

# ------------------------------------------------------------ references
def frames_of(ds):
    """Frame codestreams: fragments grouped at each SOC marker."""
    out = []
    for i, frag in enumerate(generate_fragments(ds.PixelData)):
        if i == 0:
            continue  # Basic Offset Table
        if frag.startswith(b"\xff\x4f") or not out:
            out.append(b"")
        out[-1] += frag
    return out

def openjpeg_decode(path):
    ds = pydicom.dcmread(path)
    nf = int(getattr(ds, "NumberOfFrames", 1) or 1)
    out = b""
    for fr in frames_of(ds):
        a = openjpeg.decode(fr)
        out += a.astype(a.dtype.newbyteorder("<")).tobytes()
    return out

def gdcm_decode(path):
    r = gdcm.ImageReader()
    r.SetFileName(path)
    if not r.Read():
        return None
    c = gdcm.ImageChangeTransferSyntax()
    c.SetTransferSyntax(gdcm.TransferSyntax(gdcm.TransferSyntax.ExplicitVRLittleEndian))
    c.SetInput(r.GetImage())
    if not c.Change():
        return None
    w = gdcm.ImageWriter()
    out = f"{tmp}/gdcm_out.dcm"
    w.SetFileName(out)
    w.SetFile(r.GetFile())
    w.SetImage(c.GetOutput())
    if not w.Write():
        return None
    return pydicom.dcmread(out).PixelData

def ojph_decode(path, rows, cols, spp, prec, signed):
    if signed:
        return None
    ds = pydicom.dcmread(path)
    nf = int(getattr(ds, "NumberOfFrames", 1) or 1)
    out = b""
    for fr in frames_of(ds):
        j = f"{tmp}/f.j2c"
        open(j, "wb").write(fr)
        o = f"{tmp}/f.{'pgm' if spp == 1 else 'ppm'}"
        run("ojph_expand", "-i", j, "-o", o)
        data = open(o, "rb").read()
        # P5/P6 header: magic, width, height, maxval, each followed by whitespace
        fields, p = [], 0
        while len(fields) < 4:
            while data[p:p+1].isspace():
                p += 1
            q = p
            while not data[q:q+1].isspace():
                q += 1
            fields.append(data[p:q]); p = q
        p += 1
        maxval = int(fields[3])
        a = np.frombuffer(data[p:], dtype=">u2" if maxval > 255 else "u1")
        out += layout(a, prec, False)
    return out

def dcmcodec_decode(path):
    o = f"{tmp}/dcmcodec.raw"
    run(DCMCODEC, "decode", path, "-o", o)
    return open(o, "rb").read()

def diff(a, b, prec, signed):
    dt = ("<i" if signed else "<u") + ("2" if prec > 8 else "1")
    x = np.frombuffer(a, dtype=dt).astype(np.int64)
    y = np.frombuffer(b, dtype=dt).astype(np.int64)
    if x.size != y.size:
        return None, None
    d = np.abs(x - y)
    return int(d.max()), int((d > 0).sum())

def check(name, path, rows, cols, spp, prec, signed, lossless, source=None, ht=False):
    """Decides the expected output of one file and records it."""
    ref = openjpeg_decode(path)
    others = {"GDCM": gdcm_decode(path)}
    if ht:
        others["OpenJPH"] = ojph_decode(path, rows, cols, spp, prec, signed)
    mine = dcmcodec_decode(path)
    if lossless:
        expected = ref
        agree = 0
        for k, v in others.items():
            if v is None:
                if not (k == "OpenJPH" and signed):  # ojph_expand writes no signed PGM
                    problems.append((name, k, "could not decode"))
                continue
            if v[:len(ref)] == ref:
                agree += 1
            else:
                m, n = diff(v[:len(ref)], ref, prec, signed)
                problems.append((name, k, f"differs from OpenJPEG (max {m}, {n} samples)"))
        if agree == 0 and source != ref:
            problems.append((name, "-", "no second decoder or source confirms OpenJPEG"))
        if source is not None and source != ref:
            problems.append((name, "OpenJPEG", "differs from the source image"))
        if mine != expected:
            problems.append((name, "dcmcodec", "DIFFERS from the expected lossless decode"))
    else:
        expected = mine
        m, n = diff(mine, ref, prec, signed)
        if m is None or m > 1:
            problems.append((name, "dcmcodec", f"lossy decode differs from OpenJPEG by {m}"))
        lossy_notes.append((name, "OpenJPEG", n, m))
        for k, v in others.items():
            if v is None:
                continue
            m2, n2 = diff(v[:len(mine)], mine, prec, signed)
            lossy_notes.append((name, k, n2, m2))
    manifest.append((hashlib.sha256(expected).hexdigest(), f"{name}.dcm"))

# ---------------------------------------------------------- OpenJPEG files
def opj(name, image, args=(), lossless=True, ts=None, frames=None, fragments=1, bot=True,
        source_check=True):
    a, prec, signed = images[image] if frames is None else (frames, 16, False)
    seq = [a] if frames is None else list(frames)
    streams = []
    for k, fr in enumerate(seq):
        path, raw = write_input(f"{name}_{k}", fr, prec, signed)
        j = f"{tmp}/{name}_{k}.j2k"
        cmd = ["opj_compress", "-i", path, "-o", j, *args]
        if raw:
            cmd += ["-F", raw]
        run(*cmd)
        streams.append(open(j, "rb").read())
    h, w = seq[0].shape[:2]
    spp = 1 if seq[0].ndim == 2 else 3
    reversible = "-I" not in args
    mct = spp == 3 and "0" not in [args[i + 1] for i, x in enumerate(args) if x == "-mct"]
    ts = ts or (TS_J2K_LOSSLESS if lossless else TS_J2K)
    p = make_dicom(name, streams, h, w, spp, prec, signed, ts,
                   photometric_for(spp, mct, reversible), fragments, bot)
    source = b"".join(layout(f, prec, signed) for f in seq) if lossless and source_check else None
    check(name, p, h, w, spp, prec, signed, lossless, source)

opj("opj_gray8", "gray8")
opj("opj_gray12", "gray12")
opj("opj_gray16", "gray16")
opj("opj_signed12", "signed12")
opj("opj_signed16", "signed16")
opj("opj_gray10_odd", "gray10_odd", ["-n", "3"])
opj("opj_gray12_97", "gray12", ["-I", "-r", "10"], lossless=False)
opj("opj_signed12_97", "signed12", ["-I", "-r", "6"], lossless=False)
opj("opj_gray10_odd_97", "gray10_odd", ["-I", "-r", "4", "-n", "3"], lossless=False)
opj("opj_rgb_rct", "rgb")
opj("opj_rgb_no_rct", "rgb", ["-mct", "0"])
opj("opj_rgb_ict_97", "rgb", ["-I", "-r", "8"], lossless=False)
opj("opj_rgb_no_ict_97", "rgb", ["-I", "-r", "8", "-mct", "0"], lossless=False)
opj("opj_rgb_odd3x3", "rgb_odd", ["-n", "1"])
opj("opj_tiles", "gray12", ["-t", "48,40", "-n", "3"])
opj("opj_tiles_97", "rgb", ["-t", "48,40", "-n", "3", "-I", "-r", "6"], lossless=False)
opj("opj_layers", "gray12", ["-r", "20,10,5,1"])
opj("opj_layers_97", "gray12", ["-I", "-q", "30,40,50"], lossless=False)
for prog in ("LRCP", "RLCP", "RPCL", "PCRL", "CPRL"):
    opj(f"opj_prog_{prog}", "rgb", ["-p", prog, "-r", "10,3,1", "-c", "[32,32],[16,16]", "-t", "64,48", "-n", "3"])
# OpenJPEG's encoder does not round-trip with -POC (its own decoder, GDCM
# and dcmcodec agree on a decode that differs from the source), so the
# source check is skipped here; see testdata/j2k/README.md.
opj("opj_poc", "gray12", ["-POC", "T1=0,0,1,4,1,LRCP/T1=0,0,2,6,1,CPRL", "-r", "4,1", "-n", "5"],
    source_check=False)
opj("opj_roi", "gray12", ["-ROI", "c=0,U=3"])
opj("opj_styles_all", "gray12", ["-M", "63", "-r", "3,1"])
opj("opj_styles_all_97", "rgb", ["-M", "63", "-I", "-r", "5"], lossless=False)
opj("opj_sop_eph_tileparts", "gray12", ["-SOP", "-EPH", "-TP", "R", "-r", "4,1"])
opj("opj_cb16_precincts", "gray12", ["-b", "16,16", "-c", "[16,16],[8,8]", "-n", "4"])
opj("opj_emri_10frames", None, frames=emri_frames)
opj("opj_emri_fragments_bot", None, frames=emri_frames, fragments=3, bot=True)
opj("opj_emri_fragments_nobot", None, frames=emri_frames, fragments=3, bot=False)

# -------------------------------------------------------------- GDCM files
def gdcm_transcode(name, source_path, ts_const, lossless=True, rate=None):
    r = gdcm.ImageReader()
    r.SetFileName(source_path)
    assert r.Read()
    c = gdcm.ImageChangeTransferSyntax()
    c.SetTransferSyntax(gdcm.TransferSyntax(ts_const))
    if rate is not None:
        codec = gdcm.JPEG2000Codec()
        codec.SetRate(0, rate)
        codec.SetReversible(False)
        c.SetUserCodec(codec)
    c.SetInput(r.GetImage())
    assert c.Change()
    w = gdcm.ImageWriter()
    path = f"{OUT}/{name}.dcm"
    w.SetFileName(path)
    w.SetFile(r.GetFile())
    w.SetImage(c.GetOutput())
    assert w.Write()
    ds = pydicom.dcmread(path)
    prec, signed = ds.BitsStored, ds.PixelRepresentation == 1
    src_ds = pydicom.dcmread(source_path)
    source = None
    if lossless:
        a = src_ds.pixel_array
        source = layout(a, prec, signed)
    check(name, path, ds.Rows, ds.Columns, ds.SamplesPerPixel, prec, signed, lossless, source)

T = gdcm.TransferSyntax
gdcm_transcode("gdcm_ct_lossless", src("CT_small.dcm"), T.JPEG2000Lossless)
gdcm_transcode("gdcm_mr_lossless", src("MR_small.dcm"), T.JPEG2000Lossless)
gdcm_transcode("gdcm_rgb_lossless", src("SC_rgb.dcm"), T.JPEG2000Lossless)
gdcm_transcode("gdcm_emri_lossless", src("emri_small.dcm"), T.JPEG2000Lossless)
gdcm_transcode("gdcm_ct_lossy", src("CT_small.dcm"), T.JPEG2000, lossless=False, rate=10)
gdcm_transcode("gdcm_rgb_lossy", src("SC_rgb.dcm"), T.JPEG2000, lossless=False, rate=10)

# ----------------------------------------------------------- OpenJPH files
def ojph(name, image, args=(), lossless=True, ts=None, frames=None):
    a, prec, signed = images[image] if frames is None else (frames, 16, False)
    seq = [a] if frames is None else list(frames)
    streams = []
    for k, fr in enumerate(seq):
        path, raw = write_input(f"{name}_{k}", fr, prec, signed)
        if raw:
            # OpenJPH reads signed samples from little-endian .raw files.
            path = f"{tmp}/{name}_{k}.raw"
            fr.astype("<i2").tofile(path)
            h, w = fr.shape[:2]
            extra = ["-dims", f"{{{w},{h}}}", "-num_comps", "1", "-signed", "true", "-bit_depth", str(prec), "-downsamp", "{1,1}"]
        else:
            extra = []
        j = f"{tmp}/{name}_{k}.j2c"
        run("ojph_compress", "-i", path, "-o", j, *extra, *args)
        streams.append(open(j, "rb").read())
    h, w = seq[0].shape[:2]
    spp = 1 if seq[0].ndim == 2 else 3
    reversible = "true" in [args[i + 1] for i, x in enumerate(args) if x == "-reversible"]
    ts = ts or (TS_HT_LOSSLESS if lossless else TS_HT)
    p = make_dicom(name, streams, h, w, spp, prec, signed, ts, photometric_for(spp, True, reversible))
    source = b"".join(layout(f, prec, signed) for f in seq) if lossless else None
    check(name, p, h, w, spp, prec, signed, lossless, source, ht=True)

ojph("ojph_gray8", "gray8", ["-reversible", "true"])
ojph("ojph_gray12", "gray12", ["-reversible", "true"])
ojph("ojph_gray16", "gray16", ["-reversible", "true"])
ojph("ojph_signed12", "signed12", ["-reversible", "true"])
ojph("ojph_gray10_odd", "gray10_odd", ["-reversible", "true", "-num_decomps", "3"])
ojph("ojph_rgb", "rgb", ["-reversible", "true"])
ojph("ojph_gray12_97", "gray12", ["-qstep", "0.005"], lossless=False)
ojph("ojph_rgb_97", "rgb", ["-qstep", "0.01"], lossless=False)
ojph("ojph_rpcl_precincts", "gray12", ["-reversible", "true", "-prog_order", "RPCL", "-precincts", "{32,32},{16,16}"], ts=TS_HT_RPCL)
ojph("ojph_tiles", "gray12", ["-reversible", "true", "-tile_size", "{48,40}", "-num_decomps", "3"])
ojph("ojph_cb16x32", "gray12", ["-reversible", "true", "-block_size", "{16,32}"])
ojph("ojph_emri_10frames", None, ["-reversible", "true"], frames=emri_frames)

# ---------------------------------------------------- pydicom public files
public = [
    ("693_J2KR.dcm", True), ("US1_J2KI.dcm", False), ("MR_small_jp2klossless.dcm", True),
    ("emri_small_jpeg_2k_lossless.dcm", True), ("JPEG2000.dcm", False),
    ("SC_rgb_gdcm_KY.dcm", False), ("J2K_pixelrep_mismatch.dcm", True),
    ("HTJ2K_08_RGB.dcm", False),
]
for fname, lossless in public:
    name = "public_" + fname[:-4]
    path = f"{OUT}/{name}.dcm"
    shutil.copy(src(fname), path)
    ds = pydicom.dcmread(path)
    nf = int(getattr(ds, "NumberOfFrames", 1) or 1)
    first = frames_of(ds)[0]
    params = openjpeg.get_parameters(first)
    prec, signed = params["precision"], params["is_signed"]
    ht = str(ds.file_meta.TransferSyntaxUID).startswith("1.2.840.10008.1.2.4.20")
    check(name, path, ds.Rows, ds.Columns, ds.SamplesPerPixel, prec, signed, lossless, ht=ht)

manifest.sort(key=lambda m: m[1])
with open(f"{OUT}/expected.sha256", "w") as f:
    for h, n in manifest:
        f.write(f"{h}  {n}\n")
total = sum(os.path.getsize(f"{OUT}/{n}") for _, n in manifest)
print(f"{len(manifest)} files, {total} bytes")
print("\nLossy files: samples differing from dcmcodec (max difference)")
for name, dec, n, m in lossy_notes:
    print(f"  {name:32s} {dec:9s} {n} (max {m})")
print("\nProblems:" if problems else "\nNo problems.")
for p in problems:
    print("  ", *p)
shutil.rmtree(tmp)
PYEOF
