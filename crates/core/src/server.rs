//! Where switchyard-server listens and how a client asks it, so the server
//! and the pickers agree on both. The server (crates/server) keeps every
//! Rex server's rows and the task registry up to date from events; a client
//! asks it rather than fanning out to every host itself, and falls back to
//! the direct path when nothing answers.
//!
//! On the control-plane host, the protocol is newline-delimited JSON over a
//! Unix socket (`socket_path()`). On client hosts with `[control_plane] url`
//! configured, requests go over HTTP to that server (`GET /api/snapshot`,
//! `GET /api/subscribe`, and `POST /api/rpc`), keeping the single task registry
//! and control plane on one always-on host.
//!
//! A subscription starts with a full snapshot. This client asks for only what
//! changed after that (`"deltas": true` in the request, `?deltas=1` over
//! HTTP; see `deltas`) and rebuilds each snapshot itself. Hosts update
//! separately, so either side may be older: a server that doesn't know the
//! option ignores it and sends full snapshots, which are used as they come,
//! and a client that doesn't ask gets full ones.
//!
//! Over HTTP, often a slow link, the client also asks for compression
//! (`Accept-Encoding: deflate`; see `deflate`) and, for the pickers, for
//! snapshots without the task fields they don't read (`lean=1`; see
//! `deltas::make_lean`). The cmd+k float asks for only the open tasks as well
//! (`open=1`; see `deltas::open_only`). All are likewise ignored by a server
//! that doesn't know them.
//!
//! `pastes` turns a snapshot into the tab picker's data pastes (see the
//! tab-picker's standalone.rs), rewriting `"local"` / `"-"` host markers when
//! viewing snapshots from a remote control plane.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use crate::deflate::Inflate;
use crate::deltas;
use crate::links::Unlinked;
use crate::rex::{local_label, now, runtime_dir};
use crate::usage;

/// Set by `switchyard-server` itself so it never forwards RPCs back out to a
/// remote `control_plane.url`, even if misconfigured.
static LOCAL_SERVER_MODE: AtomicBool = AtomicBool::new(false);

type AlertSink = Box<dyn Fn(&str) + Send + Sync>;

/// Set by `switchyard-server` so in-process alerts (e.g. autoname warnings
/// during an HTTP RPC launch) publish straight to `State` without a loopback
/// socket hop.
static ALERT_SINK: OnceLock<AlertSink> = OnceLock::new();

/// Mark this process as the local `switchyard-server`, disabling remote
/// control-plane forwarding.
pub fn set_local_server_mode() {
    LOCAL_SERVER_MODE.store(true, Ordering::Relaxed);
}

/// Register the in-process alert handler (called by `switchyard-server`).
pub fn set_alert_sink<F: Fn(&str) + Send + Sync + 'static>(sink: F) {
    let _ = ALERT_SINK.set(Box::new(sink));
}

/// The remote control-plane base URL for this process, or `None` when running
/// on the control-plane host or inside `switchyard-server`.
#[must_use]
pub fn remote_url() -> Option<String> {
    if LOCAL_SERVER_MODE.load(Ordering::Relaxed) {
        return None;
    }
    crate::config::remote_control_url()
}

/// The server's socket, in this user's runtime directory.
#[must_use]
pub fn socket_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("server.sock"))
}

/// How long a client waits for a local memory-served reply before falling back.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// TCP connect timeout to a remote control plane over the tailnet.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Fast remote read/cache timeout (`snapshot`, `folders`, `probes`, `refresh`).
const FAST_HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// Long remote timeout for actions that may SSH, clone, bundle, or sync Atuin.
const ACTION_HTTP_TIMEOUT: Duration = Duration::from_secs(180);
/// The server may have to ask every host first, each for up to 30 s.
const USAGE_TIMEOUT: Duration = Duration::from_secs(40);
/// Idle read timeout on a remote `/api/subscribe` stream (server sends a
/// keepalive blank line every 30 s, so 90 s means the connection went dead,
/// e.g. across laptop sleep).
const SUBSCRIBE_HTTP_TIMEOUT: Duration = Duration::from_secs(90);
/// How long a remote subscription can be silent and still be trusted to
/// deliver changes: a keepalive's 30 s, and some for a slow link.
const QUIET: u64 = 45;
/// Maximum HTTP response headers size we accept from the control plane.
const MAX_HTTP_HEADERS: usize = 64 * 1024;

/// Which task fields to ask a remote server for. The local socket always
/// gives them all.
#[derive(Clone, Copy, PartialEq)]
pub enum Fields {
    All,
    /// All but the long ones the pickers don't read.
    Lean,
    /// The lean ones, of only the open tasks. An older server sends the ended
    /// ones too.
    Open,
}

fn send(cmd: &str) -> Result<BufReader<UnixStream>, String> {
    request(&json!({ "cmd": cmd }))
}

fn request(req: &Value) -> Result<BufReader<UnixStream>, String> {
    let path = socket_path().ok_or("no runtime directory for the server's socket")?;
    let mut stream = UnixStream::connect(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    stream
        .set_read_timeout(Some(REPLY_TIMEOUT))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{req}").map_err(|e| format!("switchyard-server: {e}"))?;
    Ok(BufReader::new(stream))
}

fn read_reply(reader: &mut impl BufRead) -> Result<Value, String> {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => Err("switchyard-server hung up".into()),
        Ok(_) => {
            let reply: Value =
                serde_json::from_str(&line).map_err(|e| format!("switchyard-server: {e}"))?;
            match reply["error"].as_str() {
                Some(e) => Err(format!("switchyard-server: {e}")),
                None => Ok(reply),
            }
        }
        Err(e) => Err(format!("switchyard-server: {e}")),
    }
}

/// Parse an `http://host[:port][/prefix]` base URL into `(host, port, host_header, base_path)`.
fn parse_http_url(url: &str) -> Result<(String, u16, String, String), String> {
    let rest = url
        .trim()
        .strip_prefix("http://")
        .ok_or_else(|| format!("control_plane.url must start with http://: {url}"))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].trim_end_matches('/')),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(format!("control_plane.url has no host: {url}"));
    }
    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let (addr, tail) = after_bracket
            .split_once(']')
            .ok_or_else(|| format!("invalid IPv6 host in {url}"))?;
        let port = match tail {
            "" => 80,
            s => s
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .ok_or_else(|| format!("invalid port in {url}"))?,
        };
        (addr.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p
            .parse::<u16>()
            .map_err(|_| format!("invalid port in {url}"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), 80)
    };
    if host.is_empty() {
        return Err(format!("control_plane.url has no host: {url}"));
    }
    Ok((host, port, authority.to_string(), path.to_string()))
}

fn connect_http(url: &str, timeout: Duration) -> Result<(TcpStream, String, String), String> {
    let (host, port, host_header, base_path) = parse_http_url(url)?;
    let addrs: Vec<_> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("can't resolve {host}:{port}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("no address for {host}:{port}"));
    }
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(FAST_HTTP_TIMEOUT));
                return Ok((stream, host_header, base_path));
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(format!(
        "can't reach control plane {host}:{port}: {}",
        last_err.map_or_else(|| "connection failed".into(), |e| e.to_string())
    ))
}

/// What a response's status line and headers say of it.
struct Head {
    status: u16,
    length: Option<usize>,
    /// The body is compressed.
    deflate: bool,
}

/// Read an HTTP response's head, leaving `reader` positioned at the first
/// byte of the response body.
fn read_http_head(reader: &mut impl BufRead) -> Result<Head, String> {
    let mut status_line = String::new();
    if reader
        .read_line(&mut status_line)
        .map_err(|e| format!("control plane read failed: {e}"))?
        == 0
    {
        return Err("control plane closed the connection".into());
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| {
            format!(
                "invalid HTTP status from control plane: {}",
                status_line.trim()
            )
        })?;
    let (mut length, mut deflate) = (None, false);
    let mut total = status_line.len();
    loop {
        let mut line = String::new();
        if reader
            .read_line(&mut line)
            .map_err(|e| format!("control plane read failed: {e}"))?
            == 0
        {
            return Err("control plane closed headers early".into());
        }
        total += line.len();
        if total > MAX_HTTP_HEADERS {
            return Err("control plane response headers too large".into());
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            let (name, val) = (name.trim(), val.trim());
            if name.eq_ignore_ascii_case("content-length") {
                length = val.parse().ok().or(length);
            } else if name.eq_ignore_ascii_case("content-encoding") {
                deflate = val.eq_ignore_ascii_case("deflate");
            }
        }
    }
    Ok(Head {
        status,
        length,
        deflate,
    })
}

fn http_json(
    url: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<Value, String> {
    let (mut stream, host_header, base_path) = connect_http(url, timeout)?;
    let payload = body.map(Value::to_string).unwrap_or_default();
    let mut head = format!(
        "{method} {base_path}{path} HTTP/1.1\r\nHost: {host_header}\r\nAccept-Encoding: deflate\r\nConnection: close\r\n"
    );
    if body.is_some() {
        let _ = write!(
            head,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        );
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(payload.as_bytes()))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("control plane write failed: {e}"))?;
    let mut reader = BufReader::new(stream);
    let Head {
        status,
        length,
        deflate,
    } = read_http_head(&mut reader)?;
    let mut buf = Vec::new();
    if let Some(len) = length {
        buf.resize(len, 0);
        reader
            .read_exact(&mut buf)
            .map_err(|e| format!("control plane read failed: {e}"))?;
    } else {
        reader
            .read_to_end(&mut buf)
            .map_err(|e| format!("control plane read failed: {e}"))?;
    }
    if deflate {
        let mut plain = Vec::new();
        Inflate::new(buf.as_slice())
            .read_to_end(&mut plain)
            .map_err(|e| format!("control plane read failed: {e}"))?;
        buf = plain;
    }
    let parsed: Result<Value, _> = serde_json::from_slice(&buf);
    if !(200..300).contains(&status) {
        if let Ok(v) = parsed
            && let Some(e) = v["error"].as_str()
        {
            return Err(e.to_string());
        }
        return Err(format!("control plane returned HTTP {status}"));
    }
    parsed.map_err(|e| format!("invalid JSON from control plane: {e}"))
}

/// Call `POST /api/rpc` at `url` with `body` and unwrap `error` if present.
///
/// # Errors
///
/// Fails when the control plane can't be reached, returns a non-2xx HTTP
/// status, or replies with an `error` field.
pub fn rpc_at(url: &str, body: &Value, timeout: Duration) -> Result<Value, String> {
    let reply = http_json(url, "POST", "/api/rpc", Some(body), timeout)?;
    if let Some(e) = reply["error"].as_str() {
        return Err(e.to_string());
    }
    Ok(reply)
}

/// Fetch `GET /api/snapshot` from `url`.
///
/// # Errors
///
/// Fails when the control plane can't be reached or returns invalid JSON.
pub fn snapshot_at(url: &str, fields: Fields) -> Result<Value, String> {
    let path = match fields {
        Fields::All => "/api/snapshot",
        Fields::Lean => "/api/snapshot?lean=1",
        Fields::Open => "/api/snapshot?lean=1&open=1",
    };
    let reply = http_json(url, "GET", path, None, FAST_HTTP_TIMEOUT)?;
    if let Some(e) = reply["error"].as_str() {
        return Err(format!("switchyard-server: {e}"));
    }
    Ok(reply)
}

/// Open a streaming `GET /api/subscribe` subscription at `url`.
///
/// # Errors
///
/// Fails when the control plane can't be reached, rejects the stream, or
/// fails to send the initial snapshot.
pub fn subscribe_at(url: &str, fields: Fields) -> Result<Subscription, String> {
    let (mut stream, host_header, base_path) = connect_http(url, FAST_HTTP_TIMEOUT)?;
    let lean = match fields {
        Fields::All => "",
        Fields::Lean => "&lean=1",
        Fields::Open => "&lean=1&open=1",
    };
    let head = format!(
        "GET {base_path}/api/subscribe?deltas=1{lean} HTTP/1.1\r\nHost: {host_header}\r\nAccept-Encoding: deflate\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|e| format!("control plane write failed: {e}"))?;
    let socket = stream.try_clone().map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let head = read_http_head(&mut reader)?;
    if head.status != 200 {
        return Err(format!(
            "control plane subscribe returned HTTP {}",
            head.status
        ));
    }
    let mut reader: Box<dyn BufRead + Send> = if head.deflate {
        Box::new(BufReader::new(Inflate::new(reader)))
    } else {
        Box::new(reader)
    };
    let last = Arc::new(AtomicU64::new(0));
    let first = read_http_stream_line(&mut reader, &last)?;
    // The clone is the same socket.
    let _ = socket.set_read_timeout(Some(SUBSCRIBE_HTTP_TIMEOUT));
    Ok(Subscription::new(first, SubReader::Http(reader, last)))
}

/// The stream's next message, noting in `heard` when each line comes.
fn read_http_stream_line(reader: &mut impl BufRead, heard: &AtomicU64) -> Result<Value, String> {
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return Err("switchyard-server hung up".into()),
            Ok(_) => {
                heard.store(now(), Ordering::Relaxed);
                // Blank lines are periodic keepalives.
                if line.trim().is_empty() {
                    continue;
                }
                let reply: Value =
                    serde_json::from_str(&line).map_err(|e| format!("switchyard-server: {e}"))?;
                if let Some(e) = reply["error"].as_str() {
                    return Err(format!("switchyard-server: {e}"));
                }
                return Ok(reply);
            }
            Err(e) => return Err(format!("switchyard-server: {e}")),
        }
    }
}

/// The server's current snapshot, or why it couldn't be had (most often:
/// no server running).
///
/// # Errors
///
/// Fails when no server answers or its reply is an error or unreadable.
pub fn snapshot(fields: Fields) -> Result<Value, String> {
    if let Some(url) = remote_url() {
        return snapshot_at(&url, fields);
    }
    read_reply(&mut send("snapshot")?)
}

/// `host`'s zoxide folders from the server's cache, one per line, or why
/// not (no server, or it has no good listing for `host`).
///
/// # Errors
///
/// Fails when no server answers or it has no listing for `host`.
pub fn folders(host: &str) -> Result<String, String> {
    let req = json!({ "cmd": "folders", "host": host });
    let reply = if let Some(url) = remote_url() {
        rpc_at(&url, &req, FAST_HTTP_TIMEOUT).map_err(|e| format!("switchyard-server: {e}"))?
    } else {
        read_reply(&mut request(&req)?)?
    };
    reply["folders"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "switchyard-server: no folders".into())
}

/// The server's cached host probes for `project` (see the module docs), or
/// why not.
///
/// # Errors
///
/// Fails when no server answers or it has no probes for `project`.
pub fn probes(project: &str) -> Result<Vec<Value>, String> {
    let req = json!({ "cmd": "probes", "project": project });
    let reply = if let Some(url) = remote_url() {
        rpc_at(&url, &req, FAST_HTTP_TIMEOUT).map_err(|e| format!("switchyard-server: {e}"))?
    } else {
        read_reply(&mut request(&req)?)?
    };
    reply["probes"]
        .as_array()
        .cloned()
        .ok_or_else(|| "switchyard-server: no probes".into())
}

/// Each configured profile's current default `HARNESS[:MODEL]` from the
/// remote control plane, which keeps the round-robin turns (see
/// `naming::default_harness`).
///
/// # Errors
///
/// Fails without a remote control plane, when it can't be reached, or when
/// its reply has no harnesses.
pub fn default_harnesses() -> Result<std::collections::HashMap<String, String>, String> {
    let url = remote_url().ok_or("no remote control plane configured")?;
    let reply = rpc_at(
        &url,
        &json!({ "cmd": "default_harnesses" }),
        FAST_HTTP_TIMEOUT,
    )
    .map_err(|e| format!("switchyard-server: {e}"))?;
    serde_json::from_value(reply["harnesses"].clone())
        .map_err(|e| format!("switchyard-server: harnesses: {e}"))
}

/// The usage of every host but `viewer`, which adds its own (see `usage`).
/// `sessions` are the ones `viewer` has logs of.
///
/// # Errors
///
/// Fails when no server answers, or an older one doesn't know the request.
pub fn usage(viewer: &str, sessions: &BTreeSet<&str>) -> Result<usage::Snapshot, String> {
    let req = json!({ "cmd": "usage", "host": viewer, "sessions": sessions });
    let reply = if let Some(url) = remote_url() {
        rpc_at(&url, &req, USAGE_TIMEOUT)?
    } else {
        let mut reader = request(&req)?;
        reader
            .get_ref()
            .set_read_timeout(Some(USAGE_TIMEOUT))
            .map_err(|e| e.to_string())?;
        read_reply(&mut reader)?
    };
    serde_json::from_value(reply).map_err(|e| format!("usage reply: {e}"))
}

/// Ask the server to check the task registry now, after an action changed
/// it. Quietly does nothing without a server: the registry is read fresh
/// on the direct path anyway.
pub fn refresh() {
    if let Some(url) = remote_url() {
        let _ = rpc_at(&url, &json!({ "cmd": "refresh" }), FAST_HTTP_TIMEOUT);
        return;
    }
    if let Ok(mut reader) = send("refresh") {
        let _ = read_reply(&mut reader);
    }
}

/// Surface a short warning/error toast in connected Switchyard UIs through
/// `switchyard-server`. Quietly does nothing when no server is running.
pub fn alert(text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if let Some(sink) = ALERT_SINK.get() {
        sink(text);
        return;
    }
    let req = json!({ "cmd": "alert", "text": text });
    if let Some(url) = remote_url() {
        let _ = rpc_at(&url, &req, FAST_HTTP_TIMEOUT);
        return;
    }
    if let Ok(mut reader) = request(&req) {
        let _ = read_reply(&mut reader);
    }
}

/// Snapshots as they change, starting with the current one, each whole
/// however it was sent. Iteration ends at the first error, such as the server
/// stopping or a missed update; subscribing again starts from a full one.
///
/// # Errors
///
/// Fails when no server answers or its first snapshot can't be read.
pub fn subscribe(fields: Fields) -> Result<Subscription, String> {
    if let Some(url) = remote_url() {
        return subscribe_at(&url, fields);
    }
    let mut reader = request(&json!({ "cmd": "subscribe", "deltas": true }))?;
    // The first reply comes at once, so it gets the usual timeout ...
    let first = read_reply(&mut reader)?;
    // ... but updates come only on changes, and a quiet minute is normal.
    reader
        .get_ref()
        .set_read_timeout(None)
        .map_err(|e| e.to_string())?;
    Ok(Subscription::new(first, SubReader::Unix(reader)))
}

enum SubReader {
    Unix(BufReader<UnixStream>),
    /// And when it last sent anything.
    Http(Box<dyn BufRead + Send>, Arc<AtomicU64>),
}

/// Tells whether a subscription can still be trusted to deliver changes.
#[derive(Clone, Default)]
pub struct Pulse(Option<Arc<AtomicU64>>);

impl Pulse {
    /// False when a remote server has missed a keepalive: the connection may
    /// have died without saying so, such as while a laptop slept. A local
    /// socket always says so.
    #[must_use]
    pub fn alive(&self) -> bool {
        // Wall time, as the monotonic clock stops in sleep.
        self.0
            .as_ref()
            .is_none_or(|heard| now().saturating_sub(heard.load(Ordering::Relaxed)) < QUIET)
    }
}

pub struct Subscription {
    /// The last snapshot, which the next delta applies to.
    snap: Value,
    /// `snap` is the first one, not yet returned.
    first: bool,
    reader: Option<SubReader>,
}

impl Subscription {
    fn new(first: Value, reader: SubReader) -> Self {
        Subscription {
            snap: first,
            first: true,
            reader: Some(reader),
        }
    }

    #[must_use]
    pub fn pulse(&self) -> Pulse {
        Pulse(match &self.reader {
            Some(SubReader::Http(_, heard)) => Some(heard.clone()),
            _ => None,
        })
    }

    /// Bring `snap` up to date with the server's next message.
    fn advance(&mut self, mut reply: Value) -> Result<(), String> {
        if let Some(delta) = reply.get_mut("delta") {
            return deltas::apply(&mut self.snap, delta.take())
                .map_err(|e| format!("switchyard-server: {e}"));
        }
        self.snap = reply;
        Ok(())
    }
}

impl Iterator for Subscription {
    type Item = Result<Value, String>;

    fn next(&mut self) -> Option<Self::Item> {
        if std::mem::take(&mut self.first) {
            return Some(Ok(self.snap.clone()));
        }
        let reply = match self.reader.as_mut()? {
            SubReader::Unix(r) => read_reply(r),
            SubReader::Http(r, heard) => read_http_stream_line(r, heard),
        };
        let next = reply.and_then(|reply| self.advance(reply));
        if next.is_err() {
            self.reader = None;
        }
        Some(next.map(|()| self.snap.clone()))
    }
}

fn remote_rpc(body: &Value) -> Result<Value, String> {
    let url = remote_url().ok_or("no remote control plane configured")?;
    rpc_at(&url, body, ACTION_HTTP_TIMEOUT)
}

fn reply_string(reply: &Value, key: &str) -> Result<String, String> {
    reply[key]
        .as_str()
        .map(String::from)
        .ok_or_else(|| format!("control plane reply missing {key}"))
}

/// Fetch reconciled or live tasks from the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or returns an error.
pub fn remote_tasks(live: bool) -> Result<Vec<Value>, String> {
    let reply = remote_rpc(&json!({ "cmd": "tasks", "live": live }))?;
    reply["tasks"]
        .as_array()
        .cloned()
        .ok_or_else(|| "control plane reply missing tasks".into())
}

/// Open a session for `dir` on `host` (or `auto`) through the remote control
/// plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or `open_on` fails.
pub fn remote_open(host: &str, dir: &str) -> Result<(String, String), String> {
    let reply = remote_rpc(&json!({ "cmd": "open", "host": host, "dir": dir }))?;
    Ok((
        reply_string(&reply, "host")?,
        reply_string(&reply, "session")?,
    ))
}

/// Parameters for launching a task through the remote control plane.
pub struct LaunchRequest<'a> {
    pub host: &'a str,
    pub path: &'a str,
    pub name: &'a str,
    pub harness: &'a str,
    pub prompt: Option<&'a str>,
    pub prompt_ref: Option<&'a str>,
    pub from_host: Option<&'a str>,
    pub work_item: Option<&'a str>,
}

/// Launch a task through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or launch fails.
pub fn remote_launch(req: &LaunchRequest<'_>) -> Result<(String, String, String), String> {
    let reply = remote_rpc(&json!({
        "cmd": "launch",
        "host": req.host,
        "path": req.path,
        "name": req.name,
        "harness": req.harness,
        "prompt": req.prompt,
        "prompt_ref": req.prompt_ref,
        "from_host": req.from_host,
        "work_item": req.work_item,
    }))?;
    Ok((
        reply_string(&reply, "host")?,
        reply_string(&reply, "session")?,
        reply_string(&reply, "window")?,
    ))
}

/// Run `actions::act` through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or the action fails.
pub fn remote_act(action: &str, host: &str, session: &str, window: &str) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "act",
        "action": action,
        "host": host,
        "session": session,
        "window": window,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::archive_family` through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or archiving fails.
pub fn remote_archive_family(
    action: &str,
    host: &str,
    session: &str,
    window: &str,
) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "archive_family",
        "action": action,
        "host": host,
        "session": session,
        "window": window,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::snooze` through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or snoozing fails.
pub fn remote_snooze(window: &str, until: u64) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "snooze",
        "window": window,
        "until": until,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::suspend` through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or suspending fails.
pub fn remote_suspend(
    host: &str,
    session: &str,
    window: &str,
    note: Option<&str>,
) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "suspend",
        "host": host,
        "session": session,
        "window": window,
        "note": note,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::message` (with optional source host for pasted uploads)
/// through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or messaging fails.
pub fn remote_message(
    host: &str,
    session: &str,
    window: &str,
    text: &str,
    from: Option<&str>,
) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "message",
        "host": host,
        "session": session,
        "window": window,
        "text": text,
        "from_host": from,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::message_ref` through the remote control plane (when the prompt
/// file lives on another host), carrying the caller host (`from`) so pasted
/// local image paths on the client machine can still be copied to the agent.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or messaging fails.
pub fn remote_message_ref(
    host: &str,
    session: &str,
    window: &str,
    prompt_ref: &str,
    from: Option<&str>,
) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "message",
        "host": host,
        "session": session,
        "window": window,
        "prompt_ref": prompt_ref,
        "from_host": from,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::interrupt` through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or interrupting fails.
pub fn remote_interrupt(host: &str, session: &str, window: &str) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "interrupt",
        "host": host,
        "session": session,
        "window": window,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::answer_question` through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or answering fails.
pub fn remote_answer(
    host: &str,
    session: &str,
    window: &str,
    response: &crate::actions::QuestionResponse,
) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "answer",
        "host": host,
        "session": session,
        "window": window,
        "response": response,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::switch_harness` through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or switching fails.
pub fn remote_switch(
    host: &str,
    session: &str,
    window: &str,
    target: &str,
) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "switch",
        "host": host,
        "session": session,
        "window": window,
        "harness": target,
    }))?;
    reply_string(&reply, "result")
}

/// Run `actions::move_host` through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or moving fails.
pub fn remote_move(
    host: &str,
    session: &str,
    window: &str,
    target: &str,
) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "move",
        "host": host,
        "session": session,
        "window": window,
        "target": target,
    }))?;
    reply_string(&reply, "result")
}

/// Remove `refs` from open tasks for `worktree` on `host` through the remote
/// control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or unlinking fails.
pub fn remote_unlink(host: &str, worktree: &str, refs: &[&str]) -> Result<Vec<Unlinked>, String> {
    let reply = remote_rpc(&json!({
        "cmd": "unlink",
        "host": host,
        "worktree": worktree,
        "refs": refs,
    }))?;
    let outcomes = reply["outcomes"]
        .as_array()
        .ok_or("control plane reply missing outcomes")?;
    Ok(outcomes
        .iter()
        .map(|v| match v.as_str() {
            Some("removed") => Unlinked::Removed,
            Some("derived") => Unlinked::Derived,
            _ => Unlinked::Absent,
        })
        .collect())
}

/// Fetch a tab's transcript through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached.
pub fn remote_transcript(host: &str, session: &str, window: &str) -> Result<Value, String> {
    let reply = remote_rpc(&json!({
        "cmd": "transcript",
        "host": host,
        "session": session,
        "window": window,
    }))?;
    Ok(reply["result"].clone())
}

/// Fetch a tab's git changes through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached.
pub fn remote_changes(host: &str, session: &str, window: &str) -> Result<Value, String> {
    let reply = remote_rpc(&json!({
        "cmd": "changes",
        "host": host,
        "session": session,
        "window": window,
    }))?;
    Ok(reply["result"].clone())
}

/// Resolve a tab's checkout directory through the remote control plane.
///
/// # Errors
///
/// Fails when the remote control plane can't be reached or the directory can't
/// be found.
pub fn remote_task_dir(host: &str, session: &str, window: &str) -> Result<String, String> {
    let reply = remote_rpc(&json!({
        "cmd": "task_dir",
        "host": host,
        "session": session,
        "window": window,
    }))?;
    reply_string(&reply, "dir")
}

/// Hex-encode a host label as `host_rows.lua` does.
fn hex_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Rewrite a host's `S` header lines when viewing a snapshot produced by a
/// remote control plane (`server_host` != `viewer_local`).
fn rewrite_rows(rows: &str, host: &str, server_host: &str, viewer_local: &str) -> String {
    if host == "local" {
        let replacement = format!("S\t{}\t{server_host}\t", hex_encode(server_host));
        let mut out = String::with_capacity(rows.len());
        for line in rows.split_inclusive('\n') {
            if let Some(rest) = line.strip_prefix("S\t-\tlocal\t") {
                out.push_str(&replacement);
                out.push_str(rest);
            } else {
                out.push_str(line);
            }
        }
        return out;
    }
    if host == viewer_local {
        let prefix = format!("S\t{}\t{viewer_local}\t", hex_encode(viewer_local));
        let mut out = String::with_capacity(rows.len());
        for line in rows.split_inclusive('\n') {
            if let Some(rest) = line.strip_prefix(&prefix) {
                out.push_str("S\t-\tlocal\t");
                out.push_str(rest);
            } else {
                out.push_str(line);
            }
        }
        return out;
    }
    rows.to_string()
}

/// The tab picker's data pastes for a snapshot, as (kind, body) in delivery
/// order, leaving out what the server doesn't know yet.
#[must_use]
pub fn pastes(snap: &Value) -> Vec<(&'static str, String)> {
    pastes_for(snap, &local_label())
}

/// `pastes` viewed from `viewer_local`: when `snap["server_host"]` is set and
/// differs from `viewer_local`, the server's `"local"` host is rewritten to
/// its real label and `viewer_local`'s host (if present) becomes `"local"` /
/// `"-"` and is placed first.
#[must_use]
pub fn pastes_for(snap: &Value, viewer_local: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let hosts = snap["hosts"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let server_host = snap["server_host"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != viewer_local);
    if !hosts.is_empty() {
        let mut ordered: Vec<&Value> = hosts.iter().collect();
        if server_host.is_some()
            && let Some(pos) = ordered
                .iter()
                .position(|h| h["host"].as_str() == Some(viewer_local))
        {
            let local_entry = ordered.remove(pos);
            ordered.insert(0, local_entry);
        }
        let (mut rows, mut failed, mut first_error) = (String::new(), String::new(), None);
        let mut answered = false;
        for h in ordered {
            let raw_name = h["host"].as_str().unwrap_or("?");
            let display_name = match server_host {
                Some(sh) if raw_name == "local" => sh,
                _ => raw_name,
            };
            let raw_rows = h["rows"].as_str().unwrap_or("");
            match server_host {
                Some(sh) => rows.push_str(&rewrite_rows(raw_rows, raw_name, sh, viewer_local)),
                None => rows.push_str(raw_rows),
            }
            answered |= !h["age_ms"].is_null();
            let why = match h["error"].as_str() {
                Some(e) => {
                    first_error.get_or_insert_with(|| format!("{display_name}: {e}"));
                    e
                }
                None if h["age_ms"].is_null() => "not listed yet",
                None => continue,
            };
            failed.push_str(&failed_row(display_name, why));
        }
        match first_error {
            Some(e) if !answered => out.push(("error", e)),
            _ if !answered => {}
            _ => out.push(("rows", rows + &failed)),
        }
    }
    let checked = snap["tasks_checked"].as_bool() == Some(true);
    let error = snap["tasks_error"].as_str();
    match &snap["tasks"] {
        Value::Array(_) => {
            out.push((
                if checked { "tasks" } else { "live" },
                snap["tasks"].to_string(),
            ));
            if let (false, Some(e)) = (checked, error) {
                out.push(("tasks-error", e.to_string()));
            }
        }
        _ => {
            if let Some(e) = error {
                out.push(("tasks-error", e.to_string()));
            }
        }
    }
    if let (Some(id), Some(text)) = (
        snap["alert"]["id"].as_u64(),
        snap["alert"]["text"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        out.push(("alert", format!("{id}\t{text}")));
    }
    out
}

/// The rows' note that a host's tabs are missing or stale, kept to one
/// row: tabs and newlines in the message become spaces.
fn failed_row(host: &str, why: &str) -> String {
    let why: String = why
        .trim()
        .chars()
        .map(|c| if c == '\t' || c == '\n' { ' ' } else { c })
        .collect();
    format!("E\t{host}\t{why}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host(name: &str, rows: &str, age: Option<u64>, error: Option<&str>) -> Value {
        json!({ "host": name, "rows": rows, "age_ms": age, "error": error, "watching": true })
    }

    #[test]
    fn pastes_carry_every_host_and_checked_tasks() {
        let snap = json!({
            "hosts": [host("local", "S\t-\tlocal\ts1\ta\n", Some(5), None), host("miller", "S\tx\tmiller\ts2\tb\n", Some(9), None)],
            "tasks": [{"window_id": "w"}], "tasks_checked": true, "tasks_error": null,
        });
        assert_eq!(
            pastes(&snap),
            vec![
                (
                    "rows",
                    "S\t-\tlocal\ts1\ta\nS\tx\tmiller\ts2\tb\n".to_string()
                ),
                ("tasks", r#"[{"window_id":"w"}]"#.to_string()),
            ]
        );
    }

    #[test]
    fn pastes_for_remote_viewer_rewrites_local_and_viewer_hosts() {
        let mac_hex = hex_encode("m4-mbp");
        let omarchy_hex = hex_encode("omarchy");
        let snap = json!({
            "server_host": "omarchy",
            "hosts": [
                host("local", "S\t-\tlocal\ts1\tmarvin\nT\tw1\tworking\tchat\t~\n", Some(5), None),
                host("miller", "S\t6d696c6c6572\tmiller\ts2\tcalc\n", Some(9), None),
                host("m4-mbp", &format!("S\t{mac_hex}\tm4-mbp\ts3\tagents\nT\tw3\t\tswitchyard\t~\n"), Some(4), None),
            ],
            "tasks": [], "tasks_checked": true, "tasks_error": null,
        });
        let got = pastes_for(&snap, "m4-mbp");
        assert_eq!(
            got[0],
            (
                "rows",
                format!(
                    "S\t-\tlocal\ts3\tagents\nT\tw3\t\tswitchyard\t~\n\
                     S\t{omarchy_hex}\tomarchy\ts1\tmarvin\nT\tw1\tworking\tchat\t~\n\
                     S\t6d696c6c6572\tmiller\ts2\tcalc\n"
                )
            )
        );
        // Viewing from the server itself keeps rows as-is.
        let same = pastes_for(&snap, "omarchy");
        assert!(same[0].1.starts_with("S\t-\tlocal\ts1\tmarvin\n"));
    }

    #[test]
    fn failed_hosts_keep_their_rows_and_get_a_note() {
        let snap = json!({
            "hosts": [
                host("local", "S\t-\tlocal\ts1\ta\n", Some(5), None),
                host("miller", "S\tx\tmiller\ts2\tb\n", Some(60000), Some("watcher exited (1)\nssh: gone")),
                host("drummer", "", None, None),
            ],
            "tasks": [], "tasks_checked": false, "tasks_error": null,
        });
        assert_eq!(
            pastes(&snap),
            vec![
                (
                    "rows",
                    "S\t-\tlocal\ts1\ta\nS\tx\tmiller\ts2\tb\n\
                E\tmiller\twatcher exited (1) ssh: gone\n\
                E\tdrummer\tnot listed yet\n"
                        .to_string()
                ),
                ("live", "[]".to_string()),
            ]
        );
    }

    #[test]
    fn nothing_listed_anywhere_is_an_error_or_nothing() {
        let mut snap = json!({
            "hosts": [host("local", "", None, Some("can't start rex")), host("miller", "", None, None)],
            "tasks": null, "tasks_checked": false, "tasks_error": "bad json",
        });
        assert_eq!(
            pastes(&snap),
            vec![
                ("error", "local: can't start rex".to_string()),
                ("tasks-error", "bad json".to_string()),
            ]
        );
        // A server that has only just started knows nothing yet.
        snap["hosts"][0]["error"] = Value::Null;
        snap["tasks_error"] = Value::Null;
        assert_eq!(pastes(&snap), [] as [(&str, String); 0]);
        assert_eq!(
            pastes(&json!({ "hosts": [], "tasks": null })),
            [] as [(&str, String); 0]
        );
    }

    #[test]
    fn unchecked_tasks_that_failed_their_check_stay_live() {
        let snap = json!({
            "hosts": [host("local", "", Some(1), None)],
            "tasks": [], "tasks_checked": false, "tasks_error": "ssh: timeout",
        });
        assert_eq!(
            pastes(&snap),
            vec![
                ("rows", String::new()),
                ("live", "[]".to_string()),
                ("tasks-error", "ssh: timeout".to_string()),
            ]
        );
    }

    #[test]
    fn a_remote_subscription_gone_quiet_is_not_trusted() {
        let heard = |ago: u64| Pulse(Some(Arc::new(AtomicU64::new(now() - ago))));
        assert!(heard(31).alive());
        assert!(!heard(QUIET + 1).alive());
        assert!(Pulse(None).alive());
    }

    #[test]
    fn parses_http_urls() {
        assert_eq!(
            parse_http_url("http://omarchy.taila14c2.ts.net:7391/").unwrap(),
            (
                "omarchy.taila14c2.ts.net".into(),
                7391,
                "omarchy.taila14c2.ts.net:7391".into(),
                String::new()
            )
        );
        assert_eq!(
            parse_http_url("http://[::1]:7391/sub/").unwrap(),
            ("::1".into(), 7391, "[::1]:7391".into(), "/sub".into())
        );
        assert_eq!(
            parse_http_url("http://omarchy").unwrap(),
            ("omarchy".into(), 80, "omarchy".into(), String::new())
        );
        assert!(parse_http_url("https://omarchy:7391").is_err());
        assert!(parse_http_url("http://").is_err());
    }

    #[test]
    fn pastes_include_non_empty_alerts() {
        let snap = json!({
            "hosts": [],
            "tasks": null,
            "alert": { "id": 7, "text": "claude autoname failed (used pi): 503" },
        });
        assert_eq!(
            pastes(&snap),
            vec![("alert", "7\tclaude autoname failed (used pi): 503".into())]
        );
        let none = json!({ "hosts": [], "tasks": null, "alert": null });
        assert_eq!(pastes(&none), [] as [(&str, String); 0]);
    }
}
