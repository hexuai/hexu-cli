use std::{env, fs, path::PathBuf, process::Command};

#[allow(dead_code)]
#[path = "windows/resource.rs"]
mod win_resource;

fn embed_windows_resources(version: &str) {
    println!("cargo:rerun-if-changed=windows/resource.rs");
    for size in win_resource::ICON_SIZES {
        println!("cargo:rerun-if-changed=assets/icons/{size}x{size}/hexu.png");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let icon_files: Vec<Vec<u8>> = win_resource::ICON_SIZES
        .iter()
        .map(|size| {
            let path = manifest_dir.join(format!("assets/icons/{size}x{size}/hexu.png"));
            fs::read(&path)
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
        })
        .collect();
    let icon_slices: Vec<&[u8]> = icon_files.iter().map(Vec::as_slice).collect();
    let meta = win_resource::VersionMeta {
        version,
        company_name: "hexu",
        product_name: "hexu",
        file_description: "hexu Installer",
        internal_name: "hexu-installer",
        original_filename: "hexu-installer-windows-x64.exe",
    };
    let res = win_resource::build_res(&icon_slices, &meta)
        .expect("Windows installer resource generation should succeed");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let res_path = out.join("hexu-installer.res");
    fs::write(&res_path, &res).expect("OUT_DIR is writable");

    let is_release = env::var("PROFILE").as_deref() == Ok("release");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        if is_release {
            println!("cargo:rustc-link-arg-bin=hexu-installer=/SUBSYSTEM:WINDOWS");
            println!("cargo:rustc-link-arg-bin=hexu-installer=/ENTRY:mainCRTStartup");
        }
        println!("cargo:rustc-link-arg-bin=hexu-installer=/MANIFEST:NO");
        println!(
            "cargo:rustc-link-arg-bin=hexu-installer={}",
            res_path.display()
        );
        return;
    }

    if is_release {
        println!("cargo:rustc-link-arg-bin=hexu-installer=-mwindows");
    }
    let obj_path = out.join("hexu-installer-res.o");
    for tool in ["windres", "llvm-windres", "x86_64-w64-mingw32-windres"] {
        let status = Command::new(tool)
            .args(["-i"])
            .arg(&res_path)
            .args(["-O", "coff", "-o"])
            .arg(&obj_path)
            .status();
        if status.is_ok_and(|s| s.success()) {
            println!(
                "cargo:rustc-link-arg-bin=hexu-installer={}",
                obj_path.display()
            );
            return;
        }
    }
    println!(
        "cargo:warning=could not convert Windows installer resources to COFF: install windres or llvm-windres"
    );
}

fn main() {
    println!("cargo:rerun-if-changed=../VERSION");
    println!("cargo:rerun-if-env-changed=HEXU_RELEASE_TAG");
    let version = include_str!("../VERSION").trim();
    embed_windows_resources(version);
    let tag = env::var("HEXU_RELEASE_TAG").unwrap_or_default();
    let base = format!("hexu-v{version}");
    let matches = tag.strip_prefix(&base).is_some_and(|suffix| {
        suffix.is_empty()
            || suffix.strip_prefix('-').is_some_and(|n| {
                !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
            })
    });
    println!(
        "cargo:rustc-env=HEXU_VERSION={}",
        if matches { &tag } else { version }
    );
}
