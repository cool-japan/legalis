//! Tests for the Pure-Rust PNG export path (feature `png-export`).

use crate::functions::svg_to_png;
use oxiarc_png::{ColorType, decode_rgba8};

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// 4x2 image: left half opaque red, right half black at 50% opacity.
const OVERLAY_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2" viewBox="0 0 4 2">
<rect x="0" y="0" width="2" height="2" fill="#ff0000"/>
<rect x="2" y="0" width="2" height="2" fill="#000000" fill-opacity="0.5"/>
</svg>"##;

fn pixel(rgba: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    let i = (y * width + x) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

#[test]
fn png_has_signature_dimensions_and_rgba_type() {
    let bytes = svg_to_png(OVERLAY_SVG).expect("render");
    assert_eq!(&bytes[..8], &PNG_SIGNATURE);
    let img = decode_rgba8(&bytes).expect("decode");
    assert_eq!((img.width, img.height), (4, 2));
    assert_eq!(img.color_type, ColorType::Rgba);
}

#[test]
fn png_pixels_are_demultiplied_straight_alpha() {
    let bytes = svg_to_png(OVERLAY_SVG).expect("render");
    let img = decode_rgba8(&bytes).expect("decode");
    let rgba = img.to_rgba8().expect("rgba");
    assert_eq!(pixel(&rgba, 4, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&rgba, 4, 1, 1), [255, 0, 0, 255]);
    // Black at 50% alpha: premultiplied (0,0,0,128) -> straight (0,0,0,128).
    let p = pixel(&rgba, 4, 3, 0);
    assert_eq!(&p[..3], &[0, 0, 0]);
    assert!((127..=128).contains(&p[3]), "alpha was {}", p[3]);
}

#[test]
fn png_semi_transparent_color_is_not_darkened() {
    // Red at 50% alpha: premultiplied colour is ~128; straight colour must be ~255.
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2">
<rect width="2" height="2" fill="#ff0000" fill-opacity="0.5"/></svg>"##;
    let bytes = svg_to_png(svg).expect("render");
    let rgba = decode_rgba8(&bytes)
        .expect("decode")
        .to_rgba8()
        .expect("rgba");
    let p = pixel(&rgba, 2, 0, 0);
    assert!(p[0] >= 253, "red channel was {}", p[0]);
    assert!((127..=128).contains(&p[3]), "alpha was {}", p[3]);
}

#[test]
fn transparent_background_stays_transparent() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1">
<rect width="1" height="1" fill="#00ff00"/></svg>"##;
    let bytes = svg_to_png(svg).expect("render");
    let rgba = decode_rgba8(&bytes)
        .expect("decode")
        .to_rgba8()
        .expect("rgba");
    assert_eq!(pixel(&rgba, 2, 0, 0), [0, 255, 0, 255]);
    assert_eq!(pixel(&rgba, 2, 1, 0)[3], 0);
}

#[test]
fn invalid_svg_is_an_error() {
    assert!(svg_to_png("this is not svg").is_err());
    assert!(svg_to_png("").is_err());
}

/// usvg is given no fonts, so text cannot be rasterised; the loss must be
/// detected (and logged by `svg_to_png`) instead of passing silently.
#[test]
fn dropped_text_is_detected() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
<rect width="40" height="20" fill="#ffffff"/>
<text x="2" y="15" font-family="sans-serif" font-size="12">Label</text>
</svg>"##;
    let report = crate::functions::render_svg_to_png(svg).expect("render");
    assert!(report.text_dropped, "text without fonts must be reported");
    assert_eq!(&report.png[..8], &PNG_SIGNATURE);
    // svg_to_png still renders the shapes.
    assert!(svg_to_png(svg).is_ok());
}

#[test]
fn svg_without_text_reports_no_loss() {
    let report = crate::functions::render_svg_to_png(OVERLAY_SVG).expect("render");
    assert!(!report.text_dropped);
}
