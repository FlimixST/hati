use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};

use hati_core::fd_io::DrainStatus;
use hati_core::{FdToken, Reactor, ReactorEvent, WriteQueue, drain_fd};
use rustix::event::epoll::EventFlags;
use rustix::io::Errno;
use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use thiserror::Error;

const MAX_WRITE_BUF: usize = 4 * 1024 * 1024;
const READ_CHUNK_MAX: usize = 512 * 1024;
const DRAIN_FINAL_MAX: usize = 16 * 1024 * 1024;
const MAX_ACCEPT_ITERS: usize = 32;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("invalid socket path")]
    InvalidPath,
    #[error("socket path too long")]
    PathTooLong,
    #[error("path already exists and is not a socket")]
    PathExists,
    #[error("socket address already in use")]
    AddressInUse,
    #[error("io error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IpcServerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IpcConnId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcEvent {
    Accepted {
        server: IpcServerId,
        conn: IpcConnId,
    },
    Data {
        conn: IpcConnId,
        data: Vec<u8>,
    },
    Closed {
        conn: IpcConnId,
    },
}

#[derive(Clone, Copy)]
enum TokenKind {
    Conn(IpcConnId),
    Server(IpcServerId),
}

struct ConnEntry {
    fd: OwnedFd,
    token: FdToken,
    connecting: bool,
    write_queue: WriteQueue,
}

struct ServerEntry {
    fd: OwnedFd,
    token: FdToken,
    path: String,
}

/// Manages non-blocking Unix domain socket servers and client connections.
pub struct IpcManager {
    conns: HashMap<IpcConnId, ConnEntry>,
    servers: HashMap<IpcServerId, ServerEntry>,
    tokens: HashMap<FdToken, TokenKind>,
    next_conn_id: u32,
    next_server_id: u32,
}

impl IpcManager {
    pub fn new() -> Self {
        Self {
            conns: HashMap::new(),
            servers: HashMap::new(),
            tokens: HashMap::new(),
            next_conn_id: 1,
            next_server_id: 1,
        }
    }

    pub fn connect(&mut self, reactor: &mut Reactor, path: &str) -> Result<IpcConnId, IpcError> {
        let addr = make_unix_addr(path)?;
        let fd = unix_socket()?;
        let connecting = match net::connect(&fd, &addr) {
            Ok(()) => false,
            Err(Errno::INPROGRESS | Errno::AGAIN) => true,
            Err(err) => return Err(IpcError::Io(io::Error::from(err))),
        };
        self.adopt_fd(reactor, fd, connecting)
    }

    pub fn listen(&mut self, reactor: &mut Reactor, path: &str) -> Result<IpcServerId, IpcError> {
        let addr = make_unix_addr(path)?;

        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_socket() {
                return Err(IpcError::PathExists);
            }
            if is_socket_alive(&addr) {
                return Err(IpcError::AddressInUse);
            }
            let _ = std::fs::remove_file(path);
        }

        let fd = unix_socket()?;
        net::bind(&fd, &addr).map_err(io::Error::from)?;
        if let Err(err) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            drop(fd);
            let _ = std::fs::remove_file(path);
            return Err(IpcError::Io(err));
        }
        if let Err(err) = net::listen(&fd, 32) {
            drop(fd);
            let _ = std::fs::remove_file(path);
            return Err(IpcError::Io(io::Error::from(err)));
        }

        // SAFETY: fd stays owned by ServerEntry until close_server or shutdown removes token.
        let token = match unsafe { reactor.add_fd(fd.as_raw_fd(), EventFlags::IN) } {
            Ok(t) => t,
            Err(err) => {
                drop(fd);
                let _ = std::fs::remove_file(path);
                return Err(IpcError::Io(err));
            }
        };

        let id = IpcServerId(next_id_u32(&mut self.next_server_id));
        self.tokens.insert(token, TokenKind::Server(id));
        self.servers.insert(
            id,
            ServerEntry {
                fd,
                token,
                path: path.to_string(),
            },
        );
        Ok(id)
    }

    pub fn write(
        &mut self,
        reactor: &mut Reactor,
        id: IpcConnId,
        data: &[u8],
        out: &mut Vec<IpcEvent>,
    ) -> bool {
        let Some(conn) = self.conns.get_mut(&id) else {
            return false;
        };
        if data.is_empty() {
            return true;
        }
        if !conn.write_queue.push(data) {
            return false;
        }
        self.flush_write(reactor, id, out);
        self.conns.contains_key(&id)
    }

    pub fn close_conn(&mut self, reactor: &mut Reactor, id: IpcConnId) -> bool {
        let Some(conn) = self.conns.remove(&id) else {
            return false;
        };
        self.tokens.remove(&conn.token);
        reactor.remove_fd(conn.token);
        true
    }

    pub fn close_server(&mut self, reactor: &mut Reactor, id: IpcServerId) -> bool {
        let Some(srv) = self.servers.remove(&id) else {
            return false;
        };
        self.tokens.remove(&srv.token);
        reactor.remove_fd(srv.token);
        drop(srv.fd);
        let _ = std::fs::remove_file(&srv.path);
        true
    }

    pub fn handle_event(
        &mut self,
        reactor: &mut Reactor,
        event: ReactorEvent,
        out: &mut Vec<IpcEvent>,
    ) -> bool {
        let ReactorEvent::Fd { token, flags } = event else {
            return false;
        };
        let Some(&kind) = self.tokens.get(&token) else {
            return false;
        };

        match kind {
            TokenKind::Server(server_id) => self.handle_accept(reactor, server_id, out),
            TokenKind::Conn(conn_id) => self.handle_conn_io(reactor, conn_id, flags, out),
        }
        true
    }

    pub fn shutdown(&mut self, reactor: &mut Reactor) {
        let servers: Vec<ServerEntry> = self.servers.drain().map(|(_, s)| s).collect();
        let conns: Vec<ConnEntry> = self.conns.drain().map(|(_, c)| c).collect();
        self.tokens.clear();
        for srv in servers {
            reactor.remove_fd(srv.token);
            drop(srv.fd);
            let _ = std::fs::remove_file(&srv.path);
        }
        for conn in conns {
            reactor.remove_fd(conn.token);
        }
    }

    fn adopt_fd(
        &mut self,
        reactor: &mut Reactor,
        fd: OwnedFd,
        connecting: bool,
    ) -> Result<IpcConnId, IpcError> {
        let flags = if connecting {
            EventFlags::IN | EventFlags::OUT
        } else {
            EventFlags::IN
        };
        // SAFETY: fd stays owned by ConnEntry until close_conn or shutdown removes token.
        let token = unsafe { reactor.add_fd(fd.as_raw_fd(), flags)? };
        let id = IpcConnId(next_id_u32(&mut self.next_conn_id));
        self.tokens.insert(token, TokenKind::Conn(id));
        self.conns.insert(
            id,
            ConnEntry {
                fd,
                token,
                connecting,
                write_queue: WriteQueue::new(MAX_WRITE_BUF),
            },
        );
        Ok(id)
    }

    fn handle_accept(
        &mut self,
        reactor: &mut Reactor,
        server_id: IpcServerId,
        out: &mut Vec<IpcEvent>,
    ) {
        for _ in 0..MAX_ACCEPT_ITERS {
            let Some(server) = self.servers.get(&server_id) else {
                return;
            };
            let client_fd =
                match net::accept_with(&server.fd, SocketFlags::NONBLOCK | SocketFlags::CLOEXEC) {
                    Ok(fd) => fd,
                    Err(Errno::INTR) => continue,
                    Err(_) => break,
                };
            match self.adopt_fd(reactor, client_fd, false) {
                Ok(conn) => out.push(IpcEvent::Accepted {
                    server: server_id,
                    conn,
                }),
                Err(_) => break,
            }
        }
    }

    fn handle_conn_io(
        &mut self,
        reactor: &mut Reactor,
        conn_id: IpcConnId,
        flags: EventFlags,
        out: &mut Vec<IpcEvent>,
    ) {
        if !self.conns.contains_key(&conn_id) {
            return;
        }

        if flags.intersects(EventFlags::OUT | EventFlags::ERR | EventFlags::HUP) {
            let mut connect_failed = false;
            let mut clear_out = None;
            if let Some(conn) = self.conns.get_mut(&conn_id)
                && conn.connecting
            {
                match net::sockopt::socket_error(&conn.fd) {
                    Ok(Ok(())) => {
                        conn.connecting = false;
                        if conn.write_queue.is_empty() {
                            clear_out = Some(conn.token);
                        }
                    }
                    _ => connect_failed = true,
                }
            }
            if let Some(token) = clear_out {
                let _ = reactor.mod_fd(token, EventFlags::IN);
            }
            if connect_failed {
                self.close_conn(reactor, conn_id);
                out.push(IpcEvent::Closed { conn: conn_id });
                return;
            }
        }

        if flags.contains(EventFlags::OUT) {
            self.flush_write(reactor, conn_id, out);
            if !self.conns.contains_key(&conn_id) {
                return;
            }
        }

        let closing = flags.intersects(EventFlags::HUP | EventFlags::ERR);
        if flags.contains(EventFlags::IN) || closing {
            let mut buf = Vec::new();
            let cap = if closing {
                DRAIN_FINAL_MAX
            } else {
                READ_CHUNK_MAX
            };
            let eof_or_err = match self.conns.get(&conn_id) {
                Some(conn) => match drain_fd(&conn.fd, &mut buf, cap) {
                    Ok(DrainStatus::Eof) | Err(_) => true,
                    Ok(DrainStatus::WouldBlock | DrainStatus::LimitReached) => false,
                },
                None => return,
            };

            if !buf.is_empty() {
                out.push(IpcEvent::Data {
                    conn: conn_id,
                    data: buf,
                });
            }
            if eof_or_err || closing {
                self.close_conn(reactor, conn_id);
                out.push(IpcEvent::Closed { conn: conn_id });
            }
        }
    }

    fn flush_write(&mut self, reactor: &mut Reactor, id: IpcConnId, out: &mut Vec<IpcEvent>) {
        let (result, token) = {
            let Some(conn) = self.conns.get_mut(&id) else {
                return;
            };
            (conn.write_queue.flush(&conn.fd), conn.token)
        };
        match result {
            Ok(true) => {
                let _ = reactor.mod_fd(token, EventFlags::IN);
            }
            Ok(false) => {
                let _ = reactor.mod_fd(token, EventFlags::IN | EventFlags::OUT);
            }
            Err(_) => {
                self.close_conn(reactor, id);
                out.push(IpcEvent::Closed { conn: id });
            }
        }
    }
}

impl Default for IpcManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for IpcManager {
    fn drop(&mut self) {
        for (_, srv) in self.servers.drain() {
            drop(srv.fd);
            let _ = std::fs::remove_file(&srv.path);
        }
    }
}

fn unix_socket() -> Result<OwnedFd, IpcError> {
    net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .map_err(|e| IpcError::Io(io::Error::from(e)))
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

fn make_unix_addr(path: &str) -> Result<SocketAddrUnix, IpcError> {
    if path.is_empty() || path.as_bytes().contains(&0) {
        return Err(IpcError::InvalidPath);
    }
    SocketAddrUnix::new(path).map_err(|_| IpcError::PathTooLong)
}

fn next_id_u32(counter: &mut u32) -> u32 {
    let id = *counter;
    *counter = counter.wrapping_add(1).max(1);
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use hati_core::ReactorOptions;
    use std::time::{Duration, Instant};

    #[test]
    fn unix_server_and_client_exchange_bytes_and_drain_before_close() {
        let sock_path = std::env::temp_dir().join(format!("hati-ipc-{}.sock", std::process::id()));
        let path_str = sock_path.to_string_lossy().into_owned();
        let _ = std::fs::remove_file(&sock_path);

        let mut reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor");
        let mut ipc = IpcManager::new();

        let srv = ipc.listen(&mut reactor, &path_str).expect("listen");
        // Live listener prevents a second server from unlinking the socket.
        assert!(matches!(
            ipc.listen(&mut reactor, &path_str),
            Err(IpcError::AddressInUse)
        ));

        let client = ipc.connect(&mut reactor, &path_str).expect("connect");
        let mut events = Vec::new();
        assert!(ipc.write(&mut reactor, client, b"ping-hati", &mut events));
        assert!(ipc.close_conn(&mut reactor, client));

        let mut reactor_events = Vec::new();
        let mut data_conn = None;
        let mut received = Vec::new();
        let mut closed = false;
        let deadline = Instant::now() + Duration::from_secs(2);

        while !closed && Instant::now() < deadline {
            reactor
                .poll(Some(Duration::from_millis(50)), &mut reactor_events)
                .expect("poll");
            for ev in &reactor_events {
                ipc.handle_event(&mut reactor, *ev, &mut events);
            }
            for ev in events.drain(..) {
                match ev {
                    IpcEvent::Accepted { server, .. } => {
                        assert_eq!(server, srv);
                    }
                    IpcEvent::Data { conn, data } => {
                        data_conn = Some(conn);
                        received.extend_from_slice(&data);
                    }
                    IpcEvent::Closed { conn } => {
                        if Some(conn) == data_conn {
                            closed = true;
                        }
                    }
                }
            }
        }

        assert_eq!(received, b"ping-hati");
        assert!(closed);
        ipc.shutdown(&mut reactor);
        assert!(!sock_path.exists());
    }
}
