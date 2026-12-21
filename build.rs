//! Compiles assets/pinsnip.rc (the app icon) with the Windows SDK's rc.exe and links it into the exe, and trims the exe's headers.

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

    // Smallest file: a bare 64-byte DOS header, no debug info or build metadata, exception tables joined to the constants.
    let stub = res.with_file_name("stub.bin");
    let mut dos_header = [0u8; 64];
    dos_header[..2].copy_from_slice(b"MZ");
    dos_header[2] = 64; // bytes used in the last page
    dos_header[4] = 1; // pages in the file
    dos_header[8] = 4; // header size in 16-byte units
    dos_header[24] = 64; // relocation table offset, 64 marks a Windows exe
    fs::write(&stub, dos_header).unwrap();
    println!("cargo:rustc-link-arg-bins=/STUB:{}", stub.display());
    for option in ["/DEBUG:NONE", "/EMITTOOLVERSIONINFO:NO", "/EMITVOLATILEMETADATA:NO", "/MERGE:.pdata=.rdata"] {
        println!("cargo:rustc-link-arg-bins={option}");
    }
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
