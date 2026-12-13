use std::{env, fs, io, path::Path};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let vendor = Path::new("vendor/moonlight-common-c");
    let windows = env::var("CARGO_CFG_TARGET_OS")? == "windows";
    let mut build = cc::Build::new();
    build
        .include(vendor.join("src"))
        .include(vendor.join("enet/include"))
        .include(vendor.join("nanors"))
        .include(vendor.join("nanors/deps"))
        .include(vendor.join("nanors/deps/obl"))
        // openssl-sys 统一处理 OPENSSL_DIR、Homebrew、pkg-config 和 vcpkg。
        .include(env::var_os("DEP_OPENSSL_INCLUDE").ok_or("OpenSSL headers not found")?)
        .define("HAS_SOCKLEN_T", None)
        .define("NDEBUG", None)
        .std("c11")
        .warnings(false)
        .file("src/session_shim.c");
    for dir in ["src", "enet"] {
        let mut paths = fs::read_dir(vendor.join(dir))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        paths.sort();
        for path in paths {
            if path.extension().is_some_and(|ext| ext == "c")
                && path
                    .file_name()
                    .is_none_or(|name| name != if windows { "unix.c" } else { "win32.c" })
            {
                build.file(path);
            }
        }
    }
    for path in ["rs.c", "deps/obl/oblas_common.c", "deps/obl/oblas_lite.c"] {
        build.file(vendor.join("nanors").join(path));
    }
    if windows {
        if env::var("CARGO_CFG_TARGET_FEATURE")
            .is_ok_and(|features| features.split(',').any(|feature| feature == "crt-static"))
        {
            build.static_crt(true);
        }
        let expat = vcpkg::Config::new()
            .cargo_metadata(false)
            .find_package("expat")?;
        build.includes(expat.include_paths);
        if expat.is_static {
            build.define("XML_STATIC", None);
        }
        build.flag_if_supported("/experimental:c11atomics");
    } else {
        build.define("_DEFAULT_SOURCE", None);
        for define in [
            "HAS_FCNTL",
            "HAS_POLL",
            "HAS_GETADDRINFO",
            "HAS_GETNAMEINFO",
            "HAS_INET_PTON",
            "HAS_INET_NTOP",
            "HAS_MSGHDR_FLAGS",
        ] {
            build.define(define, None);
        }
    }
    build.compile("moonlight-common-c");
    if windows {
        vcpkg::find_package("expat")?;
        println!("cargo:rustc-link-lib=ws2_32");
        println!("cargo:rustc-link-lib=winmm");
    } else {
        println!("cargo:rustc-link-lib=expat");
    }
    println!("cargo:rerun-if-changed=src/session_shim.c");
    println!("cargo:rerun-if-changed=vendor/moonlight-common-c");
    Ok(())
}
