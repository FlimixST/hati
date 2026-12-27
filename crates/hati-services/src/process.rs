use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use hati_core::fd_io::DrainStatus;
use hati_core::{FdToken, Reactor, ReactorEvent, WriteQueue, drain_fd, set_nonblock};
use rustix::event::epoll::EventFlags;
use thiserror::Error;

const MAX_EXEC_CAPTURE: usize = 4 * 1024 * 1024;
const MAX_STDIN_BUF: usize = 16 * 1024 * 1024;
const READ_CHUNK_MAX: usize = 512 * 1024;
const DRAIN_FINAL_MAX: usize = 16 * 1024 * 1024;
const REAP_POLL_MAX: Duration = Duration::from_millis(100);
const REAP_POLL_STEP: Duration = Duration::from_millis(5);

#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("argv must not be empty")]
    EmptyArgv,
    #[error("failed to capture child stdio pipes")]
    PipeFailed,
    #[error("pidfd_open failed: {0}")]
    PidfdFailed(io::Error),
    #[error("invalid signal number: {0}")]
    InvalidSignal(i32),
    #[error("process not found")]
    NotFound,
    #[error("io error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcessId(pub u32);

#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    Code(i32),
    Signal(i32),
    Unknown,
}

impl ExitStatus {
    pub fn success(self) -> bool {
        matches!(self, Self::Code(0))
    }

    fn from_raw(exited_ok: bool, status: libc::c_int) -> Self {
        if !exited_ok {
            return Self::Unknown;
        }
        if libc::WIFEXITED(status) {
            Self::Code(libc::WEXITSTATUS(status))
        } else {
            Self::Signal(libc::WTERMSIG(status))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessEvent {
    Stdout {
        id: ProcessId,
        data: Vec<u8>,
    },
    Stderr {
        id: ProcessId,
        data: Vec<u8>,
    },
    Exited {
        id: ProcessId,
        status: ExitStatus,
    },
    ExecDone {
        id: ProcessId,
        status: ExitStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
}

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
    exec_mode: bool,
    exec_stdout: Vec<u8>,
    exec_stderr: Vec<u8>,
    stdin_queue: WriteQueue,
    stdin_closing: bool,
}

/// Manages child processes using Linux pidfd and reactor-driven pipes.
pub struct ProcessManager {
    children: HashMap<ProcessId, ChildEntry>,
    tokens: HashMap<FdToken, (ProcessId, WatchKind)>,
    next_id: u32,
}

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            children: HashMap::new(),
            tokens: HashMap::new(),
            next_id: 1,
        }
    }

    pub fn spawn(
        &mut self,
        reactor: &mut Reactor,
        argv: &[String],
        opts: &SpawnOptions,
    ) -> Result<ProcessId, ProcessError> {
        self.spawn_internal(reactor, argv, opts, false)
    }

    pub fn exec(
        &mut self,
        reactor: &mut Reactor,
        argv: &[String],
        opts: &SpawnOptions,
    ) -> Result<ProcessId, ProcessError> {
        self.spawn_internal(reactor, argv, opts, true)
    }

    /// Spawns a detached grandchild in its own session so init reaps it.
    pub fn spawn_detached(argv: &[String], opts: &SpawnOptions) -> Result<(), ProcessError> {
        if argv.is_empty() {
            return Err(ProcessError::EmptyArgv);
        }
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(cwd) = &opts.cwd {
            cmd.current_dir(cwd);
        }

        // Double-fork in a new session so init reaps the grandchild and shutdown never kills it.
        // SAFETY: setsid, fork, and _exit are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                match libc::fork() {
                    -1 => Err(io::Error::last_os_error()),
                    0 => Ok(()),
                    _ => libc::_exit(0),
                }
            });
        }

        let mut child = cmd.spawn()?;
        let _ = child.wait();
        Ok(())
    }

    pub fn write_stdin(&mut self, reactor: &mut Reactor, id: ProcessId, data: &[u8]) -> bool {
        let Some(child) = self.children.get_mut(&id) else {
            return false;
        };
        if child.stdin_fd.is_none() || child.stdin_closing {
            return false;
        }
        if data.is_empty() {
            return true;
        }
        if !child.stdin_queue.push(data) {
            return false;
        }
        self.flush_stdin(reactor, id);
        self.children.get(&id).is_some_and(|c| c.stdin_fd.is_some())
    }

    pub fn close_stdin(&mut self, reactor: &mut Reactor, id: ProcessId) {
        let Some(child) = self.children.get_mut(&id) else {
            return;
        };
        if child.stdin_fd.is_none() {
            return;
        }
        // Defer EOF until queued bytes finish flushing through the non-blocking pipe.
        if !child.stdin_queue.is_empty() {
            child.stdin_closing = true;
            return;
        }
        self.finish_close_stdin(reactor, id);
    }

    fn finish_close_stdin(&mut self, reactor: &mut Reactor, id: ProcessId) {
        let Some(child) = self.children.get_mut(&id) else {
            return;
        };
        if let Some(tok) = child.stdin_token.take() {
            self.tokens.remove(&tok);
            reactor.remove_fd(tok);
        }
        child.stdin_fd = None;
        child.stdin_closing = false;
        child.stdin_queue = WriteQueue::new(MAX_STDIN_BUF);
    }

    pub fn kill(&self, id: ProcessId, signal: i32) -> Result<(), ProcessError> {
        if !(1..=63).contains(&signal) {
            return Err(ProcessError::InvalidSignal(signal));
        }
        let Some(child) = self.children.get(&id) else {
            return Err(ProcessError::NotFound);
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
        Ok(())
    }

    pub fn handle_event(
        &mut self,
        reactor: &mut Reactor,
        event: ReactorEvent,
        out: &mut Vec<ProcessEvent>,
    ) -> bool {
        let ReactorEvent::Fd { token, .. } = event else {
            return false;
        };
        let Some(&(id, kind)) = self.tokens.get(&token) else {
            return false;
        };

        match kind {
            WatchKind::Stdin => self.flush_stdin(reactor, id),
            WatchKind::Stdout => {
                if let Some(data) = self.drain_pipe(reactor, id, true, false) {
                    out.push(ProcessEvent::Stdout { id, data });
                }
            }
            WatchKind::Stderr => {
                if let Some(data) = self.drain_pipe(reactor, id, false, false) {
                    out.push(ProcessEvent::Stderr { id, data });
                }
            }
            WatchKind::Pidfd => {
                self.cleanup_and_reap(reactor, id, out);
            }
        }
        true
    }

    pub fn shutdown(&mut self, reactor: &mut Reactor) {
        let children: Vec<ChildEntry> = self.children.drain().map(|(_, c)| c).collect();
        self.tokens.clear();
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
        for child in children {
            reap_kill(child.pid);
        }
    }

    fn spawn_internal(
        &mut self,
        reactor: &mut Reactor,
        argv: &[String],
        opts: &SpawnOptions,
        exec_mode: bool,
    ) -> Result<ProcessId, ProcessError> {
        if argv.is_empty() {
            return Err(ProcessError::EmptyArgv);
        }

        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &opts.cwd {
            cmd.current_dir(cwd);
        }

        let mut child = cmd.spawn()?;
        let pid = child.id() as libc::pid_t;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            reap_kill(pid);
            return Err(ProcessError::PipeFailed);
        };
        let stdin_fd: OwnedFd = stdin.into();
        let stdout_fd: OwnedFd = stdout.into();
        let stderr_fd: OwnedFd = stderr.into();

        let _ = set_nonblock(&stdin_fd);
        let _ = set_nonblock(&stdout_fd);
        let _ = set_nonblock(&stderr_fd);

        // SAFETY: SYS_pidfd_open takes a valid pid and flags=0; kernel sets O_CLOEXEC.
        let pidfd_raw =
            unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0 as libc::c_uint) } as libc::c_int;
        if pidfd_raw < 0 {
            let err = io::Error::last_os_error();
            reap_kill(pid);
            return Err(ProcessError::PidfdFailed(err));
        }
        // SAFETY: pidfd_raw is a fresh fd owned by this manager.
        let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd_raw) };

        let tokens_res = (|| -> io::Result<(FdToken, FdToken, FdToken)> {
            // SAFETY: pidfd, stdout_fd, stderr_fd stay owned by ChildEntry until removed.
            let pt = unsafe { reactor.add_fd(pidfd.as_raw_fd(), EventFlags::IN)? };
            // SAFETY: stdout_fd stays owned by ChildEntry until removed.
            let ot = match unsafe { reactor.add_fd(stdout_fd.as_raw_fd(), EventFlags::IN) } {
                Ok(t) => t,
                Err(e) => {
                    reactor.remove_fd(pt);
                    return Err(e);
                }
            };
            // SAFETY: stderr_fd stays owned by ChildEntry until removed.
            let et = match unsafe { reactor.add_fd(stderr_fd.as_raw_fd(), EventFlags::IN) } {
                Ok(t) => t,
                Err(e) => {
                    reactor.remove_fd(ot);
                    reactor.remove_fd(pt);
                    return Err(e);
                }
            };
            Ok((pt, ot, et))
        })();

        let (pid_token, stdout_token, stderr_token) = match tokens_res {
            Ok(tokens) => tokens,
            Err(err) => {
                reap_kill(pid);
                return Err(ProcessError::Io(err));
            }
        };

        let id = ProcessId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);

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
                exec_mode,
                exec_stdout: Vec::new(),
                exec_stderr: Vec::new(),
                stdin_queue: WriteQueue::new(MAX_STDIN_BUF),
                stdin_closing: false,
            },
        );
        Ok(id)
    }

    fn flush_stdin(&mut self, reactor: &mut Reactor, id: ProcessId) {
        let outcome = {
            let Some(child) = self.children.get_mut(&id) else {
                return;
            };
            let Some(fd) = child.stdin_fd.as_ref() else {
                return;
            };
            child.stdin_queue.flush(fd)
        };

        match outcome {
            Ok(true) => {
                let should_close = self.children.get(&id).is_some_and(|c| c.stdin_closing);
                if should_close {
                    self.finish_close_stdin(reactor, id);
                } else if let Some(child) = self.children.get_mut(&id)
                    && let Some(tok) = child.stdin_token.take()
                {
                    self.tokens.remove(&tok);
                    reactor.remove_fd(tok);
                }
            }
            Ok(false) => {
                if let Some(child) = self.children.get_mut(&id)
                    && child.stdin_token.is_none()
                    && let Some(fd) = child.stdin_fd.as_ref()
                {
                    // SAFETY: stdin_fd stays owned by ChildEntry until close_stdin or cleanup.
                    if let Ok(tok) = unsafe { reactor.add_fd(fd.as_raw_fd(), EventFlags::OUT) } {
                        child.stdin_token = Some(tok);
                        self.tokens.insert(tok, (id, WatchKind::Stdin));
                    }
                }
            }
            Err(_) => self.finish_close_stdin(reactor, id),
        }
    }

    fn drain_pipe(
        &mut self,
        reactor: &mut Reactor,
        id: ProcessId,
        is_stdout: bool,
        drain_all: bool,
    ) -> Option<Vec<u8>> {
        let child = self.children.get_mut(&id)?;
        let fd = if is_stdout {
            child.stdout_fd.as_ref()?
        } else {
            child.stderr_fd.as_ref()?
        };

        let cap = if drain_all {
            DRAIN_FINAL_MAX
        } else {
            READ_CHUNK_MAX
        };
        let mut buf = Vec::new();
        let close_now = match drain_fd(fd, &mut buf, cap) {
            Ok(DrainStatus::Eof) | Err(_) => true,
            Ok(DrainStatus::WouldBlock | DrainStatus::LimitReached) => false,
        };

        if close_now {
            let tok = if is_stdout {
                child.stdout_token.take()
            } else {
                child.stderr_token.take()
            };
            if let Some(tok) = tok {
                self.tokens.remove(&tok);
                reactor.remove_fd(tok);
            }
            if is_stdout {
                child.stdout_fd = None;
            } else {
                child.stderr_fd = None;
            }
        }

        if buf.is_empty() {
            return None;
        }
        if child.exec_mode {
            let target = if is_stdout {
                &mut child.exec_stdout
            } else {
                &mut child.exec_stderr
            };
            let space = MAX_EXEC_CAPTURE.saturating_sub(target.len());
            if space > 0 {
                let take = space.min(buf.len());
                target.extend_from_slice(&buf[..take]);
            }
            None
        } else {
            Some(buf)
        }
    }

    fn cleanup_and_reap(
        &mut self,
        reactor: &mut Reactor,
        id: ProcessId,
        out: &mut Vec<ProcessEvent>,
    ) {
        // Drain remaining pipe data before waitpid so final output is not lost.
        if let Some(data) = self.drain_pipe(reactor, id, true, true) {
            out.push(ProcessEvent::Stdout { id, data });
        }
        if let Some(data) = self.drain_pipe(reactor, id, false, true) {
            out.push(ProcessEvent::Stderr { id, data });
        }

        let Some(mut child) = self.children.remove(&id) else {
            return;
        };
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
        child.pidfd = None;
        child.stdin_fd = None;
        child.stdout_fd = None;
        child.stderr_fd = None;

        let mut raw_status: libc::c_int = 0;
        let exited_ok = loop {
            // SAFETY: pid is a live or zombie child owned by this process.
            let rc = unsafe { libc::waitpid(child.pid, &mut raw_status, 0) };
            if rc >= 0 {
                break true;
            }
            if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break false;
            }
        };

        let status = ExitStatus::from_raw(exited_ok, raw_status);
        if child.exec_mode {
            out.push(ProcessEvent::ExecDone {
                id,
                status,
                stdout: child.exec_stdout,
                stderr: child.exec_stderr,
            });
        } else {
            out.push(ProcessEvent::Exited { id, status });
        }
    }
}

impl Default for ProcessManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ProcessManager {
    fn drop(&mut self) {
        for (_, child) in self.children.drain() {
            reap_kill(child.pid);
        }
    }
}

fn reap_kill(pid: libc::pid_t) {
    // SAFETY: pid is a child process spawned by this manager.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
    let deadline = Instant::now() + REAP_POLL_MAX;
    let mut status: libc::c_int = 0;
    loop {
        // SAFETY: pid is a child process spawned by this manager.
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc > 0 {
            break;
        }
        if rc < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use hati_core::ReactorOptions;

    #[test]
    fn exec_captures_stdout_and_exit_code() {
        let mut reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor");
        let mut mgr = ProcessManager::new();
        let argv = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "printf 'hello-hati'".to_string(),
        ];
        let id = mgr
            .exec(&mut reactor, &argv, &SpawnOptions::default())
            .expect("exec");

        let mut reactor_events = Vec::new();
        let mut proc_events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while proc_events.is_empty() && Instant::now() < deadline {
            reactor
                .poll(Some(Duration::from_millis(50)), &mut reactor_events)
                .expect("poll");
            for ev in &reactor_events {
                mgr.handle_event(&mut reactor, *ev, &mut proc_events);
            }
        }

        assert_eq!(proc_events.len(), 1);
        match &proc_events[0] {
            ProcessEvent::ExecDone {
                id: got_id,
                status,
                stdout,
                stderr,
            } => {
                assert_eq!(*got_id, id);
                assert_eq!(*status, ExitStatus::Code(0));
                assert_eq!(stdout, b"hello-hati");
                assert!(stderr.is_empty());
            }
            other => panic!("unexpected event: {other:?}"),
        }
        mgr.shutdown(&mut reactor);
    }

    #[test]
    fn close_stdin_flushes_queued_bytes_above_pipe_capacity() {
        let mut reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor");
        let mut mgr = ProcessManager::new();
        let argv = vec!["cat".to_string()];
        let id = mgr
            .spawn(&mut reactor, &argv, &SpawnOptions::default())
            .expect("spawn cat");

        let payload: Vec<u8> = (0..200_000usize).map(|i| (i % 251) as u8).collect();
        assert!(mgr.write_stdin(&mut reactor, id, &payload));
        mgr.close_stdin(&mut reactor, id);

        let mut received = Vec::with_capacity(payload.len());
        let mut exited = false;
        let mut reactor_events = Vec::new();
        let mut proc_events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !exited && Instant::now() < deadline {
            reactor
                .poll(Some(Duration::from_millis(50)), &mut reactor_events)
                .expect("poll");
            proc_events.clear();
            for ev in &reactor_events {
                mgr.handle_event(&mut reactor, *ev, &mut proc_events);
            }
            for ev in &proc_events {
                match ev {
                    ProcessEvent::Stdout { data, .. } => received.extend_from_slice(data),
                    ProcessEvent::Exited { status, .. } => {
                        assert_eq!(*status, ExitStatus::Code(0));
                        exited = true;
                    }
                    _ => {}
                }
            }
        }

        assert!(exited, "cat should exit after deferred stdin EOF");
        assert_eq!(received.len(), payload.len());
        assert_eq!(received, payload);
        mgr.shutdown(&mut reactor);
    }
}
