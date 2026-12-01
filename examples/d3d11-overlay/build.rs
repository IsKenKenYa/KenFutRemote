fn main() {
    println!("cargo:rerun-if-changed=native");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let output = cmake::build("native");
    println!(
        "cargo:rustc-link-search=native={}",
        output.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=kfr_overlay");
    for library in ["d3d11", "dxgi", "dxguid", "d3dcompiler", "user32", "uuid"] {
        println!("cargo:rustc-link-lib={library}");
    }
}
