use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};
use mani::ui::{
    AtlasRegion, ClipRect, GradientDesc, IconDesc, RectDesc, ShadowDesc, SvgCache, SvgError,
    UiDrawList, UiLayer,
};

use crate::gpu::{AcquireImageResult, PIXMAP_URI_PREFIX, PixmapFormat, png};
use crate::runtime::vm;
use crate::ui::WindowId;
use crate::ui::manager::WindowManager;

const OFFSCREEN_HANDLE: i32 = -1;

pub fn register_draw_bindings(
    this: Rc<RefCell<WindowManager>>,
    lua: &Lua,
    table: &Table,
) -> LuaResult<()> {
    macro_rules! bind {
        ($name:expr, $f:expr) => {{
            let mgr = Rc::clone(&this);
            table.set(
                $name,
                lua.create_function(move |lua, args: MultiValue| $f(&mgr, lua, args))?,
            )?;
        }};
    }

    bind!("window_rect", lua_window_rect);
    bind!("window_shadow", lua_window_shadow);
    bind!("window_gradient", lua_window_gradient);
    bind!("window_text", lua_window_text);
    bind!("window_svg", lua_window_svg);
    bind!("window_image", lua_window_image);
    bind!("window_preview", lua_window_preview);
    bind!("window_viewport", lua_window_viewport);
    bind!("window_push_clip", lua_window_push_clip);
    bind!("window_pop_clip", lua_window_pop_clip);
    bind!("window_clear", lua_window_clear);
    bind!("window_paint", lua_window_paint);
    bind!("ui_load_font", lua_load_font);
    bind!("ui_measure_text", lua_measure_text);
    bind!("ui_extract_seed", lua_extract_seed);
    bind!("ui_register_pixmap", lua_register_pixmap);
    bind!("ui_unregister_pixmap", lua_unregister_pixmap);
    bind!("ui_capture_output", lua_capture_output);
    bind!("ui_mosaic_pixmap", lua_mosaic_pixmap);
    bind!("ui_offscreen_begin", lua_offscreen_begin);
    bind!("ui_offscreen_export", lua_offscreen_export);
    bind!("ui_offscreen_cancel", lua_offscreen_cancel);

    Ok(())
}

fn ok_bool(v: bool) -> LuaResult<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::Boolean(v)]))
}

fn arg_num(args: &[Value], idx: usize) -> Option<f64> {
    match args.get(idx)? {
        Value::Number(n) if n.is_finite() => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

fn arg_i32(args: &[Value], idx: usize, min: i32, max: i32) -> Option<i32> {
    let v = match args.get(idx)? {
        Value::Integer(i) => *i as f64,
        Value::Number(n) if n.is_finite() => *n,
        _ => return None,
    };
    if v.fract() != 0.0 || v < f64::from(min) || v > f64::from(max) {
        return None;
    }
    Some(v as i32)
}

fn arg_bytes(args: &[Value], idx: usize) -> Option<Vec<u8>> {
    match args.get(idx)? {
        Value::String(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    }
}

fn arg_str(args: &[Value], idx: usize) -> Option<String> {
    match args.get(idx)? {
        Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

fn arg_bool(args: &[Value], idx: usize) -> bool {
    match args.get(idx) {
        Some(Value::Boolean(b)) => *b,
        Some(Value::Nil) | None => false,
        Some(_) => true,
    }
}

fn rgba_norm(r: f64, g: f64, b: f64, a: f64) -> [f32; 4] {
    [
        (r / 255.0).clamp(0.0, 1.0) as f32,
        (g / 255.0).clamp(0.0, 1.0) as f32,
        (b / 255.0).clamp(0.0, 1.0) as f32,
        (a / 255.0).clamp(0.0, 1.0) as f32,
    ]
}

fn read_radii(args: &[Value], idx: usize, scale: f32) -> [f32; 4] {
    if let Some(Value::Table(tbl)) = args.get(idx) {
        let mut out = [0.0f32; 4];
        for (i, slot) in out.iter_mut().enumerate() {
            let v = match tbl.raw_get::<Value>(i + 1) {
                Ok(Value::Number(n)) if n.is_finite() => n as f32,
                Ok(Value::Integer(n)) => n as f32,
                _ => 0.0,
            };
            *slot = v * scale;
        }
        return out;
    }
    let r = (arg_num(args, idx).unwrap_or(0.0) as f32) * scale;
    [r, r, r, r]
}

fn resolve_target<'a>(
    mgr: &'a mut WindowManager,
    args: &[Value],
) -> Option<(&'a mut UiDrawList, f32, Option<usize>)> {
    let raw = arg_i32(args, 0, i32::MIN, i32::MAX)?;
    if raw == OFFSCREEN_HANDLE {
        let scale = mgr.offscreen_scale;
        let dl = mgr.offscreen_dl.as_mut()?;
        return Some((dl, scale, None));
    }
    let id = WindowId::decode(raw)?;
    let idx = id.index as usize;
    let win = mgr.resolve_mut(id)?;
    let scale = win.scale_factor();
    let dl = win.draw_list.as_mut()?;
    Some((dl, scale, Some(idx)))
}

fn lua_window_rect(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_num(&args, 3) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid height");
    };
    let (Some(r), Some(g), Some(b)) = (arg_num(&args, 5), arg_num(&args, 6), arg_num(&args, 7))
    else {
        return vm::nil_err(lua, "invalid color");
    };
    let a = arg_num(&args, 8).unwrap_or(255.0);
    let bw = arg_num(&args, 10).unwrap_or(0.0) as f32;
    let br = arg_num(&args, 11).unwrap_or(0.0);
    let bg = arg_num(&args, 12).unwrap_or(0.0);
    let bb = arg_num(&args, 13).unwrap_or(0.0);
    let ba = arg_num(&args, 14).unwrap_or(0.0);

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let radii = read_radii(&args, 9, s);
    dl.add_rect(RectDesc {
        x: (x as f32) * s,
        y: (y as f32) * s,
        w: (w as f32) * s,
        h: (h as f32) * s,
        color: rgba_norm(r, g, b, a),
        radii,
        border_width: bw * s,
        border_color: rgba_norm(br, bg, bb, ba),
    });
    ok_bool(true)
}

fn lua_window_shadow(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_num(&args, 3) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid height");
    };
    let blur = arg_num(&args, 6).unwrap_or(12.0) as f32;
    let spread = arg_num(&args, 7).unwrap_or(0.0) as f32;
    let r = arg_num(&args, 8).unwrap_or(0.0);
    let g = arg_num(&args, 9).unwrap_or(0.0);
    let b = arg_num(&args, 10).unwrap_or(0.0);
    let a = arg_num(&args, 11).unwrap_or(90.0);

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let radii = read_radii(&args, 5, s);
    dl.add_shadow(ShadowDesc {
        x: (x as f32) * s,
        y: (y as f32) * s,
        w: (w as f32) * s,
        h: (h as f32) * s,
        color: rgba_norm(r, g, b, a),
        radii,
        blur: blur * s,
        spread: spread * s,
    });
    ok_bool(true)
}

fn lua_window_gradient(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_num(&args, 3) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid height");
    };
    let r0 = arg_num(&args, 5).unwrap_or(0.0);
    let g0 = arg_num(&args, 6).unwrap_or(0.0);
    let b0 = arg_num(&args, 7).unwrap_or(0.0);
    let a0 = arg_num(&args, 8).unwrap_or(255.0);
    let r1 = arg_num(&args, 9).unwrap_or(0.0);
    let g1 = arg_num(&args, 10).unwrap_or(0.0);
    let b1 = arg_num(&args, 11).unwrap_or(0.0);
    let a1 = arg_num(&args, 12).unwrap_or(255.0);
    let angle = arg_num(&args, 13).unwrap_or(0.0) as f32;
    let radial = arg_bool(&args, 14);

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let radii = read_radii(&args, 15, s);
    dl.add_gradient(GradientDesc {
        x: (x as f32) * s,
        y: (y as f32) * s,
        w: (w as f32) * s,
        h: (h as f32) * s,
        start_color: rgba_norm(r0, g0, b0, a0),
        end_color: rgba_norm(r1, g1, b1, a1),
        angle_rad: angle,
        radial,
        radii,
    });
    ok_bool(true)
}

fn lua_window_text(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(value) = arg_str(&args, 3) else {
        return vm::nil_err(lua, "expected text");
    };
    let Some(size) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid size");
    };
    let (Some(r), Some(g), Some(b)) = (arg_num(&args, 5), arg_num(&args, 6), arg_num(&args, 7))
    else {
        return vm::nil_err(lua, "invalid color");
    };
    let a = arg_num(&args, 8).unwrap_or(255.0);
    let font_opt = arg_str(&args, 9);

    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    let mut assets = assets_rc.borrow_mut();
    let _ = assets.ensure_fonts();
    let _ = assets.ensure_svgs();
    let Some(font_id) = assets.resolve_font(font_opt.as_deref()) else {
        return ok_bool(true);
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let px_size = ((size as f32) * s).round().clamp(4.0, 512.0) as u16;
    let assets_mut = &mut *assets;
    let fonts = assets_mut.fonts.as_mut().unwrap();
    let svgs = assets_mut.svgs.as_mut();
    dl.add_text_with_emoji(
        fonts,
        svgs,
        font_id,
        px_size,
        [(x as f32) * s, (y as f32) * s],
        &value,
        rgba_norm(r, g, b, a),
    );
    ok_bool(true)
}

fn parse_viewbox_size(src: &str) -> Option<(u16, u16)> {
    let marker = "viewBox=\"";
    let start = src.find(marker)?;
    let rest = &src[start + marker.len()..];
    let end = rest.find('"')?;
    let mut parts = rest[..end]
        .split([' ', ',', '\t', '\r', '\n'])
        .filter(|s| !s.is_empty());
    let _ = parts.next()?;
    let _ = parts.next()?;
    let w: f32 = parts.next()?.parse().ok()?;
    let h: f32 = parts.next()?.parse().ok()?;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((
        w.ceil().clamp(1.0, 1024.0) as u16,
        h.ceil().clamp(1.0, 1024.0) as u16,
    ))
}

fn add_inline_svg(
    dl: &mut UiDrawList,
    svgs: &mut SvgCache,
    src: &str,
    desc: IconDesc,
) -> Result<(), SvgError> {
    let (rw, rh) = if desc.w > 64.0 || desc.h > 64.0 {
        if let Some((vw, vh)) = parse_viewbox_size(src)
            && (vw > 64 || vh > 64)
        {
            (vw, vh)
        } else {
            (
                desc.w.ceil().clamp(1.0, 1024.0) as u16,
                desc.h.ceil().clamp(1.0, 1024.0) as u16,
            )
        }
    } else {
        (
            desc.w.ceil().clamp(1.0, 1024.0) as u16,
            desc.h.ceil().clamp(1.0, 1024.0) as u16,
        )
    };
    let region = svgs.get_or_rasterize_memory(src.as_bytes(), rw, rh)?;
    dl.add_icon_region(region, desc);
    Ok(())
}

fn lua_window_svg(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_num(&args, 3) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid height");
    };
    let Some(src) = arg_str(&args, 5) else {
        return vm::nil_err(lua, "expected svg source");
    };
    let r = arg_num(&args, 6).unwrap_or(255.0);
    let g = arg_num(&args, 7).unwrap_or(255.0);
    let b = arg_num(&args, 8).unwrap_or(255.0);
    let a = arg_num(&args, 9).unwrap_or(255.0);

    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    let mut assets = assets_rc.borrow_mut();
    let svgs = assets.ensure_svgs();

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let desc = IconDesc {
        x: (x as f32) * s,
        y: (y as f32) * s,
        w: (w as f32) * s,
        h: (h as f32) * s,
        tint: rgba_norm(r, g, b, a),
        radii: read_radii(&args, 10, s),
    };

    let is_inline = src.trim_start().starts_with('<');
    let first = if is_inline {
        add_inline_svg(dl, svgs, &src, desc)
    } else {
        dl.add_svg_file(svgs, &src, desc)
    };
    if let Err(err) = first {
        if matches!(err, SvgError::AtlasFull) {
            svgs.clear();
            let retry = if is_inline {
                add_inline_svg(dl, svgs, &src, desc)
            } else {
                dl.add_svg_file(svgs, &src, desc)
            };
            mgr.svg_atlas_reset = true;
            if let Err(retry_err) = retry {
                return vm::nil_err(lua, retry_err.to_string());
            }
        } else {
            return vm::nil_err(lua, err.to_string());
        }
    }
    ok_bool(true)
}

fn lua_window_image(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_num(&args, 3) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid height");
    };
    let Some(path) = arg_str(&args, 5) else {
        return vm::nil_err(lua, "expected image path");
    };
    let r = arg_num(&args, 7).unwrap_or(255.0);
    let g = arg_num(&args, 8).unwrap_or(255.0);
    let b = arg_num(&args, 9).unwrap_or(255.0);
    let a = arg_num(&args, 10).unwrap_or(255.0);
    let fit_opt = arg_str(&args, 11);

    let (assets_rc, comp_rc, has_wayland) = {
        let mgr = mgr_rc.borrow();
        (
            Rc::clone(&mgr.assets),
            Rc::clone(&mgr.compositor),
            mgr.has_wayland_display(),
        )
    };
    if !has_wayland {
        return ok_bool(false);
    }

    let s = {
        let mut mgr = mgr_rc.borrow_mut();
        let Some((_, scale, _)) = resolve_target(&mut mgr, &args) else {
            return vm::nil_err(lua, "invalid window");
        };
        scale
    };

    let req_max = ((w as f32) * s)
        .max((h as f32) * s)
        .clamp(1.0, 8192.0) as u32;
    let mut dx = (x as f32) * s;
    let mut dy = (y as f32) * s;
    let mut dw = (w as f32) * s;
    let mut dh = (h as f32) * s;

    let acquired = if path.starts_with(PIXMAP_URI_PREFIX) {
        let mut comp = comp_rc.borrow_mut();
        let Ok(dev) = comp.ensure_device() else {
            return ok_bool(false);
        };
        assets_rc.borrow_mut().acquire_pixmap_gpu(dev, &path)
    } else {
        assets_rc.borrow_mut().acquire_image_gpu(&path, req_max)
    };

    match acquired {
        AcquireImageResult::Ready {
            view,
            width,
            height,
        } => {
            let mut uv = [0.0f32, 0.0, 1.0, 1.0];
            apply_fit_uv(
                fit_opt.as_deref(),
                width,
                height,
                &mut uv,
                &mut dx,
                &mut dy,
                &mut dw,
                &mut dh,
            );
            let radii = read_radii(&args, 6, s);
            let mut mgr = mgr_rc.borrow_mut();
            let Some((dl, _, _)) = resolve_target(&mut mgr, &args) else {
                return vm::nil_err(lua, "invalid window");
            };
            dl.add_external_texture(
                view,
                uv,
                IconDesc {
                    x: dx,
                    y: dy,
                    w: dw,
                    h: dh,
                    tint: rgba_norm(r, g, b, a),
                    radii,
                },
                false,
            );
            ok_bool(true)
        }
        AcquireImageResult::Loading => {
            let status = lua.create_string("loading")?;
            Ok(MultiValue::from_vec(vec![
                Value::Boolean(false),
                Value::String(status),
            ]))
        }
        AcquireImageResult::Failed => ok_bool(false),
    }
}

fn lua_window_preview(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_num(&args, 3) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid height");
    };
    let win_id = arg_str(&args, 5).unwrap_or_default();
    let app_id = arg_str(&args, 6).unwrap_or_default();
    let title = arg_str(&args, 7).unwrap_or_default();
    let r = arg_num(&args, 9).unwrap_or(255.0);
    let g = arg_num(&args, 10).unwrap_or(255.0);
    let b = arg_num(&args, 11).unwrap_or(255.0);
    let a = arg_num(&args, 12).unwrap_or(255.0);
    let fit_opt = arg_str(&args, 13);

    let comp_rc = Rc::clone(&mgr_rc.borrow().compositor);
    let mut comp = comp_rc.borrow_mut();
    let Ok(dev) = comp.ensure_device() else {
        return ok_bool(false);
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some((_, s, win_idx)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let preview = mgr.bridge.as_mut().and_then(|bridge| {
        bridge.capture_acquire_preview(&win_id, &app_id, &title, dev, win_idx)
    });
    let Some(preview) = preview else {
        return ok_bool(false);
    };

    let mut dx = (x as f32) * s;
    let mut dy = (y as f32) * s;
    let mut dw = (w as f32) * s;
    let mut dh = (h as f32) * s;
    let mut uv = [0.0f32, 0.0, 1.0, 1.0];
    apply_fit_uv(
        fit_opt.as_deref(),
        preview.width,
        preview.height,
        &mut uv,
        &mut dx,
        &mut dy,
        &mut dw,
        &mut dh,
    );
    let radii = read_radii(&args, 8, s);
    let Some((dl, _, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    dl.add_external_texture(
        preview.view,
        uv,
        IconDesc {
            x: dx,
            y: dy,
            w: dw,
            h: dh,
            tint: rgba_norm(r, g, b, a),
            radii,
        },
        preview.force_opaque,
    );
    ok_bool(true)
}

fn lua_window_viewport(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_num(&args, 3) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid height");
    };
    let Some(scene_id) = arg_i32(&args, 5, 1, i32::MAX) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let r = arg_num(&args, 7).unwrap_or(255.0);
    let g = arg_num(&args, 8).unwrap_or(255.0);
    let b = arg_num(&args, 9).unwrap_or(255.0);
    let a = arg_num(&args, 10).unwrap_or(255.0);

    let (scenes_rc, has_wayland) = {
        let mgr = mgr_rc.borrow();
        (Rc::clone(&mgr.scenes), mgr.has_wayland_display())
    };
    if !has_wayland {
        return ok_bool(false);
    }

    let s = {
        let mut mgr = mgr_rc.borrow_mut();
        let Some((_, scale, _)) = resolve_target(&mut mgr, &args) else {
            return vm::nil_err(lua, "invalid window");
        };
        scale
    };

    let pw = ((w as f32) * s).round().clamp(1.0, 8192.0) as u32;
    let ph = ((h as f32) * s).round().clamp(1.0, 8192.0) as u32;

    let Ok((view, force_opaque)) = scenes_rc
        .borrow_mut()
        .render_viewport(scene_id as u32, pw, ph)
    else {
        return ok_bool(false);
    };

    let radii = read_radii(&args, 6, s);
    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, _, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    dl.add_external_texture(
        view,
        [0.0, 0.0, 1.0, 1.0],
        IconDesc {
            x: (x as f32) * s,
            y: (y as f32) * s,
            w: (w as f32) * s,
            h: (h as f32) * s,
            tint: rgba_norm(r, g, b, a),
            radii,
        },
        force_opaque,
    );
    ok_bool(true)
}

#[allow(clippy::too_many_arguments)]
fn apply_fit_uv(
    fit_opt: Option<&str>,
    img_w: u32,
    img_h: u32,
    uv: &mut [f32; 4],
    dx: &mut f32,
    dy: &mut f32,
    dw: &mut f32,
    dh: &mut f32,
) {
    let mut reg = AtlasRegion {
        x: 0,
        y: 0,
        w: img_w.min(65535),
        h: img_h.min(65535),
        uv: *uv,
    };
    apply_fit(fit_opt, img_w, img_h, &mut reg, dx, dy, dw, dh);
    *uv = reg.uv;
}

#[allow(clippy::too_many_arguments)]
fn apply_fit(
    fit_opt: Option<&str>,
    region_w: u32,
    region_h: u32,
    reg: &mut AtlasRegion,
    dx: &mut f32,
    dy: &mut f32,
    dw: &mut f32,
    dh: &mut f32,
) {
    let Some(fit) = fit_opt else {
        return;
    };
    if region_w == 0 || region_h == 0 || *dw <= 0.0 || *dh <= 0.0 {
        return;
    }
    let img_aspect = (region_w as f32) / (region_h as f32);
    let box_aspect = *dw / *dh;
    if fit == "cover" {
        if img_aspect > box_aspect {
            let k = box_aspect / img_aspect;
            let trim = (reg.uv[2] - reg.uv[0]) * (1.0 - k) * 0.5;
            reg.uv[0] += trim;
            reg.uv[2] -= trim;
        } else {
            let k = img_aspect / box_aspect;
            let trim = (reg.uv[3] - reg.uv[1]) * (1.0 - k) * 0.5;
            reg.uv[1] += trim;
            reg.uv[3] -= trim;
        }
    } else if fit == "contain" {
        if img_aspect > box_aspect {
            let next_h = *dw / img_aspect;
            *dy += (*dh - next_h) * 0.5;
            *dh = next_h;
        } else {
            let next_w = *dh * img_aspect;
            *dx += (*dw - next_w) * 0.5;
            *dw = next_w;
        }
    }
}

fn lua_window_push_clip(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(x) = arg_num(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_num(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_num(&args, 3) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_num(&args, 4) else {
        return vm::nil_err(lua, "invalid height");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let radii = read_radii(&args, 5, s);
    dl.push_clip(ClipRect {
        x: (x as f32) * s,
        y: (y as f32) * s,
        w: (w as f32) * s,
        h: (h as f32) * s,
        radii,
    });
    ok_bool(true)
}

fn lua_window_pop_clip(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, _, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    dl.pop_clip();
    ok_bool(true)
}

fn lua_window_clear(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let assets_rc = Rc::clone(&mgr.assets);
    let Some(win) = mgr.resolve_raw_mut(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(dl) = win.draw_list.as_mut() else {
        return vm::nil_err(lua, "window is closed");
    };
    let recycled = assets_rc.borrow_mut().maybe_recycle_svgs();
    dl.clear();
    Ok(MultiValue::from_vec(vec![
        Value::Boolean(true),
        Value::Boolean(recycled),
    ]))
}

fn lua_window_paint(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let reset = mgr.svg_atlas_reset;
    mgr.svg_atlas_reset = false;
    let Some(win) = mgr.resolve_raw_mut(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    win.dirty = true;
    mgr.wake();
    Ok(MultiValue::from_vec(vec![
        Value::Boolean(true),
        Value::Boolean(reset),
    ]))
}

fn lua_load_font(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(path) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected font path");
    };
    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    let mut assets = assets_rc.borrow_mut();
    match assets.load_font_file(&path) {
        Ok(id) => Ok(MultiValue::from_vec(vec![Value::Integer(i32::from(id))])),
        Err(err) => vm::nil_err(lua, err.to_string()),
    }
}

fn lua_measure_text(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(value) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected text");
    };
    let size = arg_num(&args, 1).unwrap_or(14.0) as f32;
    let font_opt = arg_str(&args, 2);

    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    let mut assets = assets_rc.borrow_mut();
    let _ = assets.ensure_fonts();
    let Some(font_id) = assets.resolve_font(font_opt.as_deref()) else {
        return Ok(MultiValue::from_vec(vec![
            Value::Number(0.0),
            Value::Number(f64::from(size)),
        ]));
    };
    let px_size = size.round().clamp(4.0, 512.0) as u16;
    let bounds = assets
        .fonts
        .as_mut()
        .unwrap()
        .measure_text(font_id, px_size, &value);
    Ok(MultiValue::from_vec(vec![
        Value::Number(f64::from(bounds.width)),
        Value::Number(f64::from(bounds.height)),
    ]))
}

fn lua_extract_seed(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(path) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected image path");
    };
    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    let rgb = match assets_rc.borrow().extract_seed(&path) {
        Ok(rgb) => rgb,
        Err(err) => return vm::nil_err(lua, err.to_string()),
    };
    let hex = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
    let s = lua.create_string(&hex)?;
    Ok(MultiValue::from_vec(vec![Value::String(s)]))
}

fn lua_register_pixmap(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(key) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected pixmap key");
    };
    let Some(width) = arg_i32(&args, 1, 1, 2048) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(height) = arg_i32(&args, 2, 1, 2048) else {
        return vm::nil_err(lua, "invalid height");
    };
    let Some(raw_bytes) = arg_bytes(&args, 3) else {
        return vm::nil_err(lua, "expected pixel bytes");
    };
    let fmt_str = arg_str(&args, 4).unwrap_or_else(|| "rgba".to_string());
    let format = match fmt_str.as_str() {
        "argb" => PixmapFormat::Argb,
        "rgba" => PixmapFormat::Rgba,
        _ => return vm::nil_err(lua, "invalid pixmap format"),
    };

    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    if let Err(err) = assets_rc
        .borrow_mut()
        .register_pixmap(&key, width as u32, height as u32, &raw_bytes, format)
    {
        return vm::nil_err(lua, err.to_string());
    }
    ok_bool(true)
}

fn lua_unregister_pixmap(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(key) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected pixmap key");
    };
    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    assets_rc.borrow_mut().unregister_pixmap(&key);
    ok_bool(true)
}

fn lua_capture_output(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(output_name) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected output name");
    };
    let Some(uri) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected pixmap uri");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let captured = match mgr.bridge.as_mut() {
        Some(bridge) => match bridge.capture_output_rgba(&output_name) {
            Ok(img) => img,
            Err(err) => return vm::nil_err(lua, err),
        },
        None => return vm::nil_err(lua, "wayland unavailable"),
    };

    if let Err(err) = mgr.assets.borrow_mut().register_pixmap(
        &uri,
        captured.width,
        captured.height,
        &captured.pixels,
        PixmapFormat::Rgba,
    ) {
        return vm::nil_err(lua, err.to_string());
    }

    Ok(MultiValue::from_vec(vec![
        Value::Integer(captured.width as i32),
        Value::Integer(captured.height as i32),
    ]))
}

fn lua_mosaic_pixmap(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(src_uri) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected source uri");
    };
    let Some(dst_uri) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected target uri");
    };
    let Some(x) = arg_i32(&args, 2, 0, 16384) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_i32(&args, 3, 0, 16384) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(w) = arg_i32(&args, 4, 1, 16384) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(h) = arg_i32(&args, 5, 1, 16384) else {
        return vm::nil_err(lua, "invalid height");
    };
    let block = arg_i32(&args, 6, 2, 256).unwrap_or(12);

    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    if let Err(err) = assets_rc.borrow_mut().create_mosaic_pixmap(
        &src_uri,
        &dst_uri,
        x as u32,
        y as u32,
        w as u32,
        h as u32,
        block as u32,
    ) {
        return vm::nil_err(lua, err.to_string());
    }
    ok_bool(true)
}

fn lua_offscreen_begin(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let scale = arg_num(&args, 0).unwrap_or(1.0) as f32;
    if scale <= 0.0 || scale > 8.0 {
        return vm::nil_err(lua, "invalid scale");
    }
    let mut mgr = mgr_rc.borrow_mut();
    mgr.offscreen_dl = Some(UiDrawList::new());
    mgr.offscreen_scale = scale;
    ok_bool(true)
}

fn lua_offscreen_cancel(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let mut mgr = mgr_rc.borrow_mut();
    mgr.offscreen_dl = None;
    ok_bool(true)
}

fn lua_offscreen_export(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let mut mgr = mgr_rc.borrow_mut();
    let Some(dl) = mgr.offscreen_dl.take() else {
        return vm::nil_err(lua, "no offscreen draw pass");
    };
    let Some(width) = arg_i32(&args, 0, 1, 8192) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(height) = arg_i32(&args, 1, 1, 8192) else {
        return vm::nil_err(lua, "invalid height");
    };
    let out_path = arg_str(&args, 2).unwrap_or_default();
    let copy_clipboard = arg_bool(&args, 3);

    let rgba = {
        let assets = mgr.assets.borrow();
        let ui_layer = UiLayer {
            draw_list: &dl,
            fonts: assets.fonts.as_ref(),
            svgs: assets.svgs.as_ref(),
        };
        match mgr
            .compositor
            .borrow_mut()
            .render_offscreen_rgba(ui_layer, width as u32, height as u32)
        {
            Ok(bytes) => bytes,
            Err(err) => return vm::nil_err(lua, err.to_string()),
        }
    };

    let png_bytes = match png::encode_rgba(width as u32, height as u32, &rgba) {
        Ok(bytes) => bytes,
        Err(err) => return vm::nil_err(lua, err.to_string()),
    };

    if !out_path.is_empty()
        && let Err(err) = fs::write(&out_path, &png_bytes)
    {
        return vm::nil_err(lua, err.to_string());
    }

    if copy_clipboard {
        let Some(bridge) = mgr.bridge.as_mut() else {
            return vm::nil_err(lua, "wayland unavailable");
        };
        if !bridge.clipboard_set_png(&png_bytes) {
            return vm::nil_err(lua, "clipboard unavailable");
        }
    }

    ok_bool(true)
}
