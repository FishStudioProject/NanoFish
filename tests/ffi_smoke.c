/*
 * Phase 0 冒烟测试：用 C 直接调用 NanoFish，验证
 *   1) cdylib 能被系统链接器加载；
 *   2) NfAudioBuffer 布局与 Rust 一致；
 *   3) 零拷贝缓冲区可读、RMS 可计算；
 *   4) free 之后不崩溃（交给 ASan/valgrind 可进一步验证）。
 *
 * 构建与运行（Linux）：
 *   cargo build --release
 *   gcc tests/ffi_smoke.c -Iinclude -Ltarget/release -lnanofish \
 *       -Wl,-rpath,'$ORIGIN/release' -o target/ffi_smoke
 *   ./target/ffi_smoke
 */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

#include "nanofish.h"

#define CHECK(cond, msg)                                                       \
    do {                                                                       \
        if (!(cond)) {                                                         \
            fprintf(stderr, "FAIL: %s (%s:%d)\n", msg, __FILE__, __LINE__);    \
            return 1;                                                          \
        }                                                                      \
    } while (0)

int main(void) {
    printf("NanoFish version: %s\n", nanofish_version());
    CHECK(nanofish_echo_len("nova") == 4, "echo_len");

    NfAudioBuffer buf = {0};
    int32_t rc = nanofish_generate_sine(440.0f, 48000, 250, &buf);
    CHECK(rc == NF_OK, nanofish_last_error());
    CHECK(buf.data != NULL, "data is null");
    CHECK(buf.len == 12000, "len mismatch");      /* 48000 * 250ms */
    CHECK(buf.sample_rate == 48000, "sample rate");

    float peak = 0.0f;
    for (size_t i = 0; i < buf.len; ++i) {
        float a = fabsf(buf.data[i]);
        if (a > peak) peak = a;
    }
    CHECK(peak > 0.99f && peak <= 1.0f, "peak out of range");

    float rms = nanofish_rms(buf.data, buf.len);
    CHECK(rms > 0.6f && rms < 0.75f, "rms unexpected");  /* 正弦波 RMS ≈ 0.707 */

    printf("generated %zu frames @ %u Hz, peak=%.4f rms=%.4f\n", buf.len,
           buf.sample_rate, peak, rms);

    nanofish_free_audio(&buf);
    CHECK(buf.data == NULL && buf.len == 0, "buffer not cleared");
    nanofish_free_audio(NULL); /* 空操作 */

    /* 错误路径：非法参数不应污染缓冲区 */
    NfAudioBuffer bad = {0};
    CHECK(nanofish_generate_sine(-1.0f, 48000, 10, &bad) ==
              NF_ERR_INVALID_ARGUMENT, "negative freq accepted");
    CHECK(bad.data == NULL, "bad arg wrote data");
    printf("last_error: %s\n", nanofish_last_error());

    printf("C smoke test OK\n");
    return 0;
}