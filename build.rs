//! Toolchain Rust `windows-gnu` tanpa MinGW lengkap tidak punya `libshlwapi.a`
//! (dibutuhkan crate `webbrowser` lewat eframe). Script ini membuatnya otomatis
//! dengan `rust-lld` bawaan Rust, jadi tidak perlu memasang MinGW/MSYS2.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "gnu" {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let def = out.join("shlwapi.def");
    let lib = out.join("libshlwapi.a");
    std::fs::write(&def, "LIBRARY shlwapi.dll\nEXPORTS\n    AssocQueryStringW\n").unwrap();

    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let sysroot = Command::new(rustc).args(["--print", "sysroot"]).output().ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let Some(sysroot) = sysroot else { return };
    let target = std::env::var("TARGET").unwrap();
    let lld = PathBuf::from(sysroot).join("lib/rustlib").join(&target).join("bin/rust-lld.exe");
    if !lld.exists() {
        return; // biarkan linker sistem (MinGW lengkap) yang menangani
    }
    let ok = Command::new(&lld)
        .args(["-flavor", "link", "/lib", "/machine:x64"])
        .arg(format!("/def:{}", def.display()))
        .arg(format!("/out:{}", lib.display()))
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-search=native={}", out.display());
    } else {
        println!("cargo:warning=Gagal membuat libshlwapi.a dengan rust-lld");
    }
}
