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
    if cfg!(target_os = "linux") || cfg!(target_os = "android") {
        build.define("MA_NO_JACK", None);
    }
    build.compile("nanofish_audio");

    if cfg!(target_os = "linux") || cfg!(target_os = "android") {
        for lib in ["dl", "pthread", "m"] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    }
}
