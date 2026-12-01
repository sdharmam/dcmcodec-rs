// CharLS 2.x harness, used two ways:
//
//   charls_bench decode <iterations> <out.raw> <frame.jls>...
//       Times decoding the given JPEG-LS frames (already in memory) the same
//       way `dcmcodec bench` is timed and prints the median per file. The
//       decoded frames are written back to back to out.raw (interleaved,
//       little-endian) for the correctness check.
//
//   charls_bench encode <in.raw> <out.jls> <width> <height> <components> <bits>
//                       <near> <ilv 0|1|2> <hp 0-3>
//       Encodes raw interleaved samples; used to make test files with the HP
//       colour transforms, which no DICOM encoder we have writes.
//
// Build: clang++ -std=c++17 -O3 -DNDEBUG bench/charls_bench.cpp -o bench/build/charls_bench \
//          -I/opt/homebrew/opt/charls/include -L/opt/homebrew/opt/charls/lib -lcharls
#include <charls/charls.h>

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

static std::vector<uint8_t> read_file(const char *path) {
    std::ifstream f(path, std::ios::binary);
    return {std::istreambuf_iterator<char>(f), std::istreambuf_iterator<char>()};
}

// Planar (ILV 0) colour output -> interleaved, to compare with other decoders.
static void interleave(std::vector<uint8_t> &frame, const charls::frame_info &fi) {
    const size_t bytes = fi.bits_per_sample > 8 ? 2 : 1;
    const size_t pixels = size_t(fi.width) * fi.height, n = fi.component_count;
    std::vector<uint8_t> out(frame.size());
    for (size_t c = 0; c < n; ++c)
        for (size_t p = 0; p < pixels; ++p)
            for (size_t b = 0; b < bytes; ++b)
                out[(p * n + c) * bytes + b] = frame[(c * pixels + p) * bytes + b];
    frame.swap(out);
}

static int decode(int argc, char **argv) {
    const int iterations = std::atoi(argv[2]);
    std::vector<std::vector<uint8_t>> frames;
    for (int i = 4; i < argc; ++i) frames.push_back(read_file(argv[i]));
    std::vector<std::vector<uint8_t>> outputs(frames.size());
    std::vector<double> times;
    for (int it = 0; it <= iterations; ++it) {
        auto t0 = std::chrono::steady_clock::now();
        for (size_t i = 0; i < frames.size(); ++i) {
            charls::jpegls_decoder decoder(frames[i], true);
            outputs[i].resize(decoder.destination_size());
            decoder.decode(outputs[i]);
        }
        auto t1 = std::chrono::steady_clock::now();
        if (it > 0) times.push_back(std::chrono::duration<double, std::milli>(t1 - t0).count());
    }
    FILE *f = std::fopen(argv[3], "wb");
    for (size_t i = 0; i < frames.size(); ++i) {
        charls::jpegls_decoder decoder(frames[i], true);
        if (decoder.interleave_mode() == charls::interleave_mode::none &&
            decoder.frame_info().component_count > 1)
            interleave(outputs[i], decoder.frame_info());
        std::fwrite(outputs[i].data(), 1, outputs[i].size(), f);
    }
    std::fclose(f);
    std::sort(times.begin(), times.end());
    std::printf("median_ms=%.4f\n", times[times.size() / 2]);
    return 0;
}

static int encode(char **argv) {
    std::vector<uint8_t> raw = read_file(argv[2]);
    const charls::frame_info fi{uint32_t(std::atoi(argv[4])), uint32_t(std::atoi(argv[5])),
                                std::atoi(argv[7]), std::atoi(argv[6])};
    charls::jpegls_encoder encoder;
    encoder.frame_info(fi)
        .near_lossless(std::atoi(argv[8]))
        .interleave_mode(charls::interleave_mode(std::atoi(argv[9])))
        .color_transformation(charls::color_transformation(std::atoi(argv[10])));
    std::vector<uint8_t> out(encoder.estimated_destination_size());
    encoder.destination(out);
    out.resize(encoder.encode(raw));
    std::ofstream(argv[3], std::ios::binary).write(reinterpret_cast<const char *>(out.data()), out.size());
    return 0;
}

int main(int argc, char **argv) {
    try {
        if (argc >= 5 && std::string(argv[1]) == "decode") return decode(argc, argv);
        if (argc == 11 && std::string(argv[1]) == "encode") return encode(argv);
    } catch (const std::exception &e) {
        std::fprintf(stderr, "CharLS error: %s\n", e.what());
        return 1;
    }
    std::fprintf(stderr, "usage: see the comment at the top of charls_bench.cpp\n");
    return 2;
}
