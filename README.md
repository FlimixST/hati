# hati

A Wayland desktop shell runtime written in Rust and scripted in Luau.

> **Very early stage.** `hati` is experimental and under active development. Every Luau API, module signature, window option, and internal contract can change or break without notice.

## Why I built this

If you spend enough time ricing Linux desktops, the same pattern shows up eventually. You start with a bar, add a launcher, then popups, media controls, an overview, and before long you are maintaining either a heavy Qt/QML shell that eats RAM and crashes on you, or a fragile pile of Python scripts, `jq` pipes, and CLI wrappers held together with duct tape.

That was my breaking point with Quickshell: frequent crashes on my machine, a massive Qt dependency tree, and resource usage that felt absurd for drawing a bar and a few panels. I hit the same wall with Hyprland (crashes, high RAM/VRAM overhead, and a mountain of features I never touched while still having to hack around missing pieces with external scripts), which is why I ended up writing my own Wayland compositor ([`skoll`](https://github.com/FlimixST/skoll)) too.

`hati` is my attempt to fix both sides of that problem:

- Give myself complete, low-overhead control over my own desktop.
- Give the ricing community a fast, self-contained foundation where you can write an entire desktop shell in one clean, typed scripting language instead of gluing together Python scripts and shelling out to `wpctl`, `playerctl`, `nmcli`, or `bluetoothctl`.

### Why Luau and Rust (and why I moved from Zig)

For the scripting layer, I wanted something small, fast, and genuinely nice to write UI in. Plain Lua is showing its age, and I did not want to drag a JS runtime or QML into a desktop shell. Roblox's team did great work with Luau: you get a fast, sandboxed VM, a real gradual/strict type system, and clean syntax out of the box. Combined with `inotify` hot reload, editing a panel feels immediate: save the file and the shell reloads; leave a syntax or runtime error in it and the reload is rejected without killing your desktop.

The first version of `hati` (preserved in the `legacy-zig` branch) was written in Zig alongside `z3d`. As the shell grew, maintaining custom C/C++ build scripts and FFI shims for Dawn, Yoga, Luau, `sd-bus`, PipeWire, FreeType, HarfBuzz, LunaSVG, and Bullet started eating more time than building the shell itself.

Rewriting both the engine ([`mani`](https://github.com/FlimixST/mani)) and `hati` in Rust kept the exact same Luau SDK and single-threaded `epoll` UI core while fixing the underlying bottlenecks:

- Pure-Rust crates (`wgpu`, `taffy`, `mlua`, `zbus`, `pipewire-rs`, `wayland-client`, `cosmic-text`, `resvg`) replace the manual C/C++ shims.
- D-Bus, PipeWire, HTTP, and image decoding run on background worker threads and wake the main `epoll` loop via `eventfd`, so I/O never stalls animations.
- The GPU device, renderer, and font/SVG/texture caches live in a persistent `Host` that survives Luau hot reloads without recreating swapchains.
- A single multiplexed `timerfd` + min-heap replaces per-timer kernel fds, and `TaffyTree` + shaped text caches cut per-frame CPU work.

### Where this is going

The feature I am most excited about is native 3D on the desktop. `hati` renders its 2D UI on top of [`mani`](https://github.com/FlimixST/mani) (`wgpu`) rather than a traditional widget toolkit, so 2D UI and 3D scenes share the same GPU pipeline. An initial `@hati/scene` API is now in place for 3D wallpapers, interactive physics scenes, widgets (`ui.viewport`), and audio-reactive visuals (see `examples/`), though it is still experimental and work in progress.

## What works today

Even at this early stage, `hati` is already driving my daily desktop shell:
- Top bar with interactive popups (audio mixer, clock, system resources, weather, tray menus)
- Dock and taskbar with context menus
- Workspace overview grid with live zero-copy Vulkan DMA-BUF window previews and app search/launcher
- Media controls (MPRIS + cover art), OSD, on-screen keyboard, right sidebar
- Wallpaper selector, background layer, screen corners, and dynamic color palettes
- Experimental 3D scenes (`@hati/scene`: sync/async glTF/GLB & PMX/VMD loading, GPU instancing, Rapier3D rigid-body physics & raycast, primitives & custom meshes, particles, custom WGSL mesh/post shaders with user uniforms, fog, runtime material edits, `ui.viewport`, full-window backdrops) and PipeWire FFT audio monitor (`audio.monitor`)
- Safe hot reload on `.luau` file changes

What is still missing or rough:
- **3D scenes (`@hati/scene`) are still experimental** - core rendering, sync/async models, GPU instancing with per-instance color/emissive overrides, per-scene cached IBL, rigid-body physics, animations, particles, custom WGSL mesh/post shaders, fog, and runtime material edits are in place, and the API may still evolve
- **More compositor backends** under `@hati/wm` (`skoll`, `hyprland`, and generic `wayland` backends are included; the shared `@hati/wm` interface is kept generic so Niri, Sway, etc. can be added incrementally)
- **API stability and complete Luau types** (expect breaking changes as the SDK settles)

## Requirements

- **Rust** (edition 2024) and `clang` (for `pipewire-rs` bindgen)
- Linux with a Wayland compositor supporting `wlr-layer-shell-unstable-v1` (plus `ext-image-copy-capture-v1` and `ext-foreign-toplevel-list-v1` for live window previews)
- System libraries (`pkg-config`):
  - `wayland-client`, `xkbcommon`, `gbm`, `libdrm`
  - `libpipewire-0.3`

## Building and running

```sh
cargo build --release
```

Initialize a starter config, `.luaurc`, and bundled Luau type definitions:

```sh
./target/release/hati init          # writes to ~/.config/hati (or $XDG_CONFIG_HOME/hati)
./target/release/hati init ./mybar  # or a custom directory
./target/release/hati               # runs ~/.config/hati/main.luau
```

Other CLI commands:

```sh
./target/release/hati path/to/main.luau
./target/release/hati --no-reload path/to/main.luau
./target/release/hati check path/to/main.luau
./target/release/hati types [dir]   # exports type stubs only (default: ~/.local/share/hati/types)
```

`hati init` never overwrites an existing `main.luau`; running it in an existing config directory updates the exported types and sets the `@hati` alias in `.luaurc`.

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
    local a = audio.state:get()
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
        background = "#14161fe0",
    }, {
        ui.text(clock_text:get(), { font_size = 14, color = "#e6eaf8" }),
        ui.box({
            padding_x = 10,
            height = 26,
            radius = 13,
            align = "center",
            justify = "center",
            background = "#222638",
            on_click = function() audio.toggle_mute() end,
            on_scroll = function(dy) audio.adjust_volume(if dy > 0 then 5 else -5, 150) end,
        }, ui.text(vol, { font_size = 13, color = "#e6eaf8" })),
    })
end)
```

## Built-in modules

The UI loop runs on one `epoll` reactor while D-Bus, PipeWire, HTTP, and image decoding run on background workers and wake the loop over `eventfd`.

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
- `@hati/scene` - experimental 3D scenes on `mani` (sync/async glTF/PMX/VMD, GPU instancing, rigid-body physics & raycast, primitives, procedural meshes, groups, particles, custom WGSL mesh/post shaders, fog, camera, lights, post-processing)
- `@hati/ui` - windows, popups, Taffy Flexbox layout, springs, text input, window previews, 3D viewports
- `@hati/m3e` - optional pure-Luau Material 3 Expressive theme, shapes, and widgets
- `@hati/audio` - PipeWire volume, mute, devices, per-app mixer, and FFT `monitor` spectrum
- `@hati/mpris` - media players, controls, and cover art cache
- `@hati/battery`, `@hati/brightness`, `@hati/sysinfo` - `/sys` and `/proc` readers
- `@hati/bluetooth`, `@hati/network`, `@hati/power` - BlueZ, NetworkManager, PowerProfiles/logind
- `@hati/notifications`, `@hati/tray` - `org.freedesktop.Notifications` and SNI/`dbusmenu` tray
- `@hati/apps` - `.desktop` index, search, and launch
- `@hati/hotkeys` - global hotkeys via `xx-hotkey-v1` and `hyprland-global-shortcuts-v1`
- `@hati/wm` - shared WM interface and window previews (`skoll`, `hyprland`, and generic `wayland` backends, plus Hyprland-specific IPC under `@hati/wm/hyprland`)

Standalone Luau type definitions for all `@hati/*` modules are embedded in the binary. Run `hati init` (or `hati types` to export stubs only) to write them to `~/.local/share/hati/types` and point the `"hati"` alias in `.luaurc` there for `luau-lsp` autocomplete without cloning this repository.

## Examples

Run any example directly with the built binary:

```sh
./target/release/hati examples/physics_sandbox.luau
./target/release/hati examples/visualizer_3d.luau
```

- `examples/physics_sandbox.luau` - interactive 3D rigid-body sandbox (`box`, `sphere`, `cylinder` colliders, raycast grab & throw with scroll depth, Earth/Moon/Zero-G gravity modes, GPU particle bursts, instanced floor grid, and a reactive HUD overlay)
- `examples/visualizer_3d.luau` - audio-reactive 3D wallpaper using PipeWire FFT (`@hati/audio`), GPU instancing, and MPRIS cover-art palettes

## Testing

```sh
luau-analyze src/sdk/ types/ examples/
cargo test
cargo clippy --all-targets
```

## License

MIT. See [LICENSE](LICENSE).
