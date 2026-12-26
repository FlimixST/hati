# TODO

## Bugs & Performance
- [x] Fix fractional scaling (`1.5x`) on dynamically created overlay windows (render at `1.0x` scale and misplace `anchor = { "bottom" }` surfaces like OSK and media controls) and check for swapchain/`sync_file` FD churn/leaks during fractional-scale reconfigure (`nvidia-drm` `EMFILE -24`).
- [x] Fix hot-reload dropping `org.freedesktop.Notifications` on D-Bus (`notifications.start()` does not re-own the bus name after `.luau` reload, causing `notify-send` to hang).
- [ ] Verify MMD model physics in `mani` (rigid bodies, joints, constraints, cloth/hair simulation stability).
- [x] Fix high GPU usage when application preview rendering is enabled.
- [x] Profile idle power/CPU/GPU usage on static bars (verify zero unnecessary epoll wakeups).

## Packaging & CI
- [ ] Pin `mani` dependency in `Cargo.toml` to a fixed tag/rev (or publish to crates.io) for reproducible builds.
- [ ] Add GitHub Actions CI (`cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `luau-analyze` on `src/sdk` and `examples/`).
- [ ] Add release workflow on `v*` tags (release binaries, tarballs, `SHA256SUMS`, changelog).
- [ ] Add systemd user unit (`hati.service` bound to `graphical-session.target`).
- [ ] Create AUR package (`PKGBUILD`, `.SRCINFO`, install/uninstall hooks if needed).
- [ ] Add Nix packaging (`flake.nix` with package, devShell, overlay, and Home Manager module).

## UX & Tooling
- [x] Store `Notification.timestamp` in Unix seconds (`os.time()`) instead of monotonic ms (`time.now()`).
- [x] Add per-item history removal to `@hati/notifications` (`remove_history(id)` or have `dismiss(id)` clear history).
- [x] Add optional initial value to `ui.spring(key, target, spec, initial)` so entry animations do not need a 16ms launch timer.
- [x] Make `window:delete()` and `window:hide()` safe to call synchronously inside `render()` (removes `time.after(1, ...)` defers).
- [x] Allow `win:on("key", ...)` to intercept `Tab` before focus cycling (or support `focusable = false` on `m3e` buttons).
- [x] Add sub-rect Wayland `input_region` support to `ui.window` (removes manual pointer hit-testing in expanded overlays like dock).
- [x] Add path or concave-fillet primitives to `DrawCtx` (removes clipped thick-border ring workarounds).
- [x] Add built-in image blur support in UI nodes (`ui.image`, `ctx:image`, `ui.window_preview`, `ctx:window_preview`).
- [x] Add `glyph` and `font` support to `m3e.button_group` items (for icon fonts like Material Symbols alongside `icon`).
- [x] Surface config and hot-reload errors via desktop notification or fallback banner when running outside a terminal.
- [x] Add CLI `--log-level` flag for runtime diagnostics.

## Docs, Examples & Community
- [ ] Update `README.md` for release (installation, quickstart, features, screenshots).
- [ ] Document compositor compatibility matrix (Hyprland, Niri, Sway, River and required Wayland protocols).
- [ ] Add `luau-lsp` setup guides (Neovim, VS Code, Helix) using `hati init` and `hati types`.
- [ ] Write documentation (API guides, configuration, architecture, troubleshooting).
- [ ] Add examples covering UI, widgets, WM integration, audio, D-Bus, and 3D scenes.
- [ ] Add `CONTRIBUTING.md`, `SECURITY.md`, and GitHub issue/PR templates.
