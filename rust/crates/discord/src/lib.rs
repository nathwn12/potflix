pub mod activity;
pub mod fakepipe;

#[cfg(test)]
mod activity_test;
#[cfg(test)]
mod pipe_test;

mod win;

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::activity::{ActivityPayload, Command, SetActivityArgs, new_activity, new_nonce, pid};
use crate::win::{NamedPipe, ReadBytes, WriteBytes};

pub use crate::activity::{Activity, ActivityButton, wire_json};
pub use crate::fakepipe::{FakeConn, FakeServer};

pub type Opcode = i32;

pub const OP_HANDSHAKE: Opcode = 0;
pub const OP_FRAME: Opcode = 1;
pub const OP_CLOSE: Opcode = 2;
pub const OP_PING: Opcode = 3;
pub const OP_PONG: Opcode = 4;

pub const DEFAULT_PIPE_BASE: &str = r"\\.\pipe\discord-ipc-";

const PIPE_SUFFIXES: i32 = 10;

const MAX_FRAME_BYTES: i32 = 1 << 20;

const ACK_TIMEOUT: Duration = Duration::from_secs(2);

const BACKOFF_MAX: Duration = Duration::from_secs(60);

const READY_GRACE: Duration = Duration::from_secs(45);

#[derive(Debug)]
pub enum Error {
    NotConnected,
    NotReady,
    WriteTimeout { after: Duration, source: io::Error },
    Io(io::Error),
    Json(serde_json::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotConnected => write!(f, "discord: not connected"),
            Error::NotReady => write!(f, "discord: not ready"),
            Error::WriteTimeout { after, source } => {
                write!(f, "discord: write timeout after {after:?}: {source}")
            }
            Error::Io(e) => std::fmt::Display::fmt(e, f),
            Error::Json(e) => std::fmt::Display::fmt(e, f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::WriteTimeout { source, .. } => Some(source),
            Error::Io(e) => Some(e),
            Error::Json(e) => Some(e),
            Error::NotConnected | Error::NotReady => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

pub type ConnectFn = Box<dyn Fn() + Send + Sync>;
pub type FrameFn = Box<dyn Fn(&[u8]) + Send + Sync>;
pub type ReplyFn = Box<dyn Fn(Reply) + Send + Sync>;
pub type AckTimeoutFn = Box<dyn Fn(&str) + Send + Sync>;
pub type DropFn = Box<dyn Fn(&Error) + Send + Sync>;

#[derive(Debug, Serialize)]
struct Handshake<'a> {
    v: i32,
    client_id: &'a str,
}

#[derive(Default)]
pub struct Config {
    pub client_id: String,
    pub pipe_base: String,
    pub retry_delay: Duration,
    pub on_connect: Option<ConnectFn>,
    pub on_frame: Option<FrameFn>,
    pub on_reply: Option<ReplyFn>,
    pub on_ack_timeout: Option<AckTimeoutFn>,
    pub on_drop: Option<DropFn>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    pub nonce: String,
    pub evt: String,
    pub code: i32,
    pub message: String,
    pub error: bool,
}

struct State {
    conn: Option<Arc<NamedPipe>>,
    ready: bool,
    ready_at: Option<Instant>,
    shut: bool,
}

struct Inner {
    cfg: Config,
    state: Mutex<State>,
    retry: Condvar,
    wmu: Mutex<()>,
    pending: Mutex<HashMap<String, Arc<NamedPipe>>>,
    generation: AtomicI64,
}

pub struct Client {
    inner: Arc<Inner>,
    write_timeout: Duration,
    ready_grace: Duration,
    retry_probe: Option<mpsc::Sender<RetryEvent>>,
}

impl Client {
    pub fn new(mut cfg: Config) -> Client {
        if cfg.pipe_base.is_empty() {
            cfg.pipe_base = DEFAULT_PIPE_BASE.to_string();
        }
        if cfg.retry_delay.is_zero() {
            cfg.retry_delay = Duration::from_secs(5);
        }
        Client {
            inner: Arc::new(Inner {
                cfg,
                state: Mutex::new(State {
                    conn: None,
                    ready: false,
                    ready_at: None,
                    shut: false,
                }),
                retry: Condvar::new(),
                wmu: Mutex::new(()),
                pending: Mutex::new(HashMap::new()),
                generation: AtomicI64::new(0),
            }),
            write_timeout: ACK_TIMEOUT,
            ready_grace: READY_GRACE,
            retry_probe: None,
        }
    }

    pub fn start(&self) {
        let inner = Arc::clone(&self.inner);
        let write_timeout = self.write_timeout;
        let ready_grace = self.ready_grace;
        let retry_probe = self.retry_probe.clone();
        drop(thread::spawn(move || {
            supervise(inner, write_timeout, ready_grace, retry_probe);
        }));
    }

    pub fn close(&self) -> io::Result<()> {
        let conn = {
            let mut st = self.inner.state.lock().expect("client state");
            if st.shut {
                return Ok(());
            }
            st.shut = true;
            st.ready = false;
            st.conn.take()
        };
        self.inner.retry.notify_all();
        self.inner.clear_pending();
        if let Some(c) = conn {
            c.close();
        }
        Ok(())
    }

    pub fn generation(&self) -> i64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    pub fn set_activity(&self, a: Activity) -> Result<(), Error> {
        self.send("SET_ACTIVITY", Some(new_activity(&a)))
    }

    pub fn clear_activity(&self) -> Result<(), Error> {
        self.send("SET_ACTIVITY", None)
    }

    fn send(&self, cmd: &'static str, activity: Option<ActivityPayload>) -> Result<(), Error> {
        let cmd = Command {
            cmd,
            args: SetActivityArgs {
                pid: pid(),
                activity,
            },
            nonce: new_nonce(),
        };
        let payload = serde_json::to_vec(&cmd).map_err(Error::Json)?;
        let (conn, ready) = {
            let st = self.inner.state.lock().expect("client state");
            (st.conn.clone(), st.ready)
        };
        let Some(conn) = conn else {
            return Err(Error::NotConnected);
        };
        if !ready {
            return Err(Error::NotReady);
        }
        self.inner.begin_pending(&cmd.nonce, &conn);
        let _wmu = self.inner.wmu.lock().expect("write mutex");
        conn.set_write_deadline(Some(Instant::now() + self.write_timeout));
        let res = write_frame(&*conn, OP_FRAME, &payload);
        conn.set_write_deadline(None);
        match res {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                self.inner.abort(&conn);
                Err(Error::WriteTimeout {
                    after: self.write_timeout,
                    source: e,
                })
            }
            other => other.map_err(Error::Io),
        }
    }
}

impl Inner {
    fn closed(&self) -> bool {
        self.state.lock().expect("client state").shut
    }

    fn abort(&self, conn: &Arc<NamedPipe>) {
        {
            let mut st = self.state.lock().expect("client state");
            if st.conn.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, conn)) {
                st.conn = None;
                st.ready = false;
            }
        }
        conn.close();
    }

    fn begin_pending(self: &Arc<Inner>, nonce: &str, conn: &Arc<NamedPipe>) {
        self.pending
            .lock()
            .expect("pending")
            .insert(nonce.to_string(), Arc::clone(conn));
        if self.cfg.on_ack_timeout.is_none() {
            return;
        }
        let inner = Arc::clone(self);
        let nonce = nonce.to_string();
        drop(thread::spawn(move || {
            thread::sleep(ACK_TIMEOUT);
            inner.ack_expired(&nonce);
        }));
    }

    fn ack_expired(&self, nonce: &str) {
        let Some(conn) = self.pending.lock().expect("pending").remove(nonce) else {
            return;
        };
        if self.closed() {
            return;
        }
        if let Some(cb) = &self.cfg.on_ack_timeout {
            cb(nonce);
        }
        self.abort(&conn);
    }

    fn take_pending(&self, nonce: &str) -> bool {
        self.pending
            .lock()
            .expect("pending")
            .remove(nonce)
            .is_some()
    }

    fn clear_pending(&self) {
        self.pending.lock().expect("pending").clear();
    }

    fn retry_wait(&self, d: Duration) -> bool {
        let shut = self.state.lock().expect("client state");
        if shut.shut {
            return true;
        }
        let (guard, _) = self.retry.wait_timeout(shut, d).expect("client state");
        guard.shut
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryEvent {
    Wait(Duration),
    Woke,
}

struct SessionOutcome {
    result: Result<(), Error>,
    ready_for: Option<Duration>,
}

impl SessionOutcome {
    fn failed(result: Error) -> SessionOutcome {
        SessionOutcome {
            result: Err(result),
            ready_for: None,
        }
    }

    fn healthy(&self, grace: Duration) -> bool {
        self.ready_for.is_some_and(|d| d >= grace)
    }
}

fn backoff_delay(base: Duration, consecutive_unhealthy: u32) -> Duration {
    let factor = 1u32.checked_shl(consecutive_unhealthy).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(BACKOFF_MAX.max(base))
}

fn supervise(
    inner: Arc<Inner>,
    write_timeout: Duration,
    ready_grace: Duration,
    retry_probe: Option<mpsc::Sender<RetryEvent>>,
) {
    let mut consecutive_unhealthy: u32 = 0;
    loop {
        let session = connect_and_pump(&inner, write_timeout);
        if inner.closed() {
            return;
        }
        if let Err(e) = &session.result
            && let Some(cb) = &inner.cfg.on_drop
        {
            cb(e);
        }
        let healthy = session.healthy(ready_grace);
        if healthy {
            consecutive_unhealthy = 0;
        }
        let delay = backoff_delay(inner.cfg.retry_delay, consecutive_unhealthy);
        if !healthy {
            consecutive_unhealthy = consecutive_unhealthy.saturating_add(1);
        }
        if let Some(tx) = &retry_probe {
            let _ = tx.send(RetryEvent::Wait(delay));
        }
        let shut = inner.retry_wait(delay);
        if let Some(tx) = &retry_probe {
            let _ = tx.send(RetryEvent::Woke);
        }
        if shut {
            return;
        }
    }
}

fn connect_and_pump(inner: &Arc<Inner>, write_timeout: Duration) -> SessionOutcome {
    let conn = match dial(inner) {
        Ok(pipe) => Arc::new(pipe),
        Err(e) => return SessionOutcome::failed(Error::Io(e)),
    };

    let handshake = match serde_json::to_vec(&Handshake {
        v: 1,
        client_id: &inner.cfg.client_id,
    }) {
        Ok(h) => h,
        Err(e) => return SessionOutcome::failed(Error::Json(e)),
    };
    {
        let _wmu = inner.wmu.lock().expect("write mutex");
        if let Err(e) = write_frame_bounded(&conn, OP_HANDSHAKE, &handshake, write_timeout) {
            return SessionOutcome::failed(e);
        }
    }

    {
        let mut st = inner.state.lock().expect("client state");
        st.conn = Some(Arc::clone(&conn));
        st.ready = false;
        st.ready_at = None;
    }
    if inner.closed() {
        let mut st = inner.state.lock().expect("client state");
        st.conn = None;
        st.ready = false;
        st.ready_at = None;
        drop(st);
        conn.close();
        return SessionOutcome::failed(Error::NotConnected);
    }

    let result = pump(inner, &conn, write_timeout);

    let ready_for = {
        let mut st = inner.state.lock().expect("client state");
        let ready_for = st.ready_at.map(|t| t.elapsed());
        st.conn = None;
        st.ready = false;
        st.ready_at = None;
        ready_for
    };
    inner.clear_pending();
    conn.close();
    SessionOutcome { result, ready_for }
}

fn dial(inner: &Arc<Inner>) -> io::Result<NamedPipe> {
    let mut last_err: Option<io::Error> = None;
    for i in 0..PIPE_SUFFIXES {
        let name = format!("{}{}", inner.cfg.pipe_base, i);
        match NamedPipe::open(&name) {
            Ok(pipe) => return Ok(pipe),
            Err(e) => last_err = Some(e),
        }
    }
    let last = last_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no pipe suffix probed"));
    Err(io::Error::new(
        last.kind(),
        format!("no discord-ipc pipe 0..{}: {last}", PIPE_SUFFIXES - 1),
    ))
}

fn pump(inner: &Arc<Inner>, conn: &NamedPipe, write_timeout: Duration) -> Result<(), Error> {
    loop {
        let (op, payload) = read_frame(conn).map_err(Error::Io)?;
        match op {
            OP_PING => {
                let _wmu = inner.wmu.lock().expect("write mutex");
                write_frame_bounded(conn, OP_PONG, &payload, write_timeout)?;
            }
            OP_FRAME => dispatch_frame(inner, &payload),
            OP_CLOSE => {
                return Err(Error::Io(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "closed by peer",
                )));
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct InFrame {
    evt: Option<String>,
    nonce: Option<String>,
    data: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ReplyData {
    code: i32,
    message: String,
}

fn dispatch_frame(inner: &Arc<Inner>, payload: &[u8]) {
    let m: InFrame = serde_json::from_slice(payload).unwrap_or_default();

    if m.evt.as_deref() == Some("READY") {
        let already = {
            let mut st = inner.state.lock().expect("client state");
            let already = st.ready;
            st.ready = true;
            st.ready_at.get_or_insert_with(Instant::now);
            already
        };
        if !already {
            inner.generation.fetch_add(1, Ordering::SeqCst);
            if let Some(cb) = &inner.cfg.on_connect {
                cb();
            }
        }
    }

    let nonce = m.nonce.as_deref().unwrap_or("");
    if inner.cfg.on_reply.is_some() && !nonce.is_empty() && inner.take_pending(nonce) {
        let mut r = Reply {
            nonce: nonce.to_string(),
            ..Reply::default()
        };
        if let Some(evt) = &m.evt {
            r.evt = evt.clone();
            r.error = evt == "ERROR";
        }
        if r.error
            && let Some(data) = &m.data
            && let Ok(d) = serde_json::from_value::<ReplyData>(data.clone())
        {
            r.code = d.code;
            r.message = redact_client_id(&d.message, &inner.cfg.client_id);
        }
        if let Some(cb) = &inner.cfg.on_reply {
            cb(r);
        }
    }
    if let Some(cb) = &inner.cfg.on_frame {
        cb(payload);
    }
}

fn redact_client_id(s: &str, client_id: &str) -> String {
    if s.is_empty() || client_id.is_empty() {
        return s.to_string();
    }
    s.replace(client_id, "<redacted>")
}

fn write_frame_bounded(
    conn: &NamedPipe,
    op: Opcode,
    payload: &[u8],
    timeout: Duration,
) -> Result<(), Error> {
    conn.set_write_deadline(Some(Instant::now() + timeout));
    let res = write_frame(conn, op, payload);
    conn.set_write_deadline(None);
    res.map_err(Error::Io)
}

fn write_frame<W: WriteBytes + ?Sized>(w: &W, op: Opcode, payload: &[u8]) -> io::Result<()> {
    let len = i32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame payload too large"))?;
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(payload);
    write_all(w, &frame)
}

fn read_frame<R: ReadBytes + ?Sized>(r: &R) -> io::Result<(Opcode, Vec<u8>)> {
    let mut hdr = [0u8; 8];
    read_full(r, &mut hdr)?;
    let op = Opcode::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let n = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if !(0..=MAX_FRAME_BYTES).contains(&n) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad frame length {n}"),
        ));
    }
    let mut payload = vec![0u8; n as usize];
    read_full(r, &mut payload)?;
    Ok((op, payload))
}

fn write_all<W: WriteBytes + ?Sized>(w: &W, buf: &[u8]) -> io::Result<()> {
    let mut off = 0;
    while off < buf.len() {
        let n = w.write_some(&buf[off..])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "named pipe write returned 0 bytes",
            ));
        }
        off += n;
    }
    Ok(())
}

fn read_full<R: ReadBytes + ?Sized>(r: &R, buf: &mut [u8]) -> io::Result<()> {
    let mut off = 0;
    while off < buf.len() {
        let n = r.read_some(&mut buf[off..])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "named pipe closed",
            ));
        }
        off += n;
    }
    Ok(())
}
