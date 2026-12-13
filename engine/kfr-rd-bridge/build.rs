use std::{env, path::PathBuf};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let vcpkg = env::var_os("VCPKG_ROOT").expect("未设置 VCPKG_ROOT");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        arch => panic!("Windows Moonlight 解码器不支持目标架构 {arch:?}"),
    };
    let packages = PathBuf::from(vcpkg)
        .join("installed")
        .join(format!("{arch}-windows-static"));
    println!("cargo:rerun-if-env-changed=VCPKG_ROOT");
    println!("cargo:rerun-if-changed=src/session_ui/moonlight_av1.cpp");
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .static_crt(true)
        .include(packages.join("include"))
        .file("src/session_ui/moonlight_av1.cpp")
        .compile("kfr_moonlight_av1");
    println!(
        "cargo:rustc-link-search=native={}",
        packages.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=avcodec");
    println!("cargo:rustc-link-lib=static=avutil");
    println!("cargo:rustc-link-lib=d3d11");
    println!("cargo:rustc-link-lib=dxgi");
}
