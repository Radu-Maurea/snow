//! icongen - rasterize the original snowflake SVG into a multi-resolution
//! Windows `.ico`.
//!
//! Host-only tool. It reads `assets/icon.svg` (hand-authored vector art) and
//! writes `assets/icon.ico` with 16/32/48/256 px variants, each carrying an
//! alpha channel (transparent background).
//!
//! Run from the crate dir: `cargo run` (regenerates ../../assets/icon.ico).
//!
//! Pipeline per size:
//!   usvg::Tree::from_str -> tiny_skia::Pixmap -> resvg::render (uniform scale)
//!   -> demultiply premultiplied alpha -> ico::IconImage::from_rgba_data.
//!
//! resvg renders PREMULTIPLIED alpha; `ico` expects STRAIGHT (un-premultiplied)
//! RGBA, so we demultiply each pixel first or anti-aliased edges look darkened.

use std::path::{Path, PathBuf};

use resvg::tiny_skia;
use resvg::usvg;

/// Target square sizes (pixels) packed into the .ico.
const SIZES: [u32; 4] = [16, 32, 48, 256];

fn main() {
    if let Err(e) = run() {
        eprintln!("icongen error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    // Resolve assets/ relative to this crate so `cargo run` works from the
    // crate directory regardless of the process working directory.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let assets_dir = manifest_dir
        .join("..")
        .join("..")
        .join("assets");
    let svg_path = assets_dir.join("icon.svg");
    let ico_path = assets_dir.join("icon.ico");

    let svg_data = std::fs::read_to_string(&svg_path)
        .map_err(|e| format!("reading {}: {e}", svg_path.display()))?;

    let tree = usvg::Tree::from_str(&svg_data, &usvg::Options::default())
        .map_err(|e| format!("parsing SVG: {e}"))?;

    let src_size = tree.size().to_int_size();
    let (src_w, src_h) = (src_size.width() as f32, src_size.height() as f32);

    let mut icon_dir = ico::IconDir::new(ico::ResourceType::Icon);

    for &size in &SIZES {
        let rgba = render_size(&tree, src_w, src_h, size)?;
        let image = ico::IconImage::from_rgba_data(size, size, rgba);
        let entry = ico::IconDirEntry::encode(&image)
            .map_err(|e| format!("encoding {size}x{size} entry: {e}"))?;
        icon_dir.add_entry(entry);
        println!("rendered {size}x{size}");
    }

    write_ico(&icon_dir, &ico_path)?;
    println!("wrote {} ({} entries)", ico_path.display(), SIZES.len());
    Ok(())
}

/// Render the tree into a `size` x `size` straight-alpha RGBA8 buffer.
fn render_size(
    tree: &usvg::Tree,
    src_w: f32,
    src_h: f32,
    size: u32,
) -> Result<Vec<u8>, String> {
    let mut pixmap = tiny_skia::Pixmap::new(size, size)
        .ok_or_else(|| format!("allocating {size}x{size} pixmap"))?;

    // Uniform scale that maps the source viewBox onto the target square.
    let scale = (size as f32 / src_w).min(size as f32 / src_h);
    let transform = tiny_skia::Transform::from_scale(scale, scale);

    resvg::render(tree, transform, &mut pixmap.as_mut());

    // tiny_skia stores premultiplied RGBA; demultiply to straight RGBA so the
    // `ico` crate (which expects un-premultiplied data) keeps edges bright.
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for px in pixmap.pixels() {
        let a = px.alpha();
        let (r, g, b) = if a == 0 {
            (0, 0, 0)
        } else {
            let demul = |c: u8| ((c as u32 * 255 + (a as u32 / 2)) / a as u32).min(255) as u8;
            (demul(px.red()), demul(px.green()), demul(px.blue()))
        };
        out.extend_from_slice(&[r, g, b, a]);
    }
    Ok(out)
}

fn write_ico(icon_dir: &ico::IconDir, path: &Path) -> Result<(), String> {
    let file = std::fs::File::create(path)
        .map_err(|e| format!("creating {}: {e}", path.display()))?;
    icon_dir
        .write(file)
        .map_err(|e| format!("writing {}: {e}", path.display()))
}
