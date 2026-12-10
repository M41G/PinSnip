//! Compiles assets/pinsnip.rc (the app icon) with the Windows SDK's rc.exe and links it into the exe.

use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/pinsnip.rc");
    println!("cargo:rerun-if-changed=assets/pinsnip.ico");
    let res = PathBuf::from(env::var("OUT_DIR").unwrap()).join("pinsnip.res");
    let status = Command::new(rc_exe())
        .args(["/nologo", "/i", "assets", "/fo"])
        .arg(&res)
        .arg("assets/pinsnip.rc")
        .status()
        .expect("could not run rc.exe");
    assert!(status.success(), "rc.exe failed");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

// shortcut: looks only in the default Windows 10/11 SDK folder, switch to the embed-resource crate to build elsewhere.
fn rc_exe() -> PathBuf {
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let newest = fs::read_dir(&kits)
        .expect("Windows SDK not found")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("10.") && kits.join(name).join(r"x64\rc.exe").exists())
        .max_by_key(|name| name.split('.').map(|part| part.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>())
        .expect("no rc.exe in the Windows SDK");
    kits.join(newest).join(r"x64\rc.exe")
}
