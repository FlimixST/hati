pub mod builtins;
pub mod reactor;
pub mod vm;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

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
    pub fs: Rc<RefCell<FsService>>,
    pub time: Rc<RefCell<TimeService>>,
    pub process: Rc<RefCell<ProcessService>>,
    pub ipc: Rc<RefCell<IpcService>>,
    pub net: Rc<RefCell<NetService>>,
    pub dbus: Rc<RefCell<DbusService>>,
    pub audio: Rc<RefCell<AudioService>>,
    pub scenes: Rc<RefCell<SceneManager>>,
    pub windows: Rc<RefCell<WindowManager>>,
    pub assets: Rc<RefCell<UiAssets>>,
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

        let fs = Rc::new(RefCell::new(FsService::new(Rc::clone(&reactor))));
        let time = Rc::new(RefCell::new(TimeService::new(Rc::clone(&reactor))));
        let process = Rc::new(RefCell::new(ProcessService::new(Rc::clone(&reactor))));
        let ipc = Rc::new(RefCell::new(IpcService::new(Rc::clone(&reactor))));
        let net = Rc::new(RefCell::new(NetService::new(waker.clone())));
        let dbus = Rc::new(RefCell::new(DbusService::new(waker.clone())));
        let audio = Rc::new(RefCell::new(AudioService::new(waker.clone())));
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
            let fs_c = Rc::clone(&fs);
            let time_c = Rc::clone(&time);
            let process_c = Rc::clone(&process);
            let ipc_c = Rc::clone(&ipc);
            let net_c = Rc::clone(&net);
            let dbus_c = Rc::clone(&dbus);
            let audio_c = Rc::clone(&audio);
            let scenes_c = Rc::clone(&scenes);
            loader_table.set(
                "load_native",
                lua.create_function(move |lua, name: Option<String>| -> LuaResult<Value> {
                    let Some(name) = name else {
                        return Ok(Value::Nil);
                    };
                    let tbl: Option<Table> = match name.as_str() {
                        "fs" => Some(FsService::create_module(Rc::clone(&fs_c), lua)?),
                        "json" => Some(json::create_module(lua)?),
                        "time" => Some(TimeService::create_module(Rc::clone(&time_c), lua)?),
                        "process" => {
                            Some(ProcessService::create_module(Rc::clone(&process_c), lua)?)
                        }
                        "ipc" => Some(IpcService::create_module(Rc::clone(&ipc_c), lua)?),
                        "net" => Some(NetService::create_module(Rc::clone(&net_c), lua)?),
                        "dbus" => Some(DbusService::create_module(Rc::clone(&dbus_c), lua)?),
                        "_audio" => Some(AudioService::create_module(Rc::clone(&audio_c), lua)?),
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
                    let source = match std::fs::read_to_string(&path) {
                        Ok(s) => s,
                        Err(err) => {
                            use std::io::ErrorKind;
                            let msg = match err.kind() {
                                ErrorKind::NotFound
                                | ErrorKind::PermissionDenied
                                | ErrorKind::NotADirectory
                                | ErrorKind::IsADirectory => "missing".to_string(),
                                _ => err.to_string(),
                            };
                            return vm::nil_err(lua, msg);
                        }
                    };
                    if source.len() > 1024 * 1024 {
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
        })
    }

    pub fn load_file(&mut self, path: &str) -> Result<(), RuntimeError> {
        let dir = Path::new(path)
            .parent()
            .and_then(|p| p.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(".");
        *self.entry_dir.borrow_mut() = dir.to_string();
        self.assets.borrow_mut().set_base_dir(dir);

        let source = std::fs::read_to_string(path)?;
        let chunk_name = format!("@{path}");
        let func = vm::load_chunk(&self.lua, &source, &chunk_name)?;
        let _: Value = func.call(())?;
        Ok(())
    }

    pub fn load_and_run_buffer(&mut self, source: &str, name: &str) -> Result<Value, RuntimeError> {
        let func = vm::load_chunk(&self.lua, source, name)?;
        let val: Value = func.call(())?;
        Ok(val)
    }

    pub fn dispatch_event(&mut self, event: ReactorEvent) {
        if self.time.borrow_mut().handle_event(&self.lua, event) {
            return;
        }
        if self.fs.borrow_mut().handle_event(&self.lua, event) {
            return;
        }
        if self.process.borrow_mut().handle_event(&self.lua, event) {
            return;
        }
        if self.ipc.borrow_mut().handle_event(&self.lua, event) {
            return;
        }
    }

    pub fn pump(&mut self) {
        self.net.borrow_mut().pump(&self.lua);
        self.dbus.borrow_mut().pump(&self.lua);
        self.audio.borrow_mut().pump(&self.lua);
        SceneManager::pump(&self.scenes, &self.lua);
    }

    pub fn module_paths(&self) -> Vec<String> {
        self.module_paths.borrow().clone()
    }

    pub fn shutdown(&mut self) {
        self.time.borrow_mut().shutdown();
        self.audio.borrow_mut().shutdown();
        self.dbus.borrow_mut().shutdown();
        self.process.borrow_mut().shutdown();
        self.ipc.borrow_mut().shutdown();
        self.net.borrow_mut().shutdown();
        self.fs.borrow_mut().shutdown();
        self.windows.borrow_mut().shutdown();
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use crate::platform::Position;

    fn run_reactor_for(reactor: &Rc<RefCell<Reactor>>, rt: &mut Runtime, duration: Duration) {
        let start = Instant::now();
        let mut events = Vec::new();
        while start.elapsed() < duration {
            rt.pump();
            let rem = duration.saturating_sub(start.elapsed());
            reactor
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
    fn core_services_json_fs_time_state_ui_and_m3e_work_end_to_end() {
        let reactor = Rc::new(RefCell::new(
            Reactor::new(ReactorOptions {
                handle_signals: false,
            })
            .expect("reactor"),
        ));
        let host = Host::new(reactor.borrow().waker());
        let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120).expect("runtime");

        let source = r##"
local json = require("@hati/json")
local fs = require("@hati/fs")
local time = require("@hati/time")
local state = require("@hati/state")
local ui = require("@hati/ui")
local m3e = require("@hati/m3e")

local encoded = json.encode({ a = 1, b = "hi", arr = { 10, 20, 30 } })
local decoded = json.decode(encoded)
assert(decoded.a == 1 and decoded.b == "hi" and decoded.arr[2] == 20)

assert(fs.exists("/dev/null"))
assert(fs.env("PATH") ~= nil)
assert(type(fs.cwd()) == "string" and #fs.cwd() > 0)
assert(time.now() > 0)

local ThemeCtx = ui.create_context({ accent = "#ff5588" })
local count = state.signal(0)
local win = ui.window({ width = 320, height = 100 }, function()
    return ui.provide(ThemeCtx, { accent = "#00ccaa" }, function()
        local t = ui.use(ThemeCtx)
        return ui.row({ width = "100%", height = "100%", padding = 8, gap = 8 }, {
            ui.box({
                key = "btn",
                width = 80,
                height = 36,
                radius = 8,
                bg = t.accent,
                on_click = function() count:set(count:get() + 1) end,
                on_right_click = function() count:set(count:get() + 10) end,
            }, ui.text(tostring(count:get()))),
            m3e.chip({ label = "M3E", selected = true }),
            m3e.progress({ value = 0.6, wavy = true, width = 80 }),
            m3e.circular_progress({ value = 0.75, size = 32 }),
        })
    end)
end)
assert(win._tree._box.w == 320)

local t1 = m3e.setup("#7aa2f7")
local t2 = m3e.theme("#7aa2f7")
assert(t1 == t2)
local win2 = ui.window({ width = 320, height = 160 }, function()
    return m3e.card({
        m3e.text("Hello", "title_medium"),
        m3e.button("Click", function() end),
        m3e.button("XL", { size = "xl", shape = "square", selected = true }),
        m3e.chip("Wi-Fi", true, function() end),
        m3e.switch(true, function() end),
        m3e.checkbox(false, function() end),
        m3e.slider(0.4, function() end),
        m3e.progress(0.5),
        m3e.circular_progress(0.75),
        m3e.badge(9),
        m3e.loading_indicator({ contained = true }),
    })
end)
assert(win2._tree._box.w == 320)
return win
"##;

        rt.load_and_run_buffer(source, "=hati smoke")
            .expect("smoke script");

        WindowManager::on_press(&rt.windows, &rt.lua, 0, 0x110, Position { x: 20.0, y: 20.0 });
        WindowManager::on_release(&rt.windows, &rt.lua, 0, 0x110, Position { x: 20.0, y: 20.0 });
        WindowManager::on_resize(&rt.windows, &rt.lua, 0, 640, 48);
        WindowManager::on_scale(&rt.windows, &rt.lua, 0, 180);

        let wm = rt.windows.borrow();
        let dl = wm.windows[0].draw_list.as_ref().expect("draw list");
        assert!(!dl.slice().is_empty());
    }

    #[test]
    fn ipc_unix_server_and_client_exchange_messages() {
        let reactor = Rc::new(RefCell::new(
            Reactor::new(ReactorOptions {
                handle_signals: false,
            })
            .expect("reactor"),
        ));
        let host = Host::new(reactor.borrow().waker());
        let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120).expect("runtime");

        let sock_path = format!("/tmp/hati-rs-test-ipc-{}.sock", std::process::id());
        let source = format!(
            r#"
local ipc = require("@hati/ipc")
local time = require("@hati/time")
local sock_path = "{sock_path}"
local got_reply = false
local srv = assert(ipc.listen(sock_path, function(conn)
    conn:on_data(function(chunk)
        conn:write("echo:" .. chunk)
    end)
end))
local client = assert(ipc.connect(sock_path, {{
    data = function(chunk)
        if chunk == "echo:ping" then
            got_reply = true
        end
    end,
}}))
assert(client:write("ping"))
time.after(60, function()
    assert(got_reply, "did not receive ipc echo")
    client:close()
    srv:close()
end)
return function() return got_reply end
"#
        );

        let val = rt
            .load_and_run_buffer(&source, "=ipc test")
            .expect("ipc script");
        let getter: Function = match val {
            Value::Function(f) => f,
            _ => panic!("expected getter function"),
        };

        run_reactor_for(&reactor, &mut rt, Duration::from_millis(120));
        let got_reply: bool = getter.call(()).expect("call getter");
        assert!(got_reply);
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn desktop_battery_modules_load_and_expose_reactive_apis() {
        let reactor = Rc::new(RefCell::new(
            Reactor::new(ReactorOptions {
                handle_signals: false,
            })
            .expect("reactor"),
        ));
        let host = Host::new(reactor.borrow().waker());
        let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120).expect("runtime");

        let source = r#"
local wm = require("@hati/wm")
local notifications = require("@hati/notifications")
local brightness = require("@hati/brightness")
local apps = require("@hati/apps")
local sysinfo = require("@hati/sysinfo")

assert(type(wm.backend()) == "string")
assert(type(wm.workspaces:peek()) == "table")
assert(type(wm.windows:peek()) == "table")
assert(type(wm.outputs:peek()) == "table")
assert(type(wm.keyboard:peek()) == "table")
assert(type(wm.cursor:peek()) == "table")
assert(type(wm.layers:peek()) == "table")
local unsub_bell = wm.on_bell(function() end)
unsub_bell()

notifications.set_dnd(true)
assert(notifications.dnd:peek() == true)
notifications.set_dnd(false)
assert(type(notifications.history:peek()) == "table")

assert(type(brightness.available()) == "boolean")
assert(type(brightness.percent:peek()) == "number")

local list = apps.list()
assert(type(list) == "table")
assert(type(apps.search("term", 5)) == "table")

local ram = sysinfo.ram:get()
assert(type(ram) == "table" and ram.total_mb > 0)
assert(sysinfo.uptime:get() > 0)

local network = require("@hati/network")
local bluetooth = require("@hati/bluetooth")
local power = require("@hati/power")
local tray = require("@hati/tray")

assert(type(network.state:peek()) == "table")
assert(type(network.networks:peek()) == "table")
assert(type(bluetooth.devices:peek()) == "table")
assert(type(power.profile:peek()) == "string")
assert(type(tray.items:peek()) == "table")
"#;

        rt.load_and_run_buffer(source, "=batteries test")
            .expect("batteries script");
    }

    #[test]
    fn state_batch_dedup_keyless_clicks_and_local_pruning() {
        let reactor = Rc::new(RefCell::new(
            Reactor::new(ReactorOptions {
                handle_signals: false,
            })
            .expect("reactor"),
        ));
        let host = Host::new(reactor.borrow().waker());
        let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120).expect("runtime");

        let source = r#"
local state = require("@hati/state")
local ui = require("@hati/ui")
local audio = require("@hati/audio")
local battery = require("@hati/battery")
local mpris = require("@hati/mpris")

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

local lazy_inits = 0
local inner = state.signal(10)
local lazy = state.lazy(inner, function() lazy_inits += 1 end)
assert(lazy:get() == 10 and lazy_inits == 1)

assert(type(audio.snapshot:peek()) == "table")
local _ = battery.info:peek()
local _ = mpris.player:peek()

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
        let getter: Function = match val {
            Value::Function(f) => f,
            _ => panic!("expected getter function"),
        };

        WindowManager::on_press(&rt.windows, &rt.lua, 0, 0x110, Position { x: 50.0, y: 40.0 });
        WindowManager::on_release(&rt.windows, &rt.lua, 0, 0x110, Position { x: 50.0, y: 40.0 });

        let clicks: i32 = getter.call(()).expect("read clicks");
        assert_eq!(clicks, 1);
    }

    #[test]
    fn ipc_process_and_fs_watch_cleanup_without_leaks() {
        let reactor = Rc::new(RefCell::new(
            Reactor::new(ReactorOptions {
                handle_signals: false,
            })
            .expect("reactor"),
        ));
        let host = Host::new(reactor.borrow().waker());
        let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120).expect("runtime");

        let sock_path = format!("/tmp/hati-rs-test-cleanup-{}.sock", std::process::id());
        let source = format!(
            r#"
local fs = require("@hati/fs")
local ipc = require("@hati/ipc")
local process = require("@hati/process")
local time = require("@hati/time")

local stop_watch = assert(fs.watch("/tmp", function() end))
stop_watch()
stop_watch()

local done_exec = false
assert(process.exec({{ "/bin/true" }}, function(ok)
    assert(ok == true)
    done_exec = true
end))

local sock = "{sock_path}"
local srv = assert(ipc.listen(sock, function(conn)
    conn:on_data(function() conn:close() end)
end))
local client = assert(ipc.connect(sock, {{}}))
assert(client:write("bye"))
time.after(60, function()
    assert(done_exec, "process.exec did not finish")
    client:close()
    client:close()
    srv:close()
    srv:close()
end)
return function() return done_exec end
"#
        );

        let val = rt
            .load_and_run_buffer(&source, "=cleanup test")
            .expect("cleanup script");
        let getter: Function = match val {
            Value::Function(f) => f,
            _ => panic!("expected getter function"),
        };

        run_reactor_for(&reactor, &mut rt, Duration::from_millis(120));
        let done_exec: bool = getter.call(()).expect("read done_exec");
        assert!(done_exec);
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn hyprland_wm_backend_and_specific_api() {
        let sig = format!("hati-test-{}", std::process::id());
        let base_dir = match std::env::var("XDG_RUNTIME_DIR") {
            Ok(xdg) if !xdg.is_empty() => format!("{xdg}/hypr/{sig}"),
            _ => format!("/tmp/hypr/{sig}"),
        };
        std::fs::create_dir_all(&base_dir).expect("create hypr test dir");
        let s1_path = format!("{base_dir}/.socket.sock");
        let s2_path = format!("{base_dir}/.socket2.sock");

        let prev_sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        let prev_skoll = std::env::var("SKOLL_SOCKET").ok();
        // SAFETY: isolated test env vars restored before returning.
        unsafe {
            std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", &sig);
            std::env::remove_var("SKOLL_SOCKET");
        }

        let reactor = Rc::new(RefCell::new(
            Reactor::new(ReactorOptions {
                handle_signals: false,
            })
            .expect("reactor"),
        ));
        let host = Host::new(reactor.borrow().waker());
        let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120).expect("runtime");

        let source = format!(
            r#"
local ipc = require("@hati/ipc")
local time = require("@hati/time")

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
hypr.on_event("submap", function(data) got_raw = data end)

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

                s1:close()
                s2:close()
                done = true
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
        let getter: Function = match val {
            Value::Function(f) => f,
            _ => panic!("expected getter function"),
        };

        run_reactor_for(&reactor, &mut rt, Duration::from_millis(200));
        let (done, fail_err): (bool, Option<String>) = getter.call(()).expect("read done");

        // SAFETY: restore original env vars after test.
        unsafe {
            match prev_sig {
                Some(v) => std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", v),
                None => std::env::remove_var("HYPRLAND_INSTANCE_SIGNATURE"),
            }
            if let Some(v) = prev_skoll {
                std::env::set_var("SKOLL_SOCKET", v);
            }
        }
        let _ = std::fs::remove_dir_all(&base_dir);
        assert!(done, "hyprland wm assertions failed: {:?}", fail_err);
    }
}
