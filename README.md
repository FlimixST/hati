# hati

A Wayland desktop shell runtime written in Rust and scripted in Luau.

> **Pre-1.0 / Work in progress.** The `hati` rewrite on top of `mani`, `vello`, `myth`, `calloop`, and `smithay-client-toolkit` was put together quickly. Expect rough edges, unfinished corners, and workarounds that I am still cleaning up and fixing over time. Luau APIs, module signatures, window options, and internal contracts can change without notice.

## Why I built this

If you spend enough time ricing Linux desktops, the same pattern shows up eventually. You start with a bar, add a launcher, then popups, media controls, an overview, and before long you are maintaining either a heavy Qt/QML shell that eats RAM and crashes on you, or a fragile pile of Python scripts, `jq` pipes, and CLI wrappers held together with duct tape.

That was my breaking point with Quickshell: frequent crashes on my machine, a massive Qt dependency tree, and resource usage that felt absurd for drawing a bar and a few panels. I hit the same wall with Hyprland (crashes, high RAM/VRAM overhead, and a mountain of features I never touched while still having to hack around missing pieces with external scripts), which is why I ended up writing my own Wayland compositor ([`skoll`](https://github.com/Flimixst/skoll)) too.

`hati` is my attempt to fix both sides of that problem:

- Give myself complete, low-overhead control over my own desktop.
- Give the ricing community a fast, self-contained foundation where you can write an entire desktop shell in one clean, typed scripting language instead of gluing together Python scripts and shelling out to `wpctl`, `playerctl`, `nmcli`, or `bluetoothctl`.

### Architecture

`hati` v0.3 is organized as a 6-crate Rust workspace built on top of [`mani`](https://github.com/Flimixst/mani) v0.3:

- `crates/hati-core` - `calloop`-backed single-threaded reactor, timers, waker, `memfd` SHM buffers, non-blocking fd I/O, shared geometry/input types
- `crates/hati-wayland` - `smithay-client-toolkit` Wayland client backend (`wlr-layer-shell`, `xdg-shell`, `wp-viewporter`, `wp-fractional-scale`, `wp-cursor-shape`), zero-copy Vulkan DMA-BUF + SHM capture (`ext-image-copy-capture-v1`, `zwlr-screencopy`), global hotkeys (`xx-hotkey-v1`, `hyprland-global-shortcuts-v1`), clipboard, generic Wayland WM state
- `crates/hati-gfx` - `wgpu` compositor, single-encoder frame rendering (3D backdrop + Dual Kawase blur + `vello` 2D UI), offscreen canvas export (`ui.export_canvas`), font/SVG/image/pixmap caches (`parley` + `vello_svg` + `resvg`), `material-colors` palette extraction, 3D scene manager (`myth` renderer, `rapier3d` physics, particles, MMD, custom WGSL shaders)
- `crates/hati-ui` - declarative `UiTree`, `taffy` Flexbox layout with text measurement cache, clip-culled `vello` painting with interactive scrollbars, pointer/focus/keyboard/text-input (`parley::PlainEditor`) routing
- `crates/hati-services` - background workers for D-Bus (`zbus`), PipeWire mixer and FFT audio monitor (`pipewire-rs`), HTTP/HTTPS (`ureq`), Unix IPC, `pidfd` process spawning, `inotify` file watching, and safe `/proc`/`/sys` fs helpers
- `crates/hati-app` - CLI binary (`hati`), Luau VM (`mlua`), native bridges, embedded SDK (`sdk/`), atomic hot reload, error banner surface, and `--perf` profiler

The UI loop runs on one `epoll` thread while D-Bus, PipeWire, HTTP, and image decoding run on background workers and wake the loop via `eventfd`. The GPU device, renderer, and asset caches live in a persistent host that survives Luau hot reloads without recreating swapchains.

## What works today

- Top bar with interactive popups (audio mixer, clock, system resources, weather, tray menus)
- Dock and taskbar with live window preview strips and context menus
- Workspace overview grid with zero-copy Vulkan DMA-BUF window previews, app search, calculator, and clipboard history
- Region screenshot tool with GPU-rendered annotations (arrows, shapes, brush, text, blur/mosaic) via `ui.export_canvas`
- Media controls (MPRIS + cover art + Dual Kawase blur + dynamic palettes), OSD, on-screen keyboard, right sidebar
- Wallpaper selector, background transitions, screen corners
- 3D scenes (`@hati/scene`: glTF/GLB and PMX/VMD models, rigid-body physics and raycast, particles, custom WGSL shaders, post-processing) and PipeWire FFT audio monitor (`@hati/audio`)
- Safe hot reload on `.luau` file changes (compiles and validates before touching live Wayland windows)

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

Other CLI commands and flags:

```sh
./target/release/hati path/to/main.luau
./target/release/hati --no-reload path/to/main.luau
./target/release/hati --perf path/to/main.luau      # or HATI_PERF=1 for 1s render/loop stats
./target/release/hati --log-level debug path/to/main.luau
./target/release/hati check path/to/main.luau
./target/release/hati types [dir]                   # exports type stubs (default: ~/.local/share/hati/types)
```

`hati init` never overwrites an existing `main.luau`; running it in an existing config directory updates the exported types and sets the `@hati` alias in `.luaurc`.

## Quick start

```luau
--!strict

local audio = require("@hati/modules/audio")
local state = require("@hati/state")
local time = require("@hati/time")
local ui = require("@hati/ui")

audio.start()

local clock_text = state.signal(os.date("%H:%M") :: string)
time.every(1000, function()
    clock_text:set(os.date("%H:%M") :: string)
end)

ui.window({
    layer = "top",
    anchor = { "top", "left", "right" },
    height = 40,
    exclusive_zone = 40,
    margins = { top = 8, left = 12, right = 12 },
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
            on_scroll = function(_dx: number, dy: number)
                audio.adjust_volume(if dy > 0 then 5 else -5, 150)
            end,
        }, {
            ui.text(vol, { font_size = 13, color = "#e6eaf8" }),
        }),
    })
end)
```

## Built-in modules

Native services:
- `@hati/fs` - files, directories, `stat`/`statvfs`, env, cwd, `inotify` watches
- `@hati/json` - JSON encode/decode
- `@hati/time` - monotonic clock and timers
- `@hati/process` - async `spawn`/`exec` via `pidfd` (argv array, no shell)
- `@hati/ipc` - Unix domain socket client/server
- `@hati/net` - non-blocking HTTP/HTTPS client
- `@hati/dbus` - session/system D-Bus calls, signals, name ownership, object export
- `@hati/clipboard` - Wayland clipboard read/write
- `@hati/capture` - output capture and live toplevel previews
- `@hati/audio` - native PipeWire mixer and FFT monitor bindings
- `@hati/scene` - 3D scenes on `mani` (glTF/PMX/VMD, physics, particles, shaders, post-processing)

Luau SDK (`sdk/`):
- `@hati/state` - reactive `signal`, `computed`, `effect`, `batch`, `lazy`
- `@hati/ui` - windows, popups, Taffy Flexbox layout, springs, text input, canvas, offscreen PNG export (`ui.export_canvas`), window previews, 3D backdrops
- `@hati/m3e` - optional pure-Luau Material 3 Expressive theme, shapes, and widgets
- `@hati/modules/audio` - PipeWire volume, mute, devices, per-app mixer, and FFT spectrum
- `@hati/modules/mpris` - media players, controls, and cover art cache
- `@hati/modules/battery`, `@hati/modules/brightness`, `@hati/modules/sysinfo` - `/sys` and `/proc` readers
- `@hati/modules/bluetooth`, `@hati/modules/network`, `@hati/modules/power` - BlueZ, NetworkManager, PowerProfiles/logind
- `@hati/modules/notifications`, `@hati/modules/tray` - `org.freedesktop.Notifications` and SNI/`dbusmenu` tray
- `@hati/modules/apps` - `.desktop` index, search, and launch
- `@hati/modules/hotkeys` - global hotkeys via `xx-hotkey-v1` and `hyprland-global-shortcuts-v1`
- `@hati/modules/wm` - shared WM interface and window previews (`skoll`, `hyprland`, and generic `wayland` backends)

Standalone Luau type definitions for all `@hati/*` modules are embedded in the binary. Run `hati init` or `hati types` to write them to `~/.local/share/hati/types` for `luau-lsp` autocomplete without cloning this repository.

## Examples

Run any example directly with the built binary:

```sh
./target/release/hati examples/bar.luau
./target/release/hati examples/scene_demo.luau
./target/release/hati examples/visualizer_3d.luau
./target/release/hati examples/physics_sandbox.luau
```

- `examples/bar.luau` - minimal top bar with clock, reactive state, and audio controls
- `examples/scene_demo.luau` - 3D scene demo with procedural sky, fog, bloom, and particles
- `examples/visualizer_3d.luau` - 3D audio spectrum visualizer driven by PipeWire FFT and MPRIS cover palettes
- `examples/physics_sandbox.luau` - interactive 3D rigid-body physics sandbox with raycast grab/throw and gravity modes

## Testing

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

MPL-2.0. See [LICENSE](LICENSE).
