pub(crate) mod args;
pub mod builtins;
pub mod reactor;
pub mod vm;

use std::cell::RefCell;
use std::io::Read;
use std::path::Path;
use std::rc::Rc;

const MAX_MODULE_BYTES: u64 = 1024 * 1024;

use mlua::{Function, Lua, MultiValue, Result as LuaResult, Table, Value};
use thiserror::Error;

use crate::gpu::{Compositor, SceneGpu, SceneManager, UiAssets};
use crate::platform::WaylandConnection;
use crate::services::{
    AudioService, DbusService, FsService, IpcService, NetService, ProcessService, TimeService, json,
};
use crate::ui::WindowManager;

pub use reactor::{FdToken, Reactor, ReactorEvent, ReactorOptions, TimerToken, Waker};

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("luau error: {0}")]
    Lua(#[from] mlua::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Long-lived process resources preserved across Luau hot reloads.
pub struct Host {
    pub compositor: Rc<RefCell<Compositor>>,
    pub assets: Rc<RefCell<UiAssets>>,
    pub scene_gpu: Rc<RefCell<SceneGpu>>,
}

impl Host {
    pub fn new(waker: Waker) -> Self {
        Self {
            compositor: Rc::new(RefCell::new(Compositor::new())),
            assets: Rc::new(RefCell::new(UiAssets::new(waker))),
            scene_gpu: Rc::new(RefCell::new(SceneGpu::new())),
        }
    }

    pub fn shutdown(&self) {
        self.scene_gpu.borrow_mut().shutdown();
        self.assets.borrow_mut().release_gpu();
        self.compositor.borrow_mut().shutdown();
    }
}

/// One Luau execution session with all native services and window manager state.
pub struct Runtime {
    pub lua: Lua,
    pub reactor: Rc<RefCell<Reactor>>,
    pub entry_dir: Rc<RefCell<String>>,
    pub module_paths: Rc<RefCell<Vec<String>>>,
    pub fs: FsService,
    pub time: TimeService,
    pub process: ProcessService,
    pub ipc: IpcService,
    pub net: NetService,
    pub dbus: DbusService,
    pub audio: AudioService,
    pub scenes: Rc<RefCell<SceneManager>>,
    pub windows: Rc<RefCell<WindowManager>>,
    pub assets: Rc<RefCell<UiAssets>>,
    shut_down: bool,
}

impl Runtime {
    pub fn new(
        reactor: Rc<RefCell<Reactor>>,
        host: &Host,
        wayland: Option<Rc<RefCell<WaylandConnection>>>,
        scale_num: u32,
    ) -> Result<Self, RuntimeError> {
        let lua = Lua::new();
        let waker = reactor.borrow().waker();

        let entry_dir = Rc::new(RefCell::new(".".to_string()));
        let module_paths = Rc::new(RefCell::new(Vec::<String>::new()));

        let fs = FsService::new(Rc::clone(&reactor));
        let time = TimeService::new(Rc::clone(&reactor));
        let process = ProcessService::new(Rc::clone(&reactor));
        let ipc = IpcService::new(Rc::clone(&reactor));
        let net = NetService::new(waker.clone());
        let dbus = DbusService::new(waker.clone());
        let audio = AudioService::new(waker.clone());
        let scenes = Rc::new(RefCell::new(SceneManager::new(
            Rc::clone(&host.compositor),
            Rc::clone(&host.scene_gpu),
            Rc::clone(&entry_dir),
            waker,
        )));
        let windows = Rc::new(RefCell::new(WindowManager::new(
            Rc::clone(&host.assets),
            Rc::clone(&host.compositor),
            Rc::clone(&scenes),
            wayland,
            scale_num,
        )));

        let loader_table = lua.create_table()?;

        {
            let dir = Rc::clone(&entry_dir);
            loader_table.set(
                "entry_dir",
                lua.create_function(move |_, ()| Ok(dir.borrow().clone()))?,
            )?;
        }

        {
            let fs_c = fs.clone();
            let time_c = time.clone();
            let process_c = process.clone();
            let ipc_c = ipc.clone();
            let net_c = net.clone();
            let dbus_c = dbus.clone();
            let audio_c = audio.clone();
            let scenes_c = Rc::clone(&scenes);
            loader_table.set(
                "load_native",
                lua.create_function(move |lua, name: Option<String>| -> LuaResult<Value> {
                    let Some(name) = name else {
                        return Ok(Value::Nil);
                    };
                    let tbl: Option<Table> = match name.as_str() {
                        "fs" => Some(fs_c.create_module(lua)?),
                        "json" => Some(json::create_module(lua)?),
                        "time" => Some(time_c.create_module(lua)?),
                        "process" => Some(process_c.create_module(lua)?),
                        "ipc" => Some(ipc_c.create_module(lua)?),
                        "net" => Some(net_c.create_module(lua)?),
                        "dbus" => Some(dbus_c.create_module(lua)?),
                        "_audio" => Some(audio_c.create_module(lua)?),
                        "_scene" => Some(SceneManager::create_module(Rc::clone(&scenes_c), lua)?),
                        _ => None,
                    };
                    Ok(tbl.map(Value::Table).unwrap_or(Value::Nil))
                })?,
            )?;
        }

        {
            loader_table.set(
                "load_builtin",
                lua.create_function(|lua, name: Option<String>| -> LuaResult<MultiValue> {
                    let Some(name) = name else {
                        return vm::nil_err(lua, "expected a module name");
                    };
                    let Some(src) = builtins::find_builtin(&name) else {
                        return vm::nil_err(lua, "unknown builtin module");
                    };
                    let chunk_name = format!("@hati/{name}");
                    match vm::load_chunk(lua, src, &chunk_name) {
                        Ok(func) => Ok(MultiValue::from_vec(vec![Value::Function(func)])),
                        Err(err) => vm::nil_err(lua, err.to_string()),
                    }
                })?,
            )?;
        }

        {
            let paths = Rc::clone(&module_paths);
            loader_table.set(
                "load_module",
                lua.create_function(move |lua, path: Option<String>| -> LuaResult<MultiValue> {
                    let Some(path) = path else {
                        return vm::nil_err(lua, "expected a module path");
                    };
                    if path.is_empty() || path.len() > 4096 || path.contains('\0') {
                        return vm::nil_err(lua, "invalid module path");
                    }
                    let file = match std::fs::File::open(&path) {
                        Ok(f) => f,
                        Err(err) => return vm::nil_err(lua, module_io_error(&err)),
                    };
                    if let Ok(meta) = file.metadata() {
                        if meta.is_dir() {
                            return vm::nil_err(lua, "missing");
                        }
                        if meta.len() > MAX_MODULE_BYTES {
                            return vm::nil_err(lua, "module file too large");
                        }
                    }
                    let mut source = String::new();
                    if let Err(err) = file.take(MAX_MODULE_BYTES + 1).read_to_string(&mut source) {
                        return vm::nil_err(lua, module_io_error(&err));
                    }
                    if source.len() as u64 > MAX_MODULE_BYTES {
                        return vm::nil_err(lua, "module file too large");
                    }
                    let chunk_name = format!("@{path}");
                    let func = match vm::load_chunk(lua, &source, &chunk_name) {
                        Ok(f) => f,
                        Err(err) => return vm::nil_err(lua, err.to_string()),
                    };
                    let mut list = paths.borrow_mut();
                    if !list.iter().any(|p| p == &path) {
                        list.push(path);
                    }
                    Ok(MultiValue::from_vec(vec![Value::Function(func)]))
                })?,
            )?;
        }

        {
            let win_c = Rc::clone(&windows);
            loader_table.set(
                "ui_native",
                lua.create_function(move |lua, ()| {
                    WindowManager::create_native_table(Rc::clone(&win_c), lua)
                })?,
            )?;
        }

        let loader_fn = vm::load_chunk(&lua, builtins::LOADER_SOURCE, "@hati/init.luau")?;
        let require_fn: Function = loader_fn.call(loader_table)?;
        lua.globals().set("require", require_fn)?;
        lua.sandbox(true)?;

        Ok(Self {
            lua,
            reactor,
            entry_dir,
            module_paths,
            fs,
            time,
            process,
            ipc,
            net,
            dbus,
            audio,
            scenes,
            windows,
            assets: Rc::clone(&host.assets),
            shut_down: false,
        })
    }

    pub fn compile_file(&self, path: &str) -> Result<Function, RuntimeError> {
        let source = std::fs::read_to_string(path)?;
        let chunk_name = format!("@{path}");
        Ok(vm::load_chunk(&self.lua, &source, &chunk_name)?)
    }

    pub fn run_compiled_file(&mut self, path: &str, func: Function) -> Result<(), RuntimeError> {
        let dir = Path::new(path)
            .parent()
            .and_then(|p| p.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(".");
        *self.entry_dir.borrow_mut() = dir.to_string();
        self.assets.borrow_mut().set_base_dir(dir);

        let _: Value = func.call(())?;
        Ok(())
    }

    pub fn load_file(&mut self, path: &str) -> Result<(), RuntimeError> {
        let func = self.compile_file(path)?;
        self.run_compiled_file(path, func)
    }

    pub(crate) fn load_and_run_buffer(
        &mut self,
        source: &str,
        name: &str,
    ) -> Result<Value, RuntimeError> {
        let func = vm::load_chunk(&self.lua, source, name)?;
        let val: Value = func.call(())?;
        Ok(val)
    }

    pub fn dispatch_event(&mut self, event: ReactorEvent) {
        if self.time.handle_event(&self.lua, event) {
            return;
        }
        if self.fs.handle_event(&self.lua, event) {
            return;
        }
        if self.process.handle_event(&self.lua, event) {
            return;
        }
        self.ipc.handle_event(&self.lua, event);
    }

    pub fn pump(&mut self) {
        self.net.pump(&self.lua);
        self.dbus.pump(&self.lua);
        self.audio.pump(&self.lua);
        SceneManager::pump(&self.scenes, &self.lua);
        self.lua.expire_registry_values();
    }

    pub fn module_paths(&self) -> Vec<String> {
        self.module_paths.borrow().clone()
    }

    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.time.shutdown();
        self.audio.shutdown();
        self.dbus.shutdown();
        self.process.shutdown();
        self.ipc.shutdown();
        self.net.shutdown();
        self.fs.shutdown();
        self.windows.borrow_mut().shutdown();
        self.scenes.borrow_mut().shutdown();
    }
}

fn module_io_error(err: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::NotFound
        | ErrorKind::PermissionDenied
        | ErrorKind::NotADirectory
        | ErrorKind::IsADirectory => "missing".to_string(),
        _ => err.to_string(),
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
pub(crate) fn test_runtime() -> Runtime {
    let reactor = Rc::new(RefCell::new(
        Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .unwrap(),
    ));
    let host = Host::new(reactor.borrow().waker());
    Runtime::new(reactor, &host, None, crate::platform::SCALE_BASE).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use crate::platform::Position;

    fn run_reactor_for(rt: &mut Runtime, duration: Duration) {
        let start = Instant::now();
        let mut events = Vec::new();
        while start.elapsed() < duration {
            rt.pump();
            let rem = duration.saturating_sub(start.elapsed());
            rt.reactor
                .borrow_mut()
                .poll(Some(rem.min(Duration::from_millis(20))), &mut events)
                .expect("poll");
            for ev in events.drain(..) {
                rt.dispatch_event(ev);
            }
            rt.pump();
        }
    }

    #[test]
    fn json_roundtrip_and_themed_window_rendering() {
        let mut rt = test_runtime();

        let source = r##"
local json = require("@hati/json")
local ui = require("@hati/ui")
local m3e = require("@hati/m3e")

local text = 'привет\n"\\'
local decoded = json.decode(json.encode({ label = text, arr = { 10, 20, 30 } }))
assert(decoded.label == text and decoded.arr[2] == 20)
assert(json.encode({}) == "{}" and json.decode("[null,42]")[2] == 42)

local t1 = m3e.setup("#7aa2f7")
local t2 = m3e.theme("#7aa2f7")
assert(t1 == t2)
local win = ui.window({ width = 320, height = 160 }, function()
    return m3e.card({}, {
        m3e.text("Hello", { style = "title_medium" }),
        m3e.button({ label = "Click", on_click = function() end }),
        m3e.button({ label = "XL", size = "xl", shape = "square", selected = true }),
        m3e.chip({ label = "Wi-Fi", selected = true, on_click = function() end }),
        m3e.switch({ checked = true, on_change = function() end }),
        m3e.checkbox({ checked = false, on_change = function() end }),
        m3e.slider({ value = 0.4, on_change = function() end }),
        m3e.progress({ value = 0.5 }),
        m3e.circular_progress({ value = 0.75 }),
        m3e.badge({ label = "9" }),
        m3e.loading_indicator({ contained = true }),
    })
end)
assert(win._tree._box.w == 320)
"##;

        rt.load_and_run_buffer(source, "=hati smoke")
            .expect("smoke script");

        let wm = rt.windows.borrow();
        let dl = wm.windows[0].draw_list.as_ref().expect("draw list");
        assert!(!dl.slice().is_empty());
    }

    #[test]
    #[ignore = "run under dbus-run-session with a private session bus"]
    fn private_dbus_roundtrip() {
        let mut rt = test_runtime();
        rt.load_and_run_buffer(
            r#"
            local bus = assert(require("@hati/dbus").session())
            local name, path = "org.hati.Test", "/org/hati/Test"
            assert(bus:own(name))
            assert(bus:export(path, name, {
                Echo = {input="s", output="s", call=function(args) return {args[1]} end}
            }, {
                Value = {signature="u", get=function() return 42 end}
            }))
            replies = {}
            local function collect(key)
                return function(ok, data)
                    replies[key] = if ok then data[1] else tostring(data)
                end
            end
            bus:call(name, path, name, "Echo", {"hello"}, collect("plain"))
            bus:call_typed(name, path, name, "Echo", "s", {"world"}, collect("typed"))
            bus:call_typed(name, path, "org.freedesktop.DBus.Properties", "Get",
                "ss", {name, "Value"}, collect("prop"))
        "#,
            "=dbus setup",
        )
        .unwrap();
        run_reactor_for(&mut rt, Duration::from_millis(500));
        rt.load_and_run_buffer(
            r#"
            assert(replies.plain == "hello", tostring(replies.plain))
            assert(replies.typed == "world", tostring(replies.typed))
            assert(replies.prop == 42, tostring(replies.prop))
        "#,
            "=dbus replies",
        )
        .unwrap();
    }

    #[test]
    #[ignore = "run under dbus-run-session with a private session bus"]
    fn private_dbus_notifications_hot_reload() {
        fn send_notify(summary: &'static str) -> std::thread::JoinHandle<u32> {
            std::thread::spawn(move || {
                let conn = zbus::blocking::Connection::session().expect("client session");
                let reply = conn
                    .call_method(
                        Some("org.freedesktop.Notifications"),
                        "/org/freedesktop/Notifications",
                        Some("org.freedesktop.Notifications"),
                        "Notify",
                        &(
                            "test-app",
                            0u32,
                            "",
                            summary,
                            "body",
                            Vec::<&str>::new(),
                            std::collections::HashMap::<&str, zbus::zvariant::Value<'_>>::new(),
                            5000i32,
                        ),
                    )
                    .expect("Notify call");
                reply.body().deserialize::<u32>().expect("notify id")
            })
        }

        let mut rt1 = test_runtime();
        rt1.load_and_run_buffer(
            r#"
            local notifications = require("@hati/notifications")
            local ok, err = notifications.start()
            assert(ok, tostring(err))
        "#,
            "=notif rt1",
        )
        .unwrap();
        run_reactor_for(&mut rt1, Duration::from_millis(100));

        // Hot-reload takeover: rt2 claims the name while rt1 is alive, then rt1 drops.
        let mut rt2 = test_runtime();
        rt2.load_and_run_buffer(
            r#"
            notifications = require("@hati/notifications")
            local ok, err = notifications.start()
            assert(ok, tostring(err))
        "#,
            "=notif rt2",
        )
        .unwrap();
        drop(rt1);

        let h1 = send_notify("first");
        let h2 = send_notify("second");
        run_reactor_for(&mut rt2, Duration::from_millis(500));
        let id1 = h1.join().expect("first notify");
        let id2 = h2.join().expect("second notify");
        assert!(id1 >= 1 && id2 >= 1 && id1 != id2);

        rt2.load_and_run_buffer(
            &format!(
                r#"
                local now = os.time()
                local list = notifications.list:get()
                assert(#list == 2, "expected 2 notifications, got " .. tostring(#list))
                for _, item in ipairs(list) do
                    assert(
                        math.abs(item.timestamp - now) <= 5,
                        "expected unix seconds timestamp, got " .. tostring(item.timestamp)
                    )
                end
                notifications.remove_history({id1})
                local hist = notifications.history:get()
                assert(#hist == 1, "expected 1 history item, got " .. tostring(#hist))
                assert(hist[1].id == {id2})
            "#
            ),
            "=notif verify",
        )
        .unwrap();

        // Failed hot-reload rollback: rt3 claims the name then errors; rt2 must re-own it.
        let backup = rt2.dbus.owned_names_snapshot();
        let mut rt3 = test_runtime();
        let err = rt3.load_and_run_buffer(
            r#"
            local notifications = require("@hati/notifications")
            local ok, err = notifications.start()
            assert(ok, tostring(err))
            error("simulated reload failure")
        "#,
            "=notif rt3",
        );
        assert!(err.is_err());
        drop(rt3);
        rt2.dbus.restore_owned_names(backup);

        let h3 = send_notify("after rollback");
        run_reactor_for(&mut rt2, Duration::from_millis(500));
        let id3 = h3.join().expect("rollback notify");
        assert!(id3 >= 1);
        rt2.load_and_run_buffer(
            r#"
            local list = notifications.list:get()
            assert(#list == 3, "expected 3 notifications after rollback, got " .. tostring(#list))
            assert(list[1].summary == "after rollback")
        "#,
            "=notif rollback verify",
        )
        .unwrap();
    }

    #[test]
    fn horizontal_scroll_and_virtual_list_clamp_offsets() {
        let mut rt = test_runtime();
        rt.load_and_run_buffer(
            r#"
            local ui = require("@hati/ui")
            local x, y = 0, 0
            local win = ui.window({width=120, height=120}, function()
                return ui.column({}, {
                    ui.scroll({key="h", horizontal=true, width=100, height=40,
                        on_scroll=function(v) x=v end}, {ui.box({width=250, height=20})}),
                    ui.virtual_list({key="v", height=40, items={1,2,3}, item_height=20,
                        on_scroll=function(v) y=v end,
                        render_item=function(i) return ui.text(tostring(i)) end}),
                })
            end)
            local h, v = win._tree.children[1], win._tree.children[2]
            h.on_scroll(0, -1, h)
            v.on_scroll(-1, 0, v)
            assert(x == 36 and y == 20, tostring(x) .. "," .. tostring(y))
            v.on_scroll(1, 0, v)
            assert(y == 0)
        "#,
            "=shared ui",
        )
        .expect("scroll offsets");
    }

    #[test]
    fn state_batch_dedup_keyless_clicks_and_local_pruning() {
        let mut rt = test_runtime();

        let source = r#"
local state = require("@hati/state")
local ui = require("@hati/ui")
local s = state.signal(0)
local calls = 0
local last = -1
s:subscribe(function(v)
    calls += 1
    last = v
end)
state.batch(function()
    s:set(1)
    s:set(2)
    s:set(3)
end)
assert(calls == 1 and last == 3, "batch should deduplicate watcher calls")

local show_local = state.signal(true)
local clicks = 0
local win = ui.window({ width = 200, height = 80 })
win:mount(function()
    if show_local:get() then
        ui.local_state("temp_widget", { value = 42 })
    end
    return ui.box({
        width = 200,
        height = 80,
        on_click = function() clicks += 1 end,
    })
end)
assert(win._locals["temp_widget"] ~= nil)
show_local:set(false)
win:redraw()
assert(win._locals["temp_widget"] == nil, "unmounted local_state should be pruned")

return function() return clicks end
"#;

        let val = rt
            .load_and_run_buffer(source, "=api fixes test")
            .expect("state/ui script");
        let getter = val.as_function().unwrap();

        let pos = Position { x: 50.0, y: 40.0 };
        WindowManager::on_press(&rt.windows, &rt.lua, 0, 0x110, pos);
        WindowManager::on_release(&rt.windows, &rt.lua, 0, 0x110, pos);

        let clicks: i32 = getter.call(()).expect("read clicks");
        assert_eq!(clicks, 1);
    }

    #[test]
    fn spring_initial_value_animates_from_first_frame_and_settles() {
        let mut rt = test_runtime();

        let source = r#"
local ui = require("@hati/ui")

local entry_val = -1
local anim_win = ui.window({ width = 120, height = 60 })
anim_win:mount(function()
    entry_val = ui.spring("entry", 1.0, { damping = 1.0, stiffness = 500.0 }, 0.0)
    return ui.box({ width = 120, height = 60 })
end)

local settled_val = -1
local default_val = -1
local static_win = ui.window({ width = 120, height = 60 })
static_win:mount(function()
    settled_val = ui.spring("same", 1.0, nil, 1.0)
    default_val = ui.spring("default", 0.5)
    return ui.box({ width = 120, height = 60 })
end)

return function()
    return entry_val, settled_val, default_val
end
"#;

        let val = rt
            .load_and_run_buffer(source, "=spring initial test")
            .expect("spring script");
        let read_vals = val.as_function().expect("getter function");

        let (entry_0, settled_0, default_0): (f64, f64, f64) =
            read_vals.call(()).expect("read initial spring values");
        assert!((entry_0 - 0.0).abs() < 1e-6);
        assert!((settled_0 - 1.0).abs() < 1e-6);
        assert!((default_0 - 0.5).abs() < 1e-6);
        assert!(rt.windows.borrow().has_frame_callback(0));
        assert!(!rt.windows.borrow().has_frame_callback(1));

        WindowManager::on_frame(&rt.windows, &rt.lua, 0, 0.016);
        let (entry_1, _, _): (f64, f64, f64) =
            read_vals.call(()).expect("read stepped spring value");
        assert!(entry_1 > 0.0 && entry_1 < 1.0);

        let mut seconds = 0.016;
        for _ in 0..180 {
            if !rt.windows.borrow().has_frame_callback(0) {
                break;
            }
            seconds += 0.016;
            WindowManager::on_frame(&rt.windows, &rt.lua, 0, seconds);
        }

        let (entry_final, _, _): (f64, f64, f64) =
            read_vals.call(()).expect("read settled spring value");
        assert!((entry_final - 1.0).abs() < 1e-6);
        assert!(!rt.windows.borrow().has_frame_callback(0));
    }

    #[test]
    fn window_delete_and_hide_inside_render_are_safe() {
        let mut rt = test_runtime();

        let source = r#"
local state = require("@hati/state")
local ui = require("@hati/ui")

local should_delete = state.signal(false)
local delete_renders = 0
local del_win = ui.window({ width = 100, height = 50 }, function(w)
    delete_renders += 1
    if should_delete:get() then
        w:delete()
        return nil
    end
    return ui.box({ width = 100, height = 50 })
end)

local parent = ui.window({ width = 200, height = 60 }, function()
    return ui.box({ width = 200, height = 60 })
end)

local popup_open = state.signal(true)
local popup_renders = 0
local pop = ui.popup(parent, { width = 120, height = 80 }, function(w)
    popup_renders += 1
    local open_now = popup_open:get()
    local progress = ui.spring("pop_p", if open_now then 1 else 0, { damping = 1.0, stiffness = 500.0 }, 1)
    if not open_now and progress < 0.05 then
        w:hide()
        return nil
    end
    return ui.box({ width = 120, height = 80 })
end)

return {
    trigger_delete = function()
        should_delete:set(true)
    end,
    bump_deleted_signal = function()
        should_delete:set(false)
        should_delete:set(true)
    end,
    close_popup = function()
        popup_open:set(false)
    end,
    reopen_popup = function()
        popup_open:set(true)
        pop:show(10, 10, 20, 20)
        pop:redraw()
    end,
    counts = function()
        return delete_renders, popup_renders, del_win._handle ~= nil
    end,
}
"#;

        let val = rt
            .load_and_run_buffer(source, "=render delete hide test")
            .expect("render delete/hide script");
        let tbl = val.as_table().expect("result table");
        let trigger_delete: mlua::Function = tbl.get("trigger_delete").expect("trigger_delete");
        let bump_deleted_signal: mlua::Function =
            tbl.get("bump_deleted_signal").expect("bump_deleted_signal");
        let close_popup: mlua::Function = tbl.get("close_popup").expect("close_popup");
        let reopen_popup: mlua::Function = tbl.get("reopen_popup").expect("reopen_popup");
        let counts: mlua::Function = tbl.get("counts").expect("counts");

        trigger_delete.call::<()>(()).expect("trigger delete");
        assert!(rt.windows.borrow().has_frame_callback(0));
        WindowManager::on_frame(&rt.windows, &rt.lua, 0, 0.016);

        assert!(!rt.windows.borrow().windows[0].active);
        let (del_renders_after, _, has_handle): (i32, i32, bool) =
            counts.call(()).expect("read counts");
        assert_eq!(del_renders_after, 2);
        assert!(!has_handle);

        bump_deleted_signal
            .call::<()>(())
            .expect("bump signal after delete");
        assert!(!rt.windows.borrow().has_frame_callback(0));

        close_popup.call::<()>(()).expect("close popup");
        let mut seconds = 0.016;
        for _ in 0..180 {
            if !rt.windows.borrow().has_frame_callback(2) {
                break;
            }
            seconds += 0.016;
            WindowManager::on_frame(&rt.windows, &rt.lua, 2, seconds);
        }

        {
            let mgr = rt.windows.borrow();
            assert!(mgr.windows[2].active);
            assert!(mgr.windows[2].hidden);
            assert!(!mgr.windows[2].dirty);
            assert!(!mgr.has_frame_callback(2));
        }

        reopen_popup.call::<()>(()).expect("reopen popup");
        {
            let mgr = rt.windows.borrow();
            assert!(!mgr.windows[2].hidden);
            assert!(mgr.windows[2].dirty);
        }
    }

    #[test]
    fn window_key_tab_intercept_and_input_region() {
        use crate::platform::{InputRect, Modifiers};
        use crate::ui::UiCommand;

        let mut rt = test_runtime();

        let source = r#"
local ui = require("@hati/ui")

local intercept = true
local tab_calls = 0
local win = ui.window({
    width = 300,
    height = 120,
    input_region = { { x = 10, y = 20, w = 100, h = 40 } },
}, function()
    return ui.row({ width = 300, height = 120 }, {
        ui.box({ key = "b1", width = 60, height = 30, focusable = true }),
        ui.box({ key = "b2", width = 60, height = 30, focusable = true }),
    })
end)

win:on("key", function(name)
    if name == "Tab" then
        tab_calls += 1
        return intercept
    end
    return false
end)

return {
    set_intercept = function(v) intercept = v end,
    set_region = function(r) win:input_region(r) end,
    state = function() return tab_calls, win._focused_key end,
}
"#;

        let val = rt
            .load_and_run_buffer(source, "=tab and input_region test")
            .expect("script");
        let tbl = val.as_table().expect("result table");
        let set_intercept: mlua::Function = tbl.get("set_intercept").expect("set_intercept");
        let set_region: mlua::Function = tbl.get("set_region").expect("set_region");
        let read_state: mlua::Function = tbl.get("state").expect("state");

        WindowManager::on_key(&rt.windows, &rt.lua, 0, "Tab", "\t", Modifiers::default());
        let (calls_1, focused_1): (i32, Option<String>) = read_state.call(()).expect("state 1");
        assert_eq!(calls_1, 1);
        assert_eq!(focused_1, None);

        set_intercept.call::<()>(false).expect("disable intercept");
        WindowManager::on_key(&rt.windows, &rt.lua, 0, "Tab", "\t", Modifiers::default());
        let (calls_2, focused_2): (i32, Option<String>) = read_state.call(()).expect("state 2");
        assert_eq!(calls_2, 2);
        assert_eq!(focused_2.as_deref(), Some("b1"));

        let initial_cmds = rt.windows.borrow_mut().drain_commands();
        assert!(initial_cmds.iter().any(|cmd| matches!(
            cmd,
            UiCommand::WindowCreated { options, .. }
                if options.input_region.as_deref() == Some(&[InputRect { x: 10, y: 20, w: 100, h: 40 }])
        )));

        // Identical rects should be deduplicated without queuing a command.
        let same_rect = rt.lua.create_table().expect("rect table");
        let r1 = rt.lua.create_table().expect("r1");
        r1.set("x", 10).unwrap();
        r1.set("y", 20).unwrap();
        r1.set("w", 100).unwrap();
        r1.set("h", 40).unwrap();
        same_rect.set(1, r1).unwrap();
        set_region.call::<()>(same_rect).expect("same region");
        assert!(rt.windows.borrow_mut().drain_commands().is_empty());

        // Clearing with nil resets to full surface (None).
        set_region
            .call::<()>(mlua::Value::Nil)
            .expect("clear region");
        let clear_cmds = rt.windows.borrow_mut().drain_commands();
        assert!(matches!(
            clear_cmds.as_slice(),
            [UiCommand::WindowInputRegion {
                index: 0,
                rects: None,
                ..
            }]
        ));
    }

    #[test]
    fn ipc_echo_and_chained_process_exec() {
        let mut rt = test_runtime();

        let sock_path = format!("/tmp/hati-test-echo-{}.sock", std::process::id());
        let source = format!(
            r#"
local ipc = require("@hati/ipc")
local process = require("@hati/process")

local exited, reply = false, ""
assert(process.exec({{ "/bin/true" }}, function(ok)
    assert(ok)
    assert(process.exec({{ "/bin/true" }}, function(done) exited = done end))
end))
local srv = assert(ipc.listen("{sock_path}", function(conn)
    conn:on_data(function(chunk) conn:write(chunk) end)
end))
local client = assert(ipc.connect("{sock_path}", {{
    data = function(chunk) reply ..= chunk end,
}}))
assert(client:write("ping"))
return function()
    client:close()
    srv:close()
    assert(exited and reply == "ping")
end
"#
        );
        let check = rt.load_and_run_buffer(&source, "=ipc echo").unwrap();
        run_reactor_for(&mut rt, Duration::from_millis(120));
        check.as_function().unwrap().call::<()>(()).unwrap();
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn hyprland_wm_backend_and_specific_api() {
        let runtime_dir = format!("/tmp/hati-hypr-test-{}", std::process::id());
        std::fs::create_dir(&runtime_dir).expect("create isolated runtime directory");
        let base_dir = format!("{runtime_dir}/hypr/test");
        std::fs::create_dir_all(&base_dir).expect("create hypr test dir");
        let s1_path = format!("{base_dir}/.socket.sock");
        let s2_path = format!("{base_dir}/.socket2.sock");

        let mut rt = test_runtime();

        let source = format!(
            r#"
local ipc = require("@hati/ipc")
local time = require("@hati/time")

-- Scope the fake compositor to this VM so parallel tests never connect to it.
local fs = require("@hati/fs")
local env = fs.env
fs.env = function(key)
    if key == "HYPRLAND_INSTANCE_SIGNATURE" then return "test" end
    if key == "XDG_RUNTIME_DIR" then return "{runtime_dir}" end
    if key == "SKOLL_SOCKET" then return nil end
    return env(key)
end

local commands = {{}}
local s2_clients = {{}}

local responses = {{
    ["j/monitors all"] = '[{{"id":0,"name":"DP-1","width":2560,"height":1440,"refreshRate":144.0,"x":0,"y":0,"activeWorkspace":{{"id":1,"name":"1"}},"specialWorkspace":{{"id":0,"name":""}},"reserved":[0,40,0,0],"scale":1.0,"transform":0,"focused":true,"disabled":false,"availableModes":["2560x1440@144.00Hz"]}}]',
    ["j/workspaces"] = '[{{"id":1,"name":"1","type":"regular","monitor":"DP-1","monitorID":0,"windows":1}},{{"id":-99,"name":"special:magic","type":"special","monitor":"DP-1","monitorID":0,"windows":1}}]',
    ["j/activeworkspace"] = '{{"id":1,"name":"1","type":"regular","monitor":"DP-1","monitorID":0,"windows":1}}',
    ["j/clients"] = '[{{"address":"0x55a1","at":[10,50],"size":[1200,800],"workspace":{{"id":1,"name":"1"}},"floating":false,"monitor":0,"class":"kitty","title":"shell","pid":4242,"pinned":false,"fullscreen":0,"tags":["dev"],"focusHistoryID":0}}]',
    ["j/activewindow"] = '{{"address":"0x55a1","workspace":{{"id":1,"name":"1"}},"floating":false,"class":"kitty","title":"shell","fullscreen":0,"tags":["dev"]}}',
    ["j/devices"] = '{{"keyboards":[{{"name":"at-translated-set-2-keyboard","layout":"us,ru","variant":",","active_layout_index":0,"active_keymap":"English (US)","main":true}}]}}',
    ["j/layers"] = '{{"DP-1":{{"levels":{{"2":[{{"address":"0x99","x":0,"y":0,"w":2560,"h":40,"alpha":1.0,"namespace":"hati-bar","pid":100}}]}}}}}}',
    ["j/cursorpos"] = '{{"x":640,"y":360}}',
    ["j/submap"] = '"default"',
}}

local function handle_single(cmd)
    commands[#commands + 1] = cmd
    return responses[cmd] or "ok"
end

local s1 = assert(ipc.listen("{s1_path}", function(conn)
    conn:on_data(function(chunk)
        if chunk:sub(1, 9) == "[[BATCH]]" then
            local body = chunk:sub(10)
            local out = {{}}
            for part in body:gmatch("[^;]+") do
                local trimmed = part:match("^%s*(.-)%s*$")
                out[#out + 1] = handle_single(trimmed)
            end
            conn:write(table.concat(out, "\n\n\n"))
        else
            conn:write(handle_single(chunk))
        end
        conn:close()
    end)
end))

local s2 = assert(ipc.listen("{s2_path}", function(conn)
    s2_clients[#s2_clients + 1] = conn
end))

local wm = require("@hati/wm")
local hypr = require("@hati/wm/hyprland")

assert(wm.backend() == "hyprland", "expected hyprland backend, got " .. wm.backend())
assert(hypr.available() == true)

local got_bell = nil
wm.on_bell(function(ev) got_bell = ev end)

local got_raw = nil
hypr.on_event("submap", function(_ev, data) got_raw = data end)

local _ = wm.workspaces:get()

local done = false
local fail_err = nil
local function run_checked(fn)
    local ok, err = pcall(fn)
    if not ok and not fail_err then
        fail_err = tostring(err)
    end
end

time.after(40, function()
    run_checked(function()
        local wss = wm.workspaces:get()
        assert(#wss == 1, "special workspaces should be filtered from wm.workspaces")
        assert(wss[1].id == 1 and wss[1].focused and wss[1].occupied and wss[1].output == "DP-1")

        local wins = wm.windows:get()
        assert(#wins == 1 and wins[1].id == "0x55a1" and wins[1].app_id == "kitty" and wins[1].tag == "dev" and wins[1].output == "DP-1")

        local aw = wm.active_window:get()
        assert(aw ~= nil and aw.id == "0x55a1" and aw.app_id == "kitty")

        local outs = wm.outputs:get()
        assert(#outs == 1 and outs[1].name == "DP-1" and outs[1].usable.height == 1400)

        local kb = wm.keyboard:get()
        assert(#kb.layouts == 2 and kb.layouts[1] == "us" and kb.layouts[2] == "ru" and kb.current == 0)

        local layers = wm.layers:get()
        assert(#layers == 1 and layers[1].namespace == "hati-bar" and layers[1].layer == "top")

        local cur = wm.cursor:get()
        assert(cur.x == 640 and cur.y == 360)

        assert(hypr.submap:get() == "")
        assert(#hypr.workspaces_raw:get() == 2)

        responses["j/monitors all"] = '[{{"id":0,"name":"DP-1","width":2560,"height":1440,"refreshRate":144.0,"x":0,"y":0,"activeWorkspace":{{"id":1,"name":"1"}},"specialWorkspace":{{"id":-99,"name":"special:magic"}},"reserved":[0,40,0,0],"scale":1.0,"transform":0,"focused":true,"disabled":false,"availableModes":["2560x1440@144.00Hz"]}}]'
        for _, c in ipairs(s2_clients) do
            c:write("submap>>resize\nactivespecial>>special:magic,DP-1\nbell>>55a1\n")
        end

        wm.focus_workspace(2)
        wm.focus_window("55a1")
        wm.move_window("0x55a1", 3)
        wm.next_layout()
        wm.configure_output("DP-1", {{ mode = "2560x1440@144", position = "0x0", scale = 1.25 }})
        hypr.toggle_special("magic")
        hypr.config("general.border_size", 2)

        time.after(40, function()
            run_checked(function()
                assert(hypr.submap:get() == "resize", "submap mismatch")
                assert(got_raw == "resize", "raw event mismatch")
                assert(hypr.special_workspaces:get()["DP-1"] == "special:magic", "special workspace mismatch")
                assert(got_bell ~= nil and got_bell.app_id == "kitty" and got_bell.workspace == 1, "bell mismatch")

                local seen = {{}}
                for _, cmd in ipairs(commands) do seen[cmd] = true end
                assert(seen["dispatch hl.dsp.focus({{ workspace = 2 }})"], "missing focus_workspace")
                assert(seen['dispatch hl.dsp.focus({{ window = "address:0x55a1" }})'], "missing focus_window")
                assert(seen['dispatch hl.dsp.window.move({{ workspace = 3, follow = false, window = "address:0x55a1" }})'], "missing move_window")
                assert(seen["switchxkblayout at-translated-set-2-keyboard next"], "missing next_layout")
                assert(seen['eval hl.monitor({{ output = "DP-1", mode = "2560x1440@144", position = "0x0", scale = 1.25 }})'], "missing configure_output")
                assert(seen['dispatch hl.dsp.workspace.toggle_special("magic")'], "missing toggle_special")
                assert(seen["eval hl.config({{ general = {{ border_size = 2 }} }})"], "missing config")

                assert(#s2_clients == 1, "expected a single shared event stream")
                responses["j/cursorpos"] = '{{"x":12,"y":34}}'
                s2_clients[1]:close()
                time.after(350, function()
                    run_checked(function()
                        assert(#s2_clients == 2, "event stream did not reconnect")
                        assert(wm.cursor:get().x == 12, "reconnect did not refresh snapshot")
                        s2_clients[2]:write("submap>>move\n")
                        time.after(40, function()
                            run_checked(function()
                                assert(got_raw == "move" and hypr.submap:get() == "move", "event lost after reconnect")
                                s1:close()
                                s2:close()
                                done = true
                            end)
                        end)
                    end)
                end)
            end)
        end)
    end)
end)

return function() return done, fail_err end
"#
        );

        let val = rt
            .load_and_run_buffer(&source, "=hyprland wm test")
            .expect("hyprland wm script");
        let getter = val.as_function().unwrap();

        run_reactor_for(&mut rt, Duration::from_millis(600));
        let (done, fail_err): (bool, Option<String>) = getter.call(()).expect("read done");

        let _ = std::fs::remove_dir_all(&runtime_dir);
        assert!(done, "hyprland wm assertions failed: {:?}", fail_err);
    }

    #[test]
    fn static_bar_has_zero_spurious_epoll_wakeups_and_svg_recycle_skips_non_svg_windows() {
        let mut rt = test_runtime();

        let source = r##"
local ui = require("@hati/ui")

ui.window({ width = 1920, height = 44 }, function()
    return ui.row({ width = 1920, height = 44 }, {
        ui.box({ width = 120, height = 24, background = "#222222" }),
    })
end)

ui.window({ width = 100, height = 100 }, function()
    return ui.icon('<svg viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="#fff"/></svg>', {
        width = 16,
        height = 16,
    })
end)
"##;

        rt.load_and_run_buffer(source, "=static bar idle test")
            .expect("static bar script");
        rt.pump();

        // Simulate initial paint completing on both windows.
        {
            let mut mgr = rt.windows.borrow_mut();
            assert!(!mgr.windows[0].uses_svg);
            assert!(mgr.windows[1].uses_svg);
            mgr.windows[0].dirty = false;
            mgr.windows[1].dirty = false;
            assert!(mgr.paint_deadline(0).is_none());
            assert!(mgr.paint_deadline(1).is_none());
        }

        // Main-thread window creation and painting must not leave a spurious wake in epoll.
        let mut events = Vec::new();
        rt.reactor
            .borrow_mut()
            .poll(Some(Duration::from_millis(5)), &mut events)
            .expect("reactor poll");
        assert!(
            events.is_empty(),
            "expected zero spurious epoll wakeups on static bar, got {events:?}"
        );

        // SVG atlas invalidation must only dirty windows that drew SVGs.
        {
            let mut mgr = rt.windows.borrow_mut();
            mgr.mark_svg_windows_dirty();
            assert!(!mgr.windows[0].dirty);
            assert!(mgr.windows[1].dirty);
        }
    }

    #[test]
    fn error_banner_mounts_updates_in_place_and_dismisses_on_escape() {
        use crate::error_surface;
        use crate::platform::Modifiers;

        let mut rt = test_runtime();
        error_surface::show_error_banner(&mut rt, "Reload failed", "syntax error 1")
            .expect("mount banner");

        {
            let mgr = rt.windows.borrow();
            assert!(mgr.windows[0].active);
            assert_eq!(mgr.count, 1);
        }

        // A second error updates the existing banner instead of spawning another window.
        error_surface::show_error_banner(&mut rt, "Reload failed", "syntax error 2")
            .expect("update banner");
        assert_eq!(rt.windows.borrow().count, 1);

        WindowManager::on_key(&rt.windows, &rt.lua, 0, "Escape", "", Modifiers::default());
        assert!(!rt.windows.borrow().windows[0].active);
    }

    #[test]
    fn draw_ctx_fillet_and_path_render_and_skip_degenerate_inputs() {
        let mut rt = test_runtime();
        let script = r##"
local ui = require("@hati/ui")

ui.window({
    kind = "layer",
    width = 160,
    height = 80,
}, function()
    return ui.canvas({
        width = 160,
        height = 80,
    }, function(ctx)
        ctx:fillet(0, 0, 16, 16, "#111319", { corner = "top_left" })
        ctx:fillet(16, 0, 16, 16, "#111319", { corner = "top_right" })
        ctx:fillet(32, 0, 16, 16, "#111319", { corner = "bottom_left" })
        ctx:fillet(48, 0, 16, 16, "#111319", { corner = "bottom_right" })
        ctx:fillet(64, 0, 24, 12, "#111319", { corner = "top_left" })
        ctx:fillet(0, 0, 0, 16, "#111319")

        ctx:path(0, 24, 32, 32, "M4 28 L16 4 L28 28 Z", "#f28b82")
        ctx:path(40, 24, 32, 32, "M4 16 Q16 4 28 16", "#a8c7fa", {
            stroke_width = 2.5,
            line_cap = "round",
            line_join = "round",
        })
        ctx:path(80, 24, 48, 24, "M0 0 H24 V12 Z", "#ffffff", {
            view_box = { 0, 0, 24, 12 },
            radius = 4,
        })
        ctx:path(0, 0, 20, 20, "", "#ffffff")
        ctx:path(0, 0, 0, 20, "M0 0 L10 10", "#ffffff")
    end)
end)
"##;

        rt.load_and_run_buffer(script, "=draw-ctx-primitives")
            .expect("run draw_ctx primitives script");

        let mgr = rt.windows.borrow();
        let win = &mgr.windows[0];
        assert!(win.active);
        assert!(win.uses_svg);
        let dl = win.draw_list.as_ref().expect("draw list");
        assert_eq!(dl.slice().len(), 8);
    }

    #[test]
    fn ui_shader_validation_and_gpu_primitives_bypass_svg_atlas() {
        let mut rt = test_runtime();
        let script = r##"
local ui = require("@hati/ui")

local bad, bad_err = ui.shader("fn ui_shader(in: UiShaderInput) -> vec4<f32> { return broken; }")
assert(bad == nil, "invalid WGSL must fail")
assert(type(bad_err) == "string" and #bad_err > 0, "invalid WGSL must return error message")

local custom, custom_err = ui.shader([[
fn ui_shader(in: UiShaderInput) -> vec4<f32> {
    return vec4<f32>(in.uv.x, in.uv.y, in.params.x, in.color.a);
}
]])
assert(custom ~= nil, custom_err or "custom shader must compile")

ui.window({
    kind = "layer",
    width = 160,
    height = 80,
}, function()
    return ui.canvas({
        width = 160,
        height = 80,
    }, function(ctx)
        ctx:fillet(0, 0, 24, 24, "#111319", { corner = "top_left" })
        ctx:wave(28, 0, 60, 24, "#a8c7fa", { amplitude = 3, wavelength = 16, phase = 0.5, thickness = 3 })
        ctx:arc(92, 0, 24, 24, "#f28b82", { start_angle = 0, sweep_angle = 3.14, thickness = 3, wave_amplitude = 1.5, wave_cycles = 6 })
        ctx:shader(120, 0, 32, 32, custom, { color = "#ffffff", params = { 0.5, 0, 0, 0 } })
    end)
end)

assert(custom:destroy() == true, "first destroy succeeds")
assert(custom:destroy() == false, "second destroy returns false")
"##;

        rt.load_and_run_buffer(script, "=ui-shader-primitives")
            .expect("run ui shader primitives script");

        let mgr = rt.windows.borrow();
        let win = &mgr.windows[0];
        assert!(win.active);
        assert!(!win.uses_svg);
        let dl = win.draw_list.as_ref().expect("draw list");
        assert_eq!(dl.slice().len(), 4);
    }
}
