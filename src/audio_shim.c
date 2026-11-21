// miniaudio 的最小封装：一个播放设备 + 一个 SPSC 环形缓冲。
// Rust 侧通过 player.rs 调用，C# 再通过 FFI 使用。
#define MINIAUDIO_IMPLEMENTATION
#include "miniaudio.h"

#include <stdlib.h>
#include <string.h>

typedef struct mf_player {
    ma_device device;
    ma_pcm_rb rb;
    ma_uint32 channels;
    ma_uint32 sample_rate;
    ma_uint64 frames_consumed;
    int is_null_backend;
    int started;
    int valid;
} mf_player;

static void mf_data_callback(ma_device *dev, void *out, const void *in, ma_uint32 frames) {
    mf_player *p = (mf_player *)dev->pUserData;
    float *dst = (float *)out;
    ma_uint32 done = 0;
    (void)in;

    while (done < frames) {
        ma_uint32 want = frames - done;
        void *read = NULL;
        if (ma_pcm_rb_available_read(&p->rb) == 0) {
            break;
        }
        if (ma_pcm_rb_acquire_read(&p->rb, &want, &read) != MA_SUCCESS) {
            break;
        }
        memcpy(dst + (size_t)done * p->channels, read, (size_t)want * p->channels * sizeof(float));
        ma_pcm_rb_commit_read(&p->rb, want);
        done += want;
        p->frames_consumed += want;
    }

    if (done < frames) {
        memset(dst + (size_t)done * p->channels, 0, (size_t)(frames - done) * p->channels * sizeof(float));
    }
}

mf_player *mf_player_create(unsigned sample_rate, unsigned channels, unsigned buffer_ms) {
    if (channels == 0 || sample_rate < 8000) {
        return NULL;
    }
    mf_player *p = (mf_player *)calloc(1, sizeof(mf_player));
    if (!p) {
        return NULL;
    }
    p->channels = channels;
    p->sample_rate = sample_rate;

    ma_device_config cfg = ma_device_config_init(ma_device_type_playback);
    cfg.playback.format = ma_format_f32;
    cfg.playback.channels = channels;
    cfg.sampleRate = sample_rate;
    cfg.dataCallback = mf_data_callback;
    cfg.pUserData = p;
    // 手机端给足缓冲，避免欠载造成"鬼畜"/爆音
    cfg.periodSizeInFrames = 1024;
    cfg.periods = 4;

    ma_result rc = ma_device_init(NULL, &cfg, &p->device);
    if (rc != MA_SUCCESS) {
        // 没有声卡（CI / proot / 服务端）时退回 null 后端：
        // 回调仍按真实时钟消耗数据，播放头与队列逻辑可以照常测试。
        ma_backend null_backend[1] = { ma_backend_null };
        rc = ma_device_init_ex(null_backend, 1, NULL, &cfg, &p->device);
        if (rc != MA_SUCCESS) {
            free(p);
            return NULL;
        }
        p->is_null_backend = 1;
    }

    ma_uint32 rb_frames = sample_rate * (buffer_ms ? buffer_ms : 1000) / 1000;
    if (ma_pcm_rb_init(ma_format_f32, channels, rb_frames, NULL, NULL, &p->rb) != MA_SUCCESS) {
        ma_device_uninit(&p->device);
        free(p);
        return NULL;
    }

    p->valid = 1;
    return p;
}

int mf_player_start(mf_player *p) {
    if (!p || !p->valid) return -1;
    if (p->started) return 0;
    if (ma_device_start(&p->device) != MA_SUCCESS) return -2;
    p->started = 1;
    return 0;
}

void mf_player_stop(mf_player *p) {
    if (!p || !p->valid || !p->started) return;
    ma_device_stop(&p->device);
    p->started = 0;
}

void mf_player_destroy(mf_player *p) {
    if (!p) return;
    if (p->valid) {
        mf_player_stop(p);
        ma_pcm_rb_uninit(&p->rb);
        ma_device_uninit(&p->device);
    }
    free(p);
}

/* 返回实际写入的帧数（环形缓冲满时可能小于 frames） */
unsigned mf_player_push(mf_player *p, const float *data, unsigned frames) {
    if (!p || !p->valid || !data || frames == 0) return 0;
    ma_uint32 written = 0;
    while (written < frames) {
        ma_uint32 want = frames - written;
        void *write = NULL;
        if (ma_pcm_rb_available_write(&p->rb) == 0) break;
        if (ma_pcm_rb_acquire_write(&p->rb, &want, &write) != MA_SUCCESS) break;
        memcpy(write, data + (size_t)written * p->channels, (size_t)want * p->channels * sizeof(float));
        ma_pcm_rb_commit_write(&p->rb, want);
        written += want;
    }
    return written;
}

unsigned mf_player_queued_frames(mf_player *p) {
    if (!p || !p->valid) return 0;
    return (unsigned)ma_pcm_rb_available_read(&p->rb);
}

unsigned long long mf_player_position_frames(mf_player *p) {
    if (!p || !p->valid) return 0;
    return (unsigned long long)p->frames_consumed;
}

int mf_player_is_null(mf_player *p) {
    return p && p->valid ? p->is_null_backend : -1;
}
