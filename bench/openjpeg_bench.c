// OpenJPEG (libopenjp2) harness: times decoding one JPEG 2000 / HTJ2K
// codestream from memory the same way `dcmcodec bench` is timed and prints
// the median.
//
//   openjpeg_bench <codestream.j2k> [iterations] [out.raw]
//
// Each iteration creates a decoder, reads the header, decodes the whole
// image and packs it into the output buffer: interleaved, little-endian,
// 1 byte per sample when the precision is <= 8 bits, otherwise 2 bytes
// (signed components as two's-complement int8/int16). The codestream is
// read once up front and fed through an opj_stream over the memory buffer.
// The first iteration is a warm-up and is not timed.
//
// Prints `median_ms=` for one thread (opj_codec_set_threads(codec, 1)) and
// `median_ms_threads=` / `threads=` for all cores. If out.raw is given, the
// packed samples of the single-thread decode are written there.
//
// Build: clang -O2 bench/openjpeg_bench.c -o bench/build/openjpeg_bench \
//          -I/opt/homebrew/include/openjpeg-2.5 -L/opt/homebrew/lib -lopenjp2
#include <openjpeg.h>

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef struct {
    const uint8_t *data;
    size_t size, pos;
} mem_stream;

static OPJ_SIZE_T mem_read(void *buf, OPJ_SIZE_T n, void *user) {
    mem_stream *m = user;
    if (m->pos >= m->size) return (OPJ_SIZE_T)-1;
    if (n > m->size - m->pos) n = m->size - m->pos;
    memcpy(buf, m->data + m->pos, n);
    m->pos += n;
    return n;
}

static OPJ_OFF_T mem_skip(OPJ_OFF_T n, void *user) {
    mem_stream *m = user;
    if (n < 0) {
        if ((size_t)-n > m->pos) n = -(OPJ_OFF_T)m->pos;
    } else if ((size_t)n > m->size - m->pos) {
        n = (OPJ_OFF_T)(m->size - m->pos);
    }
    m->pos += n;
    return n;
}

static OPJ_BOOL mem_seek(OPJ_OFF_T n, void *user) {
    mem_stream *m = user;
    if (n < 0 || (size_t)n > m->size) return OPJ_FALSE;
    m->pos = (size_t)n;
    return OPJ_TRUE;
}

static void quiet(const char *msg, void *user) { (void)msg; (void)user; }
static void report(const char *msg, void *user) { (void)user; fprintf(stderr, "OpenJPEG: %s", msg); }

static double now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

static int cmp_double(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

// Decodes data into *out (grown as needed); returns the packed size, 0 on error.
static size_t decode(const uint8_t *data, size_t size, int threads, uint8_t **out, size_t *cap) {
    OPJ_CODEC_FORMAT fmt = (size >= 4 && data[0] == 0xFF && data[1] == 0x4F) ? OPJ_CODEC_J2K : OPJ_CODEC_JP2;
    opj_codec_t *codec = opj_create_decompress(fmt);
    opj_set_info_handler(codec, quiet, NULL);
    opj_set_warning_handler(codec, quiet, NULL);
    opj_set_error_handler(codec, report, NULL);
    opj_dparameters_t params;
    opj_set_default_decoder_parameters(&params);
    opj_setup_decoder(codec, &params);
    opj_codec_set_threads(codec, threads);

    mem_stream m = {data, size, 0};
    opj_stream_t *stream = opj_stream_create(1 << 20, OPJ_TRUE);
    opj_stream_set_user_data(stream, &m, NULL);
    opj_stream_set_user_data_length(stream, size);
    opj_stream_set_read_function(stream, mem_read);
    opj_stream_set_skip_function(stream, mem_skip);
    opj_stream_set_seek_function(stream, mem_seek);

    opj_image_t *image = NULL;
    size_t packed = 0;
    if (opj_read_header(stream, codec, &image) && opj_decode(codec, stream, image) &&
        opj_end_decompress(codec, stream)) {
        const size_t nc = image->numcomps;
        const size_t w = image->comps[0].w, h = image->comps[0].h;
        const int wide = image->comps[0].prec > 8;
        int ok = 1;
        for (size_t c = 0; c < nc; ++c)
            if (image->comps[c].w != w || image->comps[c].h != h || (image->comps[c].prec > 8) != wide) ok = 0;
        if (!ok) {
            fprintf(stderr, "subsampled or mixed-precision components are not supported\n");
        } else {
            packed = w * h * nc * (wide ? 2 : 1);
            if (packed > *cap) {
                *out = realloc(*out, packed);
                *cap = packed;
            }
            uint8_t *o = *out;
            // Samples are already clipped to the component's range by OpenJPEG.
            for (size_t c = 0; c < nc; ++c) {
                const OPJ_INT32 *s = image->comps[c].data;
                if (wide) {
                    for (size_t i = 0; i < w * h; ++i) {
                        uint16_t v = (uint16_t)s[i];
                        o[(i * nc + c) * 2] = (uint8_t)v;
                        o[(i * nc + c) * 2 + 1] = (uint8_t)(v >> 8);
                    }
                } else {
                    for (size_t i = 0; i < w * h; ++i) o[i * nc + c] = (uint8_t)s[i];
                }
            }
        }
    }
    if (image) opj_image_destroy(image);
    opj_stream_destroy(stream);
    opj_destroy_codec(codec);
    return packed;
}

static double median_ms(const uint8_t *data, size_t size, int threads, int iterations, uint8_t **out,
                        size_t *cap, size_t *packed) {
    double *t = malloc(sizeof(double) * iterations);
    *packed = decode(data, size, threads, out, cap);  // warm-up
    if (!*packed) return -1;
    for (int i = 0; i < iterations; ++i) {
        double t0 = now_ms();
        if (!decode(data, size, threads, out, cap)) return -1;
        t[i] = now_ms() - t0;
    }
    qsort(t, iterations, sizeof(double), cmp_double);
    double m = t[iterations / 2];
    free(t);
    return m;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: openjpeg_bench <codestream.j2k> [iterations] [out.raw]\n");
        return 2;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) { perror(argv[1]); return 1; }
    fseek(f, 0, SEEK_END);
    size_t size = (size_t)ftell(f);
    fseek(f, 0, SEEK_SET);
    uint8_t *data = malloc(size);
    if (fread(data, 1, size, f) != size) { fprintf(stderr, "short read\n"); return 1; }
    fclose(f);
    int iterations = argc > 2 ? atoi(argv[2]) : 20;
    if (iterations < 1) iterations = 1;

    uint8_t *out = NULL;
    size_t cap = 0, packed = 0;
    double one = median_ms(data, size, 1, iterations, &out, &cap, &packed);
    if (one < 0) { fprintf(stderr, "decode failed\n"); return 1; }
    if (argc > 3) {
        FILE *o = fopen(argv[3], "wb");
        fwrite(out, 1, packed, o);
        fclose(o);
    }
    printf("median_ms=%.4f\n", one);
    int cpus = opj_get_num_cpus();
    if (cpus > 1 && opj_has_thread_support()) {
        double all = median_ms(data, size, cpus, iterations, &out, &cap, &packed);
        printf("threads=%d median_ms_threads=%.4f\n", cpus, all);
    }
    free(out);
    free(data);
    return 0;
}
