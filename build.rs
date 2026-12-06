use std::env;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/loopexit.rc");
    println!("cargo:rerun-if-changed=assets/logo.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo must set CARGO_CFG_TARGET_OS");
    if target_os != "windows" {
        return;
    }

    let manifest_dir =
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo must set CARGO_MANIFEST_DIR");
    let out_dir = env::var_os("OUT_DIR").expect("Cargo must set OUT_DIR");
    let resource = std::path::PathBuf::from(out_dir).join("loopexit.res");
    let rc = env::var_os("RC").unwrap_or_else(|| "rc.exe".into());
    let status = Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg("loopexit.rc")
        .current_dir(std::path::Path::new(&manifest_dir).join("assets"))
        .status()
        .expect("failed to run the Windows resource compiler (rc.exe)");
    assert!(status.success(), "Windows resource compilation failed");

    println!("cargo:rustc-link-arg-bins={}", resource.display());
}
