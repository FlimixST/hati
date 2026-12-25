use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::rc::Rc;

use mlua::{Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};
use rustix::event::epoll::EventFlags;
use rustix::io::Errno;

use crate::runtime::{FdToken, Reactor, ReactorEvent, vm};

const MAX_EXEC_CAPTURE: usize = 4 * 1024 * 1024;
const READ_BUF_SIZE: usize = 8192;
const MAX_READ_ITERS: usize = 64;

#[derive(Clone, Copy)]
enum WatchKind {
    Stdout,
    Stderr,
    Stdin,
    Pidfd,
}

struct ChildEntry {
    pid: libc::pid_t,
    pidfd: Option<OwnedFd>,
    stdin_fd: Option<OwnedFd>,
    stdout_fd: Option<OwnedFd>,
    stderr_fd: Option<OwnedFd>,
    pid_token: Option<FdToken>,
    stdin_token: Option<FdToken>,
    stdout_token: Option<FdToken>,
    stderr_token: Option<FdToken>,
    on_stdout: Option<Rc<RegistryKey>>,
    on_stderr: Option<Rc<RegistryKey>>,
    on_exit: Option<Rc<RegistryKey>>,
    exec_mode: bool,
    exec_stdout: Vec<u8>,
    exec_stderr: Vec<u8>,
    stdin_buf: Vec<u8>,
    stdin_pos: usize,
}

struct ProcessInner {
    reactor: Rc<RefCell<Reactor>>,
    children: HashMap<u32, ChildEntry>,
    tokens: HashMap<FdToken, (u32, WatchKind)>,
    next_id: u32,
}

impl ProcessInner {
    fn spawn_internal(
        &mut self,
        lua: &Lua,
        argv_val: Value,
        opts_val: Option<Table>,
        exec_cb: Option<mlua::Function>,
    ) -> Result<u32, String> {
        let argv = parse_argv(argv_val)?;

        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        apply_cwd(&mut cmd, opts_val.as_ref());

        let mut child = cmd.spawn().map_err(|err| err.to_string())?;
        let pid = child.id() as libc::pid_t;
        let stdin_fd: OwnedFd = child.stdin.take().ok_or("PipeFailed")?.into();
        let stdout_fd: OwnedFd = child.stdout.take().ok_or("PipeFailed")?.into();
        let stderr_fd: OwnedFd = child.stderr.take().ok_or("PipeFailed")?.into();

        set_nonblocking(stdin_fd.as_raw_fd());
        set_nonblocking(stdout_fd.as_raw_fd());
        set_nonblocking(stderr_fd.as_raw_fd());

        // SAFETY: SYS_pidfd_open takes a valid pid and flags=0; kernel sets O_CLOEXEC.
        let pidfd_raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0 as libc::c_uint) }
            as libc::c_int;
        if pidfd_raw < 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("PidfdFailed".to_string());
        }
        // SAFETY: pidfd_raw is a newly created fd owned by us.
        let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd_raw) };

        let exec_mode = exec_cb.is_some();
        let on_stdout = if !exec_mode {
            read_hook(lua, opts_val.as_ref(), "stdout")
        } else {
            None
        };
        let on_stderr = if !exec_mode {
            read_hook(lua, opts_val.as_ref(), "stderr")
        } else {
            None
        };
        let on_exit = if let Some(cb) = exec_cb {
            Some(Rc::new(
                lua.create_registry_value(cb).map_err(|e| e.to_string())?,
            ))
        } else {
            read_hook(lua, opts_val.as_ref(), "exit")
        };

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }

        let (pid_token, stdout_token, stderr_token) = {
            let mut reactor = self.reactor.borrow_mut();
            let pt = match reactor.add_fd(pidfd.as_raw_fd(), EventFlags::IN) {
                Ok(t) => t,
                Err(e) => {
                    reap_kill(pid);
                    return Err(e.to_string());
                }
            };
            let ot = match reactor.add_fd(stdout_fd.as_raw_fd(), EventFlags::IN) {
                Ok(t) => t,
                Err(e) => {
                    reactor.remove_fd(pt);
                    reap_kill(pid);
                    return Err(e.to_string());
                }
            };
            let et = match reactor.add_fd(stderr_fd.as_raw_fd(), EventFlags::IN) {
                Ok(t) => t,
                Err(e) => {
                    reactor.remove_fd(ot);
                    reactor.remove_fd(pt);
                    reap_kill(pid);
                    return Err(e.to_string());
                }
            };
            (pt, ot, et)
        };

        self.tokens.insert(pid_token, (id, WatchKind::Pidfd));
        self.tokens.insert(stdout_token, (id, WatchKind::Stdout));
        self.tokens.insert(stderr_token, (id, WatchKind::Stderr));

        self.children.insert(
            id,
            ChildEntry {
                pid,
                pidfd: Some(pidfd),
                stdin_fd: Some(stdin_fd),
                stdout_fd: Some(stdout_fd),
                stderr_fd: Some(stderr_fd),
                pid_token: Some(pid_token),
                stdin_token: None,
                stdout_token: Some(stdout_token),
                stderr_token: Some(stderr_token),
                on_stdout,
                on_stderr,
                on_exit,
                exec_mode,
                exec_stdout: Vec::new(),
                exec_stderr: Vec::new(),
                stdin_buf: Vec::new(),
                stdin_pos: 0,
            },
        );
        Ok(id)
    }

    fn enqueue_stdin(&mut self, id: u32, data: &[u8]) -> bool {
        let Some(child) = self.children.get_mut(&id) else {
            return false;
        };
        if child.stdin_fd.is_none() {
            return false;
        }
        if data.is_empty() {
            return true;
        }
        if child.stdin_pos == child.stdin_buf.len() {
            child.stdin_buf.clear();
            child.stdin_pos = 0;
        }
        child.stdin_buf.extend_from_slice(data);
        self.flush_stdin(id);
        self.children
            .get(&id)
            .map(|c| c.stdin_fd.is_some())
            .unwrap_or(false)
    }

    fn flush_stdin(&mut self, id: u32) {
        let Some(child) = self.children.get_mut(&id) else {
            return;
        };
        while child.stdin_pos < child.stdin_buf.len() {
            let Some(fd) = child.stdin_fd.as_ref() else {
                return;
            };
            let slice = &child.stdin_buf[child.stdin_pos..];
            match rustix::io::write(fd, slice) {
                Ok(n) => child.stdin_pos += n,
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => {
                    if child.stdin_token.is_none()
                        && let Ok(tok) = self
                            .reactor
                            .borrow_mut()
                            .add_fd(fd.as_raw_fd(), EventFlags::OUT)
                    {
                        child.stdin_token = Some(tok);
                        self.tokens.insert(tok, (id, WatchKind::Stdin));
                    }
                    return;
                }
                Err(_) => {
                    self.close_stdin(id);
                    return;
                }
            }
        }
        child.stdin_buf.clear();
        child.stdin_pos = 0;
        if let Some(tok) = child.stdin_token.take() {
            self.tokens.remove(&tok);
            self.reactor.borrow_mut().remove_fd(tok);
        }
    }

    fn close_stdin(&mut self, id: u32) {
        let Some(child) = self.children.get_mut(&id) else {
            return;
        };
        if let Some(tok) = child.stdin_token.take() {
            self.tokens.remove(&tok);
            self.reactor.borrow_mut().remove_fd(tok);
        }
        child.stdin_fd = None;
        child.stdin_buf.clear();
        child.stdin_pos = 0;
    }

    fn kill_child(&self, id: u32, signal: i32) {
        let Some(child) = self.children.get(&id) else {
            return;
        };
        if let Some(pidfd) = &child.pidfd {
            // SAFETY: pidfd is a valid open pidfd and signal is in 1..=63.
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    pidfd.as_raw_fd(),
                    signal,
                    std::ptr::null::<libc::c_void>(),
                    0 as libc::c_uint,
                );
            }
        }
    }

    fn drain_pipe(
        &mut self,
        id: u32,
        is_stdout: bool,
    ) -> (Option<Rc<RegistryKey>>, Vec<Vec<u8>>) {
        let mut chunks = Vec::new();
        let Some(child) = self.children.get_mut(&id) else {
            return (None, chunks);
        };
        let mut buf = [0u8; READ_BUF_SIZE];
        let mut close_now = false;

        for _ in 0..MAX_READ_ITERS {
            let fd_opt = if is_stdout {
                child.stdout_fd.as_ref()
            } else {
                child.stderr_fd.as_ref()
            };
            let Some(fd) = fd_opt else { break };

            match rustix::io::read(fd, &mut buf) {
                Ok(0) => {
                    close_now = true;
                    break;
                }
                Ok(n) => {
                    let data = &buf[..n];
                    if child.exec_mode {
                        let target = if is_stdout {
                            &mut child.exec_stdout
                        } else {
                            &mut child.exec_stderr
                        };
                        if target.len() + data.len() <= MAX_EXEC_CAPTURE {
                            target.extend_from_slice(data);
                        }
                    } else {
                        chunks.push(data.to_vec());
                    }
                }
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => break,
                Err(_) => {
                    close_now = true;
                    break;
                }
            }
        }

        let cb = if child.exec_mode {
            None
        } else if is_stdout {
            child.on_stdout.clone()
        } else {
            child.on_stderr.clone()
        };

        if close_now {
            let tok = if is_stdout {
                child.stdout_fd = None;
                child.stdout_token.take()
            } else {
                child.stderr_fd = None;
                child.stderr_token.take()
            };
            if let Some(tok) = tok {
                self.tokens.remove(&tok);
                self.reactor.borrow_mut().remove_fd(tok);
            }
        }

        (cb, chunks)
    }

    fn cleanup_and_reap(&mut self, id: u32) -> Option<ExitDispatch> {
        let (out_cb, out_chunks) = self.drain_pipe(id, true);
        let (err_cb, err_chunks) = self.drain_pipe(id, false);

        let mut child = self.children.remove(&id)?;
        {
            let mut reactor = self.reactor.borrow_mut();
            for tok in [
                child.pid_token.take(),
                child.stdin_token.take(),
                child.stdout_token.take(),
                child.stderr_token.take(),
            ]
            .into_iter()
            .flatten()
            {
                self.tokens.remove(&tok);
                reactor.remove_fd(tok);
            }
        }
        child.pidfd = None;
        child.stdin_fd = None;
        child.stdout_fd = None;
        child.stderr_fd = None;

        let mut status: libc::c_int = 0;
        let mut exited_ok = false;
        for _ in 0..8 {
            // SAFETY: pid is a live/zombie child owned by this process.
            let rc = unsafe { libc::waitpid(child.pid, &mut status, 0) };
            if rc >= 0 {
                exited_ok = true;
                break;
            }
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }

        Some(ExitDispatch {
            out_cb,
            out_chunks,
            err_cb,
            err_chunks,
            on_exit: child.on_exit,
            exec_mode: child.exec_mode,
            exec_stdout: child.exec_stdout,
            exec_stderr: child.exec_stderr,
            exited_ok,
            status,
        })
    }
}

struct ExitDispatch {
    out_cb: Option<Rc<RegistryKey>>,
    out_chunks: Vec<Vec<u8>>,
    err_cb: Option<Rc<RegistryKey>>,
    err_chunks: Vec<Vec<u8>>,
    on_exit: Option<Rc<RegistryKey>>,
    exec_mode: bool,
    exec_stdout: Vec<u8>,
    exec_stderr: Vec<u8>,
    exited_ok: bool,
    status: libc::c_int,
}

pub struct ProcessService {
    inner: Rc<RefCell<ProcessInner>>,
}

impl ProcessService {
    pub fn new(reactor: Rc<RefCell<Reactor>>) -> Self {
        Self {
            inner: Rc::new(RefCell::new(ProcessInner {
                reactor,
                children: HashMap::new(),
                tokens: HashMap::new(),
                next_id: 1,
            })),
        }
    }

    pub fn create_module(this: Rc<RefCell<Self>>, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&this.borrow().inner);
        let table = lua.create_table()?;

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "spawn",
                lua.create_function(move |lua, (argv, opts): (Value, Value)| {
                    let opts_tbl = match opts {
                        Value::Table(t) => Some(t),
                        _ => None,
                    };
                    let detached = opts_tbl
                        .as_ref()
                        .and_then(|t| t.get::<Value>("detached").ok())
                        .is_some_and(|v| matches!(v, Value::Boolean(true)));
                    if detached {
                        if let Err(msg) = spawn_detached(argv, opts_tbl.as_ref()) {
                            return vm::nil_err(lua, msg);
                        }
                        return Ok(MultiValue::from_vec(vec![Value::Boolean(true)]));
                    }
                    let id = match inner_c.borrow_mut().spawn_internal(lua, argv, opts_tbl, None) {
                        Ok(id) => id,
                        Err(msg) => return vm::nil_err(lua, msg),
                    };
                    let handle = create_child_handle(&inner_c, lua, id)?;
                    Ok(MultiValue::from_vec(vec![Value::Table(handle)]))
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "exec",
                lua.create_function(move |lua, (argv, cb): (Value, Value)| {
                    let Value::Function(func) = cb else {
                        return vm::nil_err(lua, "expected callback");
                    };
                    if let Err(msg) = inner_c
                        .borrow_mut()
                        .spawn_internal(lua, argv, None, Some(func))
                    {
                        return vm::nil_err(lua, msg);
                    }
                    Ok(MultiValue::from_vec(vec![Value::Boolean(true)]))
                })?,
            )?;
        }

        Ok(table)
    }

    pub fn handle_event(&mut self, lua: &Lua, event: ReactorEvent) -> bool {
        let ReactorEvent::Fd { token, .. } = event else {
            return false;
        };

        let target = {
            let inner = self.inner.borrow();
            inner.tokens.get(&token).copied()
        };
        let Some((id, kind)) = target else {
            return false;
        };

        match kind {
            WatchKind::Stdin => {
                self.inner.borrow_mut().flush_stdin(id);
            }
            WatchKind::Stdout => {
                let (cb, chunks) = self.inner.borrow_mut().drain_pipe(id, true);
                deliver_pipe_chunks(lua, cb.as_deref(), &chunks);
            }
            WatchKind::Stderr => {
                let (cb, chunks) = self.inner.borrow_mut().drain_pipe(id, false);
                deliver_pipe_chunks(lua, cb.as_deref(), &chunks);
            }
            WatchKind::Pidfd => {
                // Release the borrow before callbacks can spawn the next process.
                let dispatch = self.inner.borrow_mut().cleanup_and_reap(id);
                if let Some(dispatch) = dispatch {
                    deliver_pipe_chunks(lua, dispatch.out_cb.as_deref(), &dispatch.out_chunks);
                    deliver_pipe_chunks(lua, dispatch.err_cb.as_deref(), &dispatch.err_chunks);
                    deliver_exit(lua, dispatch);
                }
            }
        }
        true
    }

    pub fn shutdown(&mut self) {
        let mut inner = self.inner.borrow_mut();
        let children: Vec<ChildEntry> = inner.children.drain().map(|(_, c)| c).collect();
        inner.tokens.clear();
        let mut reactor = inner.reactor.borrow_mut();
        for child in children {
            for tok in [
                child.pid_token,
                child.stdin_token,
                child.stdout_token,
                child.stderr_token,
            ]
            .into_iter()
            .flatten()
            {
                reactor.remove_fd(tok);
            }
            reap_kill(child.pid);
        }
    }
}

fn create_child_handle(
    inner: &Rc<RefCell<ProcessInner>>,
    lua: &Lua,
    id: u32,
) -> LuaResult<Table> {
    let handle = lua.create_table()?;

    {
        let inner_c = Rc::clone(inner);
        handle.set(
            "write",
            lua.create_function(move |_, (_self, data): (Value, Value)| {
                let Value::String(data) = data else {
                    return Ok(false);
                };
                Ok(inner_c.borrow_mut().enqueue_stdin(id, &data.as_bytes()))
            })?,
        )?;
    }

    {
        let inner_c = Rc::clone(inner);
        handle.set(
            "close_stdin",
            lua.create_function(move |_, _self: Value| {
                inner_c.borrow_mut().close_stdin(id);
                Ok(())
            })?,
        )?;
    }

    {
        let inner_c = Rc::clone(inner);
        handle.set(
            "kill",
            lua.create_function(move |_, (_self, sig): (Value, Value)| {
                let sig = match sig {
                    Value::Integer(i) if (1..=63).contains(&i) => i,
                    Value::Number(f) if f.is_finite() && (1.0..=63.0).contains(&f) => f as i32,
                    _ => libc::SIGTERM,
                };
                inner_c.borrow().kill_child(id, sig);
                Ok(())
            })?,
        )?;
    }

    Ok(handle)
}

fn deliver_pipe_chunks(lua: &Lua, cb: Option<&RegistryKey>, chunks: &[Vec<u8>]) {
    let Some(cb) = cb else { return };
    for chunk in chunks {
        if let Ok(s) = lua.create_string(chunk) {
            vm::call_registry(lua, cb, s, "process.pipe");
        }
    }
}

fn deliver_exit(lua: &Lua, dispatch: ExitDispatch) {
    if !dispatch.exited_ok {
        return;
    }
    let Some(on_exit) = dispatch.on_exit else {
        return;
    };

    if dispatch.exec_mode {
        let ok = libc::WIFEXITED(dispatch.status) && libc::WEXITSTATUS(dispatch.status) == 0;
        let Ok(tbl) = lua.create_table_with_capacity(0, 4) else {
            return;
        };
        if libc::WIFEXITED(dispatch.status) {
            let _ = tbl.set("code", libc::WEXITSTATUS(dispatch.status));
        } else {
            let _ = tbl.set("signal", libc::WTERMSIG(dispatch.status));
        }
        if let Ok(s) = lua.create_string(&dispatch.exec_stdout) {
            let _ = tbl.set("stdout", s);
        }
        if let Ok(s) = lua.create_string(&dispatch.exec_stderr) {
            let _ = tbl.set("stderr", s);
        }
        vm::call_registry(lua, &on_exit, (ok, tbl), "process.exec");
    } else if libc::WIFEXITED(dispatch.status) {
        let code = libc::WEXITSTATUS(dispatch.status);
        vm::call_registry(lua, &on_exit, (code, Value::Nil), "process.exit");
    } else {
        let sig = libc::WTERMSIG(dispatch.status);
        vm::call_registry(lua, &on_exit, (Value::Nil, sig), "process.exit");
    }
}

fn parse_argv(argv_val: Value) -> Result<Vec<String>, String> {
    let Value::Table(argv_tbl) = argv_val else {
        return Err("ExpectedArgv".to_string());
    };
    let len = argv_tbl.raw_len();
    if len < 1 {
        return Err("ExpectedArgv".to_string());
    }

    let mut argv = Vec::with_capacity(len);
    for i in 1..=len {
        let val = argv_tbl.raw_get::<Value>(i).map_err(|_| "ExpectedArgv")?;
        let Value::String(s) = val else {
            return Err("ExpectedArgv".to_string());
        };
        let text = s.to_str().map_err(|_| "ExpectedArgv")?;
        argv.push(text.to_string());
    }
    Ok(argv)
}

fn apply_cwd(cmd: &mut Command, opts_val: Option<&Table>) {
    if let Some(opts) = opts_val
        && let Ok(Value::String(cwd)) = opts.get::<Value>("cwd")
        && let Ok(dir) = cwd.to_str()
    {
        cmd.current_dir(&*dir);
    }
}

fn spawn_detached(argv_val: Value, opts_val: Option<&Table>) -> Result<(), String> {
    let argv = parse_argv(argv_val)?;
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    apply_cwd(&mut cmd, opts_val);

    // Double-fork in a new session so init reaps the grandchild and shutdown never kills it.
    // SAFETY: setsid, fork, and _exit are async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            match libc::fork() {
                -1 => Err(std::io::Error::last_os_error()),
                0 => Ok(()),
                _ => libc::_exit(0),
            }
        });
    }

    let mut child = cmd.spawn().map_err(|err| err.to_string())?;
    let _ = child.wait();
    Ok(())
}

fn read_hook(lua: &Lua, opts: Option<&Table>, name: &str) -> Option<Rc<RegistryKey>> {
    let tbl = opts?;
    let Ok(Value::Function(func)) = tbl.get::<Value>(name) else {
        return None;
    };
    lua.create_registry_value(func).ok().map(Rc::new)
}

fn set_nonblocking(fd: RawFd) {
    // SAFETY: fd is a valid open descriptor owned by us.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

fn reap_kill(pid: libc::pid_t) {
    // SAFETY: pid is a child process spawned by us.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
        let mut status: libc::c_int = 0;
        for _ in 0..8 {
            if libc::waitpid(pid, &mut status, 0) >= 0 {
                break;
            }
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
    }
}
