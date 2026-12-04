fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_FFMPEG_STATIC");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");

    if std::env::var_os("CARGO_FEATURE_FFMPEG_STATIC").is_some() {
        match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
            Ok("macos" | "ios" | "freebsd" | "openbsd" | "netbsd") => {
                println!("cargo:rustc-link-lib=c++");
            }
            Ok("linux") => {
                println!("cargo:rustc-link-lib=stdc++");
            }
            _ => {}
        }
    }
}
