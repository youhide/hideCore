//! Puts the app's icons and its name into the program, for Windows: the window, the taskbar,
//! Alt+Tab, the tray and Explorer take them from there.

use std::path::Path;
use std::{env, fs};

/// The tray's icon at 100, 125, 150, 175, 200, 250 and 300%.
const TRAY_SIZES: [u32; 7] = [16, 20, 24, 28, 32, 40, 48];

/// The logo's cells, as in `assets/icons/menu-bar.svg`: the middle of each, and its color. No
/// program is told the taskbar's color, so these are seen on a light one and on a dark one.
const CELLS: [([f64; 2], [u8; 3]); 3] = [
    ([403.8, 440.], [0x3f, 0x8a, 0xac]),
    ([620.2, 440.], [0x5f, 0x83, 0xe0]),
    ([512., 627.], [0x8a, 0x72, 0xf0]),
];
/// From the middle of a cell to its sides, and of the last one's hole.
const CELL: f64 = 96.;
const HOLE: f64 = 34.;
/// What of the drawing shows.
const CORNER: [f64; 2] = [290., 311.];
const SIDE: f64 = 444.;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons/hidecore.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let out = env::var("OUT_DIR").expect("Cargo names it");
    let out = Path::new(&out);
    let tray = out.join("tray.ico");
    fs::write(&tray, ico(&TRAY_SIZES)).expect("the output folder can be written to");
    let [icon, tray] = [&icon, &tray].map(|file| file.display().to_string().replace('\\', "/"));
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
2 ICON "{tray}"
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

/// Whether a point is in the cell around `middle`, which stands on a corner.
fn is_in(point: [f64; 2], middle: [f64; 2], to_side: f64) -> bool {
    let [x, y] = [0, 1].map(|axis| (point[axis] - middle[axis]).abs());
    x <= to_side && x / 2. + y * 0.75_f64.sqrt() <= to_side
}

/// The color of a pixel, as blue, green, red and how much of it is covered.
fn pixel(x: u32, y: u32, size: u32) -> [u8; 4] {
    const FINE: u32 = 16;
    let at = |pixel: u32, part: u32, corner: f64| {
        let place = f64::from(pixel * FINE + part) + 0.5;
        corner + place * SIDE / f64::from(size * FINE)
    };
    let mut sum = [0; 3];
    let mut covered = 0;
    for part in 0..FINE * FINE {
        let point = [at(x, part % FINE, CORNER[0]), at(y, part / FINE, CORNER[1])];
        let cell = CELLS.iter().find(|(middle, _)| is_in(point, *middle, CELL));
        if let Some((_, color)) = cell
            && !is_in(point, CELLS[2].0, HOLE)
        {
            covered += 1;
            for (sum, part) in sum.iter_mut().zip(color) {
                *sum += u32::from(*part);
            }
        }
    }
    let [red, green, blue] = sum.map(|sum| (sum / covered.max(1)) as u8);
    let alpha = (covered * 255 / (FINE * FINE)) as u8;
    [blue, green, red, alpha]
}

/// The tray's icon in a file, as Windows has them: a list of the images, then each.
fn ico(sizes: &[u32]) -> Vec<u8> {
    let images = sizes.iter().map(|&size| {
        // Its size, twice the height for the mask that follows, one plane of 32 bits.
        let mut image: Vec<u8> = [40, size, size * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let rows = (0..size).rev();
        image.extend(rows.flat_map(|y| (0..size).flat_map(move |x| pixel(x, y, size))));
        // Nothing is masked: the colors say how much shows.
        image.resize(image.len() + (size.div_ceil(32) * 4 * size) as usize, 0);
        image
    });
    let images: Vec<_> = images.collect();
    let mut file: Vec<u8> = [0, 1, sizes.len() as u16]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut offset = 6 + 16 * sizes.len();
    for (size, image) in sizes.iter().zip(&images) {
        file.extend([*size as u8, *size as u8, 0, 0, 1, 0, 32, 0]);
        file.extend((image.len() as u32).to_le_bytes());
        file.extend((offset as u32).to_le_bytes());
        offset += image.len();
    }
    file.extend(images.into_iter().flatten());
    file
}
