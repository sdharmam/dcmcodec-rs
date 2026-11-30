// Times libjpeg-turbo 3's lossless JPEG decoder (TurboJPEG API) on raw
// JPEG streams, one file per frame, already in memory. Prints the median
// time to decode all frames.
//
//   turbo_bench <iterations> <out.raw> frame0.jpg [frame1.jpg ...]
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <turbojpeg.h>

static double now_ms(void) {
    struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}
static int cmp(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b; return (x > y) - (x < y);
}

int main(int argc, char **argv) {
    if (argc < 4) { fprintf(stderr, "usage: turbo_bench iters out.raw frames...\n"); return 2; }
    int iterations = atoi(argv[1]), nframes = argc - 3;
    unsigned char **jpg = malloc(sizeof *jpg * nframes); size_t *len = malloc(sizeof *len * nframes);
    for (int i = 0; i < nframes; i++) {
        FILE *f = fopen(argv[3 + i], "rb"); fseek(f, 0, SEEK_END); len[i] = ftell(f); rewind(f);
        jpg[i] = malloc(len[i]); fread(jpg[i], 1, len[i], f); fclose(f);
    }
    tjhandle h = tj3Init(TJINIT_DECOMPRESS);
    if (tj3DecompressHeader(h, jpg[0], len[0]) < 0) { fprintf(stderr, "%s\n", tj3GetErrorStr(h)); return 1; }
    int w = tj3Get(h, TJPARAM_JPEGWIDTH), ht = tj3Get(h, TJPARAM_JPEGHEIGHT);
    int precision = tj3Get(h, TJPARAM_PRECISION);
    int cs = tj3Get(h, TJPARAM_COLORSPACE);
    int pf = cs == TJCS_GRAY ? TJPF_GRAY : TJPF_RGB, ps = tjPixelSize[pf];
    size_t bytes = precision <= 8 ? 1 : 2, frame = (size_t)w * ht * ps * bytes;
    unsigned char *out = malloc(frame * nframes);

    double *times = malloc(sizeof(double) * iterations);
    for (int it = 0; it <= iterations; it++) {
        double t0 = now_ms();
        for (int i = 0; i < nframes; i++) {
            unsigned char *dst = out + frame * i;
            int r;
            if (tj3DecompressHeader(h, jpg[i], len[i]) < 0) { fprintf(stderr, "%s\n", tj3GetErrorStr(h)); return 1; }
            if (precision <= 8) r = tj3Decompress8(h, jpg[i], len[i], dst, 0, pf);
            else if (precision <= 12) r = tj3Decompress12(h, jpg[i], len[i], (short *)dst, 0, pf);
            else r = tj3Decompress16(h, jpg[i], len[i], (unsigned short *)dst, 0, pf);
            if (r < 0) { fprintf(stderr, "frame %d: %s\n", i, tj3GetErrorStr(h)); return 1; }
        }
        double t1 = now_ms();
        if (it > 0) times[it - 1] = t1 - t0;
    }
    FILE *f = fopen(argv[2], "wb"); fwrite(out, 1, frame * nframes, f); fclose(f);
    qsort(times, iterations, sizeof(double), cmp);
    printf("median_ms=%.4f\n", times[iterations / 2]);
    return 0;
}
