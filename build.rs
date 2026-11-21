fn main() {
    if std::env::var_os("CARGO_FEATURE_AUDIO").is_none() {
        return;
    }
    println!("cargo:rerun-if-changed=src/audio_shim.c");
    println!("cargo:rerun-if-changed=third_party/miniaudio.h");

    let mut build = cc::Build::new();
    build
        .file("src/audio_shim.c")
        .include("third_party")
        .warnings(false)
        .flag_if_supported("-O2");
    let target_os2 = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os2 == "linux" || target_os2 == "android" {
        build.define("MA_NO_JACK", None);
    }
    build.compile("nanofish_audio");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "android" {
        // Android 的 pthread 合并在 libc 里，没有独立的 libpthread
        for lib in ["dl", "m", "log"] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    } else if target_os == "linux" {
        for lib in ["dl", "pthread", "m"] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    }
}
