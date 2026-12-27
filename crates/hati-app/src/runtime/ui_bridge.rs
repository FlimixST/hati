//! Native `@_hati_ui` bindings: `WindowHandle`, `CanvasCtx`, `parse_ui_tree`, and asset helpers.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use glam::Vec2;
use hati_core::{CursorShape, WindowId};
use hati_gfx::{
    AcquireImageResult, CanvasShaderUniform, Compositor, PIXMAP_URI_PREFIX, PixmapFormat,
    TextStyle, UiAssets,
};
use hati_ui::{
    Border, Color, CornerRadii, EventMask, Gradient, GradientKind, ImageFit, ImageProps,
    InputProps, LayoutBox, NodeId, NodeKind, NodeStyle, PreviewProps, Shadow, SvgProps, TextAlign,
    TextProps, UiNode, UiTree, ViewportProps,
};
use hati_wayland::{
    AnchorRect, Anchors, InputMode, InputRect, Keyboard, Layer, Margins, PopupAlign,
    PopupPlacement, WindowKind, WindowOptions,
};
use mani::core::LinearColor;
use mani::render2d::kurbo::{Affine, Rect as KurboRect, RoundedRect, RoundedRectRadii, Stroke};
use mani::render2d::peniko::{self, Fill, Gradient as PenikoGradient, ImageBrush};
use mani::render2d::{append_svg_tree, draw_layout, vello};
use mani::shader::ShaderId;
use mlua::{Function, Lua, RegistryKey, Table, UserData, UserDataMethods, Value};
use slotmap::Key;
use taffy::prelude::{
    AlignItems, Dimension, FlexDirection, FlexWrap, JustifyContent, LengthPercentage,
    LengthPercentageAuto, Position as TaffyPosition, Rect, Size,
};

use crate::runtime::scene::SceneHandle;
use crate::runtime::{AppWindow, NodeCallbacks, SharedHost, SharedVm};

const PARSE_DEPTH_MAX: usize = 64;

/// Luau handle wrapping a Wayland [`WindowId`].
#[derive(Clone)]
pub struct WindowHandle {
    pub id: WindowId,
    host: SharedHost,
    vm: SharedVm,
}

impl UserData for WindowHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("update", |_, this, patch: Table| {
            let mut host = this.host.borrow_mut();
            if let Ok(scene_ud) = patch.get::<mlua::AnyUserData>("scene")
                && let Ok(sh) = scene_ud.borrow::<SceneHandle>()
                && let Some(win) = host.windows.get_mut(&this.id)
            {
                win.scene = Some(sh.id);
                win.dirty = true;
            } else if let Ok(Value::Nil) = patch.get::<Value>("scene")
                && patch.contains_key("scene")?
                && let Some(win) = host.windows.get_mut(&this.id)
            {
                win.scene = None;
                win.dirty = true;
            }

            let updated_opts = if let Some(win) = host.windows.get_mut(&this.id) {
                apply_window_patch(&mut win.options, &patch);
                win.dirty = true;
                Some(win.options.clone())
            } else {
                None
            };
            if let Some(opts) = updated_opts
                && let Some(wl) = host.wayland.as_mut()
            {
                wl.apply_window_options(this.id, &opts);
            }
            host.needs_redraw = true;
            Ok(())
        });

        methods.add_method("show_popup", |_, this, placement: Table| {
            let mut host = this.host.borrow_mut();
            let Some(parent_id) = host.windows.get(&this.id).and_then(|w| w.parent_id) else {
                return Err(mlua::Error::RuntimeError(
                    "show_popup called on non-popup window".to_string(),
                ));
            };
            let serial = placement
                .get::<Option<u32>>("serial")?
                .unwrap_or_else(|| host.wayland.as_ref().map_or(0, |w| w.last_serial()));
            let alignment = match placement.get::<Option<String>>("alignment")?.as_deref() {
                Some("right") => PopupAlign::Right,
                _ => PopupAlign::Left,
            };
            let req = PopupPlacement {
                anchor: AnchorRect {
                    x: placement.get::<Option<i32>>("x")?.unwrap_or(0),
                    y: placement.get::<Option<i32>>("y")?.unwrap_or(0),
                    width: placement.get::<Option<i32>>("width")?.unwrap_or(1),
                    height: placement.get::<Option<i32>>("height")?.unwrap_or(1),
                },
                serial,
                alignment,
            };
            if let Some(wl) = host.wayland.as_mut() {
                wl.show_popup(this.id, parent_id, req)
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            }
            if let Some(win) = host.windows.get_mut(&this.id) {
                win.dirty = true;
            }
            host.needs_redraw = true;
            Ok(())
        });

        methods.add_method("hide", |_, this, ()| {
            let mut host = this.host.borrow_mut();
            host.compositor.destroy_surface(this.id);
            if let Some(wl) = host.wayland.as_mut() {
                wl.hide_popup(this.id);
            }
            Ok(())
        });

        methods.add_method("close", |_, this, ()| {
            {
                let mut vm = this.vm.borrow_mut();
                vm.window_renders.remove(&this.id);
                vm.window_resizes.remove(&this.id);
                vm.window_callbacks.remove(&this.id);
                vm.window_canvases.remove(&this.id);
                vm.owned_windows.retain(|&id| id != this.id);
            }
            let mut host = this.host.borrow_mut();
            host.compositor.destroy_surface(this.id);
            if let Some(wl) = host.wayland.as_mut() {
                wl.destroy_window(this.id);
            }
            host.windows.remove(&this.id);
            Ok(())
        });

        methods.add_method("invalidate", |_, this, ()| {
            let mut host = this.host.borrow_mut();
            if let Some(win) = host.windows.get_mut(&this.id) {
                win.dirty = true;
            }
            host.needs_redraw = true;
            Ok(())
        });

        methods.add_method("size", |_, this, ()| {
            let host = this.host.borrow();
            let (w, h) = host
                .wayland
                .as_ref()
                .and_then(|wl| wl.window(this.id))
                .map(|w| (w.width.max(0), w.height.max(0)))
                .unwrap_or_else(|| {
                    host.windows.get(&this.id).map_or((0, 0), |w| {
                        (w.options.width as i32, w.options.height as i32)
                    })
                });
            Ok((w, h))
        });

        methods.add_method("scale", |_, this, ()| {
            let host = this.host.borrow();
            let scale = host
                .wayland
                .as_ref()
                .and_then(|wl| wl.window(this.id))
                .map_or(1.0, |w| w.scale_factor());
            Ok(scale)
        });

        methods.add_method("start_move", |_, this, ()| {
            let host = this.host.borrow();
            if let Some(wl) = host.wayland.as_ref() {
                wl.start_window_move(this.id);
            }
            Ok(())
        });

        methods.add_method("input_region", |_, this, rects_val: Value| {
            let rects: Option<Vec<InputRect>> = match rects_val {
                Value::Table(tbl) => {
                    let mut out = Vec::new();
                    for entry in tbl.sequence_values::<Table>() {
                        let r = entry?;
                        let x = r.get::<Option<i32>>("x")?.unwrap_or(0);
                        let y = r.get::<Option<i32>>("y")?.unwrap_or(0);
                        let w = r
                            .get::<Option<i32>>("w")?
                            .or_else(|| r.get::<Option<i32>>("width").ok().flatten())
                            .unwrap_or(0)
                            .max(0);
                        let h = r
                            .get::<Option<i32>>("h")?
                            .or_else(|| r.get::<Option<i32>>("height").ok().flatten())
                            .unwrap_or(0)
                            .max(0);
                        out.push(InputRect { x, y, w, h });
                    }
                    Some(out)
                }
                _ => None,
            };
            let mut host = this.host.borrow_mut();
            let input_mode = if let Some(win) = host.windows.get_mut(&this.id) {
                win.options.input_region = rects.clone();
                win.options.input
            } else {
                InputMode::Full
            };
            if let Some(wl) = host.wayland.as_mut() {
                wl.set_window_input_region(this.id, input_mode, rects.as_deref());
            }
            Ok(())
        });
    }
}

/// Recorded 2D canvas drawing command replayed into `vello::Scene` after Luau returns.
pub enum CanvasCmd {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
        radius: CornerRadii,
        border: Option<Border>,
        shadow: Option<Shadow>,
    },
    Gradient {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        gradient: Gradient,
        radius: CornerRadii,
    },
    Text {
        text: String,
        x: f32,
        y: f32,
        font: Option<String>,
        font_size: f32,
        color: Color,
    },
    Image {
        path: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tint: Color,
        radius: CornerRadii,
    },
    Svg {
        src: String,
        is_inline: bool,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tint: Color,
        radius: CornerRadii,
    },
    Shader {
        name: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
        extra: [f32; 4],
        params: [f32; 4],
        radius: CornerRadii,
    },
    PushClip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: CornerRadii,
    },
    PopClip,
}

/// Luau 2D drawing context passed to `ui.canvas(function(ctx) ... end)`.
pub struct CanvasCtx {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub cmds: Rc<RefCell<Vec<CanvasCmd>>>,
}

impl UserData for CanvasCtx {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("size", |_, this, ()| Ok((this.width, this.height)));
        methods.add_method("bounds", |_, this, ()| {
            Ok((this.x, this.y, this.width, this.height))
        });

        methods.add_method("rect", |_, this, opts: Table| {
            let color = opts
                .get::<Value>("color")
                .ok()
                .and_then(|v| parse_color(&v))
                .or_else(|| {
                    opts.get::<Value>("background")
                        .ok()
                        .and_then(|v| parse_color(&v))
                })
                .unwrap_or(Color::WHITE);
            let border = parse_border(&opts);
            let shadow = parse_shadow(&opts);
            let radius = opts
                .get::<Value>("radius")
                .ok()
                .and_then(|v| parse_radius(&v))
                .unwrap_or(CornerRadii::ZERO);
            this.cmds.borrow_mut().push(CanvasCmd::Rect {
                x: get_f32(&opts, "x", 0.0),
                y: get_f32(&opts, "y", 0.0),
                w: get_f32(&opts, "width", get_f32(&opts, "w", this.width)),
                h: get_f32(&opts, "height", get_f32(&opts, "h", this.height)),
                color,
                radius,
                border,
                shadow,
            });
            Ok(())
        });

        methods.add_method("gradient", |_, this, opts: Table| {
            let from = opts
                .get::<Value>("from")
                .ok()
                .and_then(|v| parse_color(&v))
                .unwrap_or(Color::WHITE);
            let to = opts
                .get::<Value>("to")
                .ok()
                .and_then(|v| parse_color(&v))
                .unwrap_or(Color::BLACK);
            let kind = match opts.get::<Option<String>>("kind")?.as_deref() {
                Some("radial") => GradientKind::Radial,
                _ => GradientKind::Linear {
                    angle_deg: get_f32(&opts, "angle", 0.0),
                },
            };
            let radius = opts
                .get::<Value>("radius")
                .ok()
                .and_then(|v| parse_radius(&v))
                .unwrap_or(CornerRadii::ZERO);
            this.cmds.borrow_mut().push(CanvasCmd::Gradient {
                x: get_f32(&opts, "x", 0.0),
                y: get_f32(&opts, "y", 0.0),
                w: get_f32(&opts, "width", get_f32(&opts, "w", this.width)),
                h: get_f32(&opts, "height", get_f32(&opts, "h", this.height)),
                gradient: Gradient { kind, from, to },
                radius,
            });
            Ok(())
        });

        methods.add_method(
            "text",
            |_, this, (text, opts): (mlua::String, Option<Table>)| {
                let text = text.to_string_lossy();
                let (x, y, font, font_size, color) = match opts {
                    Some(t) => (
                        get_f32(&t, "x", 0.0),
                        get_f32(&t, "y", 0.0),
                        t.get::<Option<String>>("font").ok().flatten(),
                        get_f32(&t, "font_size", 14.0),
                        t.get::<Value>("color")
                            .ok()
                            .and_then(|v| parse_color(&v))
                            .unwrap_or(Color::WHITE),
                    ),
                    None => (0.0, 0.0, None, 14.0, Color::WHITE),
                };
                this.cmds.borrow_mut().push(CanvasCmd::Text {
                    text,
                    x,
                    y,
                    font,
                    font_size,
                    color,
                });
                Ok(())
            },
        );

        methods.add_method(
            "image",
            |_, this, (path, opts): (mlua::String, Option<Table>)| {
                let path = path.to_string_lossy();
                let (x, y, w, h, tint, radius) = match opts {
                    Some(t) => (
                        get_f32(&t, "x", 0.0),
                        get_f32(&t, "y", 0.0),
                        get_f32(&t, "width", get_f32(&t, "w", this.width)),
                        get_f32(&t, "height", get_f32(&t, "h", this.height)),
                        t.get::<Value>("tint")
                            .ok()
                            .and_then(|v| parse_color(&v))
                            .unwrap_or(Color::WHITE),
                        t.get::<Value>("radius")
                            .ok()
                            .and_then(|v| parse_radius(&v))
                            .unwrap_or(CornerRadii::ZERO),
                    ),
                    None => (
                        0.0,
                        0.0,
                        this.width,
                        this.height,
                        Color::WHITE,
                        CornerRadii::ZERO,
                    ),
                };
                this.cmds.borrow_mut().push(CanvasCmd::Image {
                    path,
                    x,
                    y,
                    w,
                    h,
                    tint,
                    radius,
                });
                Ok(())
            },
        );

        methods.add_method("svg", |_, this, (src, opts): (String, Option<Table>)| {
            let default_inline = src.starts_with('<');
            let (x, y, w, h, tint, radius, is_inline) = match opts {
                Some(t) => (
                    get_f32(&t, "x", 0.0),
                    get_f32(&t, "y", 0.0),
                    get_f32(&t, "width", get_f32(&t, "w", this.width)),
                    get_f32(&t, "height", get_f32(&t, "h", this.height)),
                    t.get::<Value>("tint")
                        .ok()
                        .and_then(|v| parse_color(&v))
                        .or_else(|| t.get::<Value>("color").ok().and_then(|v| parse_color(&v)))
                        .unwrap_or(Color::WHITE),
                    t.get::<Value>("radius")
                        .ok()
                        .and_then(|v| parse_radius(&v))
                        .unwrap_or(CornerRadii::ZERO),
                    t.get::<Option<bool>>("is_inline")
                        .ok()
                        .flatten()
                        .unwrap_or(default_inline),
                ),
                None => (
                    0.0,
                    0.0,
                    this.width,
                    this.height,
                    Color::WHITE,
                    CornerRadii::ZERO,
                    default_inline,
                ),
            };
            this.cmds.borrow_mut().push(CanvasCmd::Svg {
                src,
                is_inline,
                x,
                y,
                w,
                h,
                tint,
                radius,
            });
            Ok(())
        });

        methods.add_method(
            "shader",
            |_, this, (name, opts): (String, Option<Table>)| {
                let (x, y, w, h, color, extra, params, radius) = match opts {
                    Some(t) => (
                        get_f32(&t, "x", 0.0),
                        get_f32(&t, "y", 0.0),
                        get_f32(&t, "width", get_f32(&t, "w", this.width)),
                        get_f32(&t, "height", get_f32(&t, "h", this.height)),
                        t.get::<Value>("color")
                            .ok()
                            .and_then(|v| parse_color(&v))
                            .unwrap_or(Color::WHITE),
                        parse_vec4(&t, "extra").unwrap_or([0.0; 4]),
                        parse_vec4(&t, "params").unwrap_or([0.0; 4]),
                        t.get::<Value>("radius")
                            .ok()
                            .and_then(|v| parse_radius(&v))
                            .unwrap_or(CornerRadii::ZERO),
                    ),
                    None => (
                        0.0,
                        0.0,
                        this.width,
                        this.height,
                        Color::WHITE,
                        [0.0; 4],
                        [0.0; 4],
                        CornerRadii::ZERO,
                    ),
                };
                this.cmds.borrow_mut().push(CanvasCmd::Shader {
                    name,
                    x,
                    y,
                    w,
                    h,
                    color,
                    extra,
                    params,
                    radius,
                });
                Ok(())
            },
        );

        methods.add_method("push_clip", |_, this, opts: Table| {
            let radius = opts
                .get::<Value>("radius")
                .ok()
                .and_then(|v| parse_radius(&v))
                .unwrap_or(CornerRadii::ZERO);
            this.cmds.borrow_mut().push(CanvasCmd::PushClip {
                x: get_f32(&opts, "x", 0.0),
                y: get_f32(&opts, "y", 0.0),
                w: get_f32(&opts, "width", get_f32(&opts, "w", this.width)),
                h: get_f32(&opts, "height", get_f32(&opts, "h", this.height)),
                radius,
            });
            Ok(())
        });

        methods.add_method("pop_clip", |_, this, ()| {
            this.cmds.borrow_mut().push(CanvasCmd::PopClip);
            Ok(())
        });
    }
}

/// Pre-renders all [`CanvasCmd::Shader`] commands in `cmds` into pooled offscreen textures
/// registered on `compositor`.
///
/// Missing or invalid shaders log a warning and are omitted so [`replay_canvas_cmds`] falls
/// back to the solid `color` fill. Callers must unregister every handle appended to
/// `registered_externals` after `render_window` or `render_offscreen`.
pub fn prepare_canvas_shaders(
    cmds: &[CanvasCmd],
    scale: f32,
    ui_shaders: &HashMap<String, ShaderId>,
    compositor: &mut Compositor,
    registered_externals: &mut Vec<peniko::ImageData>,
) -> HashMap<usize, peniko::ImageData> {
    let mut rendered = HashMap::new();
    let time_sec = compositor.ui_time();
    let clamped_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    for (cmd_idx, cmd) in cmds.iter().enumerate() {
        let CanvasCmd::Shader {
            name,
            w,
            h,
            color,
            extra,
            params,
            radius,
            ..
        } = cmd
        else {
            continue;
        };
        if *w <= 0.0 || *h <= 0.0 {
            continue;
        }
        let Some(&shader_id) = ui_shaders.get(name) else {
            log::warn!("canvas shader '{name}' not registered; falling back to solid color");
            continue;
        };
        let width_px = (*w * clamped_scale).round().max(1.0) as u32;
        let height_px = (*h * clamped_scale).round().max(1.0) as u32;
        let uniform = CanvasShaderUniform {
            size_time: [width_px as f32, height_px as f32, time_sec, 0.0],
            color: [color.r, color.g, color.b, color.a],
            extra: *extra,
            params: *params,
            radii: radius.to_array(),
        };
        match compositor.render_canvas_shader(shader_id, width_px, height_px, &uniform) {
            Ok(img) => {
                registered_externals.push(img.clone());
                rendered.insert(cmd_idx, img);
            }
            Err(err) => {
                log::warn!("canvas shader '{name}' failed: {err}; falling back to solid color");
            }
        }
    }
    rendered
}

/// Replays recorded [`CanvasCmd`]s into `scene` offset by `bounds`.
pub fn replay_canvas_cmds(
    cmds: &[CanvasCmd],
    bounds: LayoutBox,
    scene: &mut vello::Scene,
    assets: &mut UiAssets,
    shader_images: Option<&HashMap<usize, peniko::ImageData>>,
) {
    let origin = Vec2::new(bounds.x, bounds.y);
    for (cmd_idx, cmd) in cmds.iter().enumerate() {
        match cmd {
            CanvasCmd::Rect {
                x,
                y,
                w,
                h,
                color,
                radius,
                border,
                shadow,
            } => {
                let pos = origin + Vec2::new(*x, *y);
                let size = Vec2::new(*w, *h);
                if size.x <= 0.0 || size.y <= 0.0 {
                    continue;
                }
                let radii = radius.to_array();
                if let Some(s) = shadow {
                    let sw = (size.x + s.spread * 2.0).max(0.0);
                    let sh = (size.y + s.spread * 2.0).max(0.0);
                    if sw > 0.0 && sh > 0.0 {
                        let srect = KurboRect::from_origin_size(
                            (
                                f64::from(pos.x + s.offset_x - s.spread),
                                f64::from(pos.y + s.offset_y - s.spread),
                            ),
                            (f64::from(sw), f64::from(sh)),
                        );
                        let avg_r = f64::from(
                            ((radii[0] + radii[1] + radii[2] + radii[3]) * 0.25 + s.spread)
                                .max(0.0),
                        );
                        let std_dev = f64::from((s.blur * 0.5).max(0.0));
                        scene.draw_blurred_rounded_rect(
                            Affine::IDENTITY,
                            srect,
                            s.color.to_peniko(),
                            avg_r,
                            std_dev,
                        );
                    }
                }
                let rrect = make_canvas_rrect(pos, size, radii);
                scene.fill(
                    Fill::NonZero,
                    Affine::IDENTITY,
                    color.to_peniko(),
                    None,
                    &rrect,
                );
                if let Some(b) = border
                    && b.width > 0.0
                {
                    let inset = b.width * 0.5;
                    let inner_radii = [
                        (radii[0] - inset).max(0.0),
                        (radii[1] - inset).max(0.0),
                        (radii[2] - inset).max(0.0),
                        (radii[3] - inset).max(0.0),
                    ];
                    let stroke_rect = make_canvas_rrect(
                        Vec2::new(pos.x + inset, pos.y + inset),
                        Vec2::new((size.x - b.width).max(0.0), (size.y - b.width).max(0.0)),
                        inner_radii,
                    );
                    scene.stroke(
                        &Stroke::new(f64::from(b.width)),
                        Affine::IDENTITY,
                        b.color.to_peniko(),
                        None,
                        &stroke_rect,
                    );
                }
            }
            CanvasCmd::Gradient {
                x,
                y,
                w,
                h,
                gradient,
                radius,
            } => {
                let pos = origin + Vec2::new(*x, *y);
                let size = Vec2::new(*w, *h);
                if size.x <= 0.0 || size.y <= 0.0 {
                    continue;
                }
                let from = gradient.from.to_peniko();
                let to = gradient.to.to_peniko();
                let cx = f64::from(pos.x) + f64::from(size.x) * 0.5;
                let cy = f64::from(pos.y) + f64::from(size.y) * 0.5;
                let grad = match gradient.kind {
                    GradientKind::Linear { angle_deg } => {
                        let rad = f64::from(angle_deg.to_radians());
                        let dx = rad.cos() * f64::from(size.x) * 0.5;
                        let dy = rad.sin() * f64::from(size.y) * 0.5;
                        PenikoGradient::new_linear((cx - dx, cy - dy), (cx + dx, cy + dy))
                            .with_stops([(0.0, from), (1.0, to)])
                    }
                    GradientKind::Radial => {
                        let r = (size.x.max(size.y) * 0.5).max(1.0);
                        PenikoGradient::new_radial((cx, cy), r).with_stops([(0.0, from), (1.0, to)])
                    }
                };
                let rrect = make_canvas_rrect(pos, size, radius.to_array());
                scene.fill(Fill::NonZero, Affine::IDENTITY, &grad, None, &rrect);
            }
            CanvasCmd::Text {
                text,
                x,
                y,
                font,
                font_size,
                color,
            } => {
                if text.is_empty() {
                    continue;
                }
                let Ok(style) =
                    assets.resolve_text_style(font.as_deref(), *font_size, font_size * 1.25, None)
                else {
                    continue;
                };
                let layout = assets.layout_text(text, &style, color.to_peniko());
                let pos = origin + Vec2::new(*x, *y);
                draw_layout(
                    scene,
                    &layout,
                    Affine::translate((f64::from(pos.x), f64::from(pos.y))),
                );
            }
            CanvasCmd::Image {
                path,
                x,
                y,
                w,
                h,
                tint,
                radius,
            } => {
                let pos = origin + Vec2::new(*x, *y);
                let size = Vec2::new(*w, *h);
                if size.x <= 0.0 || size.y <= 0.0 {
                    continue;
                }
                let image_opt = if let Some(key) = path.strip_prefix(PIXMAP_URI_PREFIX) {
                    assets.pixmap_image(key)
                } else {
                    let max_dim = w.max(*h).ceil().max(1.0) as u32;
                    match assets.acquire_image(path, max_dim) {
                        AcquireImageResult::Ready { image, .. } => Some(image.clone()),
                        _ => None,
                    }
                };
                if let Some(image) = image_opt
                    && image.width > 0
                    && image.height > 0
                {
                    let alpha = tint.a.clamp(0.0, 1.0);
                    if alpha <= 0.0 {
                        continue;
                    }
                    let radii = radius.to_array();
                    let sx = f64::from(size.x) / f64::from(image.width);
                    let sy = f64::from(size.y) / f64::from(image.height);
                    let transform =
                        Affine::new([sx, 0.0, 0.0, sy, f64::from(pos.x), f64::from(pos.y)]);
                    let rgb_tint = canvas_has_rgb_tint(*tint);
                    let clip_shape = make_canvas_rrect(pos, size, radii);
                    if rgb_tint {
                        scene.push_layer(
                            Fill::NonZero,
                            peniko::BlendMode::default(),
                            alpha,
                            Affine::IDENTITY,
                            &clip_shape,
                        );
                        scene.draw_image(&ImageBrush::new(image), transform);
                        apply_canvas_rgb_tint_layer(scene, *tint, &clip_shape);
                        scene.pop_layer();
                    } else {
                        let has_radii = radii.iter().any(|&r| r > 0.0);
                        if has_radii {
                            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &clip_shape);
                        }
                        let brush = ImageBrush::new(image).with_alpha(alpha);
                        scene.draw_image(&brush, transform);
                        if has_radii {
                            scene.pop_layer();
                        }
                    }
                }
            }
            CanvasCmd::Svg {
                src,
                is_inline,
                x,
                y,
                w,
                h,
                tint,
                radius,
            } => {
                let pos = origin + Vec2::new(*x, *y);
                let size = Vec2::new(*w, *h);
                if src.is_empty() || size.x <= 0.0 || size.y <= 0.0 {
                    continue;
                }
                let Ok(tree) = (if *is_inline {
                    assets.load_svg_str(src)
                } else {
                    assets.load_svg_path(src)
                }) else {
                    continue;
                };
                let svg_size = tree.size();
                if svg_size.width() <= 0.0 || svg_size.height() <= 0.0 {
                    continue;
                }
                let sx = f64::from(size.x) / f64::from(svg_size.width());
                let sy = f64::from(size.y) / f64::from(svg_size.height());
                let transform = Affine::new([sx, 0.0, 0.0, sy, f64::from(pos.x), f64::from(pos.y)]);
                let alpha = tint.a.clamp(0.0, 1.0);
                if alpha <= 0.0 {
                    continue;
                }
                let radii = radius.to_array();
                let rgb_tint = canvas_has_rgb_tint(*tint);
                let needs_layer = alpha < 1.0 || rgb_tint || radii.iter().any(|&r| r > 0.0);
                let clip_shape = make_canvas_rrect(pos, size, radii);
                if needs_layer {
                    scene.push_layer(
                        Fill::NonZero,
                        peniko::BlendMode::default(),
                        alpha,
                        Affine::IDENTITY,
                        &clip_shape,
                    );
                }
                append_svg_tree(scene, &tree, transform);
                if rgb_tint {
                    apply_canvas_rgb_tint_layer(scene, *tint, &clip_shape);
                }
                if needs_layer {
                    scene.pop_layer();
                }
            }
            CanvasCmd::Shader {
                x,
                y,
                w,
                h,
                color,
                radius,
                ..
            } => {
                let pos = origin + Vec2::new(*x, *y);
                let size = Vec2::new(*w, *h);
                if size.x <= 0.0 || size.y <= 0.0 {
                    continue;
                }
                let radii = radius.to_array();
                if let Some(image) = shader_images.and_then(|map| map.get(&cmd_idx))
                    && image.width > 0
                    && image.height > 0
                {
                    let has_radii = radii.iter().any(|&r| r > 0.0);
                    if has_radii {
                        let clip_shape = make_canvas_rrect(pos, size, radii);
                        scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &clip_shape);
                    }
                    let sx = f64::from(size.x) / f64::from(image.width);
                    let sy = f64::from(size.y) / f64::from(image.height);
                    let transform =
                        Affine::new([sx, 0.0, 0.0, sy, f64::from(pos.x), f64::from(pos.y)]);
                    let brush = ImageBrush::new(image.clone());
                    scene.draw_image(&brush, transform);
                    if has_radii {
                        scene.pop_layer();
                    }
                } else {
                    let rrect = make_canvas_rrect(pos, size, radii);
                    scene.fill(
                        Fill::NonZero,
                        Affine::IDENTITY,
                        color.to_peniko(),
                        None,
                        &rrect,
                    );
                }
            }
            CanvasCmd::PushClip { x, y, w, h, radius } => {
                let rrect = make_canvas_rrect(
                    origin + Vec2::new(*x, *y),
                    Vec2::new(*w, *h),
                    radius.to_array(),
                );
                scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &rrect);
            }
            CanvasCmd::PopClip => {
                scene.pop_layer();
            }
        }
    }
}

fn make_canvas_rrect(pos: Vec2, size: Vec2, radii: [f32; 4]) -> RoundedRect {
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

fn canvas_has_rgb_tint(tint: Color) -> bool {
    (tint.r - 1.0).abs() > 1e-4 || (tint.g - 1.0).abs() > 1e-4 || (tint.b - 1.0).abs() > 1e-4
}

fn apply_canvas_rgb_tint_layer(scene: &mut vello::Scene, tint: Color, clip_shape: &RoundedRect) {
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

/// Result of converting a Luau UI node table into a [`UiTree`] and callback maps.
pub struct ParsedUiTree {
    pub tree: UiTree,
    pub callbacks: HashMap<u32, NodeCallbacks>,
    pub canvases: HashMap<u32, RegistryKey>,
}

/// Converts a Luau node table tree into a retained [`UiTree`] with extracted callbacks.
pub fn parse_ui_tree(lua: &Lua, root_table: &Table) -> Result<ParsedUiTree, mlua::Error> {
    let mut tree = UiTree::new();
    let mut callbacks = HashMap::new();
    let mut canvases = HashMap::new();
    let mut next_cb_id = 1u32;
    let mut next_canvas_id = 1u32;

    let root_id = parse_node_rec(
        lua,
        root_table,
        &mut tree,
        &mut callbacks,
        &mut canvases,
        &mut next_cb_id,
        &mut next_canvas_id,
        0,
    )?;
    tree.set_root(root_id)
        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

    Ok(ParsedUiTree {
        tree,
        callbacks,
        canvases,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_node_rec(
    lua: &Lua,
    table: &Table,
    tree: &mut UiTree,
    callbacks: &mut HashMap<u32, NodeCallbacks>,
    canvases: &mut HashMap<u32, RegistryKey>,
    next_cb_id: &mut u32,
    next_canvas_id: &mut u32,
    depth: usize,
) -> Result<NodeId, mlua::Error> {
    if depth >= PARSE_DEPTH_MAX {
        return Err(mlua::Error::RuntimeError(format!(
            "ui tree depth exceeds {PARSE_DEPTH_MAX}"
        )));
    }

    let kind_str = table
        .get::<Option<String>>("kind")?
        .unwrap_or_else(|| "box".to_string());
    let key = get_lossy_string(table, "key")?;

    let kind = match kind_str.as_str() {
        "text" => NodeKind::Text(parse_text_props(table)?),
        "image" => NodeKind::Image(parse_image_props(table)?),
        "svg" => NodeKind::Svg(parse_svg_props(table)?),
        "preview" => NodeKind::Preview(parse_preview_props(table)?),
        "viewport" => NodeKind::Viewport(parse_viewport_props(table)?),
        "input" => NodeKind::Input(parse_input_props(table, key.as_deref())?),
        "canvas" => {
            let cid = *next_canvas_id;
            *next_canvas_id = next_canvas_id.wrapping_add(1).max(1);
            if let Ok(func) = table.get::<Function>("draw") {
                let rkey = lua.create_registry_value(func)?;
                canvases.insert(cid, rkey);
            }
            NodeKind::Canvas(cid)
        }
        _ => NodeKind::Box,
    };

    let mut node = UiNode::new(kind);
    node.key = key;
    node.style = parse_node_style(table)?;

    let (mask, node_cbs) = extract_node_callbacks(lua, table)?;
    if !mask.is_empty() {
        let cb_id = *next_cb_id;
        *next_cb_id = next_cb_id.wrapping_add(1).max(1);
        node.events = mask;
        node.callback_id = Some(cb_id);
        callbacks.insert(cb_id, node_cbs);
    }

    let node_id = tree
        .add_node(node)
        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

    if let Ok(children) = table.get::<Table>("children") {
        for pair in children.sequence_values::<Value>() {
            let val = pair?;
            if let Value::Table(child_tbl) = val {
                let child_id = parse_node_rec(
                    lua,
                    &child_tbl,
                    tree,
                    callbacks,
                    canvases,
                    next_cb_id,
                    next_canvas_id,
                    depth + 1,
                )?;
                tree.append_child(node_id, child_id)
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            }
        }
    }

    Ok(node_id)
}

fn extract_node_callbacks(
    lua: &Lua,
    table: &Table,
) -> Result<(EventMask, NodeCallbacks), mlua::Error> {
    let mut mask = EventMask::empty();
    let mut cbs = NodeCallbacks::default();

    let mut bind =
        |field: &str, flag: EventMask, slot: &mut Option<RegistryKey>| -> Result<(), mlua::Error> {
            if let Ok(func) = table.get::<Function>(field) {
                *slot = Some(lua.create_registry_value(func)?);
                mask |= flag;
            }
            Ok(())
        };

    bind("on_click", EventMask::CLICK, &mut cbs.on_click)?;
    bind(
        "on_right_click",
        EventMask::RIGHT_CLICK,
        &mut cbs.on_right_click,
    )?;
    bind(
        "on_middle_click",
        EventMask::MIDDLE_CLICK,
        &mut cbs.on_middle_click,
    )?;
    bind("on_press", EventMask::PRESS, &mut cbs.on_press)?;
    bind("on_release", EventMask::RELEASE, &mut cbs.on_release)?;
    bind("on_hover", EventMask::HOVER, &mut cbs.on_hover)?;
    bind("on_drag", EventMask::DRAG, &mut cbs.on_drag)?;
    bind("on_scroll", EventMask::SCROLL, &mut cbs.on_scroll)?;
    bind("on_key", EventMask::KEY, &mut cbs.on_key)?;
    bind("on_change", EventMask::CHANGE, &mut cbs.on_change)?;
    bind("on_submit", EventMask::SUBMIT, &mut cbs.on_submit)?;
    bind("on_escape", EventMask::ESCAPE, &mut cbs.on_escape)?;

    Ok((mask, cbs))
}

fn get_lossy_string(table: &Table, key: &str) -> Result<Option<String>, mlua::Error> {
    Ok(table
        .get::<Option<mlua::String>>(key)?
        .map(|s| s.to_string_lossy()))
}

fn parse_text_props(table: &Table) -> Result<TextProps, mlua::Error> {
    let mut props = TextProps {
        text: get_lossy_string(table, "text")?.unwrap_or_default(),
        font: get_lossy_string(table, "font")?,
        font_size: get_f32(table, "font_size", 14.0),
        line_height: table.get::<Option<f32>>("line_height")?,
        weight: table.get::<Option<u16>>("weight")?,
        italic: table.get::<Option<bool>>("italic")?.unwrap_or(false),
        wrap: table.get::<Option<bool>>("wrap")?.unwrap_or(false),
        color: table
            .get::<Value>("color")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(Color::WHITE),
        align: match table.get::<Option<String>>("align")?.as_deref() {
            Some("center") => TextAlign::Center,
            Some("right") => TextAlign::Right,
            _ => TextAlign::Left,
        },
        axes: Vec::new(),
    };
    if let Ok(axes_tbl) = table.get::<Table>("axes") {
        for pair in axes_tbl.pairs::<String, f32>() {
            if let Ok((tag, val)) = pair
                && tag.len() == 4
                && tag.is_ascii()
            {
                let b = tag.as_bytes();
                props.axes.push(([b[0], b[1], b[2], b[3]], val));
            }
        }
    }
    Ok(props)
}

fn parse_image_props(table: &Table) -> Result<ImageProps, mlua::Error> {
    Ok(ImageProps {
        path: get_lossy_string(table, "path")?.unwrap_or_default(),
        fit: parse_image_fit(table.get::<Option<String>>("fit")?.as_deref()),
        tint: table
            .get::<Value>("tint")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(Color::WHITE),
        blur_radius: get_f32(table, "blur", 0.0),
        max_dim: table.get::<Option<u32>>("max_dim")?,
    })
}

fn parse_svg_props(table: &Table) -> Result<SvgProps, mlua::Error> {
    let source = get_lossy_string(table, "source")?.unwrap_or_default();
    let is_inline = table
        .get::<Option<bool>>("is_inline")?
        .unwrap_or_else(|| source.starts_with('<'));
    let tint = table
        .get::<Value>("tint")
        .ok()
        .and_then(|v| parse_color(&v))
        .or_else(|| {
            table
                .get::<Value>("color")
                .ok()
                .and_then(|v| parse_color(&v))
        })
        .unwrap_or(Color::WHITE);
    Ok(SvgProps {
        source,
        tint,
        is_inline,
    })
}

fn parse_preview_props(table: &Table) -> Result<PreviewProps, mlua::Error> {
    Ok(PreviewProps {
        toplevel_id: get_lossy_string(table, "toplevel_id")?.unwrap_or_default(),
        fit: parse_image_fit(table.get::<Option<String>>("fit")?.as_deref()),
        tint: table
            .get::<Value>("tint")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(Color::WHITE),
        blur_radius: get_f32(table, "blur", 0.0),
    })
}

fn parse_viewport_props(table: &Table) -> Result<ViewportProps, mlua::Error> {
    let scene_id = table
        .get::<mlua::AnyUserData>("scene")
        .ok()
        .and_then(|ud| {
            ud.borrow::<SceneHandle>()
                .ok()
                .map(|s| s.id.data().as_ffi())
        })
        .unwrap_or(0);
    Ok(ViewportProps {
        scene_id,
        fit: parse_image_fit(table.get::<Option<String>>("fit")?.as_deref()),
        tint: table
            .get::<Value>("tint")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(Color::WHITE),
    })
}

fn parse_input_props(table: &Table, node_key: Option<&str>) -> Result<InputProps, mlua::Error> {
    let defaults = InputProps::default();
    Ok(InputProps {
        key: node_key.unwrap_or("input").to_string(),
        value: get_lossy_string(table, "value")?.unwrap_or_default(),
        placeholder: get_lossy_string(table, "placeholder")?.unwrap_or_default(),
        font: get_lossy_string(table, "font")?,
        font_size: get_f32(table, "font_size", defaults.font_size),
        color: table
            .get::<Value>("color")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(defaults.color),
        placeholder_color: table
            .get::<Value>("placeholder_color")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(defaults.placeholder_color),
        caret_color: table
            .get::<Value>("caret_color")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(defaults.caret_color),
        selection_color: table
            .get::<Value>("selection_color")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(defaults.selection_color),
        disabled: table.get::<Option<bool>>("disabled")?.unwrap_or(false),
        auto_focus: table.get::<Option<bool>>("auto_focus")?.unwrap_or(false),
    })
}

fn parse_node_style(table: &Table) -> Result<NodeStyle, mlua::Error> {
    let mut style = NodeStyle::default();
    if let Ok(sub) = table.get::<Table>("style") {
        apply_taffy_style(&mut style.layout, &sub)?;
    }
    apply_taffy_style(&mut style.layout, table)?;

    style.background = table
        .get::<Value>("background")
        .ok()
        .and_then(|v| parse_color(&v));
    if let Ok(grad) = table.get::<Table>("gradient") {
        let from = grad
            .get::<Value>("from")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(Color::WHITE);
        let to = grad
            .get::<Value>("to")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(Color::BLACK);
        let kind = match grad.get::<Option<String>>("kind")?.as_deref() {
            Some("radial") => GradientKind::Radial,
            _ => GradientKind::Linear {
                angle_deg: get_f32(&grad, "angle", 0.0),
            },
        };
        style.gradient = Some(Gradient { kind, from, to });
    }
    style.border = parse_border(table);
    style.shadow = parse_shadow(table);
    if let Ok(v) = table.get::<Value>("radius")
        && let Some(r) = parse_radius(&v)
    {
        style.radius = r;
    }
    style.opacity = get_f32(table, "opacity", 1.0);
    style.clip = table.get::<Option<bool>>("clip")?.unwrap_or(false);
    style.scroll_x = table.get::<Option<bool>>("scroll_x")?.unwrap_or(false);
    style.scroll_y = table.get::<Option<bool>>("scroll_y")?.unwrap_or(false);
    style.focusable = table.get::<Option<bool>>("focusable")?.unwrap_or(false);
    style.cursor = table
        .get::<Option<String>>("cursor")?
        .as_deref()
        .and_then(parse_cursor_shape);

    Ok(style)
}

fn apply_taffy_style(layout: &mut taffy::Style, t: &Table) -> Result<(), mlua::Error> {
    if let Some(d) = parse_dimension_field(t, "width") {
        layout.size.width = d;
    }
    if let Some(d) = parse_dimension_field(t, "height") {
        layout.size.height = d;
    }
    if let Some(d) = parse_dimension_field(t, "min_width") {
        layout.min_size.width = d;
    }
    if let Some(d) = parse_dimension_field(t, "min_height") {
        layout.min_size.height = d;
    }
    if let Some(d) = parse_dimension_field(t, "max_width") {
        layout.max_size.width = d;
    }
    if let Some(d) = parse_dimension_field(t, "max_height") {
        layout.max_size.height = d;
    }
    if let Some(dir) = t.get::<Option<String>>("flex_direction")? {
        layout.flex_direction = match dir.as_str() {
            "row" => FlexDirection::Row,
            "row_reverse" => FlexDirection::RowReverse,
            "column_reverse" => FlexDirection::ColumnReverse,
            _ => FlexDirection::Column,
        };
    }
    if let Some(f) = t.get::<Option<f32>>("flex")? {
        if f > 0.0 {
            layout.flex_grow = f;
            layout.flex_shrink = 1.0;
            layout.flex_basis = Dimension::Length(0.0);
        } else if f == 0.0 {
            layout.flex_grow = 0.0;
            layout.flex_shrink = 0.0;
            layout.flex_basis = Dimension::Auto;
        } else {
            layout.flex_grow = 0.0;
            layout.flex_shrink = -f;
            layout.flex_basis = Dimension::Auto;
        }
    }
    if let Some(fg) = t.get::<Option<f32>>("flex_grow")? {
        layout.flex_grow = fg;
    }
    if let Some(fs) = t.get::<Option<f32>>("flex_shrink")? {
        layout.flex_shrink = fs;
    }
    if let Some(fb) = parse_dimension_field(t, "flex_basis") {
        layout.flex_basis = fb;
    }
    if let Some(fw) = t.get::<Option<String>>("flex_wrap")? {
        layout.flex_wrap = match fw.as_str() {
            "wrap" => FlexWrap::Wrap,
            "wrap_reverse" => FlexWrap::WrapReverse,
            _ => FlexWrap::NoWrap,
        };
    }
    if let Some(a) = t.get::<Option<String>>("align")? {
        layout.align_items = parse_align_items(&a);
    }
    if let Some(a) = t.get::<Option<String>>("align_self")? {
        layout.align_self = parse_align_items(&a);
    }
    if let Some(j) = t.get::<Option<String>>("justify")? {
        layout.justify_content = match j.as_str() {
            "start" => Some(JustifyContent::FlexStart),
            "center" => Some(JustifyContent::Center),
            "end" => Some(JustifyContent::FlexEnd),
            "space_between" => Some(JustifyContent::SpaceBetween),
            "space_around" => Some(JustifyContent::SpaceAround),
            "space_evenly" => Some(JustifyContent::SpaceEvenly),
            _ => None,
        };
    }
    if let Some(g) = t.get::<Option<f32>>("gap")? {
        layout.gap = Size {
            width: LengthPercentage::Length(g),
            height: LengthPercentage::Length(g),
        };
    }
    if let Some(g) = t.get::<Option<f32>>("row_gap")? {
        layout.gap.height = LengthPercentage::Length(g);
    }
    if let Some(g) = t.get::<Option<f32>>("column_gap")? {
        layout.gap.width = LengthPercentage::Length(g);
    }
    apply_rect_lp(
        t,
        (
            "padding",
            "padding_x",
            "padding_y",
            "padding_top",
            "padding_right",
            "padding_bottom",
            "padding_left",
        ),
        &mut layout.padding,
    )?;
    apply_rect_lpa(
        t,
        (
            "margin",
            "margin_x",
            "margin_y",
            "margin_top",
            "margin_right",
            "margin_bottom",
            "margin_left",
        ),
        &mut layout.margin,
    )?;

    if let Some(pos) = t.get::<Option<String>>("position")? {
        layout.position = match pos.as_str() {
            "absolute" => TaffyPosition::Absolute,
            _ => TaffyPosition::Relative,
        };
    }
    if let Some(v) = parse_lpa_field(t, "top") {
        layout.inset.top = v;
    }
    if let Some(v) = parse_lpa_field(t, "right") {
        layout.inset.right = v;
    }
    if let Some(v) = parse_lpa_field(t, "bottom") {
        layout.inset.bottom = v;
    }
    if let Some(v) = parse_lpa_field(t, "left") {
        layout.inset.left = v;
    }
    Ok(())
}

fn apply_rect_lp(
    t: &Table,
    keys: (&str, &str, &str, &str, &str, &str, &str),
    rect: &mut Rect<LengthPercentage>,
) -> Result<(), mlua::Error> {
    if let Some(v) = t.get::<Option<f32>>(keys.0)? {
        let lp = LengthPercentage::Length(v);
        *rect = Rect {
            left: lp,
            right: lp,
            top: lp,
            bottom: lp,
        };
    }
    if let Some(v) = t.get::<Option<f32>>(keys.1)? {
        let lp = LengthPercentage::Length(v);
        rect.left = lp;
        rect.right = lp;
    }
    if let Some(v) = t.get::<Option<f32>>(keys.2)? {
        let lp = LengthPercentage::Length(v);
        rect.top = lp;
        rect.bottom = lp;
    }
    if let Some(v) = t.get::<Option<f32>>(keys.3)? {
        rect.top = LengthPercentage::Length(v);
    }
    if let Some(v) = t.get::<Option<f32>>(keys.4)? {
        rect.right = LengthPercentage::Length(v);
    }
    if let Some(v) = t.get::<Option<f32>>(keys.5)? {
        rect.bottom = LengthPercentage::Length(v);
    }
    if let Some(v) = t.get::<Option<f32>>(keys.6)? {
        rect.left = LengthPercentage::Length(v);
    }
    Ok(())
}

fn apply_rect_lpa(
    t: &Table,
    keys: (&str, &str, &str, &str, &str, &str, &str),
    rect: &mut Rect<LengthPercentageAuto>,
) -> Result<(), mlua::Error> {
    if let Some(v) = t.get::<Option<f32>>(keys.0)? {
        let lp = LengthPercentageAuto::Length(v);
        *rect = Rect {
            left: lp,
            right: lp,
            top: lp,
            bottom: lp,
        };
    }
    if let Some(v) = t.get::<Option<f32>>(keys.1)? {
        let lp = LengthPercentageAuto::Length(v);
        rect.left = lp;
        rect.right = lp;
    }
    if let Some(v) = t.get::<Option<f32>>(keys.2)? {
        let lp = LengthPercentageAuto::Length(v);
        rect.top = lp;
        rect.bottom = lp;
    }
    if let Some(v) = t.get::<Option<f32>>(keys.3)? {
        rect.top = LengthPercentageAuto::Length(v);
    }
    if let Some(v) = t.get::<Option<f32>>(keys.4)? {
        rect.right = LengthPercentageAuto::Length(v);
    }
    if let Some(v) = t.get::<Option<f32>>(keys.5)? {
        rect.bottom = LengthPercentageAuto::Length(v);
    }
    if let Some(v) = t.get::<Option<f32>>(keys.6)? {
        rect.left = LengthPercentageAuto::Length(v);
    }
    Ok(())
}

fn parse_align_items(s: &str) -> Option<AlignItems> {
    match s {
        "start" => Some(AlignItems::FlexStart),
        "center" => Some(AlignItems::Center),
        "end" => Some(AlignItems::FlexEnd),
        "stretch" => Some(AlignItems::Stretch),
        "baseline" => Some(AlignItems::Baseline),
        _ => None,
    }
}

fn parse_dimension_field(t: &Table, key: &str) -> Option<Dimension> {
    match t.get::<Value>(key).ok()? {
        Value::Number(n) => Some(Dimension::Length(n as f32)),
        Value::Integer(i) => Some(Dimension::Length(i as f32)),
        Value::String(s) => {
            let text = s.to_str().ok()?;
            if text == "auto" {
                Some(Dimension::Auto)
            } else if let Some(pct) = text.strip_suffix('%') {
                pct.trim()
                    .parse::<f32>()
                    .ok()
                    .map(|p| Dimension::Percent(p / 100.0))
            } else {
                text.trim().parse::<f32>().ok().map(Dimension::Length)
            }
        }
        _ => None,
    }
}

fn parse_lpa_field(t: &Table, key: &str) -> Option<LengthPercentageAuto> {
    match t.get::<Value>(key).ok()? {
        Value::Number(n) => Some(LengthPercentageAuto::Length(n as f32)),
        Value::Integer(i) => Some(LengthPercentageAuto::Length(i as f32)),
        Value::String(s) => {
            let text = s.to_str().ok()?;
            if text == "auto" {
                Some(LengthPercentageAuto::Auto)
            } else if let Some(pct) = text.strip_suffix('%') {
                pct.trim()
                    .parse::<f32>()
                    .ok()
                    .map(|p| LengthPercentageAuto::Percent(p / 100.0))
            } else {
                text.trim()
                    .parse::<f32>()
                    .ok()
                    .map(LengthPercentageAuto::Length)
            }
        }
        _ => None,
    }
}

pub fn parse_color(val: &Value) -> Option<Color> {
    match val {
        Value::String(s) => Color::parse_hex(s.to_str().ok()?.as_ref()),
        Value::Table(t) => {
            let r = t.get::<f32>(1).ok()?;
            let g = t.get::<f32>(2).ok()?;
            let b = t.get::<f32>(3).ok()?;
            let a = t.get::<Option<f32>>(4).ok().flatten().unwrap_or(1.0);
            Some(Color::new(r, g, b, a))
        }
        _ => None,
    }
}

fn parse_radius(val: &Value) -> Option<CornerRadii> {
    match val {
        Value::Number(n) => Some(CornerRadii::uniform(*n as f32)),
        Value::Integer(i) => Some(CornerRadii::uniform(*i as f32)),
        Value::Table(t) => {
            let tl = t.get::<Option<f32>>(1).ok().flatten().unwrap_or(0.0);
            let tr = t.get::<Option<f32>>(2).ok().flatten().unwrap_or(tl);
            let br = t.get::<Option<f32>>(3).ok().flatten().unwrap_or(tl);
            let bl = t.get::<Option<f32>>(4).ok().flatten().unwrap_or(tr);
            Some(CornerRadii { tl, tr, br, bl })
        }
        _ => None,
    }
}

fn parse_border(table: &Table) -> Option<Border> {
    if let Ok(b) = table.get::<Table>("border") {
        let width = get_f32(&b, "width", 1.0);
        let color = b
            .get::<Value>("color")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(Color::WHITE);
        return Some(Border { width, color });
    }
    let width = table.get::<Option<f32>>("border_width").ok().flatten()?;
    let color = table
        .get::<Value>("border_color")
        .ok()
        .and_then(|v| parse_color(&v))
        .unwrap_or(Color::WHITE);
    Some(Border { width, color })
}

fn parse_shadow(table: &Table) -> Option<Shadow> {
    let s = table.get::<Table>("shadow").ok()?;
    Some(Shadow {
        offset_x: get_f32(&s, "offset_x", 0.0),
        offset_y: get_f32(&s, "offset_y", 4.0),
        blur: get_f32(&s, "blur", 8.0),
        spread: get_f32(&s, "spread", 0.0),
        color: s
            .get::<Value>("color")
            .ok()
            .and_then(|v| parse_color(&v))
            .unwrap_or(Color::new(0.0, 0.0, 0.0, 0.4)),
    })
}

fn parse_image_fit(s: Option<&str>) -> ImageFit {
    match s {
        Some("cover") => ImageFit::Cover,
        Some("fill") => ImageFit::Fill,
        Some("none") => ImageFit::None,
        _ => ImageFit::Contain,
    }
}

fn parse_cursor_shape(s: &str) -> Option<CursorShape> {
    match s {
        "default" => Some(CursorShape::Default),
        "pointer" => Some(CursorShape::Pointer),
        "text" => Some(CursorShape::Text),
        "grab" => Some(CursorShape::Grab),
        "grabbing" => Some(CursorShape::Grabbing),
        "move" => Some(CursorShape::Move),
        "ew_resize" => Some(CursorShape::EwResize),
        "ns_resize" => Some(CursorShape::NsResize),
        "crosshair" => Some(CursorShape::Crosshair),
        "not_allowed" => Some(CursorShape::NotAllowed),
        _ => None,
    }
}

fn parse_vec4(t: &Table, key: &str) -> Option<[f32; 4]> {
    let sub = t.get::<Table>(key).ok()?;
    Some([
        sub.get::<Option<f32>>(1).ok().flatten().unwrap_or(0.0),
        sub.get::<Option<f32>>(2).ok().flatten().unwrap_or(0.0),
        sub.get::<Option<f32>>(3).ok().flatten().unwrap_or(0.0),
        sub.get::<Option<f32>>(4).ok().flatten().unwrap_or(0.0),
    ])
}

fn get_f32(t: &Table, key: &str, default: f32) -> f32 {
    t.get::<Option<f32>>(key).ok().flatten().unwrap_or(default)
}

pub fn parse_window_options(opts: &Table) -> WindowOptions {
    let mut out = WindowOptions::default();
    apply_window_patch(&mut out, opts);
    out
}

fn apply_window_patch(opts: &mut WindowOptions, patch: &Table) {
    if let Ok(Some(kind)) = patch.get::<Option<String>>("kind") {
        opts.kind = match kind.as_str() {
            "toplevel" => WindowKind::Toplevel,
            "popup" => WindowKind::Popup,
            _ => WindowKind::Layer,
        };
    }
    if let Ok(Some(layer)) = patch.get::<Option<String>>("layer") {
        opts.layer = match layer.as_str() {
            "background" => Layer::Background,
            "bottom" => Layer::Bottom,
            "overlay" => Layer::Overlay,
            _ => Layer::Top,
        };
    }
    if let Ok(anchor_tbl) = patch.get::<Table>("anchor") {
        let mut a = Anchors::default();
        for side in anchor_tbl.sequence_values::<String>().flatten() {
            match side.as_str() {
                "top" => a.top = true,
                "bottom" => a.bottom = true,
                "left" => a.left = true,
                "right" => a.right = true,
                _ => {}
            }
        }
        opts.anchor = a;
    }
    if let Ok(m) = patch.get::<Table>("margins") {
        let opt_i32 = |k: &str, cur: i32| -> i32 {
            m.get::<Option<f64>>(k)
                .ok()
                .flatten()
                .map_or(cur, |v| v.round() as i32)
        };
        opts.margins = Margins {
            top: opt_i32("top", opts.margins.top),
            right: opt_i32("right", opts.margins.right),
            bottom: opt_i32("bottom", opts.margins.bottom),
            left: opt_i32("left", opts.margins.left),
        };
    }
    if let Ok(Some(w)) = patch.get::<Option<f64>>("width") {
        opts.width = w.round().max(0.0) as u32;
    }
    if let Ok(Some(h)) = patch.get::<Option<f64>>("height") {
        opts.height = h.round().max(0.0) as u32;
    }
    if let Ok(Some(v)) = patch.get::<Option<i32>>("min_width") {
        opts.min_width = v;
    }
    if let Ok(Some(v)) = patch.get::<Option<i32>>("min_height") {
        opts.min_height = v;
    }
    if let Ok(Some(v)) = patch.get::<Option<i32>>("max_width") {
        opts.max_width = v;
    }
    if let Ok(Some(v)) = patch.get::<Option<i32>>("max_height") {
        opts.max_height = v;
    }
    if let Ok(Some(v)) = patch.get::<Option<i32>>("exclusive_zone") {
        opts.exclusive_zone = v;
    }
    if let Ok(Some(kb)) = patch.get::<Option<String>>("keyboard") {
        opts.keyboard = match kb.as_str() {
            "on_demand" => Keyboard::OnDemand,
            "exclusive" => Keyboard::Exclusive,
            _ => Keyboard::None,
        };
    }
    if let Ok(Some(inp)) = patch.get::<Option<String>>("input") {
        opts.input = match inp.as_str() {
            "none" => InputMode::None,
            _ => InputMode::Full,
        };
    }
    if patch.contains_key("input_region").unwrap_or(false) {
        if let Ok(tbl) = patch.get::<Table>("input_region") {
            let mut rects = Vec::new();
            for item in tbl.sequence_values::<Table>().flatten() {
                let x = item.get::<Option<i32>>("x").ok().flatten().unwrap_or(0);
                let y = item.get::<Option<i32>>("y").ok().flatten().unwrap_or(0);
                let w = item.get::<Option<i32>>("w").ok().flatten().unwrap_or(0);
                let h = item.get::<Option<i32>>("h").ok().flatten().unwrap_or(0);
                rects.push(InputRect { x, y, w, h });
            }
            opts.input_region = Some(rects);
        } else {
            opts.input_region = None;
        }
    }
    if let Ok(Some(v)) = patch.get::<Option<String>>("namespace") {
        opts.namespace = v;
    }
    if let Ok(Some(v)) = patch.get::<Option<String>>("title") {
        opts.title = v;
    }
    if let Ok(Some(v)) = patch.get::<Option<String>>("app_id") {
        opts.app_id = v;
    }
    if let Ok(Some(v)) = patch.get::<Option<String>>("output") {
        opts.output = Some(v);
    }
}

/// Creates the native `@_hati_ui` table consumed by `sdk/ui.luau`.
pub fn create_native_ui_module(
    lua: &Lua,
    host: SharedHost,
    vm: SharedVm,
) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "create_window",
            lua.create_function(move |lua, opts_tbl: Table| {
                let options = parse_window_options(&opts_tbl);
                let scene_id = opts_tbl
                    .get::<mlua::AnyUserData>("scene")
                    .ok()
                    .and_then(|ud| ud.borrow::<SceneHandle>().ok().map(|s| s.id));
                let on_resize = opts_tbl
                    .get::<Option<Function>>("on_resize")?
                    .map(|f| lua.create_registry_value(f))
                    .transpose()?;
                let id = {
                    let mut h = host.borrow_mut();
                    let id = if let Some(wl) = h.wayland.as_mut() {
                        wl.create_window(&options)
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?
                    } else {
                        alloc_headless_window_id(&h.windows)
                    };
                    let mut app_win = AppWindow::new(id, None, options);
                    app_win.scene = scene_id;
                    h.windows.insert(id, app_win);
                    h.needs_redraw = true;
                    id
                };
                {
                    let mut v = vm.borrow_mut();
                    v.owned_windows.push(id);
                    if let Some(key) = on_resize {
                        v.window_resizes.insert(id, key);
                    }
                }
                Ok(WindowHandle {
                    id,
                    host: Rc::clone(&host),
                    vm: Rc::clone(&vm),
                })
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "create_popup",
            lua.create_function(
                move |_, (parent_ud, opts_tbl): (mlua::AnyUserData, Table)| {
                    let parent_id = parent_ud.borrow::<WindowHandle>()?.id;
                    let mut options = parse_window_options(&opts_tbl);
                    options.kind = WindowKind::Popup;
                    let id = {
                        let mut h = host.borrow_mut();
                        let id = if let Some(wl) = h.wayland.as_mut() {
                            wl.create_window(&options)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?
                        } else {
                            alloc_headless_window_id(&h.windows)
                        };
                        h.windows
                            .insert(id, AppWindow::new(id, Some(parent_id), options));
                        id
                    };
                    vm.borrow_mut().owned_windows.push(id);
                    Ok(WindowHandle {
                        id,
                        host: Rc::clone(&host),
                        vm: Rc::clone(&vm),
                    })
                },
            )?,
        )?;
    }

    {
        let vm = Rc::clone(&vm);
        t.set(
            "set_window_render",
            lua.create_function(
                move |lua, (win_ud, render_fn): (mlua::AnyUserData, Function)| {
                    let id = win_ud.borrow::<WindowHandle>()?.id;
                    let key = lua.create_registry_value(render_fn)?;
                    vm.borrow_mut().window_renders.insert(id, key);
                    Ok(())
                },
            )?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "clock",
            lua.create_function(move |_, ()| {
                let mut h = host.borrow_mut();
                h.frame_requested = true;
                Ok(h.elapsed_sec())
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "now_sec",
            lua.create_function(move |_, ()| Ok(host.borrow().elapsed_sec()))?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "request_animation_frame",
            lua.create_function(move |_, ()| {
                host.borrow_mut().frame_requested = true;
                Ok(())
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "load_font",
            lua.create_function(move |_, spec: String| {
                let mut h = host.borrow_mut();
                let res = if Path::new(&spec).exists() {
                    h.assets.load_font_file(&spec)
                } else {
                    h.assets.load_font_family(&spec)
                };
                match res {
                    Ok(family) => Ok(family),
                    Err(err) => Err(mlua::Error::RuntimeError(err.to_string())),
                }
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "measure_text",
            lua.create_function(
                move |_, (text, size, font): (String, Option<f32>, Option<String>)| {
                    let mut h = host.borrow_mut();
                    let style = TextStyle {
                        font_size: size.unwrap_or(14.0).max(1.0),
                        family: font,
                        ..TextStyle::default()
                    };
                    let (w, h_px) = match h.assets.measure_text(&text, &style) {
                        Ok(m) => (m.width, m.height),
                        Err(_) => (0.0, style.font_size),
                    };
                    Ok((w, h_px))
                },
            )?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "pointer",
            lua.create_function(move |lua, ()| {
                let h = host.borrow();
                let pos = h.windows.values().find_map(|w| w.ui_state.last_pointer());
                let Some((x, y)) = pos else {
                    return Ok(Value::Nil);
                };
                let tbl = lua.create_table()?;
                tbl.set("x", x)?;
                tbl.set("y", y)?;
                Ok(Value::Table(tbl))
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "scroll_offset",
            lua.create_function(move |_, key: String| {
                let h = host.borrow();
                let y = h
                    .windows
                    .values()
                    .find_map(|w| w.ui_state.scroll_offsets.get(&key).map(|&(_, y)| y))
                    .unwrap_or(0.0);
                Ok(y)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "scroll_to",
            lua.create_function(move |_, (key, offset): (String, f32)| {
                let clamped = if offset.is_finite() {
                    offset.max(0.0)
                } else {
                    0.0
                };
                let mut h = host.borrow_mut();
                for win in h.windows.values_mut() {
                    let entry = win
                        .ui_state
                        .scroll_offsets
                        .entry(key.clone())
                        .or_insert((0.0, 0.0));
                    if (entry.1 - clamped).abs() > 1e-3 {
                        entry.1 = clamped;
                        win.dirty = true;
                    }
                }
                h.needs_redraw = true;
                Ok(())
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "scroll_into_view",
            lua.create_function(
                move |_,
                      (key, item_top, item_size, viewport_size, padding): (
                    String,
                    f32,
                    f32,
                    f32,
                    Option<f32>,
                )| {
                    let pad = padding.unwrap_or(0.0).max(0.0);
                    let mut h = host.borrow_mut();
                    for win in h.windows.values_mut() {
                        let entry = win
                            .ui_state
                            .scroll_offsets
                            .entry(key.clone())
                            .or_insert((0.0, 0.0));
                        let cur = entry.1;
                        let item_bottom = item_top + item_size;
                        let mut next = cur;
                        if item_top - pad < cur {
                            next = (item_top - pad).max(0.0);
                        } else if item_bottom + pad > cur + viewport_size {
                            next = (item_bottom + pad - viewport_size).max(0.0);
                        }
                        if (next - cur).abs() > 1e-3 {
                            entry.1 = next;
                            win.dirty = true;
                        }
                    }
                    h.needs_redraw = true;
                    Ok(())
                },
            )?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "register_shader",
            lua.create_function(move |_, (name, wgsl): (String, String)| {
                let wrapped = hati_gfx::wrap_canvas_shader_source(&wgsl);
                let mut h = host.borrow_mut();
                if let Some(&existing_id) = h.ui_shaders.get(&name)
                    && h.compositor
                        .shaders_mut()
                        .update_source(existing_id, wrapped.clone())
                        .is_ok()
                {
                    return Ok(true);
                }
                let id = h
                    .compositor
                    .shaders_mut()
                    .register_source(name.clone(), wrapped);
                h.ui_shaders.insert(name, id);
                Ok(true)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "pixmap",
            lua.create_function(
                move |_, (key, w, h, data, fmt): (String, u32, u32, mlua::String, Option<String>)| {
                    let format = match fmt.as_deref() {
                        Some("argb") => PixmapFormat::Argb,
                        _ => PixmapFormat::Rgba,
                    };
                    host.borrow_mut()
                        .assets
                        .set_pixmap(&key, w, h, &data.as_bytes(), format)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "extract_palette",
            lua.create_function(move |lua, path_or_key: String| {
                let h = host.borrow();
                let rgb = if let Some(key) = path_or_key.strip_prefix(PIXMAP_URI_PREFIX) {
                    let Some(pm) = h.assets.pixmap(key) else {
                        return Ok(Value::Nil);
                    };
                    hati_gfx::extract_seed_from_rgba(&pm.pixels, pm.width, pm.height)
                } else {
                    h.assets.extract_seed_color(&path_or_key)
                };
                match rgb {
                    Ok([r, g, b]) => {
                        let out = lua.create_table()?;
                        out.set(1, r)?;
                        out.set(2, g)?;
                        out.set(3, b)?;
                        Ok(Value::Table(out))
                    }
                    Err(_) => Ok(Value::Nil),
                }
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "export_canvas",
            lua.create_function(
                move |lua, (width_px, height_px, draw_fn, opts): (u32, u32, Function, Option<Table>)| {
                    if width_px == 0 || height_px == 0 {
                        return Ok((Value::Nil, Some("invalid export dimensions".to_string())));
                    }
                    let scale = opts
                        .as_ref()
                        .and_then(|o| o.get::<Option<f32>>("scale").ok().flatten())
                        .filter(|s| s.is_finite() && *s > 0.0)
                        .unwrap_or(1.0)
                        .clamp(0.25, 8.0);
                    let logical_w = (width_px as f32 / scale).max(1.0);
                    let logical_h = (height_px as f32 / scale).max(1.0);

                    let cmds_ref = Rc::new(RefCell::new(Vec::new()));
                    let ctx = CanvasCtx {
                        x: 0.0,
                        y: 0.0,
                        width: logical_w,
                        height: logical_h,
                        cmds: Rc::clone(&cmds_ref),
                    };
                    let ud = lua.create_userdata(ctx)?;
                    if let Err(err) = draw_fn.call::<()>(ud) {
                        return Ok((Value::Nil, Some(err.to_string())));
                    }
                    let cmds = cmds_ref.borrow();

                    let png_bytes = {
                        let mut h = host.borrow_mut();
                        let time_sec = h.elapsed_sec() as f32;
                        let h_ref = &mut *h;
                        if let Err(err) = h_ref.compositor.ensure_context() {
                            return Ok((Value::Nil, Some(err.to_string())));
                        }
                        h_ref.compositor.set_ui_time(time_sec);
                        let mut registered_externals: Vec<peniko::ImageData> = Vec::new();
                        let shader_images = prepare_canvas_shaders(
                            &cmds,
                            scale,
                            &h_ref.ui_shaders,
                            &mut h_ref.compositor,
                            &mut registered_externals,
                        );
                        let mut scene = vello::Scene::new();
                        let bounds = LayoutBox {
                            x: 0.0,
                            y: 0.0,
                            width: logical_w,
                            height: logical_h,
                            content_width: logical_w,
                            content_height: logical_h,
                        };
                        replay_canvas_cmds(
                            &cmds,
                            bounds,
                            &mut scene,
                            &mut h_ref.assets,
                            Some(&shader_images),
                        );
                        let final_scene = if (scale - 1.0).abs() > 1e-4 {
                            let mut scaled = vello::Scene::new();
                            scaled.append(&scene, Some(Affine::scale(f64::from(scale))));
                            scaled
                        } else {
                            scene
                        };
                        let render_res = h_ref
                            .compositor
                            .render_offscreen(&final_scene, width_px, height_px);
                        for img in registered_externals {
                            h_ref.compositor.unregister_external_texture(img);
                        }
                        let rgba = match render_res {
                            Ok(px) => px,
                            Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
                        };
                        match hati_gfx::encode_rgba(width_px, height_px, &rgba) {
                            Ok(bytes) => bytes,
                            Err(err) => return Ok((Value::Nil, Some(err.to_string()))),
                        }
                    };

                    Ok((Value::String(lua.create_string(&png_bytes)?), None))
                },
            )?,
        )?;
    }

    Ok(t)
}

fn alloc_headless_window_id(windows: &HashMap<WindowId, AppWindow>) -> WindowId {
    let mut dummy = slotmap::SlotMap::<WindowId, ()>::with_key();
    for _ in 0..windows.len().saturating_add(1) {
        let candidate = dummy.insert(());
        if !windows.contains_key(&candidate) {
            return candidate;
        }
    }
    dummy.insert(())
}

/// Converts a linear color value from Luau string or `{r, g, b, a?}` table.
pub fn parse_linear_color(val: &Value) -> Option<LinearColor> {
    parse_color(val).map(Color::to_linear)
}
