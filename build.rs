use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=app.ico");
    if env::var("TARGET").unwrap() != "x86_64-pc-windows-gnu" {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let icon = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("app.ico");
    let icon = icon.to_string_lossy().replace('\\', "/");
    let version = env!("CARGO_PKG_VERSION");
    let numbers = version.replace('.', ",");
    let rc = out.join("app.rc");
    let obj = out.join("app.res.o");
    fs::write(
        &rc,
        format!(
            r#"
1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904b0"
  BEGIN
   VALUE "FileDescription", "SimpleVPN"
   VALUE "ProductName", "SimpleVPN"
   VALUE "OriginalFilename", "SimpleVPN.exe"
   VALUE "FileVersion", "{version}.0"
   VALUE "ProductVersion", "{version}"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409, 1200
 END
END
"#
        ),
    )
    .unwrap();
    let status = Command::new("x86_64-w64-mingw32-windres")
        .arg("--input")
        .arg(rc)
        .arg("--output-format=coff")
        .arg("--output")
        .arg(&obj)
        .status()
        .expect("MinGW windres is required");
    assert!(status.success(), "could not compile Windows resources");
    println!("cargo:rustc-link-arg={}", obj.display());
}
