//! A project's avatar as one small PNG, for the phone app: core
//! `remote::launch` publishes it beside the project's launch list as
//! `icon.png`. Rendered here because the app already decodes every format
//! an avatar comes in — the SVG half through resvg (iced's `svg`), the
//! raster half (PNG, ICO, WebP, JPEG…) through `image` (iced's `image`) —
//! so the phone draws a plain PNG and never needs a decoder of its own.

use std::path::Path;

/// `path` fitted into a `px` square, aspect kept, as PNG bytes. `None` when
/// the file cannot be read or decoded; the phone then shows the initials,
/// as the sidebar does.
pub fn render(path: &Path, px: u32) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    if crate::widgets::is_svg(path) {
        svg(&bytes, px)
    } else {
        raster(&bytes, px)
    }
}

fn svg(bytes: &[u8], px: u32) -> Option<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = px as f32 / size.width().max(size.height());
    // Centred in the square, as the sidebar centres it.
    let dx = (px as f32 - size.width() * scale) / 2.0;
    let dy = (px as f32 - size.height() * scale) / 2.0;
    let mut pixmap = tiny_skia::Pixmap::new(px, px)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, dx, dy),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().ok()
}

fn raster(bytes: &[u8], px: u32) -> Option<Vec<u8>> {
    // An ICO holds several sizes; `image` decodes the largest.
    let mut img = image::load_from_memory(bytes).ok()?;
    if img.width() > px || img.height() > px {
        img = img.resize(px, px, image::imageops::FilterType::Lanczos3);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(png: &[u8]) -> image::RgbaImage {
        image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .unwrap()
            .to_rgba8()
    }

    #[test]
    fn an_svg_fills_the_square_centred() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logo.svg");
        // Twice as wide as tall: fitted to the width, centred vertically.
        std::fs::write(
            &path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="#ff0000"/></svg>"##,
        )
        .unwrap();
        let img = decoded(&render(&path, 96).unwrap());
        assert_eq!(img.dimensions(), (96, 96));
        assert_eq!(img.get_pixel(48, 48).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(48, 5).0[3], 0, "transparent above");
        assert_eq!(img.get_pixel(48, 90).0[3], 0, "transparent below");
    }

    #[test]
    fn a_large_raster_shrinks_and_a_small_one_keeps_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.png");
        image::RgbaImage::from_pixel(400, 200, image::Rgba([0, 0, 255, 255]))
            .save(&big)
            .unwrap();
        assert_eq!(decoded(&render(&big, 96).unwrap()).dimensions(), (96, 48));
        let small = dir.path().join("small.png");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 255, 255]))
            .save(&small)
            .unwrap();
        assert_eq!(decoded(&render(&small, 96).unwrap()).dimensions(), (32, 32));
    }

    #[test]
    fn what_cannot_be_decoded_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.png");
        std::fs::write(&path, b"not an image").unwrap();
        assert!(render(&path, 96).is_none());
        assert!(render(&dir.path().join("missing.svg"), 96).is_none());
    }
}
