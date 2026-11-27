//! Rasterise assets/icon.svg for the platform bundles.
//!
//!   icongen <icon.svg> <out.iconset>   every size a macOS .iconset needs
//!   icongen <icon.svg> <out.ico>       Windows icon (16–256 px, PNG-compressed)
use resvg::{tiny_skia, usvg};

fn render(tree: &usvg::Tree, px: u32) -> tiny_skia::Pixmap {
    let mut pm = tiny_skia::Pixmap::new(px, px).unwrap();
    let s = px as f32 / tree.size().width();
    resvg::render(tree, tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
    pm
}

/// ICO container with PNG payloads (supported since Windows Vista).
fn write_ico(tree: &usvg::Tree, out: &std::path::Path) {
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 128, 256];
    let pngs: Vec<Vec<u8>> = sizes.iter().map(|&px| render(tree, px).encode_png().unwrap()).collect();
    let mut f = Vec::new();
    f.extend(0u16.to_le_bytes()); // reserved
    f.extend(1u16.to_le_bytes()); // type: icon
    f.extend((sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&px, png) in sizes.iter().zip(&pngs) {
        let dim = if px >= 256 { 0 } else { px as u8 }; // 0 means 256
        f.extend([dim, dim, 0, 0]);
        f.extend(1u16.to_le_bytes()); // colour planes
        f.extend(32u16.to_le_bytes()); // bits per pixel
        f.extend((png.len() as u32).to_le_bytes());
        f.extend(offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        f.extend(png);
    }
    std::fs::write(out, f).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (svg, out) = (&args[1], std::path::Path::new(&args[2]));
    let data = std::fs::read(svg).expect("read svg");
    let tree = usvg::Tree::from_data(&data, &usvg::Options::default()).expect("parse svg");
    if out.extension().is_some_and(|e| e == "ico") {
        return write_ico(&tree, out);
    }
    std::fs::create_dir_all(out).unwrap();
    for (base, scale) in [(16, 1), (16, 2), (32, 1), (32, 2), (128, 1), (128, 2), (256, 1), (256, 2), (512, 1), (512, 2)] {
        let name = if scale == 1 { format!("icon_{base}x{base}.png") } else { format!("icon_{base}x{base}@2x.png") };
        render(&tree, base * scale).save_png(out.join(name)).unwrap();
    }
}
