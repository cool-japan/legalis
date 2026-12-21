//! Clip paths.
//!
//! Derived from resvg 0.51.0 (<https://github.com/linebender/resvg>):
//! `src/clip.rs`, Copyright 2019 the Resvg Authors.
//! resvg is offered under a choice of two licences; this file uses it under
//! the Apache License, Version 2.0 (SPDX: Apache-2.0), whose text is in the
//! LICENSE file at the root of the legalis repository.
//!
//! Modified for legalis-viz: `unwrap()` calls and silently skipped failures
//! were replaced by typed `VizError` results, and pixmaps are allocated
//! through the crate's checked helpers.

use super::{new_pixmap, paint};
use crate::VizResult;

pub(crate) fn apply(
    clip: &usvg::ClipPath,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::Pixmap,
) -> VizResult<()> {
    let mut clip_pixmap = new_pixmap(pixmap.width(), pixmap.height())?;
    clip_pixmap.fill(tiny_skia::Color::BLACK);

    draw_children(
        clip.root(),
        tiny_skia::BlendMode::Clear,
        transform.pre_concat(clip.transform()),
        &mut clip_pixmap.as_mut(),
    )?;

    if let Some(inner) = clip.clip_path() {
        apply(inner, transform, pixmap)?;
    }

    let mut mask = tiny_skia::Mask::from_pixmap(clip_pixmap.as_ref(), tiny_skia::MaskType::Alpha);
    mask.invert();
    pixmap.apply_mask(&mask);
    Ok(())
}

fn draw_children(
    parent: &usvg::Group,
    mode: tiny_skia::BlendMode,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    for child in parent.children() {
        match child {
            usvg::Node::Path(path) => {
                if path.is_visible() {
                    paint::fill_path(path, mode, transform, pixmap)?;
                }
            }
            usvg::Node::Text(text) => {
                draw_children(text.flattened(), mode, transform, pixmap)?;
            }
            usvg::Node::Group(group) => {
                let transform = transform.pre_concat(group.transform());
                if let Some(clip) = group.clip_path() {
                    // A `clipPath` child with its own `clip-path` is drawn on a
                    // separate canvas, clipped, and then merged.
                    clip_group(group, clip, transform, pixmap)?;
                } else {
                    draw_children(group, mode, transform, pixmap)?;
                }
            }
            // Images do not contribute to a clip path's shape.
            usvg::Node::Image(_) => {}
        }
    }
    Ok(())
}

fn clip_group(
    children: &usvg::Group,
    clip: &usvg::ClipPath,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    let mut clip_pixmap = new_pixmap(pixmap.width(), pixmap.height())?;
    draw_children(
        children,
        tiny_skia::BlendMode::SourceOver,
        transform,
        &mut clip_pixmap.as_mut(),
    )?;
    apply(clip, transform, &mut clip_pixmap)?;

    let paint = tiny_skia::PixmapPaint {
        blend_mode: tiny_skia::BlendMode::Xor,
        ..tiny_skia::PixmapPaint::default()
    };
    pixmap.draw_pixmap(
        0,
        0,
        clip_pixmap.as_ref(),
        &paint,
        tiny_skia::Transform::identity(),
        None,
    );
    Ok(())
}
