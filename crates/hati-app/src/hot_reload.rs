//! Safe script hot-reload watcher and rollback transaction.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use hati_core::{FdToken, Inotify, Reactor, ReactorEvent, TimerToken};
use rustix::event::epoll::EventFlags;

use crate::error_surface;
use crate::runtime::{Runtime, RuntimeError, SharedHost, destroy_window_batch};

pub const RELOAD_DEBOUNCE_MS: u64 = 60;

/// Watches the script directory via inotify with a 60ms debounce timer.
pub struct HotReloadWatcher {
    inotify: Inotify,
    fd_token: Option<FdToken>,
    debounce_timer: Option<TimerToken>,
    script_dir: PathBuf,
    reload_pending: bool,
}

impl HotReloadWatcher {
    pub fn new(reactor: &mut Reactor, script_path: &Path) -> io::Result<Self> {
        let inotify = Inotify::new()?;
        let script_dir = script_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let dir_str = script_dir.to_string_lossy();
        inotify.add_dir(&dir_str)?;
        // SAFETY: inotify stays owned by Self until shutdown removes fd_token.
        let fd_token = unsafe { reactor.add_fd(inotify.as_raw_fd(), EventFlags::IN)? };
        Ok(Self {
            inotify,
            fd_token: Some(fd_token),
            debounce_timer: None,
            script_dir,
            reload_pending: false,
        })
    }

    pub fn handle_event(&mut self, reactor: &mut Reactor, event: ReactorEvent) -> bool {
        match event {
            ReactorEvent::Fd { token, .. } if self.fd_token == Some(token) => {
                let mut saw_luau = false;
                let overflowed = self.inotify.drain(|_wd, name| {
                    if name.ends_with(".luau") {
                        saw_luau = true;
                    }
                });
                if saw_luau || overflowed {
                    self.arm_debounce(reactor);
                }
                true
            }
            ReactorEvent::Timer { token } if self.debounce_timer == Some(token) => {
                self.debounce_timer = None;
                self.reload_pending = true;
                true
            }
            _ => false,
        }
    }

    pub fn take_pending(&mut self) -> bool {
        std::mem::take(&mut self.reload_pending)
    }

    pub fn script_dir(&self) -> &Path {
        &self.script_dir
    }

    pub fn shutdown(&mut self, reactor: &mut Reactor) {
        if let Some(tok) = self.fd_token.take() {
            reactor.remove_fd(tok);
        }
        if let Some(timer) = self.debounce_timer.take() {
            reactor.cancel_timer(timer);
        }
    }

    fn arm_debounce(&mut self, reactor: &mut Reactor) {
        if let Some(prev) = self.debounce_timer.take() {
            reactor.cancel_timer(prev);
        }
        self.debounce_timer =
            Some(reactor.add_timer(Duration::from_millis(RELOAD_DEBOUNCE_MS), None));
    }
}

/// Atomic hot-reload transaction that pre-compiles before touching live Wayland state
/// and restores shared D-Bus/hotkey state if the new script fails.
pub struct HotReloadTransaction;

impl HotReloadTransaction {
    /// Attempts to reload `script_path` into a fresh [`Runtime`].
    ///
    /// Returns `Ok(true)` when swapped, `Ok(false)` when skipped (empty file during
    /// truncate-then-write), or `Err(RuntimeError)` when rollback restored the old VM.
    pub fn execute(
        host: &SharedHost,
        active_runtime: &mut Runtime,
        script_path: &Path,
    ) -> Result<bool, RuntimeError> {
        let meta = fs::metadata(script_path)?;
        if meta.len() == 0 {
            log::debug!("hot reload: ignoring empty file {}", script_path.display());
            return Ok(false);
        }

        let base_dir = script_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        let next_rt = Runtime::new(Rc::clone(host), base_dir)?;
        // Pre-compile before mutating any shared Wayland or D-Bus state.
        if let Err(err) = next_rt.compile_file(script_path) {
            drop(next_rt);
            report_reload_error(host, &err);
            return Err(err);
        }

        let (dbus_backup, hotkey_backup) = {
            let mut h = host.borrow_mut();
            let dbus_b = h.dbus.owned_names_snapshot();
            let hk_b = h
                .wayland
                .as_mut()
                .map(|wl| wl.hotkeys_mut().take_backup_and_clear());
            (dbus_b, hk_b)
        };

        if let Err(err) = next_rt.exec_file(script_path) {
            // Drop failed VM and its partial windows/timers BEFORE restoring shared state.
            next_rt.release_host_resources();
            drop(next_rt);

            {
                let mut h = host.borrow_mut();
                h.dbus.restore_owned_names(dbus_backup);
                if let (Some(wl), Some(hk_b)) = (h.wayland.as_mut(), hotkey_backup) {
                    wl.restore_hotkeys(hk_b);
                }
            }
            report_reload_error(host, &err);
            return Err(err);
        }

        // Commit: destroy old VM's windows in Wayland/GPU-safe order and drain stale events.
        let old_rt = std::mem::replace(active_runtime, next_rt);
        let old_windows = {
            let mut old_vm = old_rt.vm.borrow_mut();
            std::mem::take(&mut old_vm.owned_windows)
        };
        old_rt.release_host_resources();
        drop(old_rt);

        {
            let mut h = host.borrow_mut();
            destroy_window_batch(&mut h, &old_windows);
            error_surface::dismiss_error_banner(&mut h);
            if let Some(wl) = h.wayland.as_mut() {
                let _ = wl.drain_events();
            }
            h.needs_redraw = true;
        }

        log::info!("hot reload: reloaded {}", script_path.display());
        Ok(true)
    }
}

fn report_reload_error(host: &SharedHost, err: &RuntimeError) {
    let msg = err.to_string();
    log::error!("hot reload failed: {msg}");
    let mut h = host.borrow_mut();
    let _ = error_surface::show_error_banner(&mut h, "Reload error", &msg);
}
