# AGENTS.md

Guidelines for working on `hati` (Wayland desktop shell runtime in Rust + Luau).

## Repository layout

- `crates/hati-core/`: epoll reactor, timerfd min-heap, eventfd waker, memfd SHM buffers, non-blocking fd I/O, shared geometry/input types.
- `crates/hati-wayland/`: Wayland client backend, layer-shell/xdg-shell/popup windows, DMA-BUF/SHM capture, global hotkeys, clipboard, generic Wayland WM state.
- `crates/hati-gfx/`: wgpu compositor, Dual Kawase blur, font/SVG/image/pixmap caches, palette extraction, 3D scene engine (`mani` v0.3).
- `crates/hati-ui/`: declarative `UiTree`, Taffy Flexbox layout, clip-culled painting, pointer/focus/keyboard/text-input routing.
- `crates/hati-services/`: background workers for D-Bus, PipeWire mixer and FFT monitor, HTTP/HTTPS, Unix IPC, pidfd process spawning, inotify, fs helpers.
- `crates/hati-app/`: CLI binary (`hati`), Luau VM (`mlua`), native bridges, embedded SDK and type stubs (`src/runtime/builtins.rs`), hot reload, `--perf` profiler.
- `sdk/`: Built-in Luau SDK (`ui.luau`, `state.luau`, `m3e/`, `modules/`).
- `examples/`: Runnable Luau examples checked under strict mode.

## Core rules

- Pre-1.0: do not add backward-compatibility shims or legacy aliases in Rust or Luau (no `.or_else(...)` fallbacks for renamed keys or deprecated prop names). Update call sites, embedded type stubs, and `examples/` in the same change.
- Keep APIs flat and predictable: one canonical name per concept, one signature per function. Avoid multi-overload wrappers and magic boolean arguments.
- Keep Rust <-> Luau field names identical on both sides of the boundary instead of translating names in Luau glue.
- Avoid speculative abstractions. Extract shared logic only into small concrete helpers (`sdk/m3e/common.luau`, `sdk/modules/dbus_util.luau`, `sdk/modules/wm/types.luau`).
- Write comments, logs, and docs in plain ASCII English.

## Luau SDK conventions

- Start every `.luau` file with `--!strict`.
- Canonical prop and field names:
  - `background` for container/window/scene backgrounds (never `bg` or `container_color`).
  - `color` for text, monochrome icons, shapes, accents, lights, and materials.
  - `tint` for multiplicative tinting on images, SVGs, window previews, and 3D nodes.
  - `font_size` for text size.
  - `radius` for corner rounding (never `radii`; `shape` is only for `"round" | "square"` button shapes or physics/particle geometry).
  - `icon` for icon fields everywhere (never `app_icon` or `icon_name`).
  - `near` / `far` for distance bounds (never `start` / `end_dist`).
- Event callbacks:
  - `on_click`, `on_right_click`, `on_middle_click`, `on_press`, `on_release`, `on_hover`, `on_drag`, `on_scroll`, `on_key`
  - `on_change` (value edits), `on_select` (list/nav selection), `on_dismiss` (overlays), `on_toggle` (expand/collapse), `on_submit`, `on_escape`, `on_back`
- Missing optional values must be `nil` (`T?`), never `""` or `-1` (except wire-level protocol fields such as DBusMenu `toggle_state`).
- Percentages use `0..100` everywhere (except PipeWire mixer gain `0..150`).

### System modules (`sdk/modules/*`)

- Initialize lazily via `state.lazy(...)`.
- Expose aggregate state as `state` (plus domain collections like `items`, `list`, `players`, `networks`) and availability as `available: ReadonlySignal<boolean>`.
- Standard lifecycle: `start(): (boolean, string?)`, `stop()`, `refresh()`.
- Use `sdk/modules/dbus_util.luau` for D-Bus connections, replies, and property writes.

### M3E (`sdk/m3e/*`)

- Every component takes a single `(props)` table (no positional overloads).
- Reuse `sdk/m3e/common.luau` for color/radius resolution, state layers, focus rings, button sizes, and modal overlays.

### 3D scene (`@hati/scene`)

- Configuration setters return `self` for chaining (`background`, `sun`, `sky`, `fog`, `post`, `physics`, `camera`, `pos`, `rot`, `scale`, `material`, `tint`, `visible`, `cast_shadows`, `body`, `velocity`).
- Value getters use `get_*` (`get_pos`, `get_rot`, `get_scale`, `get_velocity`).
- Load 3D models with `model` / `model_async(path, cb, opts?)`; play camera animations with `camera_play`.

## Type stubs and built-ins

- Register embedded SDK files and standalone native type stubs in `crates/hati-app/src/runtime/builtins.rs`.
- Keep native stubs in `NATIVE_TYPE_FILES` synchronized with `crates/hati-app/src/runtime/*.rs`.
- Run `hati types` after changing any SDK file or native stub to refresh `~/.local/share/hati/types`.

## Rust conventions

- Rust 2024 edition; keep `cargo fmt` clean and `cargo clippy --workspace --all-targets -- -D warnings` at zero warnings.
- Never use `.unwrap()` or `.expect()` on external input, I/O, or fallible runtime paths.
- Keep hot-reload safe: compile before touching live Wayland state, and restore shared platform state (hotkeys, capture streaming) if the new script fails at runtime.
- Respect Wayland/GPU destruction order: destroy wgpu surfaces before `wl_surface`s and popups before parent windows.

## Verification

Run all applicable checks before finishing a change:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -- types
cargo run -- check examples/bar.luau
```
