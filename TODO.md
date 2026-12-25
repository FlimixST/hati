# TODO

## Bugs & Performance
- [ ] Fix hot-reload dropping `org.freedesktop.Notifications` on D-Bus (`notifications.start()` does not re-own the bus name after `.luau` reload, causing `notify-send` to hang).
- [ ] Verify MMD model physics in `mani` (rigid bodies, joints, constraints, cloth/hair simulation stability).
- [ ] Fix high GPU usage when application preview rendering is enabled.
- [ ] Profile idle power/CPU/GPU usage on static bars (verify zero unnecessary epoll wakeups).

## Packaging & CI
- [ ] Pin `mani` dependency in `Cargo.toml` to a fixed tag/rev (or publish to crates.io) for reproducible builds.
- [ ] Add GitHub Actions CI (`cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `luau-analyze` on `src/sdk` and `examples/`).
- [ ] Add release workflow on `v*` tags (release binaries, tarballs, `SHA256SUMS`, changelog).
- [ ] Add systemd user unit (`hati.service` bound to `graphical-session.target`).
- [ ] Create AUR package (`PKGBUILD`, `.SRCINFO`, install/uninstall hooks if needed).
- [ ] Add Nix packaging (`flake.nix` with package, devShell, overlay, and Home Manager module).

## UX & Tooling
- [ ] Add built-in backdrop/image blur support in UI nodes (`ui.box` / `ui.image`).
- [ ] Add `glyph` and `font` support to `m3e.button_group` items (for icon fonts like Material Symbols alongside `icon`).
- [ ] Surface config and hot-reload errors via desktop notification or fallback banner when running outside a terminal.
- [ ] Add CLI `--log-level` flag for runtime diagnostics.

## Docs, Examples & Community
- [ ] Update `README.md` for release (installation, quickstart, features, screenshots).
- [ ] Document compositor compatibility matrix (Hyprland, Niri, Sway, River and required Wayland protocols).
- [ ] Add `luau-lsp` setup guides (Neovim, VS Code, Helix) using `hati init` and `hati types`.
- [ ] Write documentation (API guides, configuration, architecture, troubleshooting).
- [ ] Add examples covering UI, widgets, WM integration, audio, D-Bus, and 3D scenes.
- [ ] Add `CONTRIBUTING.md`, `SECURITY.md`, and GitHub issue/PR templates.
