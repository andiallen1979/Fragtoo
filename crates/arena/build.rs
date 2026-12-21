use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/install_shim.c");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "linux" {
        panic!("arena install shim currently supports Linux targets only");
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let output = out_dir.join("arena-install-shim.so");
    let compiler = env::var("CC").unwrap_or_else(|_| "cc".into());
    let status = Command::new(&compiler)
        .arg("-shared")
        .arg("-fPIC")
        .arg("-O2")
        .arg("-std=c11")
        .arg("-D_GNU_SOURCE")
        .arg("-Wall")
        .arg("-Wextra")
        .arg("-Werror")
        .arg("-o")
        .arg(&output)
        .arg("src/install_shim.c")
        .arg("-ldl")
        .status()
        .unwrap_or_else(|error| panic!("start C compiler {compiler:?}: {error}"));
    if !status.success() {
        panic!("C compiler failed to build arena install shim: {status}");
    }
    println!("cargo:rustc-env=ARENA_INSTALL_SHIM_PATH={}", output.display());
}
