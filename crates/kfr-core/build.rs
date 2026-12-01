fn main() {
    println!("cargo:rerun-if-changed=native/include/kfr_stream.h");
    println!("cargo:rerun-if-changed=native/src/kfr_stream_stub.c");

    cc::Build::new()
        .include("native/include")
        .file("native/src/kfr_stream_stub.c")
        .compile("kfr_stream");
}
