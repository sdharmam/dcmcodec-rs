// OpenJPH harness: times decoding one HTJ2K codestream from memory the same
// way `dcmcodec bench` is timed and prints the median. OpenJPH decodes on
// one thread (it has no decoder threading).
//
//   openjph_bench <codestream.j2c> [iterations] [out.raw]
//
// Each iteration opens an ojph::mem_infile over the in-memory codestream,
// reads the headers, decodes every line and packs it into the output
// buffer: interleaved, little-endian, 1 byte per sample when the bit depth
// is <= 8, otherwise 2 bytes (signed components as two's-complement
// int8/int16), clipped to the component's range like ojph_expand does. The
// first iteration is a warm-up and is not timed. Prints `median_ms=`. If
// out.raw is given, the packed samples are written there.
//
// Only HTJ2K (Part 15) codestreams; OpenJPH cannot decode classic
// (Part 1) code-blocks.
//
// Build: clang++ -std=c++17 -O2 -DNDEBUG bench/openjph_bench.cpp -o bench/build/openjph_bench \
//          -I/opt/homebrew/include -L/opt/homebrew/lib -lopenjph
#include <openjph/ojph_codestream.h>
#include <openjph/ojph_file.h>
#include <openjph/ojph_mem.h>
#include <openjph/ojph_params.h>

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <exception>
#include <stdexcept>
#include <fstream>
#include <iterator>
#include <vector>

static std::vector<uint8_t> read_file(const char *path) {
    std::ifstream f(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(f), std::istreambuf_iterator<char>()};
}

static void decode(const std::vector<uint8_t> &in, std::vector<uint8_t> &out) {
    ojph::mem_infile file;
    file.open(in.data(), in.size());
    ojph::codestream cs;
    cs.read_headers(&file);
    ojph::param_siz siz = cs.access_siz();
    const ojph::ui32 nc = siz.get_num_components();
    const ojph::ui32 w = siz.get_recon_width(0), h = siz.get_recon_height(0);
    const bool wide = siz.get_bit_depth(0) > 8;
    std::vector<int64_t> lo(nc), hi(nc);
    for (ojph::ui32 c = 0; c < nc; ++c) {
        if (siz.get_recon_width(c) != w || siz.get_recon_height(c) != h ||
            (siz.get_bit_depth(c) > 8) != wide)
            throw std::runtime_error("subsampled or mixed-precision components are not supported");
        const int b = int(siz.get_bit_depth(c));
        lo[c] = siz.is_signed(c) ? -(int64_t(1) << (b - 1)) : 0;
        hi[c] = siz.is_signed(c) ? (int64_t(1) << (b - 1)) - 1 : (int64_t(1) << b) - 1;
    }
    cs.create();
    const size_t bytes = wide ? 2 : 1;
    out.resize(size_t(w) * h * nc * bytes);
    std::vector<ojph::ui32> row(nc, 0);
    for (size_t n = 0; n < size_t(h) * nc; ++n) {
        ojph::ui32 c;
        ojph::line_buf *line = cs.pull(c);
        uint8_t *o = out.data() + (size_t(row[c]++) * w * nc + c) * bytes;
        const int64_t l = lo[c], u = hi[c];
        if (line->flags & ojph::line_buf::LFT_INTEGER) {
            if ((line->flags & ojph::line_buf::LFT_SIZE_MASK) == ojph::line_buf::LFT_32BIT) {
                const ojph::si32 *s = line->i32;
                for (ojph::ui32 x = 0; x < w; ++x, o += nc * bytes) {
                    const int32_t v = std::min<int32_t>(std::max<int32_t>(s[x], int32_t(l)), int32_t(u));
                    o[0] = uint8_t(v);
                    if (wide) o[1] = uint8_t(uint32_t(v) >> 8);
                }
            } else {
                const ojph::si64 *s = line->i64;
                for (ojph::ui32 x = 0; x < w; ++x, o += nc * bytes) {
                    const int64_t v = std::min(std::max(s[x], l), u);
                    o[0] = uint8_t(v);
                    if (wide) o[1] = uint8_t(uint64_t(v) >> 8);
                }
            }
        } else {
            throw std::runtime_error("float output lines are not supported");
        }
    }
    cs.close();
}

int main(int argc, char **argv) {
    if (argc < 2) {
        std::fprintf(stderr, "usage: openjph_bench <codestream.j2c> [iterations] [out.raw]\n");
        return 2;
    }
    try {
        const std::vector<uint8_t> in = read_file(argv[1]);
        const int iterations = std::max(1, argc > 2 ? std::atoi(argv[2]) : 20);
        std::vector<uint8_t> out;
        decode(in, out);  // warm-up
        std::vector<double> times;
        for (int i = 0; i < iterations; ++i) {
            auto t0 = std::chrono::steady_clock::now();
            decode(in, out);
            auto t1 = std::chrono::steady_clock::now();
            times.push_back(std::chrono::duration<double, std::milli>(t1 - t0).count());
        }
        if (argc > 3) std::ofstream(argv[3], std::ios::binary).write(reinterpret_cast<const char *>(out.data()), out.size());
        std::sort(times.begin(), times.end());
        std::printf("median_ms=%.4f\n", times[times.size() / 2]);
    } catch (const std::exception &e) {
        std::fprintf(stderr, "OpenJPH error: %s\n", e.what());
        return 1;
    }
    return 0;
}
