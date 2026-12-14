//! Tests for the built-in SVG rasteriser that backs the `png-export` feature.
//!
//! The rasteriser draws a `usvg::Tree` with `tiny-skia` directly (no `resvg`,
//! so neither the `png` crate nor `flate2` is compiled in). These tests check
//! every kind of node it supports and that unsupported content is a typed
//! error rather than a silently incomplete image.

use crate::functions::svg_to_png;
use crate::{DecisionTree, DependencyGraph, VizError};
use legalis_core::{Effect, EffectType, Statute};
use oxiarc_png::{BitDepth, ColorType, Encoder, decode_rgba8};

fn render_rgba(svg: &str) -> (u32, u32, Vec<u8>) {
    let bytes = svg_to_png(svg).expect("render");
    let img = decode_rgba8(&bytes).expect("decode");
    let rgba = img.to_rgba8().expect("rgba");
    (img.width, img.height, rgba)
}

fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn near(actual: u8, expected: u8, tolerance: u8) -> bool {
    actual.abs_diff(expected) <= tolerance
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, width, height);
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(rgba).expect("data");
    writer.finish().expect("finish");
    out
}

#[test]
fn group_opacity_is_composited_as_a_layer() {
    // Two overlapping opaque rects inside a 50% group: an isolated layer gives
    // a uniform 50% alpha, per-shape opacity would give 75% where they overlap.
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2">
<g opacity="0.5"><rect width="4" height="2" fill="#0000ff"/><rect width="2" height="2" fill="#0000ff"/></g>
</svg>"##;
    let (w, _, rgba) = render_rgba(svg);
    for x in 0..4 {
        let p = pixel(&rgba, w, x, 0);
        assert!(near(p[3], 128, 1), "alpha at x={x} was {}", p[3]);
        assert!(p[2] >= 253, "blue at x={x} was {}", p[2]);
    }
}

#[test]
fn clip_path_limits_drawing() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2">
<clipPath id="c"><rect width="2" height="2"/></clipPath>
<rect width="4" height="2" fill="#00ff00" clip-path="url(#c)"/>
</svg>"##;
    let (w, _, rgba) = render_rgba(svg);
    assert_eq!(pixel(&rgba, w, 0, 0), [0, 255, 0, 255]);
    assert_eq!(pixel(&rgba, w, 3, 1)[3], 0);
}

#[test]
fn luminance_mask_is_applied() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2">
<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="4" height="2">
<rect width="2" height="2" fill="#ffffff"/><rect x="2" width="2" height="2" fill="#000000"/>
</mask>
<rect width="4" height="2" fill="#ff0000" mask="url(#m)"/>
</svg>"##;
    let (w, _, rgba) = render_rgba(svg);
    assert_eq!(pixel(&rgba, w, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&rgba, w, 3, 0)[3], 0);
}

#[test]
fn linear_gradient_runs_from_first_to_last_stop() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="1">
<linearGradient id="g" x1="0" x2="1" y1="0" y2="0">
<stop offset="0" stop-color="#000000"/><stop offset="1" stop-color="#ffffff"/>
</linearGradient>
<rect width="64" height="1" fill="url(#g)"/>
</svg>"##;
    let (w, _, rgba) = render_rgba(svg);
    let left = pixel(&rgba, w, 0, 0);
    let right = pixel(&rgba, w, 63, 0);
    let middle = pixel(&rgba, w, 32, 0);
    assert!(left[0] < 10, "left was {left:?}");
    assert!(right[0] > 245, "right was {right:?}");
    assert!(near(middle[0], 128, 8), "middle was {middle:?}");
    assert_eq!(left[3], 255);
}

#[test]
fn stroke_is_drawn() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">
<line x1="0" y1="4" x2="8" y2="4" stroke="#ff00ff" stroke-width="2"/>
</svg>"##;
    let (w, _, rgba) = render_rgba(svg);
    assert_eq!(pixel(&rgba, w, 4, 3), [255, 0, 255, 255]);
    assert_eq!(pixel(&rgba, w, 4, 0)[3], 0);
}

#[test]
fn embedded_png_image_is_decoded_with_oxiarc_png() {
    // 2x1: opaque red, then green at 50% straight alpha.
    let png = encode_png(2, 1, &[255, 0, 0, 255, 0, 255, 0, 128]);
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="2" height="1">
<image width="2" height="1" image-rendering="pixelated" xlink:href="data:image/png;base64,{}"/>
</svg>"##,
        base64(&png)
    );
    let (w, _, rgba) = render_rgba(&svg);
    assert_eq!(pixel(&rgba, w, 0, 0), [255, 0, 0, 255]);
    let p = pixel(&rgba, w, 1, 0);
    assert!(p[1] >= 253, "green was {p:?}");
    assert!(near(p[3], 128, 1), "alpha was {p:?}");
}

#[test]
fn embedded_svg_image_is_rendered() {
    let inner = r##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="#0000ff"/></svg>"##;
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="2">
<image x="2" width="2" height="2" xlink:href="data:image/svg+xml;base64,{}"/>
</svg>"##,
        base64(inner.as_bytes())
    );
    let (w, _, rgba) = render_rgba(&svg);
    assert_eq!(pixel(&rgba, w, 0, 0)[3], 0);
    assert_eq!(pixel(&rgba, w, 3, 1), [0, 0, 255, 255]);
}

#[test]
fn embedded_gif_image_is_a_typed_error() {
    // Smallest valid GIF89a (1x1, one transparent pixel).
    let gif: [u8; 43] = [
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xff, 0xff, 0xff, 0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b,
    ];
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="1" height="1">
<image width="1" height="1" xlink:href="data:image/gif;base64,{}"/>
</svg>"##,
        base64(&gif)
    );
    match svg_to_png(&svg) {
        Err(VizError::RenderError(msg)) => assert!(msg.contains("GIF"), "message was {msg}"),
        other => panic!("expected a RenderError, got {other:?}"),
    }
}

#[test]
fn filters_are_a_typed_error() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
<filter id="f"><feGaussianBlur stdDeviation="1"/></filter>
<rect width="4" height="4" fill="#000000" filter="url(#f)"/>
</svg>"##;
    match svg_to_png(svg) {
        Err(VizError::RenderError(msg)) => assert!(msg.contains("filter"), "message was {msg}"),
        other => panic!("expected a RenderError, got {other:?}"),
    }
}

#[test]
fn decision_tree_png_decodes_and_has_content() {
    let statute = Statute::new(
        "test",
        "Test Statute",
        Effect::new(EffectType::Grant, "Test effect"),
    );
    let tree = DecisionTree::from_statute(&statute).expect("tree");
    let bytes = tree.to_png().expect("png");
    let img = decode_rgba8(&bytes).expect("decode");
    assert!(img.width > 0 && img.height > 0);
    let rgba = img.to_rgba8().expect("rgba");
    assert!(rgba.chunks_exact(4).any(|p| p[3] == 255));
}

#[test]
fn dependency_graph_png_decodes_and_has_content() {
    let mut graph = DependencyGraph::new();
    graph.add_dependency("statute-a", "statute-b", "references");
    let bytes = graph.to_png().expect("png");
    let img = decode_rgba8(&bytes).expect("decode");
    assert!(img.width > 0 && img.height > 0);
    let rgba = img.to_rgba8().expect("rgba");
    assert!(rgba.chunks_exact(4).any(|p| p[3] == 255));
}
