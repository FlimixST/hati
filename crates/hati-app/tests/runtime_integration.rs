use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hati_app::app::check_script;
use hati_app::runtime::Runtime;
use hati_app::runtime::ui_bridge::parse_ui_tree;
use hati_core::ReactorEvent;
use mlua::Table;

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before epoch")
        .as_nanos();
    let dir = env::temp_dir().join(format!("hati-int-{label}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn state_reactivity_computed_and_batch() {
    let rt = Runtime::new_headless(".").expect("headless runtime");
    let script = r#"
        local state = require("@hati/state")
        local a = state.signal(2)
        local b = state.signal(3)
        local sum = state.computed(function()
            return a:get() + b:get()
        end)

        local calls = 0
        sum:subscribe(function(_)
            calls += 1
        end)

        state.batch(function()
            a:set(10)
            b:set(20)
        end)

        return sum:get() == 30 and calls == 1
    "#;
    let ok: bool = rt.lua.load(script).eval().expect("state script");
    assert!(ok);
}

#[test]
fn json_encode_and_decode_roundtrip() {
    let rt = Runtime::new_headless(".").expect("headless runtime");
    let script = r#"
        local json = require("@hati/json")
        local encoded = json.encode({ name = "hati", version = 3, items = { 1, 2, 3 } })
        local decoded = json.decode(encoded)
        return decoded.name == "hati" and decoded.version == 3 and decoded.items[2] == 2
    "#;
    let ok: bool = rt.lua.load(script).eval().expect("json script");
    assert!(ok);
}

#[test]
fn time_after_fires_via_reactor_and_cancel_prevents_firing() {
    let rt = Runtime::new_headless(".").expect("headless runtime");
    let script = r#"
        local time = require("@hati/time")
        _G.fired = 0
        _G.cancelled_fired = false
        local t0 = time.now()
        assert(type(t0) == "number" and t0 >= 0)

        time.after(10, function()
            _G.fired += 1
        end)
        local cancel_id = time.after(5, function()
            _G.cancelled_fired = true
        end)
        assert(time.cancel(cancel_id) == true)
    "#;
    rt.load_and_run_buffer(script, "=time-test")
        .expect("run time script");

    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        {
            let mut h = rt.host.borrow_mut();
            h.reactor
                .poll(Some(Duration::from_millis(50)), &mut events)
                .expect("poll");
        }
        let tokens: Vec<_> = events
            .iter()
            .filter_map(|e| match *e {
                ReactorEvent::Timer { token } => Some(token),
                _ => None,
            })
            .collect();
        if !tokens.is_empty() {
            rt.drain_timers(&tokens);
            break;
        }
    }

    let fired: i32 = rt.lua.globals().get("fired").expect("fired");
    let cancelled_fired: bool = rt
        .lua
        .globals()
        .get("cancelled_fired")
        .expect("cancelled_fired");
    assert_eq!(fired, 1);
    assert!(!cancelled_fired);
}

#[test]
fn fs_read_write_stat_list_and_remove() {
    let dir = unique_temp_dir("fs");
    let file_path = dir.join("hello.txt");
    let rt = Runtime::new_headless(&dir).expect("headless runtime");
    rt.lua
        .globals()
        .set("TEST_DIR", dir.to_string_lossy().as_ref())
        .expect("set TEST_DIR");
    rt.lua
        .globals()
        .set("TEST_FILE", file_path.to_string_lossy().as_ref())
        .expect("set TEST_FILE");

    let script = r#"
        local fs = require("@hati/fs")
        local ok, err = fs.write(TEST_FILE, "hello")
        assert(ok and err == nil)
        local ok2 = fs.append(TEST_FILE, " hati")
        assert(ok2)
        assert(fs.exists(TEST_FILE))

        local content = fs.read(TEST_FILE)
        assert(content == "hello hati")

        local st = fs.stat(TEST_FILE)
        assert(st ~= nil and st.kind == "file" and st.size == 10)

        local entries = fs.list(TEST_DIR)
        assert(entries ~= nil and #entries == 1 and entries[1] == "hello.txt")

        local rm_ok = fs.remove(TEST_FILE)
        assert(rm_ok and not fs.exists(TEST_FILE))
        return true
    "#;
    let ok: bool = rt.lua.load(script).eval().expect("fs script");
    assert!(ok);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ui_tree_parses_and_computes_taffy_layout() {
    let rt = Runtime::new_headless(".").expect("headless runtime");
    let script = r##"
        local ui = require("@hati/ui")
        return ui.row({
            width = 400,
            height = 40,
            padding_x = 12,
            justify = "space_between",
            align = "center",
            background = "#14161e",
        }, {
            ui.box({
                key = "left_btn",
                width = 80,
                height = 24,
                radius = 6,
                on_click = function() end,
            }),
            ui.text("hello", {
                font_size = 14,
                color = "#ffffff",
            }),
        })
    "##;
    let root_table: Table = rt.lua.load(script).eval().expect("ui tree table");
    let mut parsed = parse_ui_tree(&rt.lua, &root_table).expect("parse_ui_tree");
    assert_eq!(parsed.tree.len(), 3);
    assert_eq!(parsed.callbacks.len(), 1);

    {
        let mut h = rt.host.borrow_mut();
        let h_ref = &mut *h;
        h_ref
            .layout
            .compute(&mut parsed.tree, 400.0, 40.0, &mut h_ref.assets)
            .expect("layout compute");
    }

    let root_id = parsed.tree.root.expect("root");
    let root_box = parsed.tree.layout(root_id).expect("root layout");
    assert!((root_box.width - 400.0).abs() < 1e-2);
    assert!((root_box.height - 40.0).abs() < 1e-2);

    let left_id = parsed.tree.node(root_id).expect("root node").children[0];
    let left_box = parsed.tree.layout(left_id).expect("left layout");
    assert!((left_box.x - 12.0).abs() < 1e-2);
    assert!((left_box.y - 8.0).abs() < 1e-2);
    assert!((left_box.width - 80.0).abs() < 1e-2);
    assert!((left_box.height - 24.0).abs() < 1e-2);
}

#[test]
fn parse_ui_tree_sanitizes_invalid_utf8_strings() {
    let rt = Runtime::new_headless(".").expect("headless runtime");
    let script = r##"
        local ui = require("@hati/ui")
        local bad = "clip-" .. string.char(0xD0) .. "-tail"
        return ui.box({}, {
            ui.text(bad),
            ui.input({ key = bad, value = bad, placeholder = bad }),
        })
    "##;
    let root_table: Table = rt.lua.load(script).eval().expect("ui tree table");
    let parsed = parse_ui_tree(&rt.lua, &root_table).expect("parse_ui_tree");
    let root_id = parsed.tree.root.expect("root");
    let children = &parsed.tree.node(root_id).expect("root node").children;
    match &parsed.tree.node(children[0]).expect("text node").kind {
        hati_ui::NodeKind::Text(props) => assert_eq!(props.text, "clip-\u{FFFD}-tail"),
        other => panic!("expected text node, got {other:?}"),
    }
    match &parsed.tree.node(children[1]).expect("input node").kind {
        hati_ui::NodeKind::Input(props) => {
            assert_eq!(props.value, "clip-\u{FFFD}-tail");
            assert_eq!(props.placeholder, "clip-\u{FFFD}-tail");
        }
        other => panic!("expected input node, got {other:?}"),
    }
}

#[test]
fn compile_file_and_check_script_validate_syntax() {
    let dir = unique_temp_dir("check");
    let valid = dir.join("ok.luau");
    let invalid = dir.join("bad.luau");

    fs::write(&valid, "--!strict\nlocal x: number = 42\nreturn x\n").expect("write valid");
    fs::write(&invalid, "local x = function(\n").expect("write invalid");

    let rt = Runtime::new_headless(&dir).expect("headless runtime");
    assert!(rt.compile_file(&valid).is_ok());
    assert!(rt.compile_file(&invalid).is_err());

    assert!(check_script(&valid.to_string_lossy()).is_ok());
    assert!(check_script(&invalid.to_string_lossy()).is_err());

    let examples_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    assert!(check_script(&examples_dir.join("bar.luau").to_string_lossy()).is_ok());
    assert!(check_script(&examples_dir.join("scene_demo.luau").to_string_lossy()).is_ok());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn embedded_m3e_and_system_modules_load_and_render() {
    let rt = Runtime::new_headless(".").expect("headless runtime");
    let script = r##"
        local m3e = require("@hati/m3e")
        local apps = require("@hati/modules/apps")
        local audio = require("@hati/modules/audio")
        local battery = require("@hati/modules/battery")
        local bluetooth = require("@hati/modules/bluetooth")
        local brightness = require("@hati/modules/brightness")
        local hotkeys = require("@hati/modules/hotkeys")
        local mpris = require("@hati/modules/mpris")
        local network = require("@hati/modules/network")
        local notifications = require("@hati/modules/notifications")
        local power = require("@hati/modules/power")
        local sysinfo = require("@hati/modules/sysinfo")
        local tray = require("@hati/modules/tray")
        local wm = require("@hati/modules/wm")

        assert(type(apps.start) == "function")
        assert(type(audio.start) == "function")
        assert(type(battery.start) == "function")
        assert(type(bluetooth.start) == "function")
        assert(type(brightness.start) == "function")
        assert(type(hotkeys.start) == "function")
        assert(type(mpris.start) == "function")
        assert(type(network.start) == "function")
        assert(type(notifications.start) == "function")
        assert(type(power.start) == "function")
        assert(type(sysinfo.start) == "function")
        assert(type(tray.start) == "function")
        assert(type(wm.start) == "function")

        local theme = m3e.theme({ seed = "#6750a4", mode = "dark" })
        return m3e.with_theme(theme, function()
            return m3e.row({ width = 320, height = 48, gap = 8, align = "center" }, {
                m3e.button({ key = "b1", label = "Click", variant = "filled" }),
                m3e.text({ text = "Ready", variant = "title_small" }),
            })
        end)
    "##;
    let root_table: Table = rt.lua.load(script).eval().expect("m3e + modules script");
    let mut parsed = parse_ui_tree(&rt.lua, &root_table).expect("parse m3e tree");
    assert!(parsed.tree.len() >= 3);

    {
        let mut h = rt.host.borrow_mut();
        let h_ref = &mut *h;
        h_ref
            .layout
            .compute(&mut parsed.tree, 320.0, 48.0, &mut h_ref.assets)
            .expect("m3e layout compute");
    }

    let root_id = parsed.tree.root.expect("root");
    let root_box = parsed.tree.layout(root_id).expect("root layout");
    assert!((root_box.width - 320.0).abs() < 1e-2);
    assert!((root_box.height - 48.0).abs() < 1e-2);
}
