use std::cell::RefCell;
use std::fs;
use std::io::Read;
use std::rc::Rc;

use mani::ui::{
    ClipRect, GradientDesc, IconDesc, RectDesc, ShaderQuadDesc, ShadowDesc, SvgCache, SvgError,
    UiDrawList, UiLayer,
};
use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};

use crate::gpu::{AcquireImageResult, PIXMAP_URI_PREFIX, PixmapFormat, png};
use crate::runtime::args::{arg_i32, arg_num, arg_str, ok_bool};
use crate::runtime::vm;
use crate::ui::WindowId;
use crate::ui::manager::{UiWindow, WindowManager};

const OFFSCREEN_HANDLE: i32 = -1;
const UI_SHADERS_MAX: usize = 256;
const UI_SHADER_FILE_BYTES_MAX: u64 = 256 * 1024;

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
    bind!("window_shader", lua_window_shader);
    bind!("window_text", lua_window_text);
    bind!("window_svg", lua_window_svg);
    bind!("window_image", lua_window_image);
    bind!("window_preview", lua_window_preview);
    bind!("window_viewport", lua_window_viewport);
    bind!("window_push_clip", lua_window_push_clip);
    bind!("window_pop_clip", lua_window_pop_clip);
    bind!("window_clear", lua_window_clear);
    bind!("window_paint", lua_window_paint);
    bind!("ui_register_shader", lua_ui_register_shader);
    bind!("ui_unregister_shader", lua_ui_unregister_shader);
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

fn arg_bool(args: &MultiValue, idx: usize) -> bool {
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

fn arg_f32(args: &MultiValue, idx: usize) -> Option<f32> {
    let v = arg_num(args, idx)? as f32;
    v.is_finite().then_some(v)
}

fn read_rect(args: &MultiValue) -> Result<(f32, f32, f32, f32), &'static str> {
    Ok((
        arg_f32(args, 1).ok_or("invalid x")?,
        arg_f32(args, 2).ok_or("invalid y")?,
        arg_f32(args, 3).ok_or("invalid width")?,
        arg_f32(args, 4).ok_or("invalid height")?,
    ))
}

fn read_tint(args: &MultiValue, start: usize) -> [f64; 4] {
    std::array::from_fn(|i| arg_num(args, start + i).unwrap_or(255.0))
}

fn read_radii(args: &MultiValue, idx: usize, scale: f32) -> [f32; 4] {
    if let Some(Value::Table(tbl)) = args.get(idx) {
        let mut out = [0.0f32; 4];
        for (i, slot) in out.iter_mut().enumerate() {
            let v = match tbl.raw_get::<Value>(i + 1) {
                Ok(Value::Number(n)) => {
                    let f = n as f32;
                    if f.is_finite() { f } else { 0.0 }
                }
                Ok(Value::Integer(n)) => n as f32,
                _ => 0.0,
            };
            *slot = v * scale;
        }
        return out;
    }
    let r = arg_f32(args, idx).unwrap_or(0.0) * scale;
    [r, r, r, r]
}

fn resolve_target_parts<'a>(
    windows: &'a mut [UiWindow],
    offscreen_dl: &'a mut Option<UiDrawList>,
    offscreen_scale: f32,
    args: &MultiValue,
) -> Option<(&'a mut UiDrawList, f32, Option<usize>)> {
    let raw = arg_i32(args, 0, i32::MIN, i32::MAX)?;
    if raw == OFFSCREEN_HANDLE {
        let dl = offscreen_dl.as_mut()?;
        return Some((dl, offscreen_scale, None));
    }
    let id = WindowId::decode(raw)?;
    let idx = id.index as usize;
    let win = windows.get_mut(idx)?;
    if !win.active || win.generation != id.generation {
        return None;
    }
    let scale = win.scale_factor();
    let dl = win.draw_list.as_mut()?;
    Some((dl, scale, Some(idx)))
}

fn resolve_target<'a>(
    mgr: &'a mut WindowManager,
    args: &MultiValue,
) -> Option<(&'a mut UiDrawList, f32, Option<usize>)> {
    resolve_target_parts(
        &mut mgr.windows,
        &mut mgr.offscreen_dl,
        mgr.offscreen_scale,
        args,
    )
}

fn lua_window_rect(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };
    let (Some(r), Some(g), Some(b)) = (arg_num(&args, 5), arg_num(&args, 6), arg_num(&args, 7))
    else {
        return vm::nil_err(lua, "invalid color");
    };
    let a = arg_num(&args, 8).unwrap_or(255.0);
    let bw = arg_f32(&args, 10).unwrap_or(0.0);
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
        x: x * s,
        y: y * s,
        w: w * s,
        h: h * s,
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
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };
    let blur = arg_f32(&args, 6).unwrap_or(12.0);
    let spread = arg_f32(&args, 7).unwrap_or(0.0);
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
        x: x * s,
        y: y * s,
        w: w * s,
        h: h * s,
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
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };
    let r0 = arg_num(&args, 5).unwrap_or(0.0);
    let g0 = arg_num(&args, 6).unwrap_or(0.0);
    let b0 = arg_num(&args, 7).unwrap_or(0.0);
    let a0 = arg_num(&args, 8).unwrap_or(255.0);
    let r1 = arg_num(&args, 9).unwrap_or(0.0);
    let g1 = arg_num(&args, 10).unwrap_or(0.0);
    let b1 = arg_num(&args, 11).unwrap_or(0.0);
    let a1 = arg_num(&args, 12).unwrap_or(255.0);
    let angle = arg_f32(&args, 13).unwrap_or(0.0);
    let radial = arg_bool(&args, 14);

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let radii = read_radii(&args, 15, s);
    dl.add_gradient(GradientDesc {
        x: x * s,
        y: y * s,
        w: w * s,
        h: h * s,
        start_color: rgba_norm(r0, g0, b0, a0),
        end_color: rgba_norm(r1, g1, b1, a1),
        angle_rad: angle,
        radial,
        radii,
    });
    ok_bool(true)
}

fn read_vec4(args: &MultiValue, idx: usize) -> [f32; 4] {
    let Some(Value::Table(tbl)) = args.get(idx) else {
        return [0.0; 4];
    };
    let mut out = [0.0f32; 4];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = match tbl.raw_get::<Value>(i + 1) {
            Ok(Value::Number(n)) => {
                let f = n as f32;
                if f.is_finite() { f } else { 0.0 }
            }
            Ok(Value::Integer(n)) => n as f32,
            _ => 0.0,
        };
    }
    out
}

fn read_shader_file_bounded(path: &std::path::Path) -> Result<String, String> {
    let file = fs::File::open(path).map_err(|err| format!("failed to read shader: {err}"))?;
    let mut buf = Vec::new();
    file.take(UI_SHADER_FILE_BYTES_MAX + 1)
        .read_to_end(&mut buf)
        .map_err(|err| format!("failed to read shader: {err}"))?;
    if buf.len() as u64 > UI_SHADER_FILE_BYTES_MAX {
        return Err(format!(
            "shader file exceeds {} bytes limit",
            UI_SHADER_FILE_BYTES_MAX
        ));
    }
    String::from_utf8(buf).map_err(|err| format!("shader file is not valid utf-8: {err}"))
}

fn lua_ui_register_shader(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected WGSL source or file path");
    };
    let wgsl_source = if raw.contains('\n') || raw.contains("fn ") {
        raw
    } else {
        let path = mgr_rc.borrow().assets.borrow().resolve_path(&raw);
        match read_shader_file_bounded(&path) {
            Ok(src) => src,
            Err(err) => return vm::nil_err(lua, err),
        }
    };

    if mgr_rc.borrow().ui_shaders.len() >= UI_SHADERS_MAX {
        return vm::nil_err(
            lua,
            format!("maximum number of custom UI shaders ({UI_SHADERS_MAX}) reached"),
        );
    }

    let comp_rc = Rc::clone(&mgr_rc.borrow().compositor);
    let shader_id = match comp_rc.borrow_mut().register_ui_shader(&wgsl_source) {
        Ok(id) => id,
        Err(err) => return vm::nil_err(lua, err.to_string()),
    };

    let mut mgr = mgr_rc.borrow_mut();
    let handle = mgr.next_ui_shader_handle;
    mgr.next_ui_shader_handle = handle.checked_add(1).unwrap_or(1);
    mgr.ui_shaders.insert(handle, shader_id);
    Ok(MultiValue::from_vec(vec![Value::Integer(handle)]))
}

fn lua_ui_unregister_shader(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(handle) = arg_i32(&args, 0, 1, i32::MAX) else {
        return ok_bool(false);
    };
    let removed = mgr_rc.borrow_mut().ui_shaders.remove(&handle);
    let Some(shader_id) = removed else {
        return ok_bool(false);
    };
    let comp_rc = Rc::clone(&mgr_rc.borrow().compositor);
    let ok = comp_rc.borrow_mut().unregister_ui_shader(shader_id);
    ok_bool(ok)
}

fn lua_window_shader(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };
    let Some(shader_handle) = arg_i32(&args, 5, 1, i32::MAX) else {
        return vm::nil_err(lua, "invalid shader");
    };
    let r = arg_num(&args, 6).unwrap_or(255.0);
    let g = arg_num(&args, 7).unwrap_or(255.0);
    let b = arg_num(&args, 8).unwrap_or(255.0);
    let a = arg_num(&args, 9).unwrap_or(255.0);
    let params = read_vec4(&args, 11);
    let extra = read_vec4(&args, 12);
    let image_opt = arg_str(&args, 13);
    let fit_opt = arg_str(&args, 14);

    let mut mgr = mgr_rc.borrow_mut();
    let Some(&shader_id) = mgr.ui_shaders.get(&shader_handle) else {
        return vm::nil_err(lua, "invalid shader");
    };
    let assets_rc = Rc::clone(&mgr.assets);
    let comp_rc = Rc::clone(&mgr.compositor);
    let has_display = mgr.has_wayland_display();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };

    let mut dx = x * s;
    let mut dy = y * s;
    let mut dw = w * s;
    let mut dh = h * s;
    let mut uv = [0.0f32, 0.0, 1.0, 1.0];
    let mut texture = None;

    if let Some(path) = image_opt
        && !path.is_empty()
        && has_display
    {
        let req_max = dw.max(dh).clamp(1.0, 8192.0) as u32;
        let acquired = if path.starts_with(PIXMAP_URI_PREFIX) {
            let mut comp = comp_rc.borrow_mut();
            match comp.ensure_device() {
                Ok(dev) => assets_rc.borrow_mut().acquire_pixmap_gpu(dev, &path),
                Err(_) => AcquireImageResult::Failed,
            }
        } else {
            assets_rc.borrow_mut().acquire_image_gpu(&path, req_max)
        };
        if let AcquireImageResult::Ready {
            view,
            width,
            height,
            ..
        } = acquired
        {
            apply_fit(
                fit_opt.as_deref(),
                width,
                height,
                &mut uv,
                &mut dx,
                &mut dy,
                &mut dw,
                &mut dh,
            );
            texture = Some(view);
        }
    }

    let radii = read_radii(&args, 10, s);
    dl.add_shader_quad(ShaderQuadDesc {
        x: dx,
        y: dy,
        w: dw,
        h: dh,
        shader_id,
        color: rgba_norm(r, g, b, a),
        extra,
        radii,
        params,
        uv,
        texture,
    });
    ok_bool(true)
}

fn lua_window_text(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(x) = arg_f32(&args, 1) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_f32(&args, 2) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(value) = arg_str(&args, 3) else {
        return vm::nil_err(lua, "expected text");
    };
    let Some(size) = arg_f32(&args, 4) else {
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
    let Some(font_id) = assets.resolve_font(font_opt.as_deref()) else {
        return ok_bool(true);
    };
    let _ = assets.ensure_svgs();

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let px_size = (size * s).round().clamp(4.0, 512.0) as u16;
    let assets_mut = &mut *assets;
    let Some(fonts) = assets_mut.fonts.as_mut() else {
        return ok_bool(true);
    };
    let svgs = assets_mut.svgs.as_mut();
    dl.add_text_with_emoji(
        fonts,
        svgs,
        font_id,
        px_size,
        [x * s, y * s],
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
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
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
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };
    let Some(src) = arg_str(&args, 5) else {
        return vm::nil_err(lua, "expected svg source");
    };
    let [r, g, b, a] = read_tint(&args, 6);

    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    let mut assets = assets_rc.borrow_mut();
    let svgs = assets.ensure_svgs();

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, win_idx)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let desc = IconDesc {
        x: x * s,
        y: y * s,
        w: w * s,
        h: h * s,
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
            if let Some(idx) = win_idx
                && let Some(win) = mgr.windows.get_mut(idx)
            {
                win.uses_svg = true;
            }
            mgr.svg_atlas_reset = true;
            mgr.mark_svg_windows_dirty();
            if let Err(retry_err) = retry {
                return vm::nil_err(lua, retry_err.to_string());
            }
        } else {
            return vm::nil_err(lua, err.to_string());
        }
    } else if let Some(idx) = win_idx
        && let Some(win) = mgr.windows.get_mut(idx)
    {
        win.uses_svg = true;
    }
    ok_bool(true)
}

fn lua_window_image(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };
    let Some(path) = arg_str(&args, 5) else {
        return vm::nil_err(lua, "expected image path");
    };
    let [r, g, b, a] = read_tint(&args, 7);
    let fit_opt = arg_str(&args, 11);
    let blur = arg_f32(&args, 12).unwrap_or(0.0).max(0.0);

    let mut mgr = mgr_rc.borrow_mut();
    if !mgr.has_wayland_display() {
        return ok_bool(false);
    }
    let assets_rc = Rc::clone(&mgr.assets);
    let comp_rc = Rc::clone(&mgr.compositor);
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };

    let req_max = (w * s).max(h * s).clamp(1.0, 8192.0) as u32;
    let mut dx = x * s;
    let mut dy = y * s;
    let mut dw = w * s;
    let mut dh = h * s;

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
            cache_key,
        } => {
            let final_view = if blur > 0.0 {
                let mut comp = comp_rc.borrow_mut();
                comp.blur_image_cached(cache_key, &view, width, height, blur * s)
                    .unwrap_or(view)
            } else {
                view
            };
            let mut uv = [0.0f32, 0.0, 1.0, 1.0];
            apply_fit(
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
            dl.add_external_texture(
                final_view,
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
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };
    let win_id = arg_str(&args, 5).unwrap_or_default();
    let app_id = arg_str(&args, 6).unwrap_or_default();
    let title = arg_str(&args, 7).unwrap_or_default();
    let [r, g, b, a] = read_tint(&args, 9);
    let fit_opt = arg_str(&args, 13);
    let blur = arg_f32(&args, 14).unwrap_or(0.0).max(0.0);

    let comp_rc = Rc::clone(&mgr_rc.borrow().compositor);
    let mut comp = comp_rc.borrow_mut();
    let Ok(dev) = comp.ensure_device() else {
        return ok_bool(false);
    };

    let mut mgr = mgr_rc.borrow_mut();
    let mgr_mut = &mut *mgr;
    let Some((dl, s, win_idx)) = resolve_target_parts(
        &mut mgr_mut.windows,
        &mut mgr_mut.offscreen_dl,
        mgr_mut.offscreen_scale,
        &args,
    ) else {
        return vm::nil_err(lua, "invalid window");
    };
    let preview = mgr_mut.wayland.as_ref().and_then(|wayland| {
        let mut conn = wayland.borrow_mut();
        let slot = conn.capture_mut().find_slot(&win_id, &app_id, &title)?;
        let gpu = slot.acquire_gpu_preview(&dev.device, &dev.queue)?;
        slot.mark_drawn_by_window(win_idx);
        Some(gpu)
    });
    let Some(preview) = preview else {
        return ok_bool(false);
    };

    let mut dx = x * s;
    let mut dy = y * s;
    let mut dw = w * s;
    let mut dh = h * s;
    let mut uv = [0.0f32, 0.0, 1.0, 1.0];
    apply_fit(
        fit_opt.as_deref(),
        preview.width,
        preview.height,
        &mut uv,
        &mut dx,
        &mut dy,
        &mut dw,
        &mut dh,
    );
    let final_view = if blur > 0.0 {
        comp.blur_image_transient(&preview.view, preview.width, preview.height, blur * s)
            .unwrap_or(preview.view)
    } else {
        preview.view
    };
    let radii = read_radii(&args, 8, s);
    dl.add_external_texture(
        final_view,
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
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };
    let Some(scene_id) = arg_i32(&args, 5, 1, i32::MAX) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let [r, g, b, a] = read_tint(&args, 7);

    let mut mgr = mgr_rc.borrow_mut();
    if !mgr.has_wayland_display() {
        return ok_bool(false);
    }
    let scenes_rc = Rc::clone(&mgr.scenes);
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };

    let pw = (w * s).round().clamp(1.0, 8192.0) as u32;
    let ph = (h * s).round().clamp(1.0, 8192.0) as u32;

    let Ok((view, force_opaque)) = scenes_rc
        .borrow_mut()
        .render_viewport(scene_id as u32, pw, ph)
    else {
        return ok_bool(false);
    };

    let radii = read_radii(&args, 6, s);
    dl.add_external_texture(
        view,
        [0.0, 0.0, 1.0, 1.0],
        IconDesc {
            x: x * s,
            y: y * s,
            w: w * s,
            h: h * s,
            tint: rgba_norm(r, g, b, a),
            radii,
        },
        force_opaque,
    );
    ok_bool(true)
}

#[allow(clippy::too_many_arguments)]
fn apply_fit(
    fit_opt: Option<&str>,
    img_w: u32,
    img_h: u32,
    uv: &mut [f32; 4],
    dx: &mut f32,
    dy: &mut f32,
    dw: &mut f32,
    dh: &mut f32,
) {
    let Some(fit) = fit_opt else {
        return;
    };
    if img_w == 0 || img_h == 0 || *dw <= 0.0 || *dh <= 0.0 {
        return;
    }
    let img_aspect = (img_w as f32) / (img_h as f32);
    let box_aspect = *dw / *dh;
    if fit == "cover" {
        if img_aspect > box_aspect {
            let k = box_aspect / img_aspect;
            let trim = (uv[2] - uv[0]) * (1.0 - k) * 0.5;
            uv[0] += trim;
            uv[2] -= trim;
        } else {
            let k = img_aspect / box_aspect;
            let trim = (uv[3] - uv[1]) * (1.0 - k) * 0.5;
            uv[1] += trim;
            uv[3] -= trim;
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
    let (x, y, w, h) = match read_rect(&args) {
        Ok(rect) => rect,
        Err(err) => return vm::nil_err(lua, err),
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some((dl, s, _)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let radii = read_radii(&args, 5, s);
    dl.push_clip(ClipRect {
        x: x * s,
        y: y * s,
        w: w * s,
        h: h * s,
        radii,
    });
    ok_bool(true)
}

fn lua_window_pop_clip(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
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
    let mut mgr = mgr_rc.borrow_mut();
    let assets_rc = Rc::clone(&mgr.assets);
    let Some((dl, _, win_idx)) = resolve_target(&mut mgr, &args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let recycled = assets_rc.borrow_mut().maybe_recycle_svgs();
    dl.clear();
    if let Some(idx) = win_idx
        && let Some(win) = mgr.windows.get_mut(idx)
    {
        win.uses_svg = false;
    }
    if recycled {
        mgr.mark_svg_windows_dirty();
    }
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
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve_raw_mut(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    win.dirty = true;
    let uses_svg = win.uses_svg;
    let reset = std::mem::take(&mut mgr.svg_atlas_reset);
    Ok(MultiValue::from_vec(vec![
        Value::Boolean(true),
        Value::Boolean(reset),
        Value::Boolean(uses_svg),
    ]))
}

fn lua_load_font(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(path) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected font path");
    };
    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    let mut assets = assets_rc.borrow_mut();
    match assets.load_font_file(&path) {
        Ok(id) => {
            mgr_rc.borrow_mut().clear_layout_text_cache();
            Ok(MultiValue::from_vec(vec![Value::Integer(i32::from(id))]))
        }
        Err(err) => vm::nil_err(lua, err.to_string()),
    }
}

fn lua_measure_text(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(value) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected text");
    };
    let size = arg_f32(&args, 1).unwrap_or(14.0);
    let font_opt = arg_str(&args, 2);

    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    let mut assets = assets_rc.borrow_mut();
    let Some(font_id) = assets.resolve_font(font_opt.as_deref()) else {
        return Ok(MultiValue::from_vec(vec![
            Value::Number(0.0),
            Value::Number(f64::from(size)),
        ]));
    };
    let px_size = size.round().clamp(4.0, 512.0) as u16;
    let bounds = assets.ensure_fonts().measure_text(font_id, px_size, &value);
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
    let Some(key) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected pixmap key");
    };
    let Some(width) = arg_i32(&args, 1, 1, 2048) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(height) = arg_i32(&args, 2, 1, 2048) else {
        return vm::nil_err(lua, "invalid height");
    };
    let Some(Value::String(raw_bytes)) = args.get(3) else {
        return vm::nil_err(lua, "expected pixel bytes");
    };
    let fmt_str = arg_str(&args, 4).unwrap_or_else(|| "rgba".to_string());
    let format = match fmt_str.as_str() {
        "argb" => PixmapFormat::Argb,
        "rgba" => PixmapFormat::Rgba,
        _ => return vm::nil_err(lua, "invalid pixmap format"),
    };

    let assets_rc = Rc::clone(&mgr_rc.borrow().assets);
    if let Err(err) = assets_rc.borrow_mut().register_pixmap(
        &key,
        width as u32,
        height as u32,
        raw_bytes.as_bytes().as_ref(),
        format,
    ) {
        return vm::nil_err(lua, err.to_string());
    }
    ok_bool(true)
}

fn lua_unregister_pixmap(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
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
    let Some(output_name) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected output name");
    };
    let Some(uri) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected pixmap uri");
    };

    let mgr = mgr_rc.borrow();
    let captured = match mgr.wayland.as_ref() {
        Some(wayland) => match wayland.borrow_mut().capture_output_rgba(&output_name) {
            Ok(img) => img,
            Err(err) => return vm::nil_err(lua, err.to_string()),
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
    let scale = match args.front() {
        None | Some(Value::Nil) => 1.0f32,
        _ => match arg_f32(&args, 0) {
            Some(s) => s,
            None => return vm::nil_err(lua, "invalid scale"),
        },
    };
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
    let Some(width) = arg_i32(&args, 0, 1, 8192) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(height) = arg_i32(&args, 1, 1, 8192) else {
        return vm::nil_err(lua, "invalid height");
    };
    let out_path = arg_str(&args, 2).unwrap_or_default();
    let copy_clipboard = arg_bool(&args, 3);

    let mut mgr = mgr_rc.borrow_mut();
    let Some(dl) = mgr.offscreen_dl.take() else {
        return vm::nil_err(lua, "no offscreen draw pass");
    };

    let rgba = {
        let assets = mgr.assets.borrow();
        let ui_layer = UiLayer {
            draw_list: &dl,
            fonts: assets.fonts.as_ref(),
            svgs: assets.svgs.as_ref(),
        };
        match mgr.compositor.borrow_mut().render_offscreen_rgba(
            ui_layer,
            width as u32,
            height as u32,
        ) {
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
        let Some(wayland) = mgr.wayland.as_ref() else {
            return vm::nil_err(lua, "wayland unavailable");
        };
        if !wayland.borrow_mut().set_clipboard_png(&png_bytes) {
            return vm::nil_err(lua, "clipboard unavailable");
        }
    }

    ok_bool(true)
}
