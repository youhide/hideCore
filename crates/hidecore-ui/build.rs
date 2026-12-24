//! Puts the app's icons and its name into the program, for Windows: the window, the taskbar,
//! Alt+Tab and Explorer take them from there.

use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // Asked for when this runs: checkouts that share a build folder share this program too, and
    // the one it was compiled in may be gone.
    let here = env::var("CARGO_MANIFEST_DIR").expect("Cargo names it");
    let icon = Path::new(&here).join("../../assets/icons/hidecore.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let out = env::var("OUT_DIR").expect("Cargo names it");
    let out = Path::new(&out);
    let icon = icon.display().to_string().replace('\\', "/");
    let version = env!("CARGO_PKG_VERSION");
    let mut numbers: Vec<_> = version
        .split(['.', '-', '+'])
        .map(|part| part.parse::<u16>().unwrap_or(0).to_string())
        .collect();
    numbers.resize(4, "0".to_owned());
    let numbers = numbers.join(",");
    // GPUI takes the icon 1 for its windows. The description is the name that Windows shows in
    // its settings for the tray and in the Task Manager. In the block's name, 0409 is English
    // and 04b0 Unicode.
    let resources = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "hideCore"
      VALUE "ProductName", "hideCore"
      VALUE "OriginalFilename", "hidecore-ui.exe"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 0x04b0
  END
END
"#
    );
    let file = out.join("hidecore-ui.rc");
    fs::write(&file, resources).expect("the output folder can be written to");
    embed_resource::compile(&file, embed_resource::NONE)
        .manifest_required()
        .expect("a compiler for Windows' resources");
}
