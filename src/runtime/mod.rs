pub(crate) mod args;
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
        self.ipc.borrow_mut().handle_event(&self.lua, event);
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
pub(crate) fn test_runtime() -> Runtime {
    let reactor = Rc::new(RefCell::new(
        Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .unwrap(),
    ));
    let host = Host::new(reactor.borrow().waker());
    Runtime::new(reactor, &host, None, 120).unwrap()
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
}
