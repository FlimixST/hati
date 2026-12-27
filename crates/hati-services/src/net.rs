use std::io::Read;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use hati_core::Waker;
use thiserror::Error;
use ureq::Agent;

const WORKER_COUNT: usize = 4;
const MAX_IN_FLIGHT: usize = 16;
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const MAX_TIMEOUT_MS: u64 = 120_000;
const SHUTDOWN_WAIT: Duration = Duration::from_millis(250);

#[derive(Debug, Error)]
pub enum HttpError {
    #[error("http client is closed")]
    Closed,
    #[error("too many in-flight http requests")]
    TooManyRequests,
    #[error("failed to spawn http worker thread")]
    SpawnFailed,
    #[error("response exceeds size limit")]
    ResponseTooLarge,
    #[error("invalid http method")]
    InvalidMethod,
    #[error("http request failed: {0}")]
    Transport(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HttpRequestId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
}

impl HttpMethod {
    pub fn parse(name: &str) -> Result<Self, HttpError> {
        if name.eq_ignore_ascii_case("GET") {
            Ok(Self::Get)
        } else if name.eq_ignore_ascii_case("POST") {
            Ok(Self::Post)
        } else if name.eq_ignore_ascii_case("PUT") {
            Ok(Self::Put)
        } else if name.eq_ignore_ascii_case("PATCH") {
            Ok(Self::Patch)
        } else if name.eq_ignore_ascii_case("DELETE") {
            Ok(Self::Delete)
        } else if name.eq_ignore_ascii_case("HEAD") {
            Ok(Self::Head)
        } else {
            Err(HttpError::InvalidMethod)
        }
    }
}

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub body: Option<Vec<u8>>,
    pub headers: Vec<(String, String)>,
    pub timeout: Option<Duration>,
}

impl HttpRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: HttpMethod::Get,
            url: url.into(),
            body: None,
            headers: Vec::new(),
            timeout: None,
        }
    }

    fn configure<B>(&self, mut req: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        if let Some(timeout) = self.timeout {
            let clamped = timeout.min(Duration::from_millis(MAX_TIMEOUT_MS));
            req = req.config().timeout_global(Some(clamped)).build();
        }
        for (key, value) in &self.headers {
            req = req.header(key.as_str(), value.as_str());
        }
        req
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub struct HttpEvent {
    pub id: HttpRequestId,
    pub result: Result<HttpResponse, HttpError>,
}

struct RequestJob {
    id: HttpRequestId,
    spec: HttpRequest,
}

/// Asynchronous HTTP client backed by a bounded ureq worker pool.
pub struct HttpClient {
    waker: Waker,
    closed: bool,
    job_tx: Option<Sender<RequestJob>>,
    done_rx: Option<Receiver<HttpEvent>>,
    exit_rx: Option<Receiver<()>>,
    workers: Vec<JoinHandle<()>>,
    in_flight: usize,
    next_id: u64,
}

impl HttpClient {
    pub fn new(waker: Waker) -> Self {
        Self {
            waker,
            closed: false,
            job_tx: None,
            done_rx: None,
            exit_rx: None,
            workers: Vec::new(),
            in_flight: 0,
            next_id: 1,
        }
    }

    pub fn send(&mut self, spec: HttpRequest) -> Result<HttpRequestId, HttpError> {
        self.ensure_started()?;
        let Some(tx) = &self.job_tx else {
            return Err(HttpError::Closed);
        };
        if self.in_flight >= MAX_IN_FLIGHT {
            return Err(HttpError::TooManyRequests);
        }

        let id = HttpRequestId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);

        match tx.try_send(RequestJob { id, spec }) {
            Ok(()) => {
                self.in_flight += 1;
                Ok(id)
            }
            Err(TrySendError::Full(_)) => Err(HttpError::TooManyRequests),
            Err(TrySendError::Disconnected(_)) => Err(HttpError::Closed),
        }
    }

    pub fn drain_events(&mut self, out: &mut Vec<HttpEvent>) {
        let Some(rx) = &self.done_rx else {
            return;
        };
        while let Ok(ev) = rx.try_recv() {
            self.in_flight = self.in_flight.saturating_sub(1);
            out.push(ev);
        }
    }

    pub fn shutdown(&mut self) {
        self.closed = true;
        self.job_tx.take();
        self.in_flight = 0;
        if let Some(done_rx) = self.done_rx.take() {
            while done_rx.try_recv().is_ok() {}
        }
        let workers = std::mem::take(&mut self.workers);
        let exit_rx = self.exit_rx.take();
        join_workers_bounded(workers, exit_rx);
    }

    fn ensure_started(&mut self) -> Result<(), HttpError> {
        if self.closed {
            return Err(HttpError::Closed);
        }
        if self.job_tx.is_some() {
            return Ok(());
        }

        let (job_tx, job_rx) = crossbeam_channel::bounded::<RequestJob>(MAX_IN_FLIGHT);
        let (done_tx, done_rx) = crossbeam_channel::bounded::<HttpEvent>(MAX_IN_FLIGHT * 2);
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
            let waker = self.waker.clone();
            let agent_c = agent.clone();
            let exit_c = exit_tx.clone();
            match thread::Builder::new()
                .name(format!("hati-net-{idx}"))
                .spawn(move || {
                    let _exit_guard = exit_c;
                    worker_loop(agent_c, rx, tx, waker);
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
            return Err(HttpError::SpawnFailed);
        }

        self.job_tx = Some(job_tx);
        self.done_rx = Some(done_rx);
        self.exit_rx = Some(exit_rx);
        self.workers = workers;
        Ok(())
    }
}

impl Drop for HttpClient {
    fn drop(&mut self) {
        self.shutdown();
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
                // Workers are stuck in blocking HTTP I/O; detach instead of hanging exit.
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

fn worker_loop(agent: Agent, rx: Receiver<RequestJob>, tx: Sender<HttpEvent>, waker: Waker) {
    while let Ok(job) = rx.recv() {
        let event = execute_job(&agent, job);
        if tx.send(event).is_ok() {
            waker.wake();
        }
    }
}

fn execute_job(agent: &Agent, job: RequestJob) -> HttpEvent {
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
            return HttpEvent {
                id: job.id,
                result: Err(HttpError::Transport(err.to_string())),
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
        return HttpEvent {
            id: job.id,
            result: Err(HttpError::Transport(err.to_string())),
        };
    }
    if body.len() > MAX_BODY_BYTES {
        return HttpEvent {
            id: job.id,
            result: Err(HttpError::ResponseTooLarge),
        };
    }

    HttpEvent {
        id: job.id,
        result: Ok(HttpResponse { status, body }),
    }
}
