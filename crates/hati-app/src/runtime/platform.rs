//! Luau bindings for `@hati/wm`, `@hati/capture`, `@hati/hotkeys`, and `@hati/clipboard`.

use std::rc::Rc;

use hati_wayland::WmSnapshot;
use mlua::{Function, Lua, Table, Value};

use crate::runtime::{SharedHost, SharedVm};

/// Converts a [`WmSnapshot`] into a Luau table.
pub fn wm_snapshot_to_lua(lua: &Lua, snap: &WmSnapshot) -> Result<Table, mlua::Error> {
    let out = lua.create_table()?;

    let workspaces = lua.create_table()?;
    for (idx, ws) in snap.workspaces.iter().enumerate() {
        let item = lua.create_table()?;
        item.set("id", ws.id.as_str())?;
        item.set("name", ws.name.as_str())?;
        item.set("output", ws.output.as_str())?;
        item.set("active", ws.active)?;
        item.set("urgent", ws.urgent)?;
        item.set("hidden", ws.hidden)?;
        workspaces.set(idx + 1, item)?;
    }
    out.set("workspaces", workspaces)?;

    let windows = lua.create_table()?;
    for (idx, win) in snap.windows.iter().enumerate() {
        let item = lua.create_table()?;
        item.set("id", win.id.as_str())?;
        item.set("app_id", win.app_id.as_str())?;
        item.set("title", win.title.as_str())?;
        item.set("output", win.output.as_str())?;
        item.set("activated", win.activated)?;
        item.set("fullscreen", win.fullscreen)?;
        windows.set(idx + 1, item)?;
    }
    out.set("windows", windows)?;

    let outputs = lua.create_table()?;
    for (idx, o) in snap.outputs.iter().enumerate() {
        let item = lua.create_table()?;
        item.set("name", o.name.as_str())?;
        item.set("model", o.model.as_str())?;
        item.set("x", o.x)?;
        item.set("y", o.y)?;
        item.set("width", o.width)?;
        item.set("height", o.height)?;
        item.set("scale", f64::from(o.scale_num) / 120.0)?;
        outputs.set(idx + 1, item)?;
    }
    out.set("outputs", outputs)?;

    Ok(out)
}

pub fn create_wm_module(lua: &Lua, host: SharedHost, vm: SharedVm) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        t.set(
            "snapshot",
            lua.create_function(move |lua, ()| {
                let snap = host
                    .borrow()
                    .wayland
                    .as_ref()
                    .map(hati_wayland::WaylandConnection::wm_snapshot)
                    .unwrap_or_default();
                wm_snapshot_to_lua(lua, &snap)
            })?,
        )?;
    }

    {
        let vm = Rc::clone(&vm);
        t.set(
            "watch",
            lua.create_function(move |lua, cb: Function| {
                let key = lua.create_registry_value(cb)?;
                let idx = {
                    let mut v = vm.borrow_mut();
                    let idx = v.wm_watchers.len();
                    v.wm_watchers.push(key);
                    idx
                };
                let vm_unsub = Rc::clone(&vm);
                let unsub = lua.create_function(move |_, ()| {
                    let mut v = vm_unsub.borrow_mut();
                    if idx < v.wm_watchers.len() {
                        v.wm_watchers.remove(idx);
                    }
                    Ok(())
                })?;
                Ok(unsub)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "activate_workspace",
            lua.create_function(move |_, id: String| {
                let ok = host
                    .borrow()
                    .wayland
                    .as_ref()
                    .is_some_and(|wl| wl.wm_activate_workspace(&id));
                Ok(ok)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "activate_window",
            lua.create_function(move |_, id: String| {
                let Ok(num) = id.parse::<u32>() else {
                    return Ok(false);
                };
                let ok = host
                    .borrow()
                    .wayland
                    .as_ref()
                    .is_some_and(|wl| wl.wm_activate_toplevel(num));
                Ok(ok)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "close_window",
            lua.create_function(move |_, id: String| {
                let Ok(num) = id.parse::<u32>() else {
                    return Ok(false);
                };
                let ok = host
                    .borrow()
                    .wayland
                    .as_ref()
                    .is_some_and(|wl| wl.wm_close_toplevel(num));
                Ok(ok)
            })?,
        )?;
    }

    Ok(t)
}

pub fn create_capture_module(lua: &Lua, host: SharedHost) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        t.set(
            "start",
            lua.create_function(move |_, (_id, _opts): (Option<String>, Option<Table>)| {
                let started = host
                    .borrow_mut()
                    .wayland
                    .as_mut()
                    .map_or(0, |wl| wl.start_capture_streaming());
                Ok(started)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "stop",
            lua.create_function(move |_, _id: Option<String>| {
                let mut h = host.borrow_mut();
                if let Some(wl) = h.wayland.as_mut() {
                    wl.stop_capture_streaming();
                }
                h.compositor.clear_cached_external_images();
                Ok(())
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "capture_output",
            lua.create_function(move |lua, name: Option<String>| {
                let mut h = host.borrow_mut();
                let Some(wl) = h.wayland.as_mut() else {
                    return Ok((Value::Nil, Some("wayland unavailable".to_string())));
                };
                let target_name = match name {
                    Some(n) if !n.is_empty() => n,
                    _ => wl.output_names().into_iter().next().unwrap_or_default(),
                };
                if target_name.is_empty() {
                    return Ok((Value::Nil, Some("no output available".to_string())));
                }
                match wl.capture_output_rgba(&target_name) {
                    Ok(img) => {
                        let tbl = lua.create_table()?;
                        tbl.set("width", img.width)?;
                        tbl.set("height", img.height)?;
                        tbl.set("pixels", lua.create_string(&img.pixels)?)?;
                        Ok((Value::Table(tbl), None))
                    }
                    Err(err) => Ok((Value::Nil, Some(err.to_string()))),
                }
            })?,
        )?;
    }

    Ok(t)
}

pub fn create_hotkeys_module(
    lua: &Lua,
    host: SharedHost,
    vm: SharedVm,
) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "bind",
            lua.create_function(
                move |lua, (combo, opts_or_cb, cb_opt): (String, Value, Option<Function>)| {
                    let (description, app_id, callback) = match opts_or_cb {
                        Value::Function(f) => (String::new(), "hati".to_string(), f),
                        Value::Table(opts) => {
                            let desc = opts
                                .get::<Option<String>>("description")?
                                .unwrap_or_default();
                            let app = opts
                                .get::<Option<String>>("app_id")?
                                .unwrap_or_else(|| "hati".to_string());
                            let func = cb_opt.ok_or_else(|| {
                                mlua::Error::RuntimeError("missing hotkey callback".to_string())
                            })?;
                            (desc, app, func)
                        }
                        _ => {
                            return Err(mlua::Error::RuntimeError(
                                "hotkeys.bind expects callback or options table".to_string(),
                            ));
                        }
                    };

                    let mut h = host.borrow_mut();
                    let Some(wl) = h.wayland.as_mut() else {
                        return Ok((Value::Nil, Some("wayland unavailable".to_string())));
                    };
                    match wl.register_hotkey_combo(&combo, &description, &app_id) {
                        Ok(id) => {
                            let key = lua.create_registry_value(callback)?;
                            vm.borrow_mut().hotkey_callbacks.insert(id, key);
                            Ok((Value::Number(f64::from(id)), None))
                        }
                        Err(err) => Ok((Value::Nil, Some(err.to_string()))),
                    }
                },
            )?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        let vm = Rc::clone(&vm);
        t.set(
            "unbind",
            lua.create_function(move |_, id: u32| {
                vm.borrow_mut().hotkey_callbacks.remove(&id);
                let ok = host
                    .borrow_mut()
                    .wayland
                    .as_mut()
                    .is_some_and(|wl| wl.hotkeys_mut().unregister(id));
                Ok(ok)
            })?,
        )?;
    }

    Ok(t)
}

pub fn create_clipboard_module(lua: &Lua, host: SharedHost) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;

    {
        let host = Rc::clone(&host);
        t.set(
            "get",
            lua.create_function(move |_, ()| {
                let text = host
                    .borrow()
                    .wayland
                    .as_ref()
                    .and_then(|wl| wl.get_clipboard());
                Ok(text)
            })?,
        )?;
    }

    {
        let host = Rc::clone(&host);
        t.set(
            "set",
            lua.create_function(move |_, text: String| {
                let ok = host
                    .borrow_mut()
                    .wayland
                    .as_mut()
                    .is_some_and(|wl| wl.set_clipboard(&text));
                Ok(ok)
            })?,
        )?;
    }

    Ok(t)
}
