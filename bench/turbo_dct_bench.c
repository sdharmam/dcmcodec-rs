// Decodes and times libjpeg-turbo 3's baseline/extended (DCT) JPEG decoder
// through the libjpeg API, with its default accurate integer IDCT
// (JDCT_ISLOW) and fancy upsampling. Raw JPEG streams, one file per frame,
// are read into memory first; only decoding is timed. Prints the median
// time to decode all frames and writes the decoded frames back to back.
//
//   turbo_dct_bench <stored|rgb> <iterations> <out.raw> frame0.jpg [frame1.jpg ...]
//
// "stored" keeps the stream's own colour space (out_color_space =
// jpeg_color_space: no colour conversion, chroma upsampled); "rgb" asks for
// RGB, which converts YCbCr streams. 12-bit samples are written as 16-bit
// little-endian values (on a little-endian machine).
#include <setjmp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <jpeglib.h>

static double now_ms(void) {
    struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}
static int cmp(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b; return (x > y) - (x < y);
}

struct err { struct jpeg_error_mgr pub; jmp_buf jump; };
static void on_error(j_common_ptr c) {
    (*c->err->output_message)(c);
    longjmp(((struct err *)c->err)->jump, 1);
}

// Decodes one frame into dst (NULL: query the size only). Returns bytes.
static size_t decode(struct jpeg_decompress_struct *d, const unsigned char *jpg, size_t len,
                     int rgb, unsigned char *dst) {
    jpeg_mem_src(d, jpg, len);
    jpeg_read_header(d, TRUE);
    d->dct_method = JDCT_ISLOW;
    d->do_fancy_upsampling = TRUE;
    d->out_color_space = rgb && d->num_components == 3 ? JCS_RGB : d->jpeg_color_space;
    jpeg_start_decompress(d);
    size_t bytes = d->data_precision > 8 ? 2 : 1;
    size_t row = (size_t)d->output_width * d->output_components * bytes;
    size_t total = row * d->output_height;
    if (!dst) { jpeg_abort_decompress(d); return total; }
    while (d->output_scanline < d->output_height) {
        unsigned char *p = dst + row * d->output_scanline;
        if (d->data_precision == 12) {
            J12SAMPROW r = (J12SAMPROW)p;
            jpeg12_read_scanlines(d, &r, 1);
        } else {
            JSAMPROW r = p;
            jpeg_read_scanlines(d, &r, 1);
        }
    }
    jpeg_finish_decompress(d);
    return total;
}

int main(int argc, char **argv) {
    if (argc < 5) {
        fprintf(stderr, "usage: turbo_dct_bench stored|rgb iters out.raw frames...\n");
        return 2;
    }
    int rgb = strcmp(argv[1], "rgb") == 0;
    int iterations = atoi(argv[2]), nframes = argc - 4;
    unsigned char **jpg = malloc(sizeof *jpg * nframes);
    size_t *len = malloc(sizeof *len * nframes);
    for (int i = 0; i < nframes; i++) {
        FILE *f = fopen(argv[4 + i], "rb");
        if (!f) { perror(argv[4 + i]); return 1; }
        fseek(f, 0, SEEK_END); len[i] = ftell(f); rewind(f);
        jpg[i] = malloc(len[i]);
        if (fread(jpg[i], 1, len[i], f) != len[i]) return 1;
        fclose(f);
    }
    struct jpeg_decompress_struct d;
    struct err e;
    d.err = jpeg_std_error(&e.pub);
    e.pub.error_exit = on_error;
    if (setjmp(e.jump)) return 1;
    jpeg_create_decompress(&d);

    size_t frame = decode(&d, jpg[0], len[0], rgb, NULL);
    unsigned char *out = malloc(frame * nframes);
    double *times = malloc(sizeof(double) * (iterations + 1));
    for (int it = 0; it <= iterations; it++) {
        double t0 = now_ms();
        for (int i = 0; i < nframes; i++) decode(&d, jpg[i], len[i], rgb, out + frame * i);
        double t1 = now_ms();
        if (it > 0) times[it - 1] = t1 - t0;
    }
    FILE *f = fopen(argv[3], "wb"); fwrite(out, 1, frame * nframes, f); fclose(f);
    if (iterations > 0) {
        qsort(times, iterations, sizeof(double), cmp);
        printf("median_ms=%.4f\n", times[iterations / 2]);
    }
    jpeg_destroy_decompress(&d);
    return 0;
}
