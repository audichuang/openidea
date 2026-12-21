// Byte count only. The clipboard always carries the original text.
#include "io/CompressedOutputStream.hpp"
#include <ostream>

struct Counter : std::streambuf {
    unsigned count = 0;
    std::streamsize xsputn(const char*, std::streamsize n) override {
        count += n;
        return n;
    }
    int overflow(int ch) override {
        if (ch != traits_type::eof()) ++count;
        return traits_type::not_eof(ch);
    }
};

extern "C" unsigned measure(const char* bytes, unsigned n, int level) {
    Counter sink;
    std::ostream output(&sink);
    int block = level == 8 ? 64 : n > (8u << 20) ? 32 : 8;
    kanzi::CompressedOutputStream encoder(output, 1, level == 8 ? "TPAQ" : "TPAQX",
                                        "EXE+RLT+TEXT+UTF+DNA", block << 20, 0, n);
    encoder.write(bytes, n);
    encoder.close();
    return sink.count;
}
