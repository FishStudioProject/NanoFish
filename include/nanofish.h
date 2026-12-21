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
#define NF_ERR_IO              3
#define NF_ERR_INTERNAL        4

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

/* ---- UST 加载（Phase 2.1）---- */

typedef struct NfNote {
    uint32_t start_tick;
    uint32_t length_ticks;
    int32_t  note_num;
    uint32_t flags;        /* bit0 = 休止符 */
    uint32_t extras_off;   /* 附加字段在 extras blob 中的偏移 */
    uint32_t extras_len;
    uint8_t  lyric[64];    /* UTF-8，NUL 结尾 */
} NfNote;

typedef struct NfUstData {
    NfNote *notes;         /* Rust 分配，宿主只读 */
    size_t  note_count;
    size_t  capacity;
    float   tempo;
    uint8_t *extras;       /* 所有音符附加行拼接（UTF-8） */
    size_t  extras_len;
    size_t  extras_capacity;
} NfUstData;

/** 读取并解析 UST；成功后必须调用 nanofish_free_ust */
int32_t nanofish_load_ust(const char *path_utf8, NfUstData *out);

/** 保存 UST；extras 为附加字段 blob，原样写回（保留 PBS/Envelope 等） */
int32_t nanofish_save_ust(const char *path_utf8, float tempo,
                          const NfNote *notes, size_t count,
                          const uint8_t *extras, size_t extras_len);

/** 释放音符数组并清零结构体 */
void nanofish_free_ust(NfUstData *data);

/* ---- 音源（oto.ini）---- */

typedef struct NfOtoEntry {
    uint8_t alias[64];
    uint8_t wav[128];
    float   offset_ms;
    float   consonant_ms;
    float   cutoff_ms;
    float   preutterance_ms;
    float   overlap_ms;
} NfOtoEntry;

typedef struct NfOtoBank {
    NfOtoEntry *entries;
    size_t      count;
    size_t      capacity;
} NfOtoBank;

int32_t nanofish_load_oto(const char *path_utf8, NfOtoBank *out);
void    nanofish_free_oto(NfOtoBank *bank);

/* ---- 音源导入与音素器 ---- */

typedef struct NfVoicebank NfVoicebank;

typedef struct NfVoicebankInfo {
    uint8_t name[64];
    uint8_t image[128];
    uint32_t alias_count;
    uint32_t kind;          /* 0=CV 1=VCV 2=CVVC 3=UNKNOWN */
} NfVoicebankInfo;

NfVoicebank *nanofish_voicebank_open(const char *dir_utf8);
int32_t nanofish_voicebank_info(const NfVoicebank *vb, NfVoicebankInfo *out);
/* 返回 0 成功 / 1 未匹配 / 2 缓冲不足 / 3 空指针 */
int32_t nanofish_voicebank_resolve(const NfVoicebank *vb, const char *prev_lyric,
                                   const char *lyric, char *out, size_t cap);
void nanofish_voicebank_free(NfVoicebank *vb);

/* 呼吸音别名（如 "br"），传 NULL 关闭 */
int32_t nanofish_set_breath_alias(const char *alias);

/* ---- ONNX 共振峰推理（编译时启用 ai feature 才有实现）---- */

/* features: 8 个 f32；out: [f1_offset, f2_offset]（Hz，已裁剪到 ±60） */
int32_t nanofish_formant_offsets(const float *features8, float *out2);

/* ---- 渲染 ---- */

/** 渲染整首 UST 为单声道 PCM；成功时 out 由宿主用 nanofish_free_audio 释放 */
int32_t nanofish_render_ust(const char *ust_path, const char *oto_path,
                            const char *voice_dir, uint32_t sample_rate,
                            NfAudioBuffer *out);

/* ---- 音频播放（miniaudio；无声卡时回退 null 后端）---- */

typedef struct NfPlayer NfPlayer;

NfPlayer *nanofish_player_create(uint32_t sample_rate, uint16_t channels);
uint32_t nanofish_player_push(NfPlayer *p, const float *interleaved, uint32_t frames);
int32_t  nanofish_player_start(NfPlayer *p);
void     nanofish_player_stop(NfPlayer *p);
void     nanofish_player_destroy(NfPlayer *p);
uint64_t nanofish_player_position(const NfPlayer *p);
uint32_t nanofish_player_queued(const NfPlayer *p);
int32_t  nanofish_player_is_null(const NfPlayer *p);

/* ---- 内存音符渲染（编辑器实时试听路径，不经过磁盘 UST）---- */

/** 渲染进度回调：(已处理音符数, 总音符数)，在渲染线程里同步调用 */
typedef void (*NfProgressCallback)(size_t done, size_t total);

/**
 * 直接渲染宿主内存里的音符数组 + extras blob。
 * notes 指向 count 个 NfNote；extras 为 UTF-8 附加字段拼接。
 * 成功时 out 由宿主用 nanofish_free_audio 释放。
 */
int32_t nanofish_render_notes(const char *oto_path, const char *voice_dir,
                              uint32_t sample_rate, float tempo,
                              const NfNote *notes, size_t count,
                              const uint8_t *extras, size_t extras_len,
                              NfAudioBuffer *out);

/** 注册渲染进度回调；传 NULL 取消 */
int32_t nanofish_set_progress_callback(NfProgressCallback cb);

/** 最近一次渲染的警告文本（UTF-8，环形队列保留最近 8 条） */
const char *nanofish_last_warnings(void);

/** 返回 C 字符串字节长度，仅用于 ABI 冒烟测试 */
size_t nanofish_echo_len(const char *s);

#ifdef __cplusplus
}
#endif

#endif /* NANOFISH_H */