use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};
use rustix::event::epoll::EventFlags;
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::Errno;

use crate::runtime::{FdToken, Reactor, ReactorEvent, args, vm};
use crate::services::{lua_to_i64, next_id, read_hook, remove_rc_key};

const MAX_EXEC_CAPTURE: usize = 4 * 1024 * 1024;
const MAX_STDIN_BUF: usize = 4 * 1024 * 1024;
const READ_BUF_SIZE: usize = 8192;
const MAX_READ_ITERS: usize = 64;
const MAX_DRAIN_ITERS: usize = 2048;
const MAX_DRAIN_BYTES: usize = 16 * 1024 * 1024;
const REAP_POLL_MAX: Duration = Duration::from_millis(100);
const REAP_POLL_STEP: Duration = Duration::from_millis(5);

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
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("PipeFailed".to_string());
        };
        let stdin_fd: OwnedFd = stdin.into();
        let stdout_fd: OwnedFd = stdout.into();
        let stderr_fd: OwnedFd = stderr.into();

        set_nonblocking(&stdin_fd);
        set_nonblocking(&stdout_fd);
        set_nonblocking(&stderr_fd);

        // SAFETY: SYS_pidfd_open takes a valid pid and flags=0; kernel sets O_CLOEXEC.
        let pidfd_raw =
            unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0 as libc::c_uint) } as libc::c_int;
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
            match lua.create_registry_value(cb) {
                Ok(key) => Some(Rc::new(key)),
                Err(e) => {
                    if let Some(k) = on_stdout {
                        remove_rc_key(lua, k);
                    }
                    if let Some(k) = on_stderr {
                        remove_rc_key(lua, k);
                    }
                    reap_kill(pid);
                    return Err(e.to_string());
                }
            }
        } else {
            read_hook(lua, opts_val.as_ref(), "exit")
        };

        let id = next_id(&mut self.next_id);

        let add_result = {
            let mut reactor = self.reactor.borrow_mut();
            (|| -> Result<(FdToken, FdToken, FdToken), String> {
                // SAFETY: pidfd, stdout_fd, stderr_fd stay owned by ChildEntry until removed from reactor.
                let pt = unsafe {
                    reactor
                        .add_fd(pidfd.as_raw_fd(), EventFlags::IN)
                        .map_err(|e| e.to_string())?
                };
                // SAFETY: stdout_fd stays owned by ChildEntry until removed from reactor.
                let ot = match unsafe { reactor.add_fd(stdout_fd.as_raw_fd(), EventFlags::IN) } {
                    Ok(t) => t,
                    Err(e) => {
                        reactor.remove_fd(pt);
                        return Err(e.to_string());
                    }
                };
                // SAFETY: stderr_fd stays owned by ChildEntry until removed from reactor.
                let et = match unsafe { reactor.add_fd(stderr_fd.as_raw_fd(), EventFlags::IN) } {
                    Ok(t) => t,
                    Err(e) => {
                        reactor.remove_fd(ot);
                        reactor.remove_fd(pt);
                        return Err(e.to_string());
                    }
                };
                Ok((pt, ot, et))
            })()
        };
        let (pid_token, stdout_token, stderr_token) = match add_result {
            Ok(tokens) => tokens,
            Err(err) => {
                if let Some(k) = on_stdout {
                    remove_rc_key(lua, k);
                }
                if let Some(k) = on_stderr {
                    remove_rc_key(lua, k);
                }
                if let Some(k) = on_exit {
                    remove_rc_key(lua, k);
                }
                reap_kill(pid);
                return Err(err);
            }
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
        let pending = child.stdin_buf.len() - child.stdin_pos;
        if pending + data.len() > MAX_STDIN_BUF {
            return false;
        }
        if child.stdin_pos == child.stdin_buf.len() {
            child.stdin_buf.clear();
            child.stdin_pos = 0;
        } else if child.stdin_pos >= 4096 {
            child.stdin_buf.drain(..child.stdin_pos);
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
                Ok(0) => {
                    self.close_stdin(id);
                    return;
                }
                Ok(n) => child.stdin_pos += n,
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => {
                    if child.stdin_pos >= 4096 {
                        child.stdin_buf.drain(..child.stdin_pos);
                        child.stdin_pos = 0;
                    }
                    // SAFETY: stdin_fd stays owned by ChildEntry until close_stdin or cleanup removes token.
                    if child.stdin_token.is_none()
                        && let Ok(tok) = unsafe {
                            self.reactor
                                .borrow_mut()
                                .add_fd(fd.as_raw_fd(), EventFlags::OUT)
                        }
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
        drain_all: bool,
    ) -> (Option<Rc<RegistryKey>>, Vec<Vec<u8>>) {
        let mut chunks = Vec::new();
        let Some(child) = self.children.get_mut(&id) else {
            return (None, chunks);
        };
        let mut buf = [0u8; READ_BUF_SIZE];
        let mut close_now = false;
        let mut iters = 0usize;
        let mut total_bytes = 0usize;
        let max_iters = if drain_all {
            MAX_DRAIN_ITERS
        } else {
            MAX_READ_ITERS
        };

        while iters < max_iters && total_bytes < MAX_DRAIN_BYTES {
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
                    iters += 1;
                    total_bytes += n;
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
                Err(Errno::INTR) => {
                    iters += 1;
                    continue;
                }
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
        let (out_cb, out_chunks) = self.drain_pipe(id, true, true);
        let (err_cb, err_chunks) = self.drain_pipe(id, false, true);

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
        let exited_ok = loop {
            // SAFETY: pid is a live/zombie child owned by this process.
            let rc = unsafe { libc::waitpid(child.pid, &mut status, 0) };
            if rc >= 0 {
                break true;
            }
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break false;
            }
        };

        Some(ExitDispatch {
            out_cb: out_cb.or(child.on_stdout),
            out_chunks,
            err_cb: err_cb.or(child.on_stderr),
            err_chunks,
            on_exit: child.on_exit,
            exec_mode: child.exec_mode,
            exec_stdout: child.exec_stdout,
            exec_stderr: child.exec_stderr,
            exited_ok,
            status,
        })
    }

    fn shutdown(&mut self) {
        let children: Vec<ChildEntry> = self.children.drain().map(|(_, c)| c).collect();
        self.tokens.clear();
        {
            let mut reactor = self.reactor.borrow_mut();
            for child in &children {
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
            }
        }
        for child in children {
            reap_kill(child.pid);
        }
    }
}

impl Drop for ProcessInner {
    fn drop(&mut self) {
        self.shutdown();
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

#[derive(Clone)]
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

    pub fn create_module(&self, lua: &Lua) -> LuaResult<Table> {
        let inner = Rc::clone(&self.inner);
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
                        return args::ok_bool(true);
                    }
                    let id = match inner_c
                        .borrow_mut()
                        .spawn_internal(lua, argv, opts_tbl, None)
                    {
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
                    if let Err(msg) =
                        inner_c
                            .borrow_mut()
                            .spawn_internal(lua, argv, None, Some(func))
                    {
                        return vm::nil_err(lua, msg);
                    }
                    args::ok_bool(true)
                })?,
            )?;
        }

        Ok(table)
    }

    pub fn handle_event(&self, lua: &Lua, event: ReactorEvent) -> bool {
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
                let (cb, chunks) = self.inner.borrow_mut().drain_pipe(id, true, false);
                deliver_pipe_chunks(lua, cb.as_deref(), &chunks);
                if let Some(cb) = cb {
                    remove_rc_key(lua, cb);
                }
            }
            WatchKind::Stderr => {
                let (cb, chunks) = self.inner.borrow_mut().drain_pipe(id, false, false);
                deliver_pipe_chunks(lua, cb.as_deref(), &chunks);
                if let Some(cb) = cb {
                    remove_rc_key(lua, cb);
                }
            }
            WatchKind::Pidfd => {
                // Release the borrow before callbacks can spawn the next process.
                let dispatch = self.inner.borrow_mut().cleanup_and_reap(id);
                if let Some(mut dispatch) = dispatch {
                    let out_cb = dispatch.out_cb.take();
                    let err_cb = dispatch.err_cb.take();
                    deliver_pipe_chunks(lua, out_cb.as_deref(), &dispatch.out_chunks);
                    deliver_pipe_chunks(lua, err_cb.as_deref(), &dispatch.err_chunks);
                    if let Some(cb) = out_cb {
                        remove_rc_key(lua, cb);
                    }
                    if let Some(cb) = err_cb {
                        remove_rc_key(lua, cb);
                    }
                    deliver_exit(lua, dispatch);
                }
            }
        }
        true
    }

    pub fn shutdown(&self) {
        self.inner.borrow_mut().shutdown();
    }
}

fn create_child_handle(inner: &Rc<RefCell<ProcessInner>>, lua: &Lua, id: u32) -> LuaResult<Table> {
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
            lua.create_function(move |lua, (_self, sig): (Value, Value)| {
                let sig = match sig {
                    Value::Nil => libc::SIGTERM,
                    other => match lua_to_i64(&other) {
                        Some(n) if (1..=63).contains(&n) => n as i32,
                        _ => return vm::nil_err(lua, "invalid signal number"),
                    },
                };
                inner_c.borrow().kill_child(id, sig);
                args::ok_bool(true)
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
    let Some(on_exit) = dispatch.on_exit else {
        return;
    };
    if dispatch.exited_ok {
        if dispatch.exec_mode {
            let ok = libc::WIFEXITED(dispatch.status) && libc::WEXITSTATUS(dispatch.status) == 0;
            if let Ok(tbl) = lua.create_table_with_capacity(0, 4) {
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
            }
        } else if libc::WIFEXITED(dispatch.status) {
            let code = libc::WEXITSTATUS(dispatch.status);
            vm::call_registry(lua, &on_exit, (code, Value::Nil), "process.exit");
        } else {
            let sig = libc::WTERMSIG(dispatch.status);
            vm::call_registry(lua, &on_exit, (Value::Nil, sig), "process.exit");
        }
    }
    remove_rc_key(lua, on_exit);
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

fn set_nonblocking(fd: &OwnedFd) {
    if let Ok(flags) = fcntl_getfl(fd) {
        let _ = fcntl_setfl(fd, flags | OFlags::NONBLOCK);
    }
}

fn reap_kill(pid: libc::pid_t) {
    // SAFETY: pid is a child process spawned by this service.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
    let deadline = Instant::now() + REAP_POLL_MAX;
    let mut status: libc::c_int = 0;
    loop {
        // SAFETY: pid is a child process spawned by this service.
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc > 0 {
            break;
        }
        if rc < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
        if Instant::now() >= deadline {
            log::warn!(
                "process {pid} did not exit within {}ms after SIGKILL",
                REAP_POLL_MAX.as_millis()
            );
            break;
        }
        std::thread::sleep(REAP_POLL_STEP);
    }
}
