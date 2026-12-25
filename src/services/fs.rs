use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::rc::Rc;

use mlua::{Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};
use rustix::event::epoll::EventFlags;

use crate::runtime::{FdToken, Reactor, ReactorEvent, args, vm};
use crate::services::{next_id, remove_rc_key};
use crate::sys::inotify::Inotify;

const READ_BYTES_MAX: usize = 16 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_DIR_ENTRIES: usize = 65_536;

struct WatchEntry {
    wd: i32,
    callback: Rc<RegistryKey>,
}

struct FsInner {
    reactor: Rc<RefCell<Reactor>>,
    inotify: Option<Inotify>,
    inotify_token: Option<FdToken>,
    watches: HashMap<u32, WatchEntry>,
    by_wd: HashMap<i32, Vec<u32>>,
    next_watch_id: u32,
}

impl FsInner {
    fn ensure_inotify(&mut self) -> std::io::Result<()> {
        if self.inotify_token.is_some() {
            return Ok(());
        }
        let inotify = Inotify::new()?;
        // SAFETY: inotify stays owned by self.inotify until shutdown removes the token.
        let token = unsafe {
            self.reactor
                .borrow_mut()
                .add_fd(inotify.as_raw_fd(), EventFlags::IN)?
        };
        self.inotify = Some(inotify);
        self.inotify_token = Some(token);
        Ok(())
    }

    fn add_watch(&mut self, lua: &Lua, path: &str, cb: mlua::Function) -> Result<u32, String> {
        self.ensure_inotify().map_err(|e| e.to_string())?;
        let wd = self
            .inotify
            .as_ref()
            .ok_or_else(|| "inotify unavailable".to_string())?
            .add_dir(path)
            .map_err(|e| e.to_string())?;
        let key = match lua.create_registry_value(cb) {
            Ok(k) => Rc::new(k),
            Err(e) => {
                if !self.by_wd.contains_key(&wd)
                    && let Some(inotify) = &self.inotify
                {
                    inotify.remove_watch(wd);
                }
                return Err(e.to_string());
            }
        };

        let id = next_id(&mut self.next_watch_id);
        self.watches.insert(id, WatchEntry { wd, callback: key });
        self.by_wd.entry(wd).or_default().push(id);
        Ok(id)
    }

    fn stop_watch_by_id(&mut self, lua: &Lua, id: u32) {
        let Some(removed) = self.watches.remove(&id) else {
            return;
        };
        let remove_wd = if let Some(ids) = self.by_wd.get_mut(&removed.wd) {
            ids.retain(|&w| w != id);
            if ids.is_empty() {
                self.by_wd.remove(&removed.wd);
                true
            } else {
                false
            }
        } else {
            true
        };
        if remove_wd && let Some(inotify) = &self.inotify {
            inotify.remove_watch(removed.wd);
        }
        remove_rc_key(lua, removed.callback);
    }
    fn shutdown(&mut self) {
        if let Some(token) = self.inotify_token.take() {
            self.reactor.borrow_mut().remove_fd(token);
        }
        self.inotify = None;
        self.watches.clear();
        self.by_wd.clear();
    }
}

impl Drop for FsInner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone)]
pub struct FsService {
    inner: Rc<RefCell<FsInner>>,
}

impl FsService {
    pub fn new(reactor: Rc<RefCell<Reactor>>) -> Self {
        Self {
            inner: Rc::new(RefCell::new(FsInner {
                reactor,
                inotify: None,
                inotify_token: None,
                watches: HashMap::new(),
                by_wd: HashMap::new(),
                next_watch_id: 1,
            })),
        }
    }

    pub fn create_module(&self, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&self.inner);
        let table = lua.create_table()?;

        table.set("read", lua.create_function(lua_read)?)?;
        table.set("write", lua.create_function(lua_write)?)?;
        table.set("append", lua.create_function(lua_append)?)?;
        table.set("exists", lua.create_function(lua_exists)?)?;
        table.set("stat", lua.create_function(lua_stat)?)?;
        table.set("statvfs", lua.create_function(lua_statvfs)?)?;
        table.set("list", lua.create_function(lua_list)?)?;
        table.set("mkdir", lua.create_function(lua_mkdir)?)?;
        table.set("remove", lua.create_function(lua_remove)?)?;
        table.set("env", lua.create_function(lua_env)?)?;
        table.set("cwd", lua.create_function(lua_cwd)?)?;

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "watch",
                lua.create_function(move |lua, (path, cb): (Value, Value)| {
                    lua_watch(&inner_c, lua, path, cb)
                })?,
            )?;
        }

        Ok(table)
    }

    pub fn handle_event(&self, lua: &Lua, event: ReactorEvent) -> bool {
        let ReactorEvent::Fd { token, .. } = event else {
            return false;
        };

        let mut events: Vec<(i32, String)> = Vec::new();
        {
            let inner = self.inner.borrow();
            if inner.inotify_token != Some(token) {
                return false;
            }
            if let Some(inotify) = &inner.inotify {
                inotify.drain(|wd, name| {
                    events.push((wd, name.to_string()));
                });
            }
        }

        for (wd, name) in events {
            let matching_ids: Vec<u32> = {
                let inner = self.inner.borrow();
                inner.by_wd.get(&wd).cloned().unwrap_or_default()
            };
            for id in matching_ids {
                let cb = {
                    let inner = self.inner.borrow();
                    inner.watches.get(&id).map(|w| Rc::clone(&w.callback))
                };
                if let Some(cb) = cb {
                    vm::call_registry(lua, &cb, name.as_str(), "fs.watch");
                    remove_rc_key(lua, cb);
                }
            }
        }

        true
    }

    pub fn shutdown(&self) {
        self.inner.borrow_mut().shutdown();
    }
}

// Sequential read avoids fstat().st_size, which is 0 for /proc and /sys files.
// O_NONBLOCK prevents opening a FIFO from hanging the UI thread.
fn read_file_all(path: &str, max_bytes: usize) -> Result<Vec<u8>, &'static str> {
    if path.contains('\0') {
        return Err("InvalidPath");
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| match err.kind() {
            ErrorKind::NotFound => "FileNotFound",
            ErrorKind::PermissionDenied => "AccessDenied",
            ErrorKind::IsADirectory => "IsDir",
            _ => "OpenFailed",
        })?;

    if let Ok(meta) = file.metadata() {
        let ft = meta.file_type();
        if ft.is_fifo() || ft.is_socket() {
            return Err("UnsupportedFileType");
        }
    }

    let mut out = Vec::new();
    let mut chunk = [0u8; READ_CHUNK_BYTES];
    let mut eintr_count: u32 = 0;
    while out.len() <= max_bytes {
        let remaining = (max_bytes - out.len()) + 1;
        let to_read = chunk.len().min(remaining);
        match file.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n > max_bytes {
                    return Err("StreamTooLong");
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {
                eintr_count += 1;
                if eintr_count >= 1024 {
                    return Err("ReadFailed");
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => return Err("WouldBlock"),
            Err(_) => return Err("ReadFailed"),
        }
    }
    Ok(out)
}

fn lua_read(lua: &Lua, path: Value) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a file path");
    };
    let Ok(path_str) = path.to_str() else {
        return vm::nil_err(lua, "InvalidPath");
    };
    match read_file_all(&path_str, READ_BYTES_MAX) {
        Ok(bytes) => Ok(MultiValue::from_vec(vec![Value::String(
            lua.create_string(&bytes)?,
        )])),
        Err(msg) => vm::nil_err(lua, msg),
    }
}

fn lua_write(lua: &Lua, (path, data): (Value, Value)) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a file path");
    };
    let Value::String(data) = data else {
        return vm::nil_err(lua, "expected content bytes");
    };
    let Ok(path_str) = path.to_str() else {
        return vm::nil_err(lua, "InvalidPath");
    };
    if let Err(err) = std::fs::write(&*path_str, &*data.as_bytes()) {
        return vm::nil_err(lua, err.to_string());
    }
    args::ok_bool(true)
}

fn lua_append(lua: &Lua, (path, data): (Value, Value)) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a file path");
    };
    let Value::String(data) = data else {
        return vm::nil_err(lua, "expected content bytes");
    };
    let Ok(path_str) = path.to_str() else {
        return vm::nil_err(lua, "InvalidPath");
    };
    let mut file = match OpenOptions::new()
        .create(true)
        .append(true)
        .open(&*path_str)
    {
        Ok(f) => f,
        Err(_) => return vm::nil_err(lua, "OpenFailed"),
    };
    if file.write_all(&data.as_bytes()).is_err() {
        return vm::nil_err(lua, "WriteFailed");
    }
    args::ok_bool(true)
}

fn lua_exists(_: &Lua, path: Value) -> LuaResult<bool> {
    let Value::String(path) = path else {
        return Ok(false);
    };
    let Ok(path_str) = path.to_str() else {
        return Ok(false);
    };
    Ok(std::fs::metadata(&*path_str).is_ok())
}

fn lua_stat(lua: &Lua, path: Value) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a path");
    };
    let Ok(path_str) = path.to_str() else {
        return vm::nil_err(lua, "InvalidPath");
    };
    let meta = match std::fs::metadata(&*path_str) {
        Ok(m) => m,
        Err(err) => return vm::nil_err(lua, err.to_string()),
    };
    let ft = meta.file_type();
    let kind = if ft.is_file() {
        "file"
    } else if ft.is_dir() {
        "directory"
    } else if ft.is_block_device() {
        "block_device"
    } else if ft.is_char_device() {
        "character_device"
    } else if ft.is_fifo() {
        "named_pipe"
    } else if ft.is_socket() {
        "unix_domain_socket"
    } else {
        "unknown"
    };

    let tbl = lua.create_table_with_capacity(0, 3)?;
    tbl.set("kind", kind)?;
    tbl.set("size", meta.len() as f64)?;
    tbl.set("mtime", meta.mtime() as f64)?;
    Ok(MultiValue::from_vec(vec![Value::Table(tbl)]))
}

fn lua_statvfs(lua: &Lua, path: Value) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a path");
    };
    let raw = path.as_bytes();
    if raw.is_empty() || raw.contains(&0) {
        return vm::nil_err(lua, "InvalidPath");
    }

    let Ok(vfs) = rustix::fs::statvfs(&raw[..]) else {
        return vm::nil_err(lua, "StatvfsFailed");
    };

    let unit: u64 = if vfs.f_frsize > 0 {
        vfs.f_frsize
    } else {
        vfs.f_bsize
    };
    let total = vfs.f_blocks.saturating_mul(unit);
    let free = vfs.f_bfree.saturating_mul(unit);
    let avail = vfs.f_bavail.saturating_mul(unit);
    let used = total.saturating_sub(free);

    let tbl = lua.create_table_with_capacity(0, 4)?;
    tbl.set("total", total as f64)?;
    tbl.set("used", used as f64)?;
    tbl.set("avail", avail as f64)?;
    tbl.set("free", free as f64)?;
    Ok(MultiValue::from_vec(vec![Value::Table(tbl)]))
}

fn lua_list(lua: &Lua, path: Value) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a directory path");
    };
    let Ok(path_str) = path.to_str() else {
        return vm::nil_err(lua, "InvalidPath");
    };
    let entries = match std::fs::read_dir(&*path_str) {
        Ok(it) => it,
        Err(err) => return vm::nil_err(lua, err.to_string()),
    };
    let tbl = lua.create_table()?;
    for (idx, entry) in (1usize..).zip(entries.flatten()) {
        if idx > MAX_DIR_ENTRIES {
            return vm::nil_err(lua, "TooManyEntries");
        }
        let name = entry.file_name();
        tbl.raw_set(idx, lua.create_string(name.as_bytes())?)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(tbl)]))
}

fn lua_mkdir(lua: &Lua, path: Value) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a directory path");
    };
    let Ok(path_str) = path.to_str() else {
        return vm::nil_err(lua, "InvalidPath");
    };
    if let Err(err) = std::fs::create_dir_all(&*path_str) {
        return vm::nil_err(lua, err.to_string());
    }
    args::ok_bool(true)
}

fn lua_remove(lua: &Lua, path: Value) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a path");
    };
    let Ok(path_str) = path.to_str() else {
        return vm::nil_err(lua, "InvalidPath");
    };
    if let Err(file_err) = std::fs::remove_file(&*path_str) {
        let is_dir = file_err.kind() == ErrorKind::IsADirectory
            || std::fs::symlink_metadata(&*path_str).is_ok_and(|m| m.file_type().is_dir());
        if !is_dir {
            return vm::nil_err(lua, file_err.to_string());
        }
        if let Err(dir_err) = std::fs::remove_dir(&*path_str) {
            return vm::nil_err(lua, dir_err.to_string());
        }
    }
    args::ok_bool(true)
}

fn lua_watch(
    inner: &Rc<RefCell<FsInner>>,
    lua: &Lua,
    path: Value,
    cb: Value,
) -> LuaResult<MultiValue> {
    let Value::String(path) = path else {
        return vm::nil_err(lua, "expected a path to watch");
    };
    let Value::Function(func) = cb else {
        return vm::nil_err(lua, "expected a callback");
    };
    let Ok(path_str) = path.to_str() else {
        return vm::nil_err(lua, "InvalidPath");
    };

    let id = match inner.borrow_mut().add_watch(lua, &path_str, func) {
        Ok(id) => id,
        Err(msg) => return vm::nil_err(lua, msg),
    };

    let inner_c = Rc::clone(inner);
    let stop_fn = lua.create_function(move |lua, ()| {
        inner_c.borrow_mut().stop_watch_by_id(lua, id);
        Ok(())
    })?;
    Ok(MultiValue::from_vec(vec![Value::Function(stop_fn)]))
}

fn lua_env(lua: &Lua, name: Value) -> LuaResult<Value> {
    let Value::String(name) = name else {
        return Ok(Value::Nil);
    };
    let Ok(name_str) = name.to_str() else {
        return Ok(Value::Nil);
    };
    match std::env::var_os(&*name_str) {
        Some(val) => Ok(Value::String(lua.create_string(val.as_bytes())?)),
        None => Ok(Value::Nil),
    }
}

fn lua_cwd(lua: &Lua, (): ()) -> LuaResult<MultiValue> {
    match std::env::current_dir() {
        Ok(dir) => Ok(MultiValue::from_vec(vec![Value::String(
            lua.create_string(dir.as_os_str().as_bytes())?,
        )])),
        Err(_) => vm::nil_err(lua, "GetCwdFailed"),
    }
}
