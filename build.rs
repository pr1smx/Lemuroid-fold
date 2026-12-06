use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon_64.rgba");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let rc_path = manifest_dir.join("assets").join("app.rc");
    let ico_path = manifest_dir.join("assets").join("icon.ico");
    if !rc_path.exists() || !ico_path.exists() {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        // LLVM-MinGW / MinGW windres compiles .rc -> COFF .o/.res object linked directly into exe
        let obj_path = out_dir.join("lanretro_icon.o");
        let windres_candidates = ["x86_64-w64-mingw32-windres", "windres", "llvm-windres"];
        for tool in windres_candidates {
            let status = Command::new(tool)
                .args([
                    "-I",
                    manifest_dir.join("assets").to_str().unwrap(),
                    rc_path.to_str().unwrap(),
                    "-O",
                    "coff",
                    "-o",
                    obj_path.to_str().unwrap(),
                ])
                .status();
            if let Ok(st) = status {
                if st.success() {
                    println!("cargo:rustc-link-arg={}", obj_path.display());
                    return;
                }
            }
        }
        println!("cargo:warning=windres not found; exe icon resource skipped");
    } else if target_env == "msvc" {
        let res_path = out_dir.join("lanretro_icon.res");
        if let Ok(st) = Command::new("rc.exe")
            .args([
                "/I",
                manifest_dir.join("assets").to_str().unwrap(),
                "/fo",
                res_path.to_str().unwrap(),
                rc_path.to_str().unwrap(),
            ])
            .status()
        {
            if st.success() {
                println!("cargo:rustc-link-arg={}", res_path.display());
            }
        }
    }
}
