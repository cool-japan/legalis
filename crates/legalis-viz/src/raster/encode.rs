//! PNG encoding of rendered pixmaps with the Pure-Rust `oxiarc-png` codec.

use super::render_error;
use crate::VizResult;

/// Encodes a premultiplied tiny-skia pixmap as a straight-alpha RGBA8 PNG.
///
/// tiny-skia stores premultiplied colour; PNG stores straight (unassociated)
/// alpha, so every pixel is demultiplied before encoding.
pub(crate) fn encode_png(pixmap: &tiny_skia::Pixmap) -> VizResult<Vec<u8>> {
    let mut rgba = Vec::with_capacity(pixmap.pixels().len() * 4);
    for px in pixmap.pixels() {
        let c = px.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    let encode_err =
        |e: oxiarc_png::EncodingError| render_error(format!("Failed to encode PNG: {e}"));
    let mut out = Vec::new();
    let mut encoder = oxiarc_png::Encoder::new(&mut out, pixmap.width(), pixmap.height());
    encoder.set_color(oxiarc_png::ColorType::Rgba);
    encoder.set_depth(oxiarc_png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(encode_err)?;
    writer.write_image_data(&rgba).map_err(encode_err)?;
    writer.finish().map_err(encode_err)?;
    Ok(out)
}
