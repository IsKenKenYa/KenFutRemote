fn main() {
    println!("cargo:rerun-if-changed=native/include/kfr_stream.h");
    println!("cargo:rerun-if-changed=native/src/kfr_stream_stub.c");
    println!("cargo:rerun-if-changed=native/src/kfr_win_codec.cpp");

    cc::Build::new()
        .include("native/include")
        .file("native/src/kfr_stream_stub.c")
        .compile("kfr_stream");

    #[cfg(target_os = "windows")]
    {
        cc::Build::new()
            .cpp(true)
            .std("c++17")
            .include("native/include")
            .file("native/src/kfr_win_codec.cpp")
            .compile("kfr_win_codec");

        println!("cargo:rustc-link-lib=mfplat");
        println!("cargo:rustc-link-lib=mfuuid");
        println!("cargo:rustc-link-lib=d3d11");
        println!("cargo:rustc-link-lib=dxgi");
        println!("cargo:rustc-link-lib=ole32");
        println!("cargo:rustc-link-lib=wmcodecdspuuid");
    }
}
