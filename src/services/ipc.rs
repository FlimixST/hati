use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;
use std::rc::Rc;

use mlua::{Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};
use rustix::event::epoll::EventFlags;
use rustix::io::Errno;

use crate::runtime::{FdToken, Reactor, ReactorEvent, vm};

const MAX_WRITE_BUF: usize = 4 * 1024 * 1024;
const READ_BUF_SIZE: usize = 8192;
const MAX_READ_ITERS: usize = 64;
const MAX_ACCEPT_ITERS: usize = 32;

#[derive(Clone, Copy)]
enum IpcTokenKind {
    Conn(u32),
    Server(u32),
}

struct ConnEntry {
    fd: OwnedFd,
    token: FdToken,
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
        on_data: Option<Rc<RegistryKey>>,
        on_close: Option<Rc<RegistryKey>>,
    ) -> Result<u32, String> {
        let token = self
            .reactor
            .borrow_mut()
            .add_fd(fd.as_raw_fd(), EventFlags::IN)
            .map_err(|e| e.to_string())?;

        let id = self.next_conn_id;
        self.next_conn_id = self.next_conn_id.wrapping_add(1);
        if self.next_conn_id == 0 {
            self.next_conn_id = 1;
        }

        self.tokens.insert(token, IpcTokenKind::Conn(id));
        self.conns.insert(
            id,
            ConnEntry {
                fd,
                token,
                on_data,
                on_close,
                write_buf: Vec::new(),
                write_pos: 0,
            },
        );
        Ok(id)
    }

    fn connect_unix(&mut self, lua: &Lua, path: &str, handlers: Option<&Table>) -> Result<u32, String> {
        let (addr, addr_len) = make_unix_addr(path)?;
        // SAFETY: socket returns a new fd or -1.
        let raw_fd = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                0,
            )
        };
        if raw_fd < 0 {
            return Err("SocketFailed".to_string());
        }
        // SAFETY: raw_fd is newly created and owned by us.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        // SAFETY: addr is a valid sockaddr_un initialized with addr_len bytes.
        let rc = unsafe {
            libc::connect(
                fd.as_raw_fd(),
                (&addr as *const libc::sockaddr_un).cast(),
                addr_len,
            )
        };
        if rc < 0 {
            let err = std::io::Error::last_os_error().raw_os_error();
            if err != Some(libc::EINPROGRESS) && err != Some(libc::EAGAIN) {
                return Err("ConnectFailed".to_string());
            }
        }

        let on_data = read_hook(lua, handlers, "data");
        let on_close = read_hook(lua, handlers, "close");
        self.adopt_fd(fd, on_data, on_close)
    }

    fn listen_unix(
        &mut self,
        lua: &Lua,
        path: &str,
        on_connect: mlua::Function,
    ) -> Result<u32, String> {
        let (addr, addr_len) = make_unix_addr(path)?;

        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_socket() {
                return Err("PathExists".to_string());
            }
            let _ = std::fs::remove_file(path);
        }

        // SAFETY: socket returns a new fd or -1.
        let raw_fd = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                0,
            )
        };
        if raw_fd < 0 {
            return Err("SocketFailed".to_string());
        }
        // SAFETY: raw_fd is newly created and owned by us.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        // SAFETY: addr is a valid sockaddr_un.
        if unsafe {
            libc::bind(
                fd.as_raw_fd(),
                (&addr as *const libc::sockaddr_un).cast(),
                addr_len,
            )
        } < 0
        {
            return Err("BindFailed".to_string());
        }
        // SAFETY: fd is bound and valid.
        if unsafe { libc::listen(fd.as_raw_fd(), 32) } < 0 {
            return Err("ListenFailed".to_string());
        }

        let key = Rc::new(
            lua.create_registry_value(on_connect)
                .map_err(|e| e.to_string())?,
        );
        let token = self
            .reactor
            .borrow_mut()
            .add_fd(fd.as_raw_fd(), EventFlags::IN)
            .map_err(|e| e.to_string())?;

        let id = self.next_server_id;
        self.next_server_id = self.next_server_id.wrapping_add(1);
        if self.next_server_id == 0 {
            self.next_server_id = 1;
        }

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

    fn detach_conn(&mut self, id: u32) -> Option<Rc<RegistryKey>> {
        let conn = self.conns.remove(&id)?;
        self.tokens.remove(&conn.token);
        self.reactor.borrow_mut().remove_fd(conn.token);
        conn.on_close
    }

    fn close_server(&mut self, id: u32) {
        let Some(srv) = self.servers.remove(&id) else {
            return;
        };
        self.tokens.remove(&srv.token);
        self.reactor.borrow_mut().remove_fd(srv.token);
        drop(srv.fd);
        let _ = std::fs::remove_file(&srv.path);
    }

    /// Returns `(ok, optional_on_close_if_closed)`.
    fn enqueue_write(&mut self, id: u32, data: &[u8]) -> (bool, Option<Rc<RegistryKey>>) {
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
        }
        conn.write_buf.extend_from_slice(data);
        let on_close = self.flush_write(id);
        let alive = self.conns.contains_key(&id);
        (alive, on_close)
    }

    /// Flushes pending bytes; detaches connection and returns its `on_close` callback on error.
    fn flush_write(&mut self, id: u32) -> Option<Rc<RegistryKey>> {
        let mut failed = false;
        if let Some(conn) = self.conns.get_mut(&id) {
            while conn.write_pos < conn.write_buf.len() {
                let slice = &conn.write_buf[conn.write_pos..];
                match rustix::io::write(&conn.fd, slice) {
                    Ok(n) => conn.write_pos += n,
                    Err(Errno::INTR) => continue,
                    Err(Errno::AGAIN) => {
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
                let _ = self
                    .reactor
                    .borrow_mut()
                    .mod_fd(conn.token, EventFlags::IN);
            }
        }
        if failed {
            self.detach_conn(id)
        } else {
            None
        }
    }
}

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

    pub fn create_module(this: Rc<RefCell<Self>>, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&this.borrow().inner);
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
                    let conn_tbl = create_conn_handle(&inner_c, lua, id)?;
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
                    let srv_tbl = create_server_handle(&inner_c, lua, id)?;
                    Ok(MultiValue::from_vec(vec![Value::Table(srv_tbl)]))
                })?,
            )?;
        }

        Ok(table)
    }

    pub fn handle_event(&mut self, lua: &Lua, event: ReactorEvent) -> bool {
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

    fn handle_server_accept(&mut self, lua: &Lua, server_id: u32) {
        let (accepted_ids, on_connect) = {
            let mut inner = self.inner.borrow_mut();
            let Some((raw_fd, on_connect)) = inner
                .servers
                .get(&server_id)
                .map(|s| (s.fd.as_raw_fd(), Rc::clone(&s.on_connect)))
            else {
                return;
            };

            let mut ids = Vec::new();
            for _ in 0..MAX_ACCEPT_ITERS {
                // SAFETY: raw_fd is a valid listening socket fd.
                let client_raw = unsafe {
                    libc::accept4(
                        raw_fd,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                    )
                };
                if client_raw < 0 {
                    let err = std::io::Error::last_os_error().raw_os_error();
                    if err == Some(libc::EINTR) {
                        continue;
                    }
                    break;
                }
                // SAFETY: client_raw is a newly accepted fd owned by us.
                let client_fd = unsafe { OwnedFd::from_raw_fd(client_raw) };
                match inner.adopt_fd(client_fd, None, None) {
                    Ok(cid) => ids.push(cid),
                    Err(_) => break,
                }
            }
            (ids, on_connect)
        };

        for cid in accepted_ids {
            if !self.inner.borrow().servers.contains_key(&server_id) {
                break;
            }
            if let Ok(conn_tbl) = create_conn_handle(&self.inner, lua, cid) {
                vm::call_registry(lua, &on_connect, conn_tbl, "ipc.connect");
            }
        }
    }

    fn handle_conn_io(&mut self, lua: &Lua, conn_id: u32, flags: EventFlags) {
        let mut chunks = Vec::new();
        let mut on_data: Option<Rc<RegistryKey>> = None;
        let mut on_close: Option<Rc<RegistryKey>> = None;
        let mut detached = false;

        {
            let mut inner = self.inner.borrow_mut();
            if !inner.conns.contains_key(&conn_id) {
                return;
            }

            if flags.contains(EventFlags::OUT) {
                if let Some(cb) = inner.flush_write(conn_id) {
                    on_close = Some(cb);
                }
                if !inner.conns.contains_key(&conn_id) {
                    detached = true;
                }
            }

            if !detached && flags.contains(EventFlags::IN) {
                let mut eof_or_err = false;
                if let Some(conn) = inner.conns.get(&conn_id) {
                    on_data = conn.on_data.clone();
                    let mut buf = [0u8; READ_BUF_SIZE];
                    for _ in 0..MAX_READ_ITERS {
                        match rustix::io::read(&conn.fd, &mut buf) {
                            Ok(0) => {
                                eof_or_err = true;
                                break;
                            }
                            Ok(n) => chunks.push(buf[..n].to_vec()),
                            Err(Errno::INTR) => continue,
                            Err(Errno::AGAIN) => break,
                            Err(_) => {
                                eof_or_err = true;
                                break;
                            }
                        }
                    }
                }
                if eof_or_err {
                    on_close = inner.detach_conn(conn_id);
                    detached = true;
                }
            }

            if !detached && flags.intersects(EventFlags::HUP | EventFlags::ERR) {
                on_close = inner.detach_conn(conn_id);
                detached = true;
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
        }

        if let Some(cb) = on_close {
            vm::call_registry(lua, &cb, (), "ipc.close");
        }
    }

    pub fn shutdown(&mut self) {
        let mut inner = self.inner.borrow_mut();
        let servers: Vec<ServerEntry> = inner.servers.drain().map(|(_, s)| s).collect();
        let conns: Vec<ConnEntry> = inner.conns.drain().map(|(_, c)| c).collect();
        inner.tokens.clear();
        let mut reactor = inner.reactor.borrow_mut();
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
                let (ok, on_close) = inner_c.borrow_mut().enqueue_write(id, &data.as_bytes());
                if let Some(cb) = on_close {
                    vm::call_registry(lua, &cb, (), "ipc.close");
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
                    conn.on_data = match cb {
                        Value::Function(f) => lua.create_registry_value(f).ok().map(Rc::new),
                        _ => None,
                    };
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
                    conn.on_close = match cb {
                        Value::Function(f) => lua.create_registry_value(f).ok().map(Rc::new),
                        _ => None,
                    };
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
                let on_close = inner_c.borrow_mut().detach_conn(id);
                if let Some(cb) = on_close {
                    vm::call_registry(lua, &cb, (), "ipc.close");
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
        lua.create_function(move |_, _self: Value| {
            inner_c.borrow_mut().close_server(id);
            Ok(())
        })?,
    )?;
    Ok(handle)
}

fn make_unix_addr(path: &str) -> Result<(libc::sockaddr_un, libc::socklen_t), String> {
    let bytes = path.as_bytes();
    if bytes.contains(&0) {
        return Err("InvalidPath".to_string());
    }
    // SAFETY: zeroed sockaddr_un is valid.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() + 1 > addr.sun_path.len() {
        return Err("PathTooLong".to_string());
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (i, &b) in bytes.iter().enumerate() {
        addr.sun_path[i] = b as libc::c_char;
    }
    Ok((addr, std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t))
}

fn read_hook(lua: &Lua, opts: Option<&Table>, name: &str) -> Option<Rc<RegistryKey>> {
    let tbl = opts?;
    let Ok(Value::Function(func)) = tbl.get::<Value>(name) else {
        return None;
    };
    lua.create_registry_value(func).ok().map(Rc::new)
}
