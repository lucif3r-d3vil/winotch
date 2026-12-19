//! Embeds the icon and version information (shown in Explorer, Task Manager and Windows' prompts).
fn main() {
    println!("cargo:rerun-if-changed=assets/winotch.ico");
    println!("cargo:rerun-if-changed=build.rs");
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut n: Vec<u32> = ver.split(['.', '-']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    n.resize(3, 0);
    let icon = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets").join("winotch.ico");
    let icon = icon.display().to_string().replace('\\', "\\\\");
    let rc = format!(r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {a},{b},{c},0
PRODUCTVERSION {a},{b},{c},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "lucif3r-d3vil"
      VALUE "FileDescription", "Winotch"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "winotch"
      VALUE "LegalCopyright", "MIT licence"
      VALUE "OriginalFilename", "winotch.exe"
      VALUE "ProductName", "Winotch"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#, a = n[0], b = n[1], c = n[2]);
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("winotch.rc");
    std::fs::write(&out, rc).unwrap();
    let _ = embed_resource::compile(&out, embed_resource::NONE);
}
