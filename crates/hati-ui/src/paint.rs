//! Single-pass recursive UI painter emitting directly into `mani::render2d::UiDrawList`.

use glam::Vec2;
use hati_gfx::{AcquireImageResult, PIXMAP_URI_PREFIX, UiAssets};
use mani::core::LinearColor;
use mani::gpu::{GpuContext, GpuTexture, TextureId};
use mani::render2d::{ClipRect, RoundedRectDesc, UiDrawList};

use crate::interaction::{ScrollbarAxis, UiWindowState, scrollbar_track};
use crate::layout::{TREE_DEPTH_MAX, resolve_input_text_style, resolve_text_style};
use crate::node::{
    ImageProps, InputProps, LayoutBox, NodeId, NodeKind, PreviewProps, SvgProps, TextProps, UiNode,
    UiTree, ViewportProps,
};
use crate::style::{GradientKind, ImageFit, TextAlign};

const CARET_WIDTH_PX: f32 = 2.0;

/// Resolves live toplevel preview textures and optional blurred image variants during paint.
pub trait PreviewResolver {
    fn resolve_preview(
        &mut self,
        toplevel_id: &str,
        blur_radius: f32,
    ) -> Option<(TextureId, u32, u32)>;

    /// Optionally returns a blurred texture ID for a cached image with `blur_radius > 0`.
    fn resolve_blurred_image(
        &mut self,
        _cache_key: u64,
        _texture: &GpuTexture,
        _blur_radius: f32,
    ) -> Option<TextureId> {
        None
    }

    /// Resolves an embedded 3D scene viewport texture for `scene_id` at `(width_px, height_px)`.
    fn resolve_viewport(
        &mut self,
        _scene_id: u64,
        _width_px: u32,
        _height_px: u32,
    ) -> Option<(TextureId, u32, u32)> {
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
        draw_list: &mut UiDrawList,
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
    ) -> Option<(TextureId, u32, u32)> {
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
        _draw_list: &mut UiDrawList,
    ) {
    }
}

/// Walks `tree` once in paint order and emits all geometry into `draw_list`.
#[allow(clippy::too_many_arguments)]
pub fn paint_tree<P, C>(
    tree: &UiTree,
    state: &UiWindowState,
    assets: &mut UiAssets,
    gpu: Option<&GpuContext>,
    draw_list: &mut UiDrawList,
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
        draw_list,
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
    draw_list: &'a mut UiDrawList,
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

    paint_chrome(ctx.draw_list, node, pos, size, radii, opacity);

    let next_clip = if pushed_clip {
        ctx.draw_list
            .push_clip(ClipRect::from_pos_size_rounded(pos, size, radii));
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
                .draw_canvas(*canvas_id, shifted, ctx.assets, ctx.gpu, ctx.draw_list);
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

    paint_scrollbars(ctx.draw_list, node, ctx.state, pos, size, layout, opacity);

    if pushed_clip {
        let _ = ctx.draw_list.pop_clip();
    }
}

fn paint_scrollbars(
    draw_list: &mut UiDrawList,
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
        draw_list.push_rounded_rect(&RoundedRectDesc {
            pos: thumb_pos,
            size: Vec2::new(thumb_w, track.thumb_len),
            color: LinearColor::new(1.0, 1.0, 1.0, alpha * opacity),
            corner_radii: [thumb_w * 0.5; 4],
            ..RoundedRectDesc::default()
        });
    }

    if node.style.scroll_x
        && let Some(track) = scrollbar_track(pos.x, size.x, layout.content_width, ox)
    {
        let active = key.is_some_and(|k| state.is_scrollbar_active(k, ScrollbarAxis::Horizontal));
        let hovered = key.is_some_and(|k| state.is_scrollbar_hovered(k, ScrollbarAxis::Horizontal));
        let (thumb_h, alpha) = scrollbar_style(active, hovered);
        let thumb_pos = Vec2::new(track.thumb_pos, pos.y + size.y - thumb_h - 2.0);
        draw_list.push_rounded_rect(&RoundedRectDesc {
            pos: thumb_pos,
            size: Vec2::new(track.thumb_len, thumb_h),
            color: LinearColor::new(1.0, 1.0, 1.0, alpha * opacity),
            corner_radii: [thumb_h * 0.5; 4],
            ..RoundedRectDesc::default()
        });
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
    draw_list: &mut UiDrawList,
    node: &UiNode,
    pos: Vec2,
    size: Vec2,
    radii: [f32; 4],
    opacity: f32,
) {
    let style = &node.style;
    if let Some(gradient) = style.gradient {
        if let Some(shadow) = style.shadow {
            draw_list.push_rounded_rect(&RoundedRectDesc {
                pos,
                size,
                color: LinearColor::TRANSPARENT,
                corner_radii: radii,
                shadow_color: shadow.color.scale_alpha(opacity).to_linear(),
                shadow_blur: shadow.blur,
                shadow_offset: Vec2::new(shadow.offset_x, shadow.offset_y),
                shadow_spread: shadow.spread,
                ..RoundedRectDesc::default()
            });
        }
        let from = gradient.from.scale_alpha(opacity).to_linear();
        let to = gradient.to.scale_alpha(opacity).to_linear();
        match gradient.kind {
            GradientKind::Linear { angle_deg } => {
                draw_list.push_gradient_rect(pos, size, from, to, angle_deg.to_radians(), radii);
            }
            GradientKind::Radial => {
                draw_list.push_radial_gradient_rect(pos, size, from, to, radii);
            }
        }
        if let Some(border) = style.border {
            draw_list.push_rounded_rect(&RoundedRectDesc {
                pos,
                size,
                color: LinearColor::TRANSPARENT,
                corner_radii: radii,
                border_width: border.width,
                border_color: border.color.scale_alpha(opacity).to_linear(),
                ..RoundedRectDesc::default()
            });
        }
        return;
    }

    if style.background.is_none() && style.border.is_none() && style.shadow.is_none() {
        return;
    }

    let mut desc = RoundedRectDesc {
        pos,
        size,
        color: style.background.map_or(LinearColor::TRANSPARENT, |c| {
            c.scale_alpha(opacity).to_linear()
        }),
        corner_radii: radii,
        ..RoundedRectDesc::default()
    };
    if let Some(border) = style.border {
        desc.border_width = border.width;
        desc.border_color = border.color.scale_alpha(opacity).to_linear();
    }
    if let Some(shadow) = style.shadow {
        desc.shadow_color = shadow.color.scale_alpha(opacity).to_linear();
        desc.shadow_blur = shadow.blur;
        desc.shadow_offset = Vec2::new(shadow.offset_x, shadow.offset_y);
        desc.shadow_spread = shadow.spread;
    }
    draw_list.push_rounded_rect(&desc);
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
    let Ok(fonts) = ctx.assets.ensure_fonts() else {
        return;
    };
    let mask_size = fonts.atlas().size();
    let color_size = fonts.color_atlas().size();
    let Ok(shaped) = fonts.shape_and_cache(&props.text, &text_style) else {
        return;
    };
    let align_x = match props.align {
        TextAlign::Left => 0.0,
        TextAlign::Center => ((size.x - shaped.metrics.width) * 0.5).max(0.0),
        TextAlign::Right => (size.x - shaped.metrics.width).max(0.0),
    };
    let origin = Vec2::new(pos.x + align_x, pos.y);
    let color = props.color.scale_alpha(opacity).to_linear();
    ctx.draw_list
        .push_text_run_with_color_atlas(origin, shaped, mask_size, color_size, color);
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
    let tint = props.tint.scale_alpha(opacity).to_linear();

    if let Some(pixmap_key) = props.path.strip_prefix(PIXMAP_URI_PREFIX) {
        let Some(gpu) = ctx.gpu else {
            return;
        };
        let Ok(tex) = ctx.assets.acquire_pixmap_gpu(gpu, pixmap_key) else {
            return;
        };
        let (tw, th) = tex.size();
        let (draw_pos, draw_size, uv_min, uv_max) = compute_fit_rect(pos, size, tw, th, props.fit);
        ctx.draw_list.push_textured_quad(
            tex.id(),
            draw_pos,
            draw_size,
            uv_min,
            uv_max,
            tint,
            radii,
        );
        return;
    }

    let max_dim = props
        .max_dim
        .unwrap_or_else(|| size.x.max(size.y).ceil().max(1.0) as u32);
    let AcquireImageResult::Ready {
        texture,
        width,
        height,
        cache_key,
    } = ctx.assets.acquire_image(&props.path, max_dim)
    else {
        return;
    };

    let texture_id = if props.blur_radius > 0.0 {
        ctx.previews
            .resolve_blurred_image(cache_key, texture, props.blur_radius)
            .unwrap_or_else(|| texture.id())
    } else {
        texture.id()
    };

    let (draw_pos, draw_size, uv_min, uv_max) =
        compute_fit_rect(pos, size, width, height, props.fit);
    ctx.draw_list
        .push_textured_quad(texture_id, draw_pos, draw_size, uv_min, uv_max, tint, radii);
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
    let width = size.x.round().max(1.0) as u32;
    let height = size.y.round().max(1.0) as u32;

    let Ok(rect) = (if props.is_inline {
        ctx.assets
            .rasterize_svg(props.source.as_bytes(), width, height)
    } else {
        ctx.assets.rasterize_svg_path(&props.source, width, height)
    }) else {
        return;
    };
    let Some(gpu) = ctx.gpu else {
        return;
    };
    let Some(svg_tex) = ctx.assets.sync_svg_atlas(gpu) else {
        return;
    };
    let (aw, ah) = svg_tex.size();
    let uv_min = rect.uv_min(aw, ah);
    let uv_max = rect.uv_max(aw, ah);
    let tint = props.tint.scale_alpha(opacity).to_linear();
    ctx.draw_list
        .push_textured_quad(svg_tex.id(), pos, size, uv_min, uv_max, tint, radii);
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
    let Some((texture_id, tw, th)) = ctx
        .previews
        .resolve_preview(&props.toplevel_id, props.blur_radius)
    else {
        return;
    };
    let tint = props.tint.scale_alpha(opacity).to_linear();
    let (draw_pos, draw_size, uv_min, uv_max) = compute_fit_rect(pos, size, tw, th, props.fit);
    ctx.draw_list
        .push_textured_quad(texture_id, draw_pos, draw_size, uv_min, uv_max, tint, radii);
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
    let Some((texture_id, tw, th)) = ctx.previews.resolve_viewport(props.scene_id, w_px, h_px)
    else {
        return;
    };
    let tint = props.tint.scale_alpha(opacity).to_linear();
    let (draw_pos, draw_size, uv_min, uv_max) = compute_fit_rect(pos, size, tw, th, props.fit);
    ctx.draw_list
        .push_textured_quad(texture_id, draw_pos, draw_size, uv_min, uv_max, tint, radii);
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
    ctx.draw_list.push_clip(ClipRect::from_pos_size(pos, size));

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
            ctx.draw_list.push_rect(
                Vec2::new(pos.x + start_x - scroll_x, pos.y),
                Vec2::new(sel_w, size.y),
                props.selection_color.scale_alpha(opacity).to_linear(),
            );
        }
    }

    let (display_text, display_color) = if props.value.is_empty() {
        (props.placeholder.as_str(), props.placeholder_color)
    } else {
        (props.value.as_str(), props.color)
    };

    if !display_text.is_empty()
        && let Ok(fonts) = ctx.assets.ensure_fonts()
    {
        let mask_size = fonts.atlas().size();
        let color_size = fonts.color_atlas().size();
        if let Ok(shaped) = fonts.shape_and_cache(display_text, &text_style) {
            let text_y = pos.y + ((size.y - shaped.metrics.height) * 0.5).max(0.0);
            ctx.draw_list.push_text_run_with_color_atlas(
                Vec2::new(pos.x - scroll_x, text_y),
                shaped,
                mask_size,
                color_size,
                display_color.scale_alpha(opacity).to_linear(),
            );
        }
    }

    if is_focused && ctx.state.caret_visible {
        let cursor = crate::text_input::clamp_char_boundary(&props.value, input_state.cursor);
        let caret_x = ctx
            .assets
            .measure_text(&props.value[..cursor], &text_style)
            .map_or(0.0, |m| m.width);
        let caret_h = (props.font_size * 1.2).min(size.y).max(1.0);
        let caret_y = pos.y + ((size.y - caret_h) * 0.5).max(0.0);
        ctx.draw_list.push_rect(
            Vec2::new(pos.x + caret_x - scroll_x, caret_y),
            Vec2::new(CARET_WIDTH_PX, caret_h),
            props.caret_color.scale_alpha(opacity).to_linear(),
        );
    }

    let _ = ctx.draw_list.pop_clip();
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
    use super::*;
    use crate::node::PreviewProps;
    use crate::style::{Border, Color, CornerRadii, Gradient, Shadow};
    use hati_core::{Reactor, ReactorOptions};
    use mani::render2d::{UiQuadKind, quad_flags};

    struct TestPreview(TextureId);
    impl PreviewResolver for TestPreview {
        fn resolve_preview(
            &mut self,
            _toplevel_id: &str,
            _blur_radius: f32,
        ) -> Option<(TextureId, u32, u32)> {
            Some((self.0, 200, 100))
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
            draw_list: &mut UiDrawList,
        ) {
            self.0.push((canvas_id, bounds));
            draw_list.push_rect(
                Vec2::new(bounds.x, bounds.y),
                Vec2::new(bounds.width, bounds.height),
                LinearColor::WHITE,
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
    fn paints_radial_gradient_preview_and_canvas_into_draw_list() {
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
        let root = tree.add_node(root_node).expect("root");
        tree.set_root(root).expect("set root");
        tree.layout_boxes[root.0] = LayoutBox {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 200.0,
            content_width: 300.0,
            content_height: 200.0,
        };

        let preview = tree
            .add_node(UiNode::new(NodeKind::Preview(PreviewProps {
                toplevel_id: "win-1".to_string(),
                fit: ImageFit::Cover,
                ..PreviewProps::default()
            })))
            .expect("preview");
        tree.layout_boxes[preview.0] = LayoutBox {
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 100.0,
            content_width: 100.0,
            content_height: 100.0,
        };
        tree.append_child(root, preview).expect("append preview");

        let canvas = tree
            .add_node(UiNode::new(NodeKind::Canvas(7)))
            .expect("canvas");
        tree.layout_boxes[canvas.0] = LayoutBox {
            x: 120.0,
            y: 20.0,
            width: 50.0,
            height: 50.0,
            content_width: 50.0,
            content_height: 50.0,
        };
        tree.append_child(root, canvas).expect("append canvas");

        let state = UiWindowState::new();
        let mut draw_list = UiDrawList::new();
        let mut previews = TestPreview(TextureId::next());
        let mut canvas_drawer = RecordingCanvas(Vec::new());

        paint_tree(
            &tree,
            &state,
            &mut assets,
            None,
            &mut draw_list,
            &mut previews,
            &mut canvas_drawer,
        );

        let has_radial = draw_list.quads().iter().any(|q| {
            q.kind == UiQuadKind::GradientRect as u32
                && (q.flags & quad_flags::RADIAL_GRADIENT) != 0
        });
        assert!(has_radial);
        assert_eq!(canvas_drawer.0.len(), 1);
        assert_eq!(canvas_drawer.0[0].0, 7);
        assert!(draw_list.quads().len() >= 5);
    }
}
