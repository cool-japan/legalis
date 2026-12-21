//! Path filling and stroking.
//!
//! Derived from resvg 0.51.0 (<https://github.com/linebender/resvg>):
//! `src/path.rs`, Copyright 2019 the Resvg Authors.
//! resvg is offered under a choice of two licences; this file uses it under
//! the Apache License, Version 2.0 (SPDX: Apache-2.0), whose text is in the
//! LICENSE file at the root of the legalis repository.
//!
//! Modified for legalis-viz: `unwrap()` calls and silently skipped failures
//! were replaced by typed `VizError` results, and pixmaps are allocated
//! through the crate's checked helpers.

use super::{Context, full_rect, new_pixmap, render_nodes};
use crate::VizResult;

pub(crate) fn render_path(
    path: &usvg::Path,
    blend_mode: tiny_skia::BlendMode,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    if !path.is_visible() {
        return Ok(());
    }
    if path.paint_order() == usvg::PaintOrder::FillAndStroke {
        fill_path(path, blend_mode, transform, pixmap)?;
        stroke_path(path, blend_mode, transform, pixmap)
    } else {
        stroke_path(path, blend_mode, transform, pixmap)?;
        fill_path(path, blend_mode, transform, pixmap)
    }
}

/// A shader together with the pattern pixmap it may borrow from.
enum PreparedPaint {
    Color(tiny_skia::Color),
    Shader(tiny_skia::Shader<'static>),
    Pattern(tiny_skia::Pixmap, tiny_skia::Transform),
    /// Nothing visible to draw (degenerate gradient or pattern tile).
    Nothing,
}

fn prepare_paint(
    paint: &usvg::Paint,
    opacity: usvg::Opacity,
    transform: tiny_skia::Transform,
) -> VizResult<PreparedPaint> {
    Ok(match paint {
        usvg::Paint::Color(c) => PreparedPaint::Color(tiny_skia::Color::from_rgba8(
            c.red,
            c.green,
            c.blue,
            opacity.to_u8(),
        )),
        usvg::Paint::LinearGradient(lg) => convert_linear_gradient(lg, opacity)
            .map_or(PreparedPaint::Nothing, PreparedPaint::Shader),
        usvg::Paint::RadialGradient(rg) => convert_radial_gradient(rg, opacity)
            .map_or(PreparedPaint::Nothing, PreparedPaint::Shader),
        usvg::Paint::Pattern(pattern) => match render_pattern_pixmap(pattern, transform)? {
            Some((pix, ts)) => PreparedPaint::Pattern(pix, ts),
            None => PreparedPaint::Nothing,
        },
    })
}

/// Builds the tiny-skia paint for `prepared`; `None` when nothing is drawn.
fn to_paint<'a>(
    prepared: &'a PreparedPaint,
    opacity: usvg::Opacity,
    anti_alias: bool,
    blend_mode: tiny_skia::BlendMode,
) -> Option<tiny_skia::Paint<'a>> {
    let mut paint = tiny_skia::Paint::default();
    match prepared {
        PreparedPaint::Color(color) => paint.set_color(*color),
        PreparedPaint::Shader(shader) => paint.shader = shader.clone(),
        PreparedPaint::Pattern(pixmap, ts) => {
            paint.shader = tiny_skia::Pattern::new(
                pixmap.as_ref(),
                tiny_skia::SpreadMode::Repeat,
                tiny_skia::FilterQuality::Bicubic,
                opacity.get(),
                *ts,
            );
        }
        PreparedPaint::Nothing => return None,
    }
    paint.anti_alias = anti_alias;
    paint.blend_mode = blend_mode;
    Some(paint)
}

pub(crate) fn fill_path(
    path: &usvg::Path,
    blend_mode: tiny_skia::BlendMode,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    let Some(fill) = path.fill() else {
        return Ok(());
    };
    // Horizontal and vertical lines cannot be filled.
    let bounds = path.data().bounds();
    if bounds.width() == 0.0 || bounds.height() == 0.0 {
        return Ok(());
    }
    let rule = match fill.rule() {
        usvg::FillRule::NonZero => tiny_skia::FillRule::Winding,
        usvg::FillRule::EvenOdd => tiny_skia::FillRule::EvenOdd,
    };
    let prepared = prepare_paint(fill.paint(), fill.opacity(), transform)?;
    let anti_alias = path.rendering_mode().use_shape_antialiasing();
    if let Some(paint) = to_paint(&prepared, fill.opacity(), anti_alias, blend_mode) {
        pixmap.fill_path(path.data(), &paint, rule, transform, None);
    }
    Ok(())
}

fn stroke_path(
    path: &usvg::Path,
    blend_mode: tiny_skia::BlendMode,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> VizResult<()> {
    let Some(stroke) = path.stroke() else {
        return Ok(());
    };
    let prepared = prepare_paint(stroke.paint(), stroke.opacity(), transform)?;
    let anti_alias = path.rendering_mode().use_shape_antialiasing();
    if let Some(paint) = to_paint(&prepared, stroke.opacity(), anti_alias, blend_mode) {
        pixmap.stroke_path(path.data(), &paint, &stroke.to_tiny_skia(), transform, None);
    }
    Ok(())
}

fn convert_linear_gradient(
    gradient: &usvg::LinearGradient,
    opacity: usvg::Opacity,
) -> Option<tiny_skia::Shader<'static>> {
    let (mode, points) = convert_base_gradient(gradient, opacity);
    tiny_skia::LinearGradient::new(
        (gradient.x1(), gradient.y1()).into(),
        (gradient.x2(), gradient.y2()).into(),
        points,
        mode,
        gradient.transform(),
    )
}

fn convert_radial_gradient(
    gradient: &usvg::RadialGradient,
    opacity: usvg::Opacity,
) -> Option<tiny_skia::Shader<'static>> {
    let (mode, points) = convert_base_gradient(gradient, opacity);
    tiny_skia::RadialGradient::new(
        (gradient.fx(), gradient.fy()).into(),
        gradient.fr().get(),
        (gradient.cx(), gradient.cy()).into(),
        gradient.r().get(),
        points,
        mode,
        gradient.transform(),
    )
}

fn convert_base_gradient(
    gradient: &usvg::BaseGradient,
    opacity: usvg::Opacity,
) -> (tiny_skia::SpreadMode, Vec<tiny_skia::GradientStop>) {
    let mode = match gradient.spread_method() {
        usvg::SpreadMethod::Pad => tiny_skia::SpreadMode::Pad,
        usvg::SpreadMethod::Reflect => tiny_skia::SpreadMode::Reflect,
        usvg::SpreadMethod::Repeat => tiny_skia::SpreadMode::Repeat,
    };
    let mut points: Vec<(f32, tiny_skia::Color)> = gradient
        .stops()
        .iter()
        .map(|stop| {
            let alpha = stop.opacity() * opacity;
            let color = tiny_skia::Color::from_rgba8(
                stop.color().red,
                stop.color().green,
                stop.color().blue,
                alpha.to_u8(),
            );
            (stop.offset().get(), color)
        })
        .collect();
    if gradient.color_interpolation() == usvg::ColorInterpolation::LinearRGB {
        points = linear_rgb_stops(&points);
    }
    let points = points
        .into_iter()
        .map(|(offset, color)| tiny_skia::GradientStop::new(offset, color))
        .collect();
    (mode, points)
}

type Rgba = [f32; 4];

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn to_linear(c: Rgba) -> Rgba {
    let f = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [f(c[0]), f(c[1]), f(c[2]), c[3]]
}

fn to_srgb(c: Rgba) -> Rgba {
    let f = |v: f32| {
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    [f(c[0]), f(c[1]), f(c[2]), c[3]]
}

struct Segment {
    linear: (Rgba, Rgba),
    positions: (f32, f32),
}

/// Recursively inserts sRGB stops until linear-RGB interpolation between two
/// stops is approximated within half a colour step.
fn split(
    seg: &Segment,
    (t0, c0): (f32, Rgba),
    (t1, c1): (f32, Rgba),
    depth: u8,
    out: &mut Vec<(f32, tiny_skia::Color)>,
) {
    const MAX_DEPTH: u8 = 8;
    const TOLERANCE: f32 = 0.5 / 255.0;

    let t = (t0 + t1) / 2.0;
    let exact = to_srgb(mix(seg.linear.0, seg.linear.1, t));
    let approx = mix(c0, c1, 0.5);
    let close = (0..3).all(|i| (exact[i] - approx[i]).abs() <= TOLERANCE);
    if close || depth == MAX_DEPTH {
        return;
    }
    split(seg, (t0, c0), (t, exact), depth + 1, out);
    if let Some(color) = tiny_skia::Color::from_rgba(exact[0], exact[1], exact[2], exact[3]) {
        let (pos_a, pos_b) = seg.positions;
        out.push((pos_a + (pos_b - pos_a) * t, color));
    }
    split(seg, (t, exact), (t1, c1), depth + 1, out);
}

fn linear_rgb_stops(stops: &[(f32, tiny_skia::Color)]) -> Vec<(f32, tiny_skia::Color)> {
    let rgba = |c: tiny_skia::Color| [c.red(), c.green(), c.blue(), c.alpha()];
    let mut out = Vec::with_capacity(stops.len());
    for pair in stops.windows(2) {
        let (first, second) = (pair[0], pair[1]);
        let (c0, c1) = (rgba(first.1), rgba(second.1));
        out.push(first);
        if first.0 < second.0 {
            let seg = Segment {
                linear: (to_linear(c0), to_linear(c1)),
                positions: (first.0, second.0),
            };
            split(&seg, (0.0, c0), (1.0, c1), 0, &mut out);
        }
    }
    out.extend(stops.last());
    out
}

/// Renders one pattern tile; `None` when the tile has no pixels.
fn render_pattern_pixmap(
    pattern: &usvg::Pattern,
    transform: tiny_skia::Transform,
) -> VizResult<Option<(tiny_skia::Pixmap, tiny_skia::Transform)>> {
    let (sx, sy) = transform.pre_concat(pattern.transform()).get_scale();
    let rect = pattern.rect();
    let Some(img_size) = tiny_skia::IntSize::from_wh(
        (rect.width() * sx).round() as u32,
        (rect.height() * sy).round() as u32,
    ) else {
        return Ok(None);
    };
    let mut pixmap = new_pixmap(img_size.width(), img_size.height())?;

    let sx = img_size.width() as f32 / rect.width();
    let sy = img_size.height() as f32 / rect.height();
    let tile_ctx = Context {
        needed_bbox: full_rect(pixmap.width(), pixmap.height())?,
    };
    render_nodes(
        pattern.root(),
        &tile_ctx,
        tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    )?;

    let ts = tiny_skia::Transform::default()
        .pre_concat(pattern.transform())
        .pre_translate(rect.x(), rect.y())
        .pre_scale(1.0 / sx, 1.0 / sy);
    Ok(Some((pixmap, ts)))
}
