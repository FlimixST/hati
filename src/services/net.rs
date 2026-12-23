use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::rc::Rc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TrySendError};
use mlua::{Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};
use ureq::Agent;

use crate::runtime::{Waker, vm};

const WORKER_COUNT: usize = 4;
const MAX_IN_FLIGHT: usize = 16;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 30;

struct RequestJob {
    id: u64,
    method: HttpMethod,
    url: String,
    body: Option<Vec<u8>>,
    headers: Vec<(String, String)>,
    timeout: Option<Duration>,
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
    fn parse(name: &str) -> Self {
        if name.eq_ignore_ascii_case("POST") {
            Self::Post
        } else if name.eq_ignore_ascii_case("PUT") {
            Self::Put
        } else if name.eq_ignore_ascii_case("PATCH") {
            Self::Patch
        } else if name.eq_ignore_ascii_case("DELETE") {
            Self::Delete
        } else if name.eq_ignore_ascii_case("HEAD") {
            Self::Head
        } else {
            Self::Get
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
    job_tx: Option<Sender<RequestJob>>,
    done_rx: Receiver<Completed>,
    workers: Vec<JoinHandle<()>>,
    callbacks: HashMap<u64, RegistryKey>,
    next_id: u64,
}

impl NetInner {
    fn start_request(
        &mut self,
        lua: &Lua,
        method: HttpMethod,
        url: String,
        body: Option<Vec<u8>>,
        headers: Vec<(String, String)>,
        timeout: Option<Duration>,
        cb: mlua::Function,
    ) -> Result<(), &'static str> {
        let Some(tx) = &self.job_tx else {
            return Err("NetClosed");
        };
        if self.callbacks.len() >= MAX_IN_FLIGHT {
            return Err("TooManyRequests");
        }

        let key = lua.create_registry_value(cb).map_err(|_| "OutOfMemory")?;
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);

        let job = RequestJob {
            id,
            method,
            url,
            body,
            headers,
            timeout,
        };
        match tx.try_send(job) {
            Ok(()) => {
                self.callbacks.insert(id, key);
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err("TooManyRequests"),
            Err(TrySendError::Disconnected(_)) => Err("NetClosed"),
        }
    }
}

pub struct NetService {
    inner: Rc<RefCell<NetInner>>,
}

impl NetService {
    pub fn new(waker: Waker) -> Self {
        let (job_tx, job_rx) = crossbeam_channel::bounded::<RequestJob>(MAX_IN_FLIGHT);
        let (done_tx, done_rx) = crossbeam_channel::unbounded::<Completed>();

        let config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(DEFAULT_TIMEOUT_SECS)))
            .build();
        let agent = Agent::new_with_config(config);

        let mut workers = Vec::with_capacity(WORKER_COUNT);
        for idx in 0..WORKER_COUNT {
            let rx = job_rx.clone();
            let tx = done_tx.clone();
            let waker_c = waker.clone();
            let agent_c = agent.clone();
            let handle = thread::Builder::new()
                .name(format!("hati-net-{idx}"))
                .spawn(move || worker_loop(agent_c, rx, tx, waker_c))
                .expect("spawn net worker");
            workers.push(handle);
        }

        Self {
            inner: Rc::new(RefCell::new(NetInner {
                job_tx: Some(job_tx),
                done_rx,
                workers,
                callbacks: HashMap::new(),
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
                    if let Err(msg) = inner_c.borrow_mut().start_request(
                        lua,
                        HttpMethod::Get,
                        url_str.to_string(),
                        None,
                        Vec::new(),
                        None,
                        func,
                    ) {
                        return vm::nil_err(lua, msg);
                    }
                    Ok(MultiValue::from_vec(vec![Value::Boolean(true)]))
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
                        Ok(Value::String(m)) => m
                            .to_str()
                            .map(|s| HttpMethod::parse(&s))
                            .unwrap_or(HttpMethod::Get),
                        _ => HttpMethod::Get,
                    };

                    let body = match opts_tbl.get::<Value>("body") {
                        Ok(Value::String(b)) => Some(b.as_bytes().to_vec()),
                        _ => None,
                    };

                    let headers = read_headers(&opts_tbl);
                    let timeout = read_timeout(&opts_tbl);

                    if let Err(msg) = inner_c.borrow_mut().start_request(
                        lua,
                        method,
                        url_str.to_string(),
                        body,
                        headers,
                        timeout,
                        func,
                    ) {
                        return vm::nil_err(lua, msg);
                    }
                    Ok(MultiValue::from_vec(vec![Value::Boolean(true)]))
                })?,
            )?;
        }

        Ok(table)
    }

    pub fn pump(&mut self, lua: &Lua) {
        let ready: Vec<(RegistryKey, Completed)> = {
            let mut inner = self.inner.borrow_mut();
            let mut batch = Vec::new();
            while let Ok(item) = inner.done_rx.try_recv() {
                if let Some(key) = inner.callbacks.remove(&item.id) {
                    batch.push((key, item));
                }
            }
            batch
        };

        for (key, item) in ready {
            if let Some(err_msg) = item.err_msg {
                vm::call_registry(lua, &key, (false, err_msg), "net.request");
            } else {
                let Ok(tbl) = lua.create_table_with_capacity(0, 2) else {
                    continue;
                };
                let _ = tbl.set("status", item.status as i32);
                if let Ok(body_str) = lua.create_string(&item.body) {
                    let _ = tbl.set("body", body_str);
                }
                vm::call_registry(lua, &key, (true, tbl), "net.request");
            }
        }
    }

    pub fn shutdown(&mut self) {
        let workers = {
            let mut inner = self.inner.borrow_mut();
            inner.job_tx.take();
            inner.callbacks.clear();
            while inner.done_rx.try_recv().is_ok() {}
            std::mem::take(&mut inner.workers)
        };
        for handle in workers {
            let _ = handle.join();
        }
    }
}

fn worker_loop(
    agent: Agent,
    rx: Receiver<RequestJob>,
    tx: Sender<Completed>,
    waker: Waker,
) {
    while let Ok(job) = rx.recv() {
        let result = execute_job(&agent, job);
        if tx.send(result).is_ok() {
            waker.wake();
        }
    }
}

fn execute_job(agent: &Agent, job: RequestJob) -> Completed {
    let response = match job.method {
        HttpMethod::Get => {
            let mut req = agent.get(&job.url);
            if let Some(t) = job.timeout {
                req = req.config().timeout_global(Some(t)).build();
            }
            for (k, v) in &job.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            req.call()
        }
        HttpMethod::Head => {
            let mut req = agent.head(&job.url);
            if let Some(t) = job.timeout {
                req = req.config().timeout_global(Some(t)).build();
            }
            for (k, v) in &job.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            req.call()
        }
        HttpMethod::Delete => {
            let mut req = agent.delete(&job.url);
            if let Some(t) = job.timeout {
                req = req.config().timeout_global(Some(t)).build();
            }
            for (k, v) in &job.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            if let Some(body) = job.body {
                req.force_send_body().send(body)
            } else {
                req.call()
            }
        }
        HttpMethod::Post => {
            let mut req = agent.post(&job.url);
            if let Some(t) = job.timeout {
                req = req.config().timeout_global(Some(t)).build();
            }
            for (k, v) in &job.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            match job.body {
                Some(body) => req.send(body),
                None => req.send_empty(),
            }
        }
        HttpMethod::Put => {
            let mut req = agent.put(&job.url);
            if let Some(t) = job.timeout {
                req = req.config().timeout_global(Some(t)).build();
            }
            for (k, v) in &job.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            match job.body {
                Some(body) => req.send(body),
                None => req.send_empty(),
            }
        }
        HttpMethod::Patch => {
            let mut req = agent.patch(&job.url);
            if let Some(t) = job.timeout {
                req = req.config().timeout_global(Some(t)).build();
            }
            for (k, v) in &job.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            match job.body {
                Some(body) => req.send(body),
                None => req.send_empty(),
            }
        }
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
    let mut reader = resp.body_mut().as_reader().take((MAX_BODY_BYTES + 1) as u64);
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
    let ms = match opts.get::<Value>("timeout").ok()? {
        Value::Integer(i) if i > 0 => i as f64,
        Value::Number(f) if f.is_finite() && f > 0.0 => f,
        _ => return None,
    };
    Some(Duration::from_millis(ms as u64))
}
