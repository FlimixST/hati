use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::rc::Rc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use mlua::{Lua, RegistryKey, Result as LuaResult, Table, Value};
use ureq::Agent;

use crate::runtime::{Waker, args, vm};
use crate::services::{lua_to_f64, next_id_u64};

const WORKER_COUNT: usize = 4;
const MAX_IN_FLIGHT: usize = 16;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_MS: u64 = 120_000;
const SHUTDOWN_WAIT: Duration = Duration::from_millis(250);

struct RequestSpec {
    method: HttpMethod,
    url: String,
    body: Option<Vec<u8>>,
    headers: Vec<(String, String)>,
    timeout: Option<Duration>,
}

struct RequestJob {
    id: u64,
    spec: RequestSpec,
}

#[derive(Clone, Copy)]
enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
}

impl HttpMethod {
    fn parse(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("GET") {
            Some(Self::Get)
        } else if name.eq_ignore_ascii_case("POST") {
            Some(Self::Post)
        } else if name.eq_ignore_ascii_case("PUT") {
            Some(Self::Put)
        } else if name.eq_ignore_ascii_case("PATCH") {
            Some(Self::Patch)
        } else if name.eq_ignore_ascii_case("DELETE") {
            Some(Self::Delete)
        } else if name.eq_ignore_ascii_case("HEAD") {
            Some(Self::Head)
        } else {
            None
        }
    }
}

struct Completed {
    id: u64,
    status: u16,
    body: Vec<u8>,
    err_msg: Option<String>,
}

struct NetInner {
    waker: Waker,
    closed: bool,
    job_tx: Option<Sender<RequestJob>>,
    done_rx: Option<Receiver<Completed>>,
    exit_rx: Option<Receiver<()>>,
    workers: Vec<JoinHandle<()>>,
    callbacks: HashMap<u64, RegistryKey>,
    next_id: u64,
}

impl NetInner {
    fn ensure_started(&mut self) -> Result<(), &'static str> {
        if self.closed {
            return Err("NetClosed");
        }
        if self.job_tx.is_some() {
            return Ok(());
        }

        let (job_tx, job_rx) = crossbeam_channel::bounded::<RequestJob>(MAX_IN_FLIGHT);
        let (done_tx, done_rx) = crossbeam_channel::bounded::<Completed>(MAX_IN_FLIGHT * 2);
        let (exit_tx, exit_rx) = crossbeam_channel::bounded::<()>(1);

        let config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(DEFAULT_TIMEOUT_SECS)))
            .build();
        let agent = Agent::new_with_config(config);

        let mut workers = Vec::with_capacity(WORKER_COUNT);
        for idx in 0..WORKER_COUNT {
            let rx = job_rx.clone();
            let tx = done_tx.clone();
            let waker_c = self.waker.clone();
            let agent_c = agent.clone();
            let exit_c = exit_tx.clone();
            match thread::Builder::new()
                .name(format!("hati-net-{idx}"))
                .spawn(move || {
                    let _exit_guard = exit_c;
                    worker_loop(agent_c, rx, tx, waker_c);
                }) {
                Ok(handle) => workers.push(handle),
                Err(err) => {
                    log::error!("net worker spawn: {err}");
                    break;
                }
            }
        }
        drop(exit_tx);
        if workers.is_empty() {
            return Err("NetSpawnFailed");
        }

        self.job_tx = Some(job_tx);
        self.done_rx = Some(done_rx);
        self.exit_rx = Some(exit_rx);
        self.workers = workers;
        Ok(())
    }

    fn start_request(
        &mut self,
        lua: &Lua,
        spec: RequestSpec,
        cb: mlua::Function,
    ) -> Result<(), &'static str> {
        self.ensure_started()?;
        let Some(tx) = &self.job_tx else {
            return Err("NetClosed");
        };
        if self.callbacks.len() >= MAX_IN_FLIGHT {
            return Err("TooManyRequests");
        }

        let key = lua.create_registry_value(cb).map_err(|_| "OutOfMemory")?;
        let id = next_id_u64(&mut self.next_id);

        let job = RequestJob { id, spec };
        match tx.try_send(job) {
            Ok(()) => {
                self.callbacks.insert(id, key);
                Ok(())
            }
            Err(TrySendError::Full(_)) => {
                let _ = lua.remove_registry_value(key);
                Err("TooManyRequests")
            }
            Err(TrySendError::Disconnected(_)) => {
                let _ = lua.remove_registry_value(key);
                Err("NetClosed")
            }
        }
    }

    fn take_workers_and_close(&mut self) -> (Vec<JoinHandle<()>>, Option<Receiver<()>>) {
        self.closed = true;
        self.job_tx.take();
        self.callbacks.clear();
        if let Some(done_rx) = self.done_rx.take() {
            while done_rx.try_recv().is_ok() {}
        }
        (std::mem::take(&mut self.workers), self.exit_rx.take())
    }
}

fn join_workers_bounded(workers: Vec<JoinHandle<()>>, exit_rx: Option<Receiver<()>>) {
    if workers.is_empty() {
        return;
    }
    if let Some(rx) = exit_rx {
        match rx.recv_timeout(SHUTDOWN_WAIT) {
            Err(RecvTimeoutError::Disconnected) => {}
            _ => {
                // Workers are stuck in blocking HTTP I/O; detach instead of hanging shell exit.
                log::warn!(
                    "net shutdown timed out with {} worker(s) active",
                    workers.len()
                );
                return;
            }
        }
    }
    for handle in workers {
        let _ = handle.join();
    }
}

impl Drop for NetInner {
    fn drop(&mut self) {
        let (workers, exit_rx) = self.take_workers_and_close();
        join_workers_bounded(workers, exit_rx);
    }
}

#[derive(Clone)]
pub struct NetService {
    inner: Rc<RefCell<NetInner>>,
}

impl NetService {
    pub fn new(waker: Waker) -> Self {
        Self {
            inner: Rc::new(RefCell::new(NetInner {
                waker,
                closed: false,
                job_tx: None,
                done_rx: None,
                exit_rx: None,
                workers: Vec::new(),
                callbacks: HashMap::new(),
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
                "get",
                lua.create_function(move |lua, (url, cb): (Value, Value)| {
                    let Value::String(url) = url else {
                        return vm::nil_err(lua, "expected url");
                    };
                    let Value::Function(func) = cb else {
                        return vm::nil_err(lua, "expected callback");
                    };
                    let Ok(url_str) = url.to_str() else {
                        return vm::nil_err(lua, "InvalidUrl");
                    };
                    let spec = RequestSpec {
                        method: HttpMethod::Get,
                        url: url_str.to_string(),
                        body: None,
                        headers: Vec::new(),
                        timeout: None,
                    };
                    if let Err(msg) = inner_c.borrow_mut().start_request(lua, spec, func) {
                        return vm::nil_err(lua, msg);
                    }
                    args::ok_bool(true)
                })?,
            )?;
        }

        {
            let inner_c = Rc::clone(&inner);
            table.set(
                "request",
                lua.create_function(move |lua, (opts, cb): (Value, Value)| {
                    let Value::Table(opts_tbl) = opts else {
                        return vm::nil_err(lua, "expected options table");
                    };
                    let Value::Function(func) = cb else {
                        return vm::nil_err(lua, "expected callback");
                    };
                    let Ok(Value::String(url)) = opts_tbl.get::<Value>("url") else {
                        return vm::nil_err(lua, "expected url");
                    };
                    let Ok(url_str) = url.to_str() else {
                        return vm::nil_err(lua, "InvalidUrl");
                    };

                    let method = match opts_tbl.get::<Value>("method") {
                        Ok(Value::Nil) => HttpMethod::Get,
                        Ok(Value::String(m)) => {
                            let Some(parsed) = m.to_str().ok().and_then(|s| HttpMethod::parse(&s))
                            else {
                                return vm::nil_err(lua, "InvalidMethod");
                            };
                            parsed
                        }
                        _ => return vm::nil_err(lua, "InvalidMethod"),
                    };

                    let body = match opts_tbl.get::<Value>("body") {
                        Ok(Value::String(b)) => Some(b.as_bytes().to_vec()),
                        _ => None,
                    };

                    let headers = read_headers(&opts_tbl);
                    let timeout = read_timeout(&opts_tbl);

                    let spec = RequestSpec {
                        method,
                        url: url_str.to_string(),
                        body,
                        headers,
                        timeout,
                    };
                    if let Err(msg) = inner_c.borrow_mut().start_request(lua, spec, func) {
                        return vm::nil_err(lua, msg);
                    }
                    args::ok_bool(true)
                })?,
            )?;
        }

        Ok(table)
    }

    pub fn pump(&self, lua: &Lua) {
        let ready: Vec<(RegistryKey, Completed)> = {
            let mut inner = self.inner.borrow_mut();
            let Some(done_rx) = inner.done_rx.clone() else {
                return;
            };
            let mut batch = Vec::new();
            while let Ok(item) = done_rx.try_recv() {
                if let Some(key) = inner.callbacks.remove(&item.id) {
                    batch.push((key, item));
                }
            }
            batch
        };

        for (key, item) in ready {
            if let Some(err_msg) = item.err_msg {
                vm::call_registry(lua, &key, (false, err_msg), "net.request");
            } else if let Ok(tbl) = lua.create_table_with_capacity(0, 2) {
                let _ = tbl.set("status", item.status as i32);
                if let Ok(body_str) = lua.create_string(&item.body) {
                    let _ = tbl.set("body", body_str);
                }
                vm::call_registry(lua, &key, (true, tbl), "net.request");
            }
            let _ = lua.remove_registry_value(key);
        }
    }

    pub fn shutdown(&self) {
        let (workers, exit_rx) = self.inner.borrow_mut().take_workers_and_close();
        join_workers_bounded(workers, exit_rx);
    }
}

fn worker_loop(agent: Agent, rx: Receiver<RequestJob>, tx: Sender<Completed>, waker: Waker) {
    while let Ok(job) = rx.recv() {
        let result = execute_job(&agent, job);
        if tx.send(result).is_ok() {
            waker.wake();
        }
    }
}

impl RequestSpec {
    fn configure<B>(&self, mut req: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        if let Some(timeout) = self.timeout {
            req = req.config().timeout_global(Some(timeout)).build();
        }
        for (key, value) in &self.headers {
            req = req.header(key.as_str(), value.as_str());
        }
        req
    }
}

fn execute_job(agent: &Agent, job: RequestJob) -> Completed {
    let spec = &job.spec;
    let send = |req: ureq::RequestBuilder<ureq::typestate::WithBody>| {
        let req = spec.configure(req);
        match &spec.body {
            Some(body) => req.send(body.as_slice()),
            None => req.send_empty(),
        }
    };
    let response = match spec.method {
        HttpMethod::Get => spec.configure(agent.get(&spec.url)).call(),
        HttpMethod::Head => spec.configure(agent.head(&spec.url)).call(),
        HttpMethod::Delete => {
            let req = spec.configure(agent.delete(&spec.url));
            match &spec.body {
                Some(body) => req.force_send_body().send(body.as_slice()),
                None => req.call(),
            }
        }
        HttpMethod::Post => send(agent.post(&spec.url)),
        HttpMethod::Put => send(agent.put(&spec.url)),
        HttpMethod::Patch => send(agent.patch(&spec.url)),
    };

    let mut resp = match response {
        Ok(r) => r,
        Err(err) => {
            return Completed {
                id: job.id,
                status: 0,
                body: Vec::new(),
                err_msg: Some(err.to_string()),
            };
        }
    };

    let status = resp.status().as_u16();
    let mut body = Vec::new();
    let mut reader = resp
        .body_mut()
        .as_reader()
        .take((MAX_BODY_BYTES + 1) as u64);
    if let Err(err) = reader.read_to_end(&mut body) {
        return Completed {
            id: job.id,
            status: 0,
            body: Vec::new(),
            err_msg: Some(err.to_string()),
        };
    }
    if body.len() > MAX_BODY_BYTES {
        return Completed {
            id: job.id,
            status: 0,
            body: Vec::new(),
            err_msg: Some("ResponseTooLarge".to_string()),
        };
    }

    Completed {
        id: job.id,
        status,
        body,
        err_msg: None,
    }
}

fn read_headers(opts: &Table) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(Value::Table(hdrs)) = opts.get::<Value>("headers") else {
        return out;
    };
    for pair in hdrs.pairs::<Value, Value>() {
        let Ok((Value::String(k), Value::String(v))) = pair else {
            continue;
        };
        if let (Ok(ks), Ok(vs)) = (k.to_str(), v.to_str()) {
            out.push((ks.to_string(), vs.to_string()));
        }
    }
    out
}

fn read_timeout(opts: &Table) -> Option<Duration> {
    let val = opts.get::<Value>("timeout").ok()?;
    let ms = lua_to_f64(&val)?;
    if !ms.is_finite() || ms <= 0.0 {
        return None;
    }
    let clamped = (ms.min(MAX_TIMEOUT_MS as f64)) as u64;
    Some(Duration::from_millis(clamped))
}
