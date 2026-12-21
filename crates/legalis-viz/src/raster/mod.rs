//! Built-in SVG rasteriser for the `png-export` feature.
//!
//! Draws a parsed [`usvg::Tree`] onto a [`tiny_skia`] pixmap. This module and
//! `clip.rs`, `image.rs`, `mask.rs` and `paint.rs` are derived from the
//! rendering half of resvg 0.51.0 (<https://github.com/linebender/resvg>).
//! This file is derived from resvg's `src/lib.rs` (Copyright 2017 the Resvg
//! Authors), `src/render.rs` (Copyright 2018 the Resvg Authors) and
//! `src/geom.rs` (Copyright 2023 the Resvg Authors). resvg is offered under a
//! choice of two licences; it is used here under the Apache License,
//! Version 2.0 (SPDX: Apache-2.0), whose text is in the LICENSE file at the
//! root of the legalis repository. `encode.rs` and `text_probe.rs` are not
//! derived from resvg.
//!
//! Modified for legalis-viz so that:
//!
//! * it depends on `tiny-skia` with its `png-format` feature off — resvg
//!   enables that feature unconditionally, which compiled the `png` crate and
//!   `flate2` into every `png-export` build;
//! * embedded PNG images are decoded with the Pure-Rust `oxiarc-png` codec;
//! * content it cannot draw (SVG filter effects, embedded JPEG/GIF/WebP
//!   images) is reported as a [`VizError::RenderError`] instead of being
//!   silently left out of the image;
//! * `unwrap()` calls are replaced by typed `VizError` results.
//!
//! Supported: paths (fill and stroke with solid colours, linear and radial
//! gradients and patterns), groups (transform, opacity, blend modes,
//! isolation), clip paths, masks, text (as the outlines usvg produces from
//! the configured font database) and embedded SVG and PNG images.

mod clip;
mod encode;
mod image;
mod mask;
mod paint;
mod text_probe;

pub(crate) use encode::encode_png;
pub(crate) use text_probe::TextProbe;

use crate::{VizError, VizResult};

/// Renders `tree` onto `pixmap`, using `transform` as the root transform.
pub(crate) fn render_tree(
    tree: &usvg::Tree,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    let needed = full_rect(pixmap.width(), pixmap.height())?;
    let ctx = Context {
        needed_bbox: needed,
    };
    render_nodes(tree.root(), &ctx, transform, pixmap)
}

/// Rendering state shared by a pass over one target pixmap.
pub(crate) struct Context {
    /// The part of the target pixmap that contributes to the final image.
    pub(crate) needed_bbox: tiny_skia::IntRect,
}

/// The whole area of a `width` x `height` pixmap.
pub(crate) fn full_rect(width: u32, height: u32) -> VizResult<tiny_skia::IntRect> {
    tiny_skia::IntRect::from_xywh(0, 0, width, height)
        .ok_or_else(|| render_error(format!("invalid canvas size {width}x{height}")))
}

/// Allocates a transparent pixmap, failing with a typed error.
pub(crate) fn new_pixmap(width: u32, height: u32) -> VizResult<tiny_skia::Pixmap> {
    tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| render_error(format!("failed to allocate a {width}x{height} pixmap")))
}

pub(crate) fn render_error(message: impl Into<String>) -> VizError {
    VizError::RenderError(message.into())
}

pub(crate) fn render_nodes(
    parent: &usvg::Group,
    ctx: &Context,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    for node in parent.children() {
        render_node(node, ctx, transform, pixmap)?;
    }
    Ok(())
}

fn render_node(
    node: &usvg::Node,
    ctx: &Context,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    match node {
        usvg::Node::Group(group) => render_group(group, ctx, transform, pixmap),
        usvg::Node::Path(path) => {
            paint::render_path(path, tiny_skia::BlendMode::SourceOver, transform, pixmap)
        }
        usvg::Node::Image(image) => image::render(image, transform, pixmap),
        usvg::Node::Text(text) => render_group(text.flattened(), ctx, transform, pixmap),
    }
}

fn render_group(
    group: &usvg::Group,
    ctx: &Context,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    if !group.filters().is_empty() {
        return Err(render_error(format!(
            "SVG filter effects are not supported by the PNG rasteriser (group '{}')",
            group.id()
        )));
    }

    let transform = transform.pre_concat(group.transform());

    if !group.should_isolate() {
        return render_nodes(group, ctx, transform, pixmap);
    }

    let Some((layer, ibbox)) = render_layer(group, ctx, transform)? else {
        // Empty or entirely off-canvas group: nothing to draw.
        return Ok(());
    };

    let paint = tiny_skia::Paint {
        shader: tiny_skia::Pattern::new(
            layer.as_ref(),
            tiny_skia::SpreadMode::Pad,
            tiny_skia::FilterQuality::Bilinear,
            group.opacity().get(),
            tiny_skia::Transform::from_translate(ibbox.x() as f32, ibbox.y() as f32),
        ),
        blend_mode: convert_blend_mode(group.blend_mode()),
        anti_alias: true,
        ..tiny_skia::Paint::default()
    };
    let path = tiny_skia::PathBuilder::from_rect(ibbox.to_rect());
    pixmap.fill_path(
        &path,
        &paint,
        tiny_skia::FillRule::Winding,
        tiny_skia::Transform::identity(),
        None,
    );
    Ok(())
}

/// Renders an isolated group into a new layer, returning it and its position,
/// or `None` when the group covers no pixel of the needed area.
fn render_layer(
    group: &usvg::Group,
    ctx: &Context,
    transform: tiny_skia::Transform,
) -> VizResult<Option<(tiny_skia::Pixmap, tiny_skia::IntRect)>> {
    let Some(bbox) = group
        .layer_bounding_box()
        .and_then(|b| b.transform(transform))
        .filter(|b| b.width().is_finite() && b.height().is_finite())
    else {
        return Ok(None);
    };

    // Expand each side outwards by 2px so anti-aliased pixels are not clipped.
    let ibbox = (bbox.x().floor() as i32)
        .checked_sub(2)
        .zip((bbox.y().floor() as i32).checked_sub(2))
        .zip((bbox.width().ceil() as u32).checked_add(4))
        .zip((bbox.height().ceil() as u32).checked_add(4))
        .and_then(|(((x, y), w), h)| tiny_skia::IntRect::from_xywh(x, y, w, h));
    // Every layer pixel only affects the same target pixel, so the parts
    // outside the needed area can be skipped.
    let Some(ibbox) = ibbox.and_then(|r| fit_to_rect(r, ctx.needed_bbox)) else {
        return Ok(None);
    };

    let shift = tiny_skia::Transform::from_translate(-(ibbox.x() as f32), -(ibbox.y() as f32));
    let transform = shift.pre_concat(transform);
    let layer_ctx = Context {
        needed_bbox: full_rect(ibbox.width(), ibbox.height())?,
    };

    let mut sub_pixmap = new_pixmap(ibbox.width(), ibbox.height())?;
    render_nodes(group, &layer_ctx, transform, &mut sub_pixmap.as_mut())?;

    if let Some(clip_path) = group.clip_path() {
        clip::apply(clip_path, transform, &mut sub_pixmap)?;
    }
    if let Some(mask) = group.mask() {
        mask::apply(mask, &layer_ctx, transform, &mut sub_pixmap)?;
    }

    Ok(Some((sub_pixmap, ibbox)))
}

/// Intersects `r` with `bounds`; `None` when they do not overlap.
fn fit_to_rect(r: tiny_skia::IntRect, bounds: tiny_skia::IntRect) -> Option<tiny_skia::IntRect> {
    tiny_skia::IntRect::from_ltrb(
        r.left().max(bounds.left()),
        r.top().max(bounds.top()),
        r.right().min(bounds.right()),
        r.bottom().min(bounds.bottom()),
    )
}

fn convert_blend_mode(mode: usvg::BlendMode) -> tiny_skia::BlendMode {
    match mode {
        usvg::BlendMode::Normal => tiny_skia::BlendMode::SourceOver,
        usvg::BlendMode::Multiply => tiny_skia::BlendMode::Multiply,
        usvg::BlendMode::Screen => tiny_skia::BlendMode::Screen,
        usvg::BlendMode::Overlay => tiny_skia::BlendMode::Overlay,
        usvg::BlendMode::Darken => tiny_skia::BlendMode::Darken,
        usvg::BlendMode::Lighten => tiny_skia::BlendMode::Lighten,
        usvg::BlendMode::ColorDodge => tiny_skia::BlendMode::ColorDodge,
        usvg::BlendMode::ColorBurn => tiny_skia::BlendMode::ColorBurn,
        usvg::BlendMode::HardLight => tiny_skia::BlendMode::HardLight,
        usvg::BlendMode::SoftLight => tiny_skia::BlendMode::SoftLight,
        usvg::BlendMode::Difference => tiny_skia::BlendMode::Difference,
        usvg::BlendMode::Exclusion => tiny_skia::BlendMode::Exclusion,
        usvg::BlendMode::Hue => tiny_skia::BlendMode::Hue,
        usvg::BlendMode::Saturation => tiny_skia::BlendMode::Saturation,
        usvg::BlendMode::Color => tiny_skia::BlendMode::Color,
        usvg::BlendMode::Luminosity => tiny_skia::BlendMode::Luminosity,
        usvg::BlendMode::PlusLighter => tiny_skia::BlendMode::Plus,
    }
}
