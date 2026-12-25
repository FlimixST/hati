use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::rc::Rc;

use mlua::{Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};
use rustix::event::epoll::EventFlags;
use rustix::io::Errno;
use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType};

use crate::runtime::{FdToken, Reactor, ReactorEvent, vm};
use crate::services::{next_id, read_hook, remove_rc_key};

const MAX_WRITE_BUF: usize = 4 * 1024 * 1024;
const READ_BUF_SIZE: usize = 8192;
const MAX_READ_ITERS: usize = 64;
const MAX_DRAIN_ITERS: usize = 2048;
const MAX_DRAIN_BYTES: usize = 16 * 1024 * 1024;
const MAX_ACCEPT_ITERS: usize = 32;

#[derive(Clone, Copy)]
enum IpcTokenKind {
    Conn(u32),
    Server(u32),
}

struct ConnEntry {
    fd: OwnedFd,
    token: FdToken,
    connecting: bool,
    on_data: Option<Rc<RegistryKey>>,
    on_close: Option<Rc<RegistryKey>>,
    write_buf: Vec<u8>,
    write_pos: usize,
}

struct ServerEntry {
    fd: OwnedFd,
    token: FdToken,
    path: String,
    on_connect: Rc<RegistryKey>,
}

struct IpcInner {
    reactor: Rc<RefCell<Reactor>>,
    conns: HashMap<u32, ConnEntry>,
    servers: HashMap<u32, ServerEntry>,
    tokens: HashMap<FdToken, IpcTokenKind>,
    next_conn_id: u32,
    next_server_id: u32,
}

impl IpcInner {
    fn adopt_fd(
        &mut self,
        fd: OwnedFd,
        connecting: bool,
        on_data: Option<Rc<RegistryKey>>,
        on_close: Option<Rc<RegistryKey>>,
    ) -> Result<u32, String> {
        let flags = if connecting {
            EventFlags::IN | EventFlags::OUT
        } else {
            EventFlags::IN
        };
        // SAFETY: fd stays owned by ConnEntry until detach_conn or shutdown removes token.
        let token = unsafe {
            self.reactor
                .borrow_mut()
                .add_fd(fd.as_raw_fd(), flags)
                .map_err(|e| e.to_string())?
        };

        let id = next_id(&mut self.next_conn_id);

        self.tokens.insert(token, IpcTokenKind::Conn(id));
        self.conns.insert(
            id,
            ConnEntry {
                fd,
                token,
                connecting,
                on_data,
                on_close,
                write_buf: Vec::new(),
                write_pos: 0,
            },
        );
        Ok(id)
    }

    fn connect_unix(
        &mut self,
        lua: &Lua,
        path: &str,
        handlers: Option<&Table>,
    ) -> Result<u32, String> {
        let addr = make_unix_addr(path)?;
        let fd = unix_socket()?;
        let connecting = match net::connect(&fd, &addr) {
            Ok(()) => false,
            Err(Errno::INPROGRESS | Errno::AGAIN) => true,
            Err(_) => return Err("ConnectFailed".to_string()),
        };

        let on_data = read_hook(lua, handlers, "data");
        let on_close = read_hook(lua, handlers, "close");
        match self.adopt_fd(fd, connecting, on_data.clone(), on_close.clone()) {
            Ok(id) => Ok(id),
            Err(err) => {
                if let Some(k) = on_data {
                    remove_rc_key(lua, k);
                }
                if let Some(k) = on_close {
                    remove_rc_key(lua, k);
                }
                Err(err)
            }
        }
    }

    fn listen_unix(
        &mut self,
        lua: &Lua,
        path: &str,
        on_connect: mlua::Function,
    ) -> Result<u32, String> {
        let addr = make_unix_addr(path)?;

        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_socket() {
                return Err("PathExists".to_string());
            }
            if is_socket_alive(&addr) {
                return Err("AddressInUse".to_string());
            }
            let _ = std::fs::remove_file(path);
        }

        let fd = unix_socket()?;
        net::bind(&fd, &addr).map_err(|_| "BindFailed")?;
        if std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).is_err() {
            drop(fd);
            let _ = std::fs::remove_file(path);
            return Err("ChmodFailed".to_string());
        }
        if net::listen(&fd, 32).is_err() {
            drop(fd);
            let _ = std::fs::remove_file(path);
            return Err("ListenFailed".to_string());
        }

        let key = match lua.create_registry_value(on_connect) {
            Ok(k) => Rc::new(k),
            Err(e) => {
                drop(fd);
                let _ = std::fs::remove_file(path);
                return Err(e.to_string());
            }
        };
        // SAFETY: fd stays owned by ServerEntry until close_server or shutdown removes token.
        let token = match unsafe {
            self.reactor
                .borrow_mut()
                .add_fd(fd.as_raw_fd(), EventFlags::IN)
        } {
            Ok(t) => t,
            Err(e) => {
                remove_rc_key(lua, key);
                drop(fd);
                let _ = std::fs::remove_file(path);
                return Err(e.to_string());
            }
        };

        let id = next_id(&mut self.next_server_id);

        self.tokens.insert(token, IpcTokenKind::Server(id));
        self.servers.insert(
            id,
            ServerEntry {
                fd,
                token,
                path: path.to_string(),
                on_connect: key,
            },
        );
        Ok(id)
    }

    fn detach_conn(&mut self, lua: &Lua, id: u32) -> Option<Rc<RegistryKey>> {
        let conn = self.conns.remove(&id)?;
        self.tokens.remove(&conn.token);
        self.reactor.borrow_mut().remove_fd(conn.token);
        if let Some(on_data) = conn.on_data {
            remove_rc_key(lua, on_data);
        }
        conn.on_close
    }

    fn close_server(&mut self, lua: &Lua, id: u32) {
        let Some(srv) = self.servers.remove(&id) else {
            return;
        };
        self.tokens.remove(&srv.token);
        self.reactor.borrow_mut().remove_fd(srv.token);
        remove_rc_key(lua, srv.on_connect);
        drop(srv.fd);
        let _ = std::fs::remove_file(&srv.path);
    }

    /// Returns `(ok, optional_on_close_if_closed)`.
    fn enqueue_write(
        &mut self,
        lua: &Lua,
        id: u32,
        data: &[u8],
    ) -> (bool, Option<Rc<RegistryKey>>) {
        let Some(conn) = self.conns.get_mut(&id) else {
            return (false, None);
        };
        if data.is_empty() {
            return (true, None);
        }
        let pending = conn.write_buf.len() - conn.write_pos;
        if pending + data.len() > MAX_WRITE_BUF {
            return (false, None);
        }
        if conn.write_pos == conn.write_buf.len() {
            conn.write_buf.clear();
            conn.write_pos = 0;
        } else if conn.write_pos >= 4096 {
            conn.write_buf.drain(..conn.write_pos);
            conn.write_pos = 0;
        }
        conn.write_buf.extend_from_slice(data);
        let on_close = self.flush_write(lua, id);
        let alive = self.conns.contains_key(&id);
        (alive, on_close)
    }

    /// Flushes pending bytes; detaches connection and returns its `on_close` callback on error.
    fn flush_write(&mut self, lua: &Lua, id: u32) -> Option<Rc<RegistryKey>> {
        let mut failed = false;
        if let Some(conn) = self.conns.get_mut(&id) {
            while conn.write_pos < conn.write_buf.len() {
                let slice = &conn.write_buf[conn.write_pos..];
                match rustix::io::write(&conn.fd, slice) {
                    Ok(0) => {
                        failed = true;
                        break;
                    }
                    Ok(n) => conn.write_pos += n,
                    Err(Errno::INTR) => continue,
                    Err(Errno::AGAIN) => {
                        if conn.write_pos >= 4096 {
                            conn.write_buf.drain(..conn.write_pos);
                            conn.write_pos = 0;
                        }
                        let _ = self
                            .reactor
                            .borrow_mut()
                            .mod_fd(conn.token, EventFlags::IN | EventFlags::OUT);
                        return None;
                    }
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
            if !failed {
                conn.write_buf.clear();
                conn.write_pos = 0;
                let _ = self.reactor.borrow_mut().mod_fd(conn.token, EventFlags::IN);
            }
        }
        if failed {
            self.detach_conn(lua, id)
        } else {
            None
        }
    }
    fn shutdown(&mut self) {
        let servers: Vec<ServerEntry> = self.servers.drain().map(|(_, s)| s).collect();
        let conns: Vec<ConnEntry> = self.conns.drain().map(|(_, c)| c).collect();
        self.tokens.clear();
        let mut reactor = self.reactor.borrow_mut();
        for srv in servers {
            reactor.remove_fd(srv.token);
            drop(srv.fd);
            let _ = std::fs::remove_file(&srv.path);
        }
        for conn in conns {
            reactor.remove_fd(conn.token);
        }
    }
}

impl Drop for IpcInner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone)]
pub struct IpcService {
    inner: Rc<RefCell<IpcInner>>,
}

impl IpcService {
    pub fn new(reactor: Rc<RefCell<Reactor>>) -> Self {
        Self {
            inner: Rc::new(RefCell::new(IpcInner {
                reactor,
                conns: HashMap::new(),
                servers: HashMap::new(),
                tokens: HashMap::new(),
                next_conn_id: 1,
                next_server_id: 1,
            })),
        }
    }

    pub fn create_module(&self, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&self.inner);
        let table = lua.create_table()?;

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "connect",
                lua.create_function(move |lua, (path, handlers): (Value, Value)| {
                    let Value::String(path) = path else {
                        return vm::nil_err(lua, "expected a socket path");
                    };
                    let Ok(path_str) = path.to_str() else {
                        return vm::nil_err(lua, "InvalidPath");
                    };
                    let handlers_tbl = match handlers {
                        Value::Table(t) => Some(t),
                        _ => None,
                    };
                    let id = match inner_c.borrow_mut().connect_unix(
                        lua,
                        &path_str,
                        handlers_tbl.as_ref(),
                    ) {
                        Ok(id) => id,
                        Err(msg) => return vm::nil_err(lua, msg),
                    };
                    let conn_tbl = match create_conn_handle(&inner_c, lua, id) {
                        Ok(tbl) => tbl,
                        Err(err) => {
                            if let Some(cb) = inner_c.borrow_mut().detach_conn(lua, id) {
                                remove_rc_key(lua, cb);
                            }
                            return Err(err);
                        }
                    };
                    Ok(MultiValue::from_vec(vec![Value::Table(conn_tbl)]))
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "listen",
                lua.create_function(move |lua, (path, cb): (Value, Value)| {
                    let Value::String(path) = path else {
                        return vm::nil_err(lua, "expected a socket path");
                    };
                    let Value::Function(func) = cb else {
                        return vm::nil_err(lua, "expected on_connect callback");
                    };
                    let Ok(path_str) = path.to_str() else {
                        return vm::nil_err(lua, "InvalidPath");
                    };
                    let id = match inner_c.borrow_mut().listen_unix(lua, &path_str, func) {
                        Ok(id) => id,
                        Err(msg) => return vm::nil_err(lua, msg),
                    };
                    let srv_tbl = match create_server_handle(&inner_c, lua, id) {
                        Ok(tbl) => tbl,
                        Err(err) => {
                            inner_c.borrow_mut().close_server(lua, id);
                            return Err(err);
                        }
                    };
                    Ok(MultiValue::from_vec(vec![Value::Table(srv_tbl)]))
                })?,
            )?;
        }

        Ok(table)
    }

    pub fn handle_event(&self, lua: &Lua, event: ReactorEvent) -> bool {
        let ReactorEvent::Fd { token, flags, .. } = event else {
            return false;
        };

        let kind = {
            let inner = self.inner.borrow();
            inner.tokens.get(&token).copied()
        };
        let Some(kind) = kind else {
            return false;
        };

        match kind {
            IpcTokenKind::Server(server_id) => {
                self.handle_server_accept(lua, server_id);
            }
            IpcTokenKind::Conn(conn_id) => {
                self.handle_conn_io(lua, conn_id, flags);
            }
        }
        true
    }

    fn handle_server_accept(&self, lua: &Lua, server_id: u32) {
        let (accepted_ids, on_connect) = {
            let mut inner = self.inner.borrow_mut();
            let Some(server) = inner.servers.get(&server_id) else {
                return;
            };
            let on_connect = Rc::clone(&server.on_connect);
            let mut ids = Vec::new();
            for _ in 0..MAX_ACCEPT_ITERS {
                let client_fd = match net::accept_with(
                    &inner.servers[&server_id].fd,
                    SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
                ) {
                    Ok(fd) => fd,
                    Err(Errno::INTR) => continue,
                    Err(_) => break,
                };
                match inner.adopt_fd(client_fd, false, None, None) {
                    Ok(cid) => ids.push(cid),
                    Err(_) => break,
                }
            }
            (ids, on_connect)
        };

        let mut iter = accepted_ids.into_iter();
        while let Some(cid) = iter.next() {
            if !self.inner.borrow().servers.contains_key(&server_id) {
                let mut inner = self.inner.borrow_mut();
                if let Some(cb) = inner.detach_conn(lua, cid) {
                    remove_rc_key(lua, cb);
                }
                for rem in iter {
                    if let Some(cb) = inner.detach_conn(lua, rem) {
                        remove_rc_key(lua, cb);
                    }
                }
                break;
            }
            match create_conn_handle(&self.inner, lua, cid) {
                Ok(conn_tbl) => {
                    vm::call_registry(lua, &on_connect, conn_tbl, "ipc.connect");
                }
                Err(_) => {
                    if let Some(cb) = self.inner.borrow_mut().detach_conn(lua, cid) {
                        remove_rc_key(lua, cb);
                    }
                }
            }
        }
        remove_rc_key(lua, on_connect);
    }

    fn handle_conn_io(&self, lua: &Lua, conn_id: u32, flags: EventFlags) {
        let mut chunks = Vec::new();
        let mut on_data: Option<Rc<RegistryKey>> = None;
        let mut on_close: Option<Rc<RegistryKey>> = None;
        let mut detached = false;

        {
            let mut inner = self.inner.borrow_mut();
            if !inner.conns.contains_key(&conn_id) {
                return;
            }

            if flags.intersects(EventFlags::OUT | EventFlags::ERR | EventFlags::HUP) {
                let mut connect_failed = false;
                let mut clear_out_token = None;
                if let Some(conn) = inner.conns.get_mut(&conn_id)
                    && conn.connecting
                {
                    match net::sockopt::socket_error(&conn.fd) {
                        Ok(Ok(())) => {
                            conn.connecting = false;
                            if conn.write_buf.is_empty() {
                                clear_out_token = Some(conn.token);
                            }
                        }
                        _ => connect_failed = true,
                    }
                }
                if let Some(token) = clear_out_token {
                    let _ = inner.reactor.borrow_mut().mod_fd(token, EventFlags::IN);
                }
                if connect_failed {
                    on_close = inner.detach_conn(lua, conn_id);
                    detached = true;
                }
            }

            if !detached && flags.contains(EventFlags::OUT) {
                if let Some(cb) = inner.flush_write(lua, conn_id) {
                    on_close = Some(cb);
                }
                if !inner.conns.contains_key(&conn_id) {
                    detached = true;
                }
            }

            let closing = flags.intersects(EventFlags::HUP | EventFlags::ERR);
            if !detached && (flags.contains(EventFlags::IN) || closing) {
                let mut eof_or_err = false;
                if let Some(conn) = inner.conns.get(&conn_id) {
                    on_data = conn.on_data.clone();
                    let mut buf = [0u8; READ_BUF_SIZE];
                    let mut iters = 0usize;
                    let mut total_bytes = 0usize;
                    let max_iters = if closing {
                        MAX_DRAIN_ITERS
                    } else {
                        MAX_READ_ITERS
                    };
                    while iters < max_iters && total_bytes < MAX_DRAIN_BYTES {
                        match rustix::io::read(&conn.fd, &mut buf) {
                            Ok(0) => {
                                eof_or_err = true;
                                break;
                            }
                            Ok(n) => {
                                total_bytes += n;
                                chunks.push(buf[..n].to_vec());
                                iters += 1;
                            }
                            Err(Errno::INTR) => {
                                iters += 1;
                                continue;
                            }
                            Err(Errno::AGAIN) => break,
                            Err(_) => {
                                eof_or_err = true;
                                break;
                            }
                        }
                    }
                }
                if eof_or_err || closing {
                    on_close = inner.detach_conn(lua, conn_id);
                    detached = true;
                }
            }
        }

        if let Some(cb) = on_data {
            for chunk in chunks {
                if !detached && !self.inner.borrow().conns.contains_key(&conn_id) {
                    break;
                }
                if let Ok(s) = lua.create_string(&chunk) {
                    vm::call_registry(lua, &cb, s, "ipc.data");
                }
            }
            remove_rc_key(lua, cb);
        }

        if let Some(cb) = on_close {
            vm::call_registry(lua, &cb, (), "ipc.close");
            remove_rc_key(lua, cb);
        }
    }

    pub fn shutdown(&self) {
        self.inner.borrow_mut().shutdown();
    }
}

fn create_conn_handle(inner: &Rc<RefCell<IpcInner>>, lua: &Lua, id: u32) -> LuaResult<Table> {
    let handle = lua.create_table()?;

    {
        let inner_c = Rc::clone(inner);
        handle.set(
            "write",
            lua.create_function(move |lua, (_self, data): (Value, Value)| {
                let Value::String(data) = data else {
                    return Ok(false);
                };
                let (ok, on_close) = inner_c
                    .borrow_mut()
                    .enqueue_write(lua, id, &data.as_bytes());
                if let Some(cb) = on_close {
                    vm::call_registry(lua, &cb, (), "ipc.close");
                    remove_rc_key(lua, cb);
                }
                Ok(ok)
            })?,
        )?;
    }

    {
        let inner_c = Rc::clone(inner);
        handle.set(
            "on_data",
            lua.create_function(move |lua, (_self, cb): (Value, Value)| {
                let mut inner = inner_c.borrow_mut();
                if let Some(conn) = inner.conns.get_mut(&id) {
                    let next = match cb {
                        Value::Function(f) => lua.create_registry_value(f).ok().map(Rc::new),
                        _ => None,
                    };
                    if let Some(old) = std::mem::replace(&mut conn.on_data, next) {
                        remove_rc_key(lua, old);
                    }
                }
                Ok(())
            })?,
        )?;
    }

    {
        let inner_c = Rc::clone(inner);
        handle.set(
            "on_close",
            lua.create_function(move |lua, (_self, cb): (Value, Value)| {
                let mut inner = inner_c.borrow_mut();
                if let Some(conn) = inner.conns.get_mut(&id) {
                    let next = match cb {
                        Value::Function(f) => lua.create_registry_value(f).ok().map(Rc::new),
                        _ => None,
                    };
                    if let Some(old) = std::mem::replace(&mut conn.on_close, next) {
                        remove_rc_key(lua, old);
                    }
                }
                Ok(())
            })?,
        )?;
    }

    {
        let inner_c = Rc::clone(inner);
        handle.set(
            "close",
            lua.create_function(move |lua, _self: Value| {
                let on_close = inner_c.borrow_mut().detach_conn(lua, id);
                if let Some(cb) = on_close {
                    vm::call_registry(lua, &cb, (), "ipc.close");
                    remove_rc_key(lua, cb);
                }
                Ok(())
            })?,
        )?;
    }

    Ok(handle)
}

fn create_server_handle(inner: &Rc<RefCell<IpcInner>>, lua: &Lua, id: u32) -> LuaResult<Table> {
    let handle = lua.create_table()?;
    let inner_c = Rc::clone(inner);
    handle.set(
        "close",
        lua.create_function(move |lua, _self: Value| {
            inner_c.borrow_mut().close_server(lua, id);
            Ok(())
        })?,
    )?;
    Ok(handle)
}

fn unix_socket() -> Result<OwnedFd, String> {
    net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .map_err(|_| "SocketFailed".to_string())
}

fn is_socket_alive(addr: &SocketAddrUnix) -> bool {
    let Ok(probe) = unix_socket() else {
        return true;
    };
    match net::connect(&probe, addr) {
        Ok(()) | Err(Errno::INPROGRESS | Errno::AGAIN | Errno::ISCONN) => true,
        Err(Errno::CONNREFUSED | Errno::NOENT) => false,
        Err(_) => true,
    }
}

fn make_unix_addr(path: &str) -> Result<SocketAddrUnix, String> {
    if path.as_bytes().contains(&0) {
        return Err("InvalidPath".to_string());
    }
    SocketAddrUnix::new(path).map_err(|_| "PathTooLong".to_string())
}
