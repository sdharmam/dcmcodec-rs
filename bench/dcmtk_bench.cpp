// Times DCMTK's RLE, JPEG (libijg-based) and JPEG-LS (CharLS-based) decoders the same way `dcmcodec bench` is timed:
// the file is loaded into memory once; each iteration decodes a fresh copy
// of the dataset (copying is not timed). Prints the median.
//
//   dcmtk_bench <file.dcm> <iterations> [out.raw]
#include "dcmtk/config/osconfig.h"
#include "dcmtk/dcmdata/dctk.h"
#include "dcmtk/dcmdata/dcrledrg.h"
#include "dcmtk/dcmjpeg/djdecode.h"
#include "dcmtk/dcmjpls/djdecode.h"
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <vector>

int main(int argc, char **argv) {
    if (argc < 3) { std::fprintf(stderr, "usage: dcmtk_bench file iters [out.raw]\n"); return 2; }
    DcmRLEDecoderRegistration::registerCodecs();
    DJDecoderRegistration::registerCodecs();
    DJLSDecoderRegistration::registerCodecs();
    DcmFileFormat original;
    if (original.loadFile(argv[1]).bad()) { std::fprintf(stderr, "cannot load\n"); return 1; }
    original.loadAllDataIntoMemory();
    int iterations = std::atoi(argv[2]);

    std::vector<double> times;
    for (int i = 0; i <= iterations; ++i) {
        DcmFileFormat copy(original);
        DcmDataset *ds = copy.getDataset();
        auto t0 = std::chrono::steady_clock::now();
        OFCondition c = ds->chooseRepresentation(EXS_LittleEndianExplicit, nullptr);
        auto t1 = std::chrono::steady_clock::now();
        if (c.bad() || !ds->canWriteXfer(EXS_LittleEndianExplicit)) {
            std::fprintf(stderr, "decode failed: %s\n", c.text()); return 1;
        }
        if (i == 0 && argc > 3) {  // dump decoded pixels for the correctness check
            DcmElement *e = nullptr; Uint8 *p = nullptr;
            ds->findAndGetElement(DCM_PixelData, e);
            e->getUint8Array(p);
            FILE *f = std::fopen(argv[3], "wb");
            std::fwrite(p, 1, e->getLength(), f); std::fclose(f);
        }
        if (i > 0) times.push_back(std::chrono::duration<double, std::milli>(t1 - t0).count());
    }
    std::sort(times.begin(), times.end());
    std::printf("median_ms=%.4f\n", times[times.size() / 2]);
    DcmRLEDecoderRegistration::cleanup();
    DJDecoderRegistration::cleanup();
    DJLSDecoderRegistration::cleanup();
    return 0;
}
