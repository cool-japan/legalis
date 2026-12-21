//! Embedded images.
//!
//! Derived from resvg 0.51.0 (<https://github.com/linebender/resvg>):
//! `src/image.rs`, Copyright 2018 the Resvg Authors.
//! resvg is offered under a choice of two licences; this file uses it under
//! the Apache License, Version 2.0 (SPDX: Apache-2.0), whose text is in the
//! LICENSE file at the root of the legalis repository.
//!
//! Modified for legalis-viz: PNG data is decoded with `oxiarc-png` instead of
//! tiny-skia's PNG codec, and undecodable images and pixmap allocation
//! failures are typed `VizError` results instead of log messages. Nested SVG
//! documents are rendered recursively. JPEG, GIF and WebP data would each
//! need another decoder, so they are reported as errors rather than dropped
//! from the output.

use super::{new_pixmap, render_error, render_tree};
use crate::VizResult;

pub(crate) fn render(
    image: &usvg::Image,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    if !image.is_visible() {
        return Ok(());
    }
    match image.kind() {
        usvg::ImageKind::SVG(tree) => render_vector(tree, transform, pixmap),
        usvg::ImageKind::PNG(data) => {
            let raster = decode_png(data)?;
            draw_raster(&raster, image.rendering_mode(), transform, pixmap);
            Ok(())
        }
        usvg::ImageKind::JPEG(_) => Err(unsupported(image, "JPEG")),
        usvg::ImageKind::GIF(_) => Err(unsupported(image, "GIF")),
        usvg::ImageKind::WEBP(_) => Err(unsupported(image, "WebP")),
    }
}

fn unsupported(image: &usvg::Image, format: &str) -> crate::VizError {
    render_error(format!(
        "embedded {format} images are not supported by the PNG rasteriser (image '{}'); \
         only PNG and SVG images can be embedded",
        image.id()
    ))
}

fn render_vector(
    tree: &usvg::Tree,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    let mut sub_pixmap = new_pixmap(pixmap.width(), pixmap.height())?;
    render_tree(tree, transform, &mut sub_pixmap.as_mut())?;
    pixmap.draw_pixmap(
        0,
        0,
        sub_pixmap.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        tiny_skia::Transform::default(),
        None,
    );
    Ok(())
}

/// Decodes PNG data into a premultiplied tiny-skia pixmap.
pub(crate) fn decode_png(data: &[u8]) -> VizResult<tiny_skia::Pixmap> {
    let decode_error = |e: oxiarc_png::DecodingError| {
        render_error(format!("failed to decode an embedded PNG image: {e}"))
    };
    let image = oxiarc_png::decode(data).map_err(decode_error)?;
    let rgba = image.to_rgba8().map_err(decode_error)?;
    let mut pixmap = new_pixmap(image.width, image.height)?;
    for (dst, src) in pixmap.pixels_mut().iter_mut().zip(rgba.chunks_exact(4)) {
        *dst = tiny_skia::ColorU8::from_rgba(src[0], src[1], src[2], src[3]).premultiply();
    }
    Ok(pixmap)
}

fn draw_raster(
    raster: &tiny_skia::Pixmap,
    rendering_mode: usvg::ImageRendering,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) {
    let Some(rect) =
        tiny_skia::Rect::from_xywh(0.0, 0.0, raster.width() as f32, raster.height() as f32)
    else {
        return;
    };
    let quality = match rendering_mode {
        usvg::ImageRendering::OptimizeQuality | usvg::ImageRendering::HighQuality => {
            tiny_skia::FilterQuality::Bicubic
        }
        usvg::ImageRendering::Smooth => tiny_skia::FilterQuality::Bilinear,
        usvg::ImageRendering::OptimizeSpeed
        | usvg::ImageRendering::CrispEdges
        | usvg::ImageRendering::Pixelated => tiny_skia::FilterQuality::Nearest,
    };
    let paint = tiny_skia::Paint {
        shader: tiny_skia::Pattern::new(
            raster.as_ref(),
            tiny_skia::SpreadMode::Pad,
            quality,
            1.0,
            tiny_skia::Transform::default(),
        ),
        ..tiny_skia::Paint::default()
    };
    pixmap.fill_rect(rect, &paint, transform, None);
}
