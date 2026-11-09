//! Phase 0.3：验证 rayon 分块并行的收益与正确性。
//!
//! 运行：cargo run --release --example bench_parallel
//! 单线程基准通过“1 线程的 rayon 线程池”获得，保证与并行路径走同一份代码。

use std::time::{Duration, Instant};

use nanofish::audio;

fn main() {
    let sample_rate = 48_000u32;
    let frames = sample_rate as usize * 10; // 10 秒单声道
    let freq = 440.0f32;

    println!("CPU 线程数: {}", std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1));
    println!("样本数: {frames}");

    // 预热：让 rayon 线程池与页缓存就绪
    let _ = audio::sine_wave(freq, sample_rate, frames);

    let single = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("1-thread pool");
    let serial = time(|| {
        single.install(|| std::hint::black_box(audio::sine_wave(freq, sample_rate, frames)));
    });

    let default = time(|| {
        std::hint::black_box(audio::sine_wave(freq, sample_rate, frames));
    });

    let mb = frames as f64 * 4.0 / (1024.0 * 1024.0);
    println!("单线程: {:>8.2} ms  ({:>6.1} MiB/s)", ms(serial), mb / serial.as_secs_f64());
    println!("多线程: {:>8.2} ms  ({:>6.1} MiB/s)", ms(default), mb / default.as_secs_f64());
    println!("加速比: {:.2}x", serial.as_secs_f64() / default.as_secs_f64());

    // 正确性：逐样本一致（相位按绝对帧号计算，分块不影响结果）
    let a = single.install(|| audio::sine_wave(freq, sample_rate, 65_536));
    let b = audio::sine_wave(freq, sample_rate, 65_536);
    assert_eq!(a, b, "并行与串行输出不一致");
    println!("并行/串行逐样本一致性: OK");
}

fn time(f: impl FnOnce()) -> Duration {
    let start = Instant::now();
    f();
    start.elapsed()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}
