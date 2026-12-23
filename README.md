# hati

A Wayland desktop shell runtime written in Zig and scripted in Luau.

> **Very early stage.** `hati` is experimental and under active development. Every Luau API, module signature, window option, and internal contract can change or break without notice.

## Why I built this

If you spend enough time ricing Linux desktops, the same pattern shows up eventually. You start with a bar, add a launcher, then popups, media controls, an overview, and before long you are maintaining either a heavy Qt/QML shell that eats RAM and crashes on you, or a fragile pile of Python scripts, `jq` pipes, and CLI wrappers held together with duct tape.

That was my breaking point with Quickshell: frequent crashes on my machine, a massive Qt dependency tree, and resource usage that felt absurd for drawing a bar and a few panels. I hit the same wall with Hyprland (crashes, high RAM/VRAM overhead, and a mountain of features I never touched while still having to hack around missing pieces with external scripts), which is why I ended up writing my own Wayland compositor ([`skoll`](https://github.com/FlimixST/skoll)) too.

`hati` is my attempt to fix both sides of that problem:

- Give myself complete, low-overhead control over my own desktop.
- Give the ricing community a fast, self-contained foundation where you can write an entire desktop shell in one clean, typed scripting language instead of gluing together Python scripts and shelling out to `wpctl`, `playerctl`, `nmcli`, or `bluetoothctl`.

### Why Luau and Zig

For the scripting layer, I wanted something small, fast, and genuinely nice to write UI in. Plain Lua is showing its age, and I did not want to drag a JS runtime or QML into a desktop shell. Roblox's team did great work with Luau: you get a fast, sandboxed VM, a real gradual/strict type system, and clean syntax out of the box. Combined with `inotify` hot reload, editing a panel feels immediate: save the file and the shell reloads; leave a syntax or runtime error in it and the reload is rejected without killing your desktop.

For the native side, Zig fits the job well. Talking directly to Wayland, PipeWire, `sd-bus`, Yoga, and WebGPU stays compact, `comptime` removes a lot of binding boilerplate, and everything runs on a single `epoll` event loop that sleeps when nothing is animating.

### Where this is going

The feature I am most excited to build next is native 3D on the desktop. `hati` already renders its 2D UI on top of [`z3d`](https://github.com/FlimixST/z3d) (WebGPU) rather than a traditional widget toolkit. Because the 2D UI and the GPU compositor share the same pipeline, the next step is exposing a 3D scene API so you can put 3D models, characters, and animated scenes straight onto your desktop or behind your panels without bolting on a separate wallpaper engine.

## What works today

Even at this early stage, `hati` is already driving my daily desktop shell:
- Top bar with interactive popups (audio mixer, clock, system resources, weather, tray menus)
- Dock and taskbar with context menus
- Workspace overview grid with live zero-copy DMA-BUF window previews and app search/launcher
- Media controls (MPRIS + cover art), OSD, on-screen keyboard, right sidebar
- Wallpaper selector, background layer, screen corners, and dynamic color palettes
- Safe hot reload on `.luau` file changes

What is still missing or rough:
- **3D scenes and characters** on top of `z3d` (the renderer is in place, the Luau scene API is not exposed yet)
- **More compositor backends** under `@hati/wm` (right now `skoll` and generic `wayland` backends are included; the shared `@hati/wm` interface is kept generic so Hyprland, Niri, and Sway backends can be added incrementally)
- **API stability and complete Luau types** (expect breaking changes as the SDK settles)

## Requirements

- **Zig 0.17.1**
- Linux with a Wayland compositor supporting `wlr-layer-shell-unstable-v1` (plus `ext-image-copy-capture-v1` and `ext-foreign-toplevel-list-v1` for live window previews)
- System libraries (`pkg-config`):
  - `wayland-client`, `xkbcommon`, `gbm`, `libdrm`, `fontconfig`
  - `libpipewire-0.3` (`/usr/include/pipewire-0.3`, `/usr/include/spa-0.2`)
  - `libsystemd` (`sd-bus`)
  - `freetype2`, `harfbuzz`, `libwebp`

## Building and running

```sh
zig build
```

Run a shell script:

```sh
./zig-out/bin/hati path/to/init.luau
./zig-out/bin/hati --no-reload path/to/init.luau
./zig-out/bin/hati check path/to/init.luau
```

With no script argument, `hati` loads `$XDG_CONFIG_HOME/hati/init.luau` or `~/.config/hati/init.luau`.

## Quick start

```luau
--!strict

local ui = require("@hati/ui")
local state = require("@hati/state")
local audio = require("@hati/audio")
local time = require("@hati/time")

local clock_text = state.signal(os.date("%H:%M"))
time.every(1000, function()
    clock_text:set(os.date("%H:%M"))
end)

return ui.window({
    layer = "top",
    anchor = { "top", "left", "right" },
    height = 40,
    exclusive_zone = 40,
    margin = { top = 8, left = 12, right = 12 },
    namespace = "hati-bar",
}, function()
    local a = audio.snapshot:get()
    local vol = if not a.available then "No Audio"
        elseif a.muted then "Muted"
        else ("Vol " .. tostring(a.volume) .. "%")

    return ui.row({
        width = "100%",
        height = "100%",
        padding_x = 14,
        align = "center",
        justify = "space_between",
        radius = 20,
        bg = "#14161fe0",
    }, {
        ui.text(clock_text:get(), { size = 14, color = "#e6eaf8" }),
        ui.box({
            padding_x = 10,
            height = 26,
            radius = 13,
            align = "center",
            justify = "center",
            bg = "#222638",
            on_click = function() audio.toggle_mute() end,
            on_scroll = function(dy) audio.adjust_volume(if dy > 0 then 5 else -5, 150) end,
        }, ui.text(vol, { size = 13, color = "#e6eaf8" })),
    })
end)
```

## Built-in modules

Everything runs on one `epoll` event loop and talks to Linux APIs directly (PipeWire, `sd-bus`, Wayland, `inotify`, `pidfd`, `/proc`, `/sys`).

Native services:
- `@hati/fs` - files, directories, `stat`/`statvfs`, env, cwd, `inotify` watches
- `@hati/json` - JSON encode/decode
- `@hati/time` - monotonic clock and timers
- `@hati/process` - async `spawn`/`exec` via `pidfd` (argv array, no shell)
- `@hati/ipc` - Unix domain socket client/server
- `@hati/net` - non-blocking HTTP/HTTPS client
- `@hati/dbus` - session/system D-Bus calls, signals, name ownership, object export

Luau SDK batteries:
- `@hati/state` - reactive `signal`, `computed`, `effect`, `batch`, `lazy`
- `@hati/ui` - windows, popups, Yoga layout, springs, text input, window previews
- `@hati/m3e` - optional pure-Luau Material 3 Expressive theme, shapes, and widgets
- `@hati/audio` - PipeWire volume, mute, devices, and per-app mixer
- `@hati/mpris` - media players, controls, and cover art cache
- `@hati/battery`, `@hati/brightness`, `@hati/sysinfo` - `/sys` and `/proc` readers
- `@hati/bluetooth`, `@hati/network`, `@hati/power` - BlueZ, NetworkManager, PowerProfiles/logind
- `@hati/notifications`, `@hati/tray` - `org.freedesktop.Notifications` and SNI/`dbusmenu` tray
- `@hati/apps` - `.desktop` index, search, and launch
- `@hati/hotkeys` - global hotkeys via `xx-hotkey-v1` and `hyprland-global-shortcuts-v1`
- `@hati/wm` - shared WM interface and window previews (`skoll` and generic `wayland` backends)

Luau type definitions live in `types/` (aliased as `@hati` in `.luaurc`).

## Testing

```sh
zig build fmt
zig build test --summary all
```

## License

MIT. See [LICENSE](LICENSE).
