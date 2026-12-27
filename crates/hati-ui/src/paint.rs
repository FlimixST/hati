//! Single-pass recursive UI painter emitting directly into `mani::render2d::vello::Scene`.

use glam::Vec2;
use hati_gfx::{AcquireImageResult, PIXMAP_URI_PREFIX, UiAssets};
use mani::gpu::{GpuContext, GpuTexture};
use mani::render2d::kurbo::{Affine, Rect, RoundedRect, RoundedRectRadii, Stroke};
use mani::render2d::peniko::{self, Fill, Gradient, ImageBrush};
use mani::render2d::{append_svg_tree, draw_layout, vello};

use crate::interaction::{ScrollbarAxis, UiWindowState, scrollbar_track};
use crate::layout::{TREE_DEPTH_MAX, resolve_input_text_style, resolve_text_style};
use crate::node::{
    ImageProps, InputProps, LayoutBox, NodeId, NodeKind, PreviewProps, SvgProps, TextProps, UiNode,
    UiTree, ViewportProps,
};
use crate::style::{Color, GradientKind, ImageFit, TextAlign};

const CARET_WIDTH_PX: f32 = 2.0;

/// Resolves live toplevel preview images and optional blurred image variants during paint.
pub trait PreviewResolver {
    fn resolve_preview(&mut self, toplevel_id: &str, blur_radius: f32)
    -> Option<peniko::ImageData>;

    /// Optionally returns a blurred image handle for a cached image with `blur_radius > 0`.
    fn resolve_blurred_image(
        &mut self,
        _cache_key: u64,
        _texture: &GpuTexture,
        _blur_radius: f32,
    ) -> Option<peniko::ImageData> {
        None
    }

    /// Resolves an embedded 3D scene viewport image for `scene_id` at `(width_px, height_px)`.
    fn resolve_viewport(
        &mut self,
        _scene_id: u64,
        _width_px: u32,
        _height_px: u32,
    ) -> Option<peniko::ImageData> {
        None
    }
}

/// Callback interface for [`NodeKind::Canvas`] custom drawing during paint.
pub trait CanvasDrawer {
    fn draw_canvas(
        &mut self,
        canvas_id: u32,
        bounds: LayoutBox,
        assets: &mut UiAssets,
        gpu: Option<&GpuContext>,
        scene: &mut vello::Scene,
    );
}

/// No-op [`PreviewResolver`] for callers that do not display toplevel previews.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopPreviewResolver;

impl PreviewResolver for NoopPreviewResolver {
    fn resolve_preview(
        &mut self,
        _toplevel_id: &str,
        _blur_radius: f32,
    ) -> Option<peniko::ImageData> {
        None
    }
}

/// No-op [`CanvasDrawer`] for callers without custom canvas nodes.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopCanvasDrawer;

impl CanvasDrawer for NoopCanvasDrawer {
    fn draw_canvas(
        &mut self,
        _canvas_id: u32,
        _bounds: LayoutBox,
        _assets: &mut UiAssets,
        _gpu: Option<&GpuContext>,
        _scene: &mut vello::Scene,
    ) {
    }
}

/// Walks `tree` once in paint order and encodes all geometry into `scene`.
#[allow(clippy::too_many_arguments)]
pub fn paint_tree<P, C>(
    tree: &UiTree,
    state: &UiWindowState,
    assets: &mut UiAssets,
    gpu: Option<&GpuContext>,
    scene: &mut vello::Scene,
    previews: &mut P,
    canvas_drawer: &mut C,
) where
    P: PreviewResolver + ?Sized,
    C: CanvasDrawer + ?Sized,
{
    let Some(root) = tree.root else {
        return;
    };
    let mut ctx = PaintContext {
        tree,
        state,
        assets,
        gpu,
        scene,
        previews,
        canvas_drawer,
    };
    paint_node(&mut ctx, root, Vec2::ZERO, None, 1.0, 0);
}

#[derive(Clone, Copy)]
struct CullRect {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl CullRect {
    fn from_pos_size(pos: Vec2, size: Vec2) -> Self {
        Self {
            min_x: pos.x,
            min_y: pos.y,
            max_x: pos.x + size.x,
            max_y: pos.y + size.y,
        }
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.max(other.min_x),
            min_y: self.min_y.max(other.min_y),
            max_x: self.max_x.min(other.max_x),
            max_y: self.max_y.min(other.max_y),
        }
    }

    fn intersects(self, other: Self) -> bool {
        self.min_x < other.max_x
            && self.max_x > other.min_x
            && self.min_y < other.max_y
            && self.max_y > other.min_y
    }
}

struct PaintContext<'a, P: PreviewResolver + ?Sized, C: CanvasDrawer + ?Sized> {
    tree: &'a UiTree,
    state: &'a UiWindowState,
    assets: &'a mut UiAssets,
    gpu: Option<&'a GpuContext>,
    scene: &'a mut vello::Scene,
    previews: &'a mut P,
    canvas_drawer: &'a mut C,
}

fn paint_node<P, C>(
    ctx: &mut PaintContext<'_, P, C>,
    node_id: NodeId,
    scroll_offset: Vec2,
    clip_bounds: Option<CullRect>,
    parent_opacity: f32,
    depth: usize,
) where
    P: PreviewResolver + ?Sized,
    C: CanvasDrawer + ?Sized,
{
    if depth >= TREE_DEPTH_MAX {
        return;
    }
    let Some(node) = ctx.tree.node(node_id) else {
        return;
    };
    let opacity = parent_opacity * node.style.opacity.clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return;
    }
    let Some(layout) = ctx.tree.layout(node_id) else {
        return;
    };

    let pos = Vec2::new(layout.x, layout.y) - scroll_offset;
    let size = Vec2::new(layout.width, layout.height);
    let radii = node.style.radius.to_array();
    let pushed_clip = node.style.clip || node.style.scroll_x || node.style.scroll_y;

    if let Some(clip) = clip_bounds {
        let bleed = node.style.shadow.map_or(0.0, |s| {
            s.blur.abs() + s.spread.abs() + s.offset_x.abs().max(s.offset_y.abs())
        });
        let extent_w = if pushed_clip {
            size.x
        } else {
            size.x.max(layout.content_width)
        };
        let extent_h = if pushed_clip {
            size.y
        } else {
            size.y.max(layout.content_height)
        };
        let node_bounds = CullRect {
            min_x: pos.x - bleed,
            min_y: pos.y - bleed,
            max_x: pos.x + extent_w + bleed,
            max_y: pos.y + extent_h + bleed,
        };
        if !clip.intersects(node_bounds) && (pushed_clip || node.children.is_empty()) {
            return;
        }
    }

    paint_chrome(ctx.scene, node, pos, size, radii, opacity);

    let next_clip = if pushed_clip {
        let rrect = make_rounded_rect(pos, size, radii);
        ctx.scene
            .push_clip_layer(Fill::NonZero, Affine::IDENTITY, &rrect);
        let own = CullRect::from_pos_size(pos, size);
        Some(clip_bounds.map_or(own, |c| c.intersect(own)))
    } else {
        clip_bounds
    };

    match &node.kind {
        NodeKind::Box => {}
        NodeKind::Text(props) => paint_text(ctx, props, pos, size, opacity),
        NodeKind::Image(props) => paint_image(ctx, props, pos, size, radii, opacity),
        NodeKind::Svg(props) => paint_svg(ctx, props, pos, size, radii, opacity),
        NodeKind::Preview(props) => paint_preview(ctx, props, pos, size, radii, opacity),
        NodeKind::Viewport(props) => paint_viewport(ctx, props, pos, size, radii, opacity),
        NodeKind::Input(props) => paint_input(ctx, props, pos, size, opacity),
        NodeKind::Canvas(canvas_id) => {
            let shifted = LayoutBox {
                x: pos.x,
                y: pos.y,
                width: size.x,
                height: size.y,
                content_width: layout.content_width,
                content_height: layout.content_height,
            };
            ctx.canvas_drawer
                .draw_canvas(*canvas_id, shifted, ctx.assets, ctx.gpu, ctx.scene);
        }
    }

    let child_scroll = next_scroll_offset(node, ctx.state, scroll_offset);
    for &child_id in &node.children {
        paint_node(
            ctx,
            child_id,
            child_scroll,
            next_clip,
            opacity,
            depth.saturating_add(1),
        );
    }

    paint_scrollbars(ctx.scene, node, ctx.state, pos, size, layout, opacity);

    if pushed_clip {
        ctx.scene.pop_layer();
    }
}

fn paint_scrollbars(
    scene: &mut vello::Scene,
    node: &UiNode,
    state: &UiWindowState,
    pos: Vec2,
    size: Vec2,
    layout: LayoutBox,
    opacity: f32,
) {
    let key = node.key.as_deref();
    let (ox, oy) = key
        .and_then(|k| state.scroll_offsets.get(k).copied())
        .unwrap_or((0.0, 0.0));

    if node.style.scroll_y
        && let Some(track) = scrollbar_track(pos.y, size.y, layout.content_height, oy)
    {
        let active = key.is_some_and(|k| state.is_scrollbar_active(k, ScrollbarAxis::Vertical));
        let hovered = key.is_some_and(|k| state.is_scrollbar_hovered(k, ScrollbarAxis::Vertical));
        let (thumb_w, alpha) = scrollbar_style(active, hovered);
        let thumb_pos = Vec2::new(pos.x + size.x - thumb_w - 2.0, track.thumb_pos);
        let rrect = make_rounded_rect(
            thumb_pos,
            Vec2::new(thumb_w, track.thumb_len),
            [thumb_w * 0.5; 4],
        );
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            peniko::Color::new([1.0, 1.0, 1.0, (alpha * opacity).clamp(0.0, 1.0)]),
            None,
            &rrect,
        );
    }

    if node.style.scroll_x
        && let Some(track) = scrollbar_track(pos.x, size.x, layout.content_width, ox)
    {
        let active = key.is_some_and(|k| state.is_scrollbar_active(k, ScrollbarAxis::Horizontal));
        let hovered = key.is_some_and(|k| state.is_scrollbar_hovered(k, ScrollbarAxis::Horizontal));
        let (thumb_h, alpha) = scrollbar_style(active, hovered);
        let thumb_pos = Vec2::new(track.thumb_pos, pos.y + size.y - thumb_h - 2.0);
        let rrect = make_rounded_rect(
            thumb_pos,
            Vec2::new(track.thumb_len, thumb_h),
            [thumb_h * 0.5; 4],
        );
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            peniko::Color::new([1.0, 1.0, 1.0, (alpha * opacity).clamp(0.0, 1.0)]),
            None,
            &rrect,
        );
    }
}

fn scrollbar_style(active: bool, hovered: bool) -> (f32, f32) {
    if active {
        (6.0, 0.65)
    } else if hovered {
        (6.0, 0.48)
    } else {
        (4.0, 0.28)
    }
}

fn paint_chrome(
    scene: &mut vello::Scene,
    node: &UiNode,
    pos: Vec2,
    size: Vec2,
    radii: [f32; 4],
    opacity: f32,
) {
    let style = &node.style;
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }

    if let Some(shadow) = style.shadow {
        let shadow_w = (size.x + shadow.spread * 2.0).max(0.0);
        let shadow_h = (size.y + shadow.spread * 2.0).max(0.0);
        if shadow_w > 0.0 && shadow_h > 0.0 {
            let shadow_rect = Rect::from_origin_size(
                (
                    f64::from(pos.x + shadow.offset_x - shadow.spread),
                    f64::from(pos.y + shadow.offset_y - shadow.spread),
                ),
                (f64::from(shadow_w), f64::from(shadow_h)),
            );
            let avg_r = f64::from(
                ((radii[0] + radii[1] + radii[2] + radii[3]) * 0.25 + shadow.spread).max(0.0),
            );
            let std_dev = f64::from((shadow.blur * 0.5).max(0.0));
            scene.draw_blurred_rounded_rect(
                Affine::IDENTITY,
                shadow_rect,
                shadow.color.scale_alpha(opacity).to_peniko(),
                avg_r,
                std_dev,
            );
        }
    }

    let rrect = make_rounded_rect(pos, size, radii);

    if let Some(gradient) = style.gradient {
        let from = gradient.from.scale_alpha(opacity).to_peniko();
        let to = gradient.to.scale_alpha(opacity).to_peniko();
        let cx = f64::from(pos.x) + f64::from(size.x) * 0.5;
        let cy = f64::from(pos.y) + f64::from(size.y) * 0.5;
        let grad = match gradient.kind {
            GradientKind::Linear { angle_deg } => {
                let rad = f64::from(angle_deg.to_radians());
                let dx = rad.cos() * f64::from(size.x) * 0.5;
                let dy = rad.sin() * f64::from(size.y) * 0.5;
                Gradient::new_linear((cx - dx, cy - dy), (cx + dx, cy + dy))
                    .with_stops([(0.0, from), (1.0, to)])
            }
            GradientKind::Radial => {
                let radius = (size.x.max(size.y) * 0.5).max(1.0);
                Gradient::new_radial((cx, cy), radius).with_stops([(0.0, from), (1.0, to)])
            }
        };
        scene.fill(Fill::NonZero, Affine::IDENTITY, &grad, None, &rrect);
    } else if let Some(bg) = style.background {
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            bg.scale_alpha(opacity).to_peniko(),
            None,
            &rrect,
        );
    }

    if let Some(border) = style.border
        && border.width > 0.0
    {
        let inset = border.width * 0.5;
        let inner_w = (size.x - border.width).max(0.0);
        let inner_h = (size.y - border.width).max(0.0);
        let inner_radii = [
            (radii[0] - inset).max(0.0),
            (radii[1] - inset).max(0.0),
            (radii[2] - inset).max(0.0),
            (radii[3] - inset).max(0.0),
        ];
        let stroke_rect = make_rounded_rect(
            Vec2::new(pos.x + inset, pos.y + inset),
            Vec2::new(inner_w, inner_h),
            inner_radii,
        );
        scene.stroke(
            &Stroke::new(f64::from(border.width)),
            Affine::IDENTITY,
            border.color.scale_alpha(opacity).to_peniko(),
            None,
            &stroke_rect,
        );
    }
}

fn paint_text<P, C>(
    ctx: &mut PaintContext<'_, P, C>,
    props: &TextProps,
    pos: Vec2,
    size: Vec2,
    opacity: f32,
) where
    P: PreviewResolver + ?Sized,
    C: CanvasDrawer + ?Sized,
{
    if props.text.is_empty() {
        return;
    }
    let max_width = props.wrap.then_some(size.x);
    let text_style = resolve_text_style(ctx.assets, props, max_width);
    let color = props.color.scale_alpha(opacity).to_peniko();
    let layout = ctx.assets.layout_text(&props.text, &text_style, color);
    let align_x = match props.align {
        TextAlign::Left => 0.0,
        TextAlign::Center => ((size.x - layout.width()) * 0.5).max(0.0),
        TextAlign::Right => (size.x - layout.width()).max(0.0),
    };
    draw_layout(
        ctx.scene,
        &layout,
        Affine::translate((f64::from(pos.x + align_x), f64::from(pos.y))),
    );
}

fn paint_image<P, C>(
    ctx: &mut PaintContext<'_, P, C>,
    props: &ImageProps,
    pos: Vec2,
    size: Vec2,
    radii: [f32; 4],
    opacity: f32,
) where
    P: PreviewResolver + ?Sized,
    C: CanvasDrawer + ?Sized,
{
    if props.path.is_empty() || size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let tint = props.tint.scale_alpha(opacity);

    if let Some(pixmap_key) = props.path.strip_prefix(PIXMAP_URI_PREFIX) {
        let Some(image) = ctx.assets.pixmap_image(pixmap_key) else {
            return;
        };
        draw_fitted_image(ctx.scene, image, pos, size, radii, props.fit, tint);
        return;
    }

    let max_dim = props
        .max_dim
        .unwrap_or_else(|| size.x.max(size.y).ceil().max(1.0) as u32);
    let AcquireImageResult::Ready {
        texture,
        image,
        cache_key,
        ..
    } = ctx.assets.acquire_image(&props.path, max_dim)
    else {
        return;
    };

    let image_data = if props.blur_radius > 0.0 {
        ctx.previews
            .resolve_blurred_image(cache_key, texture, props.blur_radius)
            .unwrap_or_else(|| image.clone())
    } else {
        image.clone()
    };

    draw_fitted_image(ctx.scene, image_data, pos, size, radii, props.fit, tint);
}

fn paint_svg<P, C>(
    ctx: &mut PaintContext<'_, P, C>,
    props: &SvgProps,
    pos: Vec2,
    size: Vec2,
    radii: [f32; 4],
    opacity: f32,
) where
    P: PreviewResolver + ?Sized,
    C: CanvasDrawer + ?Sized,
{
    if props.source.is_empty() || size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let Ok(tree) = (if props.is_inline {
        ctx.assets.load_svg_str(&props.source)
    } else {
        ctx.assets.load_svg_path(&props.source)
    }) else {
        return;
    };

    let svg_size = tree.size();
    if svg_size.width() <= 0.0 || svg_size.height() <= 0.0 {
        return;
    }

    let scale_x = f64::from(size.x) / f64::from(svg_size.width());
    let scale_y = f64::from(size.y) / f64::from(svg_size.height());
    let transform = Affine::new([
        scale_x,
        0.0,
        0.0,
        scale_y,
        f64::from(pos.x),
        f64::from(pos.y),
    ]);

    let tint = props.tint.scale_alpha(opacity);
    let alpha = tint.a.clamp(0.0, 1.0);
    let rgb_tint = has_rgb_tint(tint);
    let needs_layer = alpha < 1.0 || rgb_tint || has_corner_radii(radii);
    let rrect = make_rounded_rect(pos, size, radii);
    if needs_layer {
        ctx.scene.push_layer(
            Fill::NonZero,
            peniko::BlendMode::default(),
            alpha,
            Affine::IDENTITY,
            &rrect,
        );
    }

    append_svg_tree(ctx.scene, &tree, transform);

    if rgb_tint {
        apply_rgb_tint_layer(ctx.scene, tint, &rrect);
    }

    if needs_layer {
        ctx.scene.pop_layer();
    }
}

fn paint_preview<P, C>(
    ctx: &mut PaintContext<'_, P, C>,
    props: &PreviewProps,
    pos: Vec2,
    size: Vec2,
    radii: [f32; 4],
    opacity: f32,
) where
    P: PreviewResolver + ?Sized,
    C: CanvasDrawer + ?Sized,
{
    if props.toplevel_id.is_empty() || size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let Some(image) = ctx
        .previews
        .resolve_preview(&props.toplevel_id, props.blur_radius)
    else {
        return;
    };
    let tint = props.tint.scale_alpha(opacity);
    draw_fitted_image(ctx.scene, image, pos, size, radii, props.fit, tint);
}

fn paint_viewport<P, C>(
    ctx: &mut PaintContext<'_, P, C>,
    props: &ViewportProps,
    pos: Vec2,
    size: Vec2,
    radii: [f32; 4],
    opacity: f32,
) where
    P: PreviewResolver + ?Sized,
    C: CanvasDrawer + ?Sized,
{
    if props.scene_id == 0 || size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let w_px = size.x.round().max(1.0) as u32;
    let h_px = size.y.round().max(1.0) as u32;
    let Some(image) = ctx.previews.resolve_viewport(props.scene_id, w_px, h_px) else {
        return;
    };
    let tint = props.tint.scale_alpha(opacity);
    draw_fitted_image(ctx.scene, image, pos, size, radii, props.fit, tint);
}

fn paint_input<P, C>(
    ctx: &mut PaintContext<'_, P, C>,
    props: &InputProps,
    pos: Vec2,
    size: Vec2,
    opacity: f32,
) where
    P: PreviewResolver + ?Sized,
    C: CanvasDrawer + ?Sized,
{
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let clip_rect = Rect::from_origin_size(
        (f64::from(pos.x), f64::from(pos.y)),
        (f64::from(size.x), f64::from(size.y)),
    );
    ctx.scene
        .push_clip_layer(Fill::NonZero, Affine::IDENTITY, &clip_rect);

    let is_focused =
        !props.disabled && ctx.state.focused_key.as_deref() == Some(props.key.as_str());
    let input_state = ctx
        .state
        .inputs
        .get(&props.key)
        .copied()
        .unwrap_or_default();
    let scroll_x = input_state.scroll_x;
    let text_style = resolve_input_text_style(ctx.assets, props);

    if is_focused && let Some((sel_start, sel_end)) = input_state.selection(&props.value) {
        let start_x = ctx
            .assets
            .measure_text(&props.value[..sel_start], &text_style)
            .map_or(0.0, |m| m.width);
        let end_x = ctx
            .assets
            .measure_text(&props.value[..sel_end], &text_style)
            .map_or(start_x, |m| m.width);
        let sel_w = (end_x - start_x).max(0.0);
        if sel_w > 0.0 {
            let sel_rect = Rect::from_origin_size(
                (f64::from(pos.x + start_x - scroll_x), f64::from(pos.y)),
                (f64::from(sel_w), f64::from(size.y)),
            );
            ctx.scene.fill(
                Fill::NonZero,
                Affine::IDENTITY,
                props.selection_color.scale_alpha(opacity).to_peniko(),
                None,
                &sel_rect,
            );
        }
    }

    let (display_text, display_color) = if props.value.is_empty() {
        (props.placeholder.as_str(), props.placeholder_color)
    } else {
        (props.value.as_str(), props.color)
    };

    if !display_text.is_empty() {
        let layout = ctx.assets.layout_text(
            display_text,
            &text_style,
            display_color.scale_alpha(opacity).to_peniko(),
        );
        let text_y = pos.y + ((size.y - layout.height()) * 0.5).max(0.0);
        draw_layout(
            ctx.scene,
            &layout,
            Affine::translate((f64::from(pos.x - scroll_x), f64::from(text_y))),
        );
    }

    if is_focused && ctx.state.caret_visible {
        let cursor = crate::text_input::clamp_char_boundary(&props.value, input_state.cursor);
        let caret_x = ctx
            .assets
            .measure_text(&props.value[..cursor], &text_style)
            .map_or(0.0, |m| m.width);
        let caret_h = (props.font_size * 1.2).min(size.y).max(1.0);
        let caret_y = pos.y + ((size.y - caret_h) * 0.5).max(0.0);
        let caret_rect = Rect::from_origin_size(
            (f64::from(pos.x + caret_x - scroll_x), f64::from(caret_y)),
            (f64::from(CARET_WIDTH_PX), f64::from(caret_h)),
        );
        ctx.scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            props.caret_color.scale_alpha(opacity).to_peniko(),
            None,
            &caret_rect,
        );
    }

    ctx.scene.pop_layer();
}

/// Draws `image` fitted into `(pos, size)` with rounded-rect clipping and optional RGB tint.
pub fn draw_fitted_image(
    scene: &mut vello::Scene,
    image: peniko::ImageData,
    pos: Vec2,
    size: Vec2,
    radii: [f32; 4],
    fit: ImageFit,
    tint: Color,
) {
    if image.width == 0 || image.height == 0 || size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let alpha = tint.a.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return;
    }
    let (draw_pos, draw_size, uv_min, uv_max) =
        compute_fit_rect(pos, size, image.width, image.height, fit);
    let src_w = ((uv_max.x - uv_min.x) * image.width as f32).max(1e-4);
    let src_h = ((uv_max.y - uv_min.y) * image.height as f32).max(1e-4);
    let scale_x = f64::from(draw_size.x) / f64::from(src_w);
    let scale_y = f64::from(draw_size.y) / f64::from(src_h);
    let tx = f64::from(draw_pos.x) - f64::from(uv_min.x * image.width as f32) * scale_x;
    let ty = f64::from(draw_pos.y) - f64::from(uv_min.y * image.height as f32) * scale_y;
    let transform = Affine::new([scale_x, 0.0, 0.0, scale_y, tx, ty]);

    let rgb_tint = has_rgb_tint(tint);
    let clip_shape = make_rounded_rect(pos, size, radii);
    if rgb_tint {
        scene.push_layer(
            Fill::NonZero,
            peniko::BlendMode::default(),
            alpha,
            Affine::IDENTITY,
            &clip_shape,
        );
        scene.draw_image(&ImageBrush::new(image), transform);
        apply_rgb_tint_layer(scene, tint, &clip_shape);
        scene.pop_layer();
        return;
    }

    let needs_clip = has_corner_radii(radii) || matches!(fit, ImageFit::Cover | ImageFit::None);
    if needs_clip {
        scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &clip_shape);
    }

    let brush = ImageBrush::new(image).with_alpha(alpha);
    scene.draw_image(&brush, transform);

    if needs_clip {
        scene.pop_layer();
    }
}

fn has_rgb_tint(tint: Color) -> bool {
    (tint.r - 1.0).abs() > 1e-4 || (tint.g - 1.0).abs() > 1e-4 || (tint.b - 1.0).abs() > 1e-4
}

fn apply_rgb_tint_layer(scene: &mut vello::Scene, tint: Color, clip_shape: &RoundedRect) {
    let blend = peniko::BlendMode::new(peniko::Mix::Multiply, peniko::Compose::SrcAtop);
    scene.push_layer(Fill::NonZero, blend, 1.0, Affine::IDENTITY, clip_shape);
    let color = peniko::Color::new([
        tint.r.clamp(0.0, 1.0),
        tint.g.clamp(0.0, 1.0),
        tint.b.clamp(0.0, 1.0),
        1.0,
    ]);
    scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, clip_shape);
    scene.pop_layer();
}

fn make_rounded_rect(pos: Vec2, size: Vec2, radii: [f32; 4]) -> RoundedRect {
    RoundedRect::new(
        f64::from(pos.x),
        f64::from(pos.y),
        f64::from(pos.x + size.x.max(0.0)),
        f64::from(pos.y + size.y.max(0.0)),
        RoundedRectRadii::new(
            f64::from(radii[0].max(0.0)),
            f64::from(radii[1].max(0.0)),
            f64::from(radii[2].max(0.0)),
            f64::from(radii[3].max(0.0)),
        ),
    )
}

fn has_corner_radii(radii: [f32; 4]) -> bool {
    radii.iter().any(|&r| r > 0.0)
}

fn next_scroll_offset(node: &UiNode, state: &UiWindowState, scroll_offset: Vec2) -> Vec2 {
    if !node.style.scroll_x && !node.style.scroll_y {
        return scroll_offset;
    }
    let Some(key) = node.key.as_deref() else {
        return scroll_offset;
    };
    let (ox, oy) = state.scroll_offsets.get(key).copied().unwrap_or((0.0, 0.0));
    Vec2::new(
        scroll_offset.x + if node.style.scroll_x { ox } else { 0.0 },
        scroll_offset.y + if node.style.scroll_y { oy } else { 0.0 },
    )
}

fn compute_fit_rect(
    pos: Vec2,
    size: Vec2,
    tex_w: u32,
    tex_h: u32,
    fit: ImageFit,
) -> (Vec2, Vec2, Vec2, Vec2) {
    if tex_w == 0 || tex_h == 0 || size.x <= 0.0 || size.y <= 0.0 {
        return (pos, size, Vec2::ZERO, Vec2::ONE);
    }
    let tw = tex_w as f32;
    let th = tex_h as f32;
    match fit {
        ImageFit::Fill => (pos, size, Vec2::ZERO, Vec2::ONE),
        ImageFit::Contain => {
            let scale = (size.x / tw).min(size.y / th);
            let dw = tw * scale;
            let dh = th * scale;
            let offset = Vec2::new((size.x - dw) * 0.5, (size.y - dh) * 0.5);
            (pos + offset, Vec2::new(dw, dh), Vec2::ZERO, Vec2::ONE)
        }
        ImageFit::Cover => {
            let scale = (size.x / tw).max(size.y / th);
            let vw = (size.x / (tw * scale)).clamp(0.0, 1.0);
            let vh = (size.y / (th * scale)).clamp(0.0, 1.0);
            let uv_min = Vec2::new((1.0 - vw) * 0.5, (1.0 - vh) * 0.5);
            (pos, size, uv_min, uv_min + Vec2::new(vw, vh))
        }
        ImageFit::None => {
            let dw = tw.min(size.x);
            let dh = th.min(size.y);
            let offset = Vec2::new((size.x - dw) * 0.5, (size.y - dh) * 0.5);
            let vw = (dw / tw).clamp(0.0, 1.0);
            let vh = (dh / th).clamp(0.0, 1.0);
            let uv_min = Vec2::new((1.0 - vw) * 0.5, (1.0 - vh) * 0.5);
            (
                pos + offset,
                Vec2::new(dw, dh),
                uv_min,
                uv_min + Vec2::new(vw, vh),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::layout::LayoutEngine;
    use crate::node::PreviewProps;
    use crate::style::{Border, Color, CornerRadii, Gradient, Shadow};
    use hati_core::{Reactor, ReactorOptions};

    struct TestPreview;
    impl PreviewResolver for TestPreview {
        fn resolve_preview(
            &mut self,
            _toplevel_id: &str,
            _blur_radius: f32,
        ) -> Option<peniko::ImageData> {
            Some(peniko::ImageData {
                data: peniko::Blob::new(Arc::new(vec![255u8; 4 * 4 * 4])),
                format: peniko::ImageFormat::Rgba8,
                alpha_type: peniko::ImageAlphaType::Alpha,
                width: 4,
                height: 4,
            })
        }
    }

    struct RecordingCanvas(Vec<(u32, LayoutBox)>);
    impl CanvasDrawer for RecordingCanvas {
        fn draw_canvas(
            &mut self,
            canvas_id: u32,
            bounds: LayoutBox,
            _assets: &mut UiAssets,
            _gpu: Option<&GpuContext>,
            scene: &mut vello::Scene,
        ) {
            self.0.push((canvas_id, bounds));
            let rect = Rect::from_origin_size(
                (f64::from(bounds.x), f64::from(bounds.y)),
                (f64::from(bounds.width), f64::from(bounds.height)),
            );
            scene.fill(
                Fill::NonZero,
                Affine::IDENTITY,
                peniko::Color::WHITE,
                None,
                &rect,
            );
        }
    }

    fn test_assets() -> (Reactor, UiAssets) {
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor init");
        let assets = UiAssets::new(reactor.waker());
        (reactor, assets)
    }

    #[test]
    fn paints_radial_gradient_preview_and_canvas_into_vello_scene() {
        let (_reactor, mut assets) = test_assets();
        let mut tree = UiTree::new();

        let mut root_node = UiNode::container();
        root_node.style.gradient = Some(Gradient {
            kind: GradientKind::Radial,
            from: Color::WHITE,
            to: Color::BLACK,
        });
        root_node.style.shadow = Some(Shadow {
            offset_x: 0.0,
            offset_y: 4.0,
            blur: 8.0,
            spread: 0.0,
            color: Color::new(0.0, 0.0, 0.0, 0.5),
        });
        root_node.style.border = Some(Border {
            width: 2.0,
            color: Color::WHITE,
        });
        root_node.style.radius = CornerRadii::uniform(12.0);
        let root = tree.add_node(root_node).expect("add root");
        tree.set_root(root).expect("set root");

        let mut preview_node = UiNode::new(NodeKind::Preview(PreviewProps {
            toplevel_id: "win-1".to_string(),
            fit: ImageFit::Cover,
            ..PreviewProps::default()
        }));
        preview_node.style.layout.size.width = taffy::prelude::length(100.0_f32);
        preview_node.style.layout.size.height = taffy::prelude::length(100.0_f32);
        let preview = tree.add_node(preview_node).expect("add preview");
        tree.append_child(root, preview).expect("append preview");

        let mut canvas_node = UiNode::new(NodeKind::Canvas(7));
        canvas_node.style.layout.size.width = taffy::prelude::length(50.0_f32);
        canvas_node.style.layout.size.height = taffy::prelude::length(50.0_f32);
        let canvas = tree.add_node(canvas_node).expect("add canvas");
        tree.append_child(root, canvas).expect("append canvas");

        let mut layout = LayoutEngine::new();
        layout
            .compute(&mut tree, 300.0, 200.0, &mut assets)
            .expect("layout");

        let state = UiWindowState::default();
        let mut scene = vello::Scene::new();
        let mut previews = TestPreview;
        let mut drawer = RecordingCanvas(Vec::new());

        paint_tree(
            &tree,
            &state,
            &mut assets,
            None,
            &mut scene,
            &mut previews,
            &mut drawer,
        );

        assert!(!scene.encoding().is_empty());
        assert_eq!(drawer.0.len(), 1);
        assert_eq!(drawer.0[0].0, 7);
    }

    #[test]
    fn svg_rgb_tint_multiplies_color_without_filling_transparent_area() {
        let mut compositor = hati_gfx::Compositor::new();
        if compositor.ensure_context().is_err() {
            return;
        }

        let (_reactor, mut assets) = test_assets();
        let mut tree = UiTree::new();
        let corner_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path fill="#ffffff" d="M0 0 H100 A100 100 0 0 0 0 100 Z"/></svg>"##;
        let mut svg_node = UiNode::new(NodeKind::Svg(SvgProps {
            source: corner_svg.to_string(),
            is_inline: true,
            tint: Color::new(0.0, 0.0, 0.0, 1.0),
        }));
        svg_node.style.layout.size.width = taffy::prelude::length(32.0_f32);
        svg_node.style.layout.size.height = taffy::prelude::length(32.0_f32);
        let root = tree.add_node(svg_node).expect("add svg");
        tree.set_root(root).expect("set root");

        let mut layout = LayoutEngine::new();
        layout
            .compute(&mut tree, 32.0, 32.0, &mut assets)
            .expect("layout");

        let state = UiWindowState::default();
        let mut scene = vello::Scene::new();
        paint_tree(
            &tree,
            &state,
            &mut assets,
            None,
            &mut scene,
            &mut NoopPreviewResolver,
            &mut NoopCanvasDrawer,
        );

        let pixels = compositor
            .render_offscreen(&scene, 32, 32)
            .expect("offscreen render");
        let corner_px = &pixels[(2 * 32 + 2) * 4..(2 * 32 + 2) * 4 + 4];
        let outside_px = &pixels[(28 * 32 + 28) * 4..(28 * 32 + 28) * 4 + 4];
        assert!(
            corner_px[0] <= 10 && corner_px[1] <= 10 && corner_px[2] <= 10 && corner_px[3] >= 245,
            "expected tinted corner pixel to be opaque black, got {corner_px:?}"
        );
        assert!(
            outside_px[3] <= 10,
            "expected area outside corner path to remain transparent, got {outside_px:?}"
        );
    }
}
