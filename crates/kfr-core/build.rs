fn main() {
    println!("cargo:rerun-if-changed=native/include/kfr_stream.h");
    println!("cargo:rerun-if-changed=native/src/kfr_stream_stub.c");
    println!("cargo:rerun-if-changed=native/src/kfr_win_codec.cpp");

    let mut stub_build = cc::Build::new();
    stub_build
        .include("native/include")
        .file("native/src/kfr_stream_stub.c");
    if cfg!(target_env = "msvc") {
        stub_build.flag("/utf-8");
    }
    stub_build.compile("kfr_stream");

    #[cfg(target_os = "windows")]
    {
        let mut codec_build = cc::Build::new();
        codec_build
            .cpp(true)
            .std("c++17")
            .include("native/include")
            .file("native/src/kfr_win_codec.cpp");
        if cfg!(target_env = "msvc") {
            codec_build.flag("/utf-8");
        }
        codec_build.compile("kfr_win_codec");

        println!("cargo:rustc-link-lib=mfplat");
        println!("cargo:rustc-link-lib=mfuuid");
        println!("cargo:rustc-link-lib=d3d11");
        println!("cargo:rustc-link-lib=dxgi");
        println!("cargo:rustc-link-lib=ole32");
        println!("cargo:rustc-link-lib=wmcodecdspuuid");
    }
}
