/**
 * NanoFish C ABI（Phase 0 / v0.1.0）
 *
 * 与 Rust 侧 src/ffi.rs 的 #[repr(C)] 布局严格对应。
 * 生成时间戳请勿手改此文件，改动需同步核对其余宿主的绑定。
 */
#ifndef NANOFISH_H
#define NANOFISH_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* 返回码 */
#define NF_OK                  0
#define NF_ERR_INVALID_ARGUMENT 1
#define NF_ERR_NULL_POINTER    2

typedef struct NfAudioBuffer {
    float   *data;        /* 由 Rust 分配，宿主只读 */
    size_t   len;         /* 有效样本数 */
    size_t   capacity;    /* 内部容量，free 时使用 */
    uint32_t sample_rate;
} NfAudioBuffer;

/** 引擎版本号，如 "0.1.0"（静态存储） */
const char *nanofish_version(void);

/** 当前线程最近一次错误描述；无错误时返回空串 */
const char *nanofish_last_error(void);

/**
 * 生成单声道正弦波，所有权转移给调用方。
 * @return NF_OK 成功；否则见返回码与 nanofish_last_error()
 */
int32_t nanofish_generate_sine(float freq_hz, uint32_t sample_rate,
                               uint32_t duration_ms, NfAudioBuffer *out);

/** 释放缓冲区并把 out 清零；传 NULL 安全，重复释放未定义 */
void nanofish_free_audio(NfAudioBuffer *out);

/** 计算 RMS（宿主可用来验证 Span 映射内容） */
float nanofish_rms(const float *data, size_t len);

/** 返回 C 字符串字节长度，仅用于 ABI 冒烟测试 */
size_t nanofish_echo_len(const char *s);

#ifdef __cplusplus
}
#endif

#endif /* NANOFISH_H */