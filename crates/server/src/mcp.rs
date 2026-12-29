//! The MCP endpoint: Switchyard's task operations for agents on any tailnet
//! host. Only the config host (the Mac) can spawn, and nothing can reach it
//! but this: the endpoint listens on loopback and the Mac's Tailscale
//! address, and answers peers from loopback or the tailnet only. There is
//! no token; the tailnet is the boundary, narrowed to chosen devices when
//! `[access]` in the config says so (see `access`).
//!
//! Transport: MCP's Streamable HTTP, at `POST /mcp`, with every reply a
//! single JSON body (no SSE streams, so `GET /mcp` is 405) and no sessions.
//! A request with a browser `Origin` is refused, so a web page can't reach
//! it through DNS rebinding.
//!
//! Tools (see `tools`) wrap core: `list_tasks` (the snapshot's open tasks
//! with live agent status), `list_projects` (`hosts::catalog` grouped by
//! profile, with each one's peeked default and the registry's recent
//! projects), `list_work_items` (`items::list_open`), `spawn_task`
//! (`launch_text`), `read_task` (`transcript`), `message_task`
//! (`actions::message`), `list_commands` (`commands::fetch`, cached), `message_parent` (`notices::send`, to the agent that
//! spawned the caller's task), `stop_task` (a plain archive cascading to open
//! clean children, never force-archive), `resume_task` (`actions::act("resume", ...)` for an
//! archived task), `search_threads` (`atuin::search` mapped to Switchyard
//! tasks), and `read_thread` (`atuin::show_thread` normalized transcript).
//! They name a task `PROJECT/NAME`, as the pickers label it.
//!
//! `spawn_task` records who spawned the task when it knows how to reach them:
//! - A Rex caller, from its `parent_session` / `parent_block` arguments, else
//!   from the request's `X-Rex-Session` / `X-Rex-Block` headers (which a
//!   client config fills from `REX_SESSION` / `REX_BLOCK`): nested under the
//!   caller's tab in the picker, exposed as `parent_task` (`PROJECT/NAME`) in
//!   `list_tasks`/`read_task` when that parent is an open task, and notified
//!   there when it settles.
//! - A non-Rex caller, from `parent_url` / `X-Parent-Url` (and optional
//!   `parent_label` / `X-Parent-Label`): left top-level in the picker
//!   (`parent_window` unset), exposed via `parent_label` (with `parent_task`
//!   omitted), and notified by JSON `POST` to `parent_url`.
//!
//! Settle notices are sent unless `notify_parent` is false (see `notices`).
//! `message_parent` finds the caller's task from its `session` / `block`
//! arguments or Rex headers and delivers transparently to either parent type.
//! Empty values and unexpanded placeholders (`${REX_BLOCK}`) count as
//! absent.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use switchyard_core::atuin::{self, Store};
use switchyard_core::checkpoint::Checkpoint;
use switchyard_core::commands::{self, SlashCommand};
use switchyard_core::config::HarnessesOff;
use switchyard_core::hosts::{self, Project, catalog};
use switchyard_core::launch::{Parent, Placement, launch_text};
use switchyard_core::naming::{
    HARNESSES, default_harness, default_harness_rotating, harness_spec, models, name_char,
    next_default_harness, split_harness,
};
use switchyard_core::panes::place_of;
use switchyard_core::rex::{local_label, now};
use switchyard_core::tasks::{
    in_window, live_tasks, load_tasks, recent_projects, record_nudge, set_checkpoint, set_handoff,
};
use switchyard_core::workers_ai::{
    ComplexityScore, TriageResult, WorkersAiClient, route_harness_for_tier,
};
use switchyard_core::{actions, items, status_tags, transcript};

use crate::access::Access;
use crate::api;
use crate::notices;
use crate::socket::Asks;
use crate::state::Shared;

/// Protocol revisions this endpoint speaks, newest first: it uses only
/// what they share (tools, plain JSON replies).
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The most a request's headers or body may hold.
const MAX_HEADERS: usize = 64 * 1024;
const MAX_BODY: usize = 1024 * 1024;
/// How long a kept-alive connection may sit idle.
const IDLE: Duration = Duration::from_secs(120);
/// How often to look for the Tailscale address until it's there.
const TAILSCALE_RETRY: Duration = Duration::from_secs(30);
/// Transcript entries `read_task` returns by default, and at most.
const READ_DEFAULT: usize = 20;
const READ_MAX: usize = 150;
/// Search hits `search_threads` returns per store by default, and at most.
const SEARCH_DEFAULT: usize = atuin::DEFAULT_SEARCH_LIMIT;
const SEARCH_MAX: usize = 100;
/// Transcript entries `read_thread` returns by default, and at most.
const THREAD_DEFAULT: usize = atuin::DEFAULT_THREAD_ENTRIES;
const THREAD_MAX: usize = atuin::MAX_THREAD_ENTRIES;

const INSTRUCTIONS: &str = "Switchyard runs agent tasks: each is an agent (claude or pi; some existing tasks run agy, the Antigravity CLI) in a Rex tab, or a pane of one shared with its siblings when another agent spawned it, \
working in a Git worktree of a catalog project on one of John's hosts. Tasks are named PROJECT/NAME. \
list_tasks shows the open ones with live status (working, idle, blocked on a prompt, scheduled to resume itself by a timer or background job, at wake_at when known, and watchdog retry info when active; pass include_suspended: true to also list explicitly suspended tasks). \
list_projects shows the catalog projects you can spawn into (grouped by profile, with defaults and recent projects); list_work_items lists a project's open cards or issues; \
spawn_task starts a task with a first prompt; read_task shows fast status_tags (e.g. ready-to-wrap, blocked-on-auth, stuck-in-clippy, needs-decision, suspended) and what its agent has been saying (pass entries: 0 for compact triage without raw transcript entries); \
message_task types text into its tab; list_commands lists the slash commands a task's agent (or a project's next session) offers; stop_task archives it and its open clean child tasks (refused while it has uncommitted changes, an active system-config deployment layer, or open linked Fizzy cards unless allow_open_cards is true; accepts an optional handoff summary); \
suspend_task parks an open task (closing its Rex tab or pane while preserving its worktree, uncommitted files, and agent session for later resume_task); \
resume_task reopens an archived or suspended task (by PROJECT/NAME or by session_id + store). \
search_threads searches past agent transcripts in Atuin Threads (keeping personal and work stores separate) and maps hits back to Switchyard tasks; \
read_thread reads a specific Atuin thread's normalized transcript (requiring an explicit store). \
A task spawned with your parent_block or parent_url tells you when its agent stops working (typed into your Rex tab, or POSTed as JSON to parent_url), so wait for that rather than polling; \
a spawned agent can write to its spawner with message_parent (including a 70% pre-verification checkpoint via kind=\"checkpoint\" before slow build/test loops).";

#[derive(Clone)]
pub struct Endpoint {
    pub shared: Arc<Shared>,
    /// Background work channels (task refresh, zoxide folder refresh).
    pub asks: Asks,
    /// Whether `POST /mcp` is served (remote `/api/*` is always served).
    pub mcp_enabled: bool,
    /// Which devices are answered, on every route.
    pub access: Arc<Access>,
}

/// Listen on loopback now and on the Tailscale address once there is one.
pub fn start(endpoint: Endpoint, port: u16) {
    let label = if endpoint.mcp_enabled {
        "http/mcp"
    } else {
        "http"
    };
    match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
        Ok(l) => {
            crate::log(&format!("{label}: listening on http://127.0.0.1:{port}"));
            let endpoint = endpoint.clone();
            thread::spawn(move || accept(&l, &endpoint));
        }
        Err(e) => crate::log(&format!("{label}: 127.0.0.1:{port}: {e}")),
    }
    thread::spawn(move || {
        loop {
            if let Some(ip) = tailscale_ipv4() {
                match TcpListener::bind((ip, port)) {
                    Ok(l) => {
                        crate::log(&format!("{label}: listening on http://{ip}:{port}"));
                        return accept(&l, &endpoint);
                    }
                    Err(e) => crate::log(&format!("{label}: {ip}:{port}: {e}")),
                }
            }
            thread::sleep(TAILSCALE_RETRY);
        }
    });
}

/// This machine's Tailscale IPv4 address: the interface address in
/// 100.64.0.0/10 (Tailscale's CGNAT range).
fn tailscale_ipv4() -> Option<Ipv4Addr> {
    let mut found = None;
    // SAFETY: getifaddrs fills a list freed below with freeifaddrs; each
    // address is read as sockaddr_in only when its family says AF_INET.
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&raw mut list) != 0 {
            return None;
        }
        let mut cur = list;
        while !cur.is_null() {
            let addr = (*cur).ifa_addr;
            if !addr.is_null() && i32::from((*addr).sa_family) == libc::AF_INET {
                // ifa_addr is typed as the 2-byte-aligned sockaddr, so read
                // the sockaddr_in it points to without assuming alignment.
                let sin = addr.cast::<libc::sockaddr_in>().read_unaligned();
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                if in_tailnet(IpAddr::V4(ip)) {
                    found = Some(ip);
                    break;
                }
            }
            cur = (*cur).ifa_next;
        }
        libc::freeifaddrs(list);
    }
    found
}

/// Tailscale's address ranges: 100.64.0.0/10 and `fd7a:115c:a1e0::/48`.
pub(crate) fn in_tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 100 && (64..128).contains(&b)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// Whether `ip` is loopback or on the tailnet (unwrapping IPv4-mapped IPv6).
pub(crate) fn allowed_ip(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        ip @ IpAddr::V4(_) => ip,
    };
    ip.is_loopback() || in_tailnet(ip)
}

fn allowed_peer(peer: SocketAddr) -> bool {
    allowed_ip(peer.ip())
}

fn accept(listener: &TcpListener, endpoint: &Endpoint) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let endpoint = endpoint.clone();
                thread::spawn(move || {
                    let _ = connection(stream, &endpoint);
                });
            }
            Err(e) => crate::log(&format!("mcp: {e}")),
        }
    }
}

#[cfg(test)]
pub(crate) fn accept_once(listener: &TcpListener, endpoint: &Endpoint) -> bool {
    match listener.accept() {
        Ok((stream, _)) => {
            let endpoint = endpoint.clone();
            thread::spawn(move || {
                let _ = connection(stream, &endpoint);
            });
            true
        }
        Err(_) => false,
    }
}

/// One HTTP request, as far as this endpoint reads it.
#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// What follows the target's `?`, or empty.
    pub query: String,
    /// The client takes a compressed reply.
    pub deflate: bool,
    pub origin: Option<String>,
    caller: Caller,
    close: bool,
    pub body: Vec<u8>,
}

/// Who the caller says it is, from its request headers (Rex location and/or
/// non-Rex callback URL + label).
#[derive(Debug, Default, Clone, PartialEq)]
struct Caller {
    session: Option<String>,
    block: Option<String>,
    parent_url: Option<String>,
    parent_label: Option<String>,
}

/// A Rex location value, or None for an empty one or a placeholder the
/// client didn't expand (`${REX_BLOCK}` when the variable is unset).
fn location(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && !value.starts_with('$')).then_some(value)
}

/// Read the next request; None when the client has hung up between
/// requests. Err(status) for one this endpoint won't read.
fn read_request(reader: &mut impl BufRead) -> io::Result<Option<Result<Request, u16>>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let (method, target, version) = (parts.next(), parts.next(), parts.next());
    let (Some(method), Some(target), Some(version)) = (method, target, version) else {
        return Ok(Some(Err(400)));
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut req = Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        close: version == "HTTP/1.0",
        ..Request::default()
    };
    let (mut length, mut size) = (0usize, line.len());
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            return Ok(None);
        }
        size += header.len();
        if size > MAX_HEADERS {
            return Ok(Some(Err(431)));
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let Some((name, value)) = header.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => match value.parse() {
                Ok(n) => length = n,
                Err(_) => return Ok(Some(Err(400))),
            },
            "transfer-encoding" => return Ok(Some(Err(411))),
            "accept-encoding" => req.deflate = takes_deflate(value),
            "origin" => req.origin = Some(value.to_string()),
            "x-rex-session" => req.caller.session = location(value).map(String::from),
            "x-rex-block" => req.caller.block = location(value).map(String::from),
            "x-parent-url" => req.caller.parent_url = location(value).map(String::from),
            "x-parent-label" => req.caller.parent_label = location(value).map(String::from),
            "connection" => match value.to_ascii_lowercase().as_str() {
                "close" => req.close = true,
                "keep-alive" => req.close = false,
                _ => {}
            },
            _ => {}
        }
    }
    if length > MAX_BODY {
        return Ok(Some(Err(413)));
    }
    req.body = vec![0; length];
    reader.read_exact(&mut req.body)?;
    Ok(Some(Ok(req)))
}

/// Whether an `Accept-Encoding` lists deflate, without refusing it (`q=0`).
fn takes_deflate(accept: &str) -> bool {
    accept.split(',').any(|coding| {
        let (name, q) = coding.split_once(';').unwrap_or((coding, ""));
        name.trim().eq_ignore_ascii_case("deflate")
            && q.trim()
                .strip_prefix("q=")
                .is_none_or(|q| q.parse::<f32>().is_ok_and(|q| q > 0.0))
    })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    }
}

/// The smallest body worth compressing.
const DEFLATE_MIN: usize = 1024;

/// Send a reply, compressed if `deflate` and big enough to gain by it.
fn respond(
    out: &mut impl Write,
    status: u16,
    body: Option<&Value>,
    close: bool,
    deflate: bool,
) -> io::Result<()> {
    let mut body = body.map(Value::to_string).unwrap_or_default().into_bytes();
    let deflate = deflate && body.len() >= DEFLATE_MIN;
    if deflate {
        body = switchyard_core::deflate::compress(&body)?;
    }
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Length: {}\r\n",
        reason(status),
        body.len()
    );
    if !body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
    }
    if deflate {
        head.push_str("Content-Encoding: deflate\r\n");
    }
    if status == 405 {
        head.push_str("Allow: POST\r\n");
    }
    head.push_str(if close {
        "Connection: close\r\n\r\n"
    } else {
        "Connection: keep-alive\r\n\r\n"
    });
    out.write_all(head.as_bytes())?;
    out.write_all(&body)?;
    out.flush()
}

fn connection(stream: TcpStream, endpoint: &Endpoint) -> io::Result<()> {
    let peer = stream.peer_addr()?;
    if !allowed_peer(peer) {
        crate::log(&format!("mcp: refused {peer}: not on the tailnet"));
        return Ok(());
    }
    let local = stream.local_addr()?;
    stream.set_read_timeout(Some(IDLE))?;
    let mut out = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    while let Some(req) = read_request(&mut reader)? {
        let req = match req {
            Ok(req) => req,
            Err(status) => return respond(&mut out, status, None, true, false),
        };
        if !endpoint.access.admits(peer.ip(), local.ip(), &req.path) {
            let body = json!({ "error": "this device may not use Switchyard" });
            return respond(&mut out, 403, Some(&body), true, false);
        }
        if req.path == "/api/subscribe" {
            if req.origin.is_some() {
                return respond(
                    &mut out,
                    403,
                    Some(&json!({ "error": "browser requests are refused" })),
                    true,
                    false,
                );
            }
            if req.method != "GET" {
                return respond(&mut out, 405, None, true, false);
            }
            return api::subscribe(out, &endpoint.shared, &req);
        }
        let (status, body) = route(&req, endpoint);
        // MCP clients keep their plain replies.
        let deflate = req.deflate && req.path.starts_with("/api/");
        respond(&mut out, status, body.as_ref(), req.close, deflate)?;
        if req.close {
            break;
        }
    }
    Ok(())
}

fn route(req: &Request, endpoint: &Endpoint) -> (u16, Option<Value>) {
    if req.origin.is_some() {
        return (
            403,
            Some(rpc_error(
                &Value::Null,
                -32600,
                "browser requests are refused",
            )),
        );
    }
    match req.path.as_str() {
        "/api/snapshot" => return api::route_snapshot(req, endpoint),
        "/api/rpc" => return api::route_rpc(req, endpoint),
        "/mcp" if endpoint.mcp_enabled => {}
        _ => return (404, None),
    }
    if req.method != "POST" {
        return (405, None);
    }
    let Ok(message) = serde_json::from_slice::<Value>(&req.body) else {
        return (400, Some(rpc_error(&Value::Null, -32700, "parse error")));
    };
    // Batches came and went between revisions; answering them costs little.
    let replies: Vec<Value> = match &message {
        Value::Array(batch) => batch
            .iter()
            .filter_map(|m| handle(m, &req.caller, endpoint))
            .collect(),
        m => handle(m, &req.caller, endpoint).into_iter().collect(),
    };
    match (message.is_array(), replies.len()) {
        (_, 0) => (202, None),
        (false, _) => (200, replies.into_iter().next()),
        (true, _) => (200, Some(Value::Array(replies))),
    }
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The reply to one JSON-RPC message; None for notifications and responses.
fn handle(message: &Value, caller: &Caller, endpoint: &Endpoint) -> Option<Value> {
    let Some(method) = message["method"].as_str() else {
        // A response to something this server never asks, or junk.
        return message
            .get("id")
            .is_none()
            .then(|| rpc_error(&Value::Null, -32600, "invalid request"));
    };
    let id = message.get("id")?.clone();
    let params = &message["params"];
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let version = VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&VERSIONS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "switchyard", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = &params["arguments"];
            let started = Instant::now();
            let outcome = call(name, args, caller, endpoint);
            let took = started.elapsed().as_millis();
            match &outcome {
                Ok(_) => crate::log(&format!("mcp: {name} ok ({took} ms)")),
                Err(e) => crate::log(&format!("mcp: {name} failed ({took} ms): {e}")),
            }
            match outcome {
                Ok(value) => json!({
                    "content": [{ "type": "text", "text": value.to_string() }],
                    "structuredContent": value,
                    "isError": false,
                }),
                Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
            }
        }
        _ => return Some(rpc_error(&id, -32601, &format!("unknown method {method}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

// A flat table of tool schemas: splitting it to fit the line limit would
// only scatter one declarative list.
#[allow(clippy::too_many_lines)]
fn tools() -> Value {
    let task =
        json!({ "type": "string", "description": "The task, as PROJECT/NAME (see list_tasks)." });
    json!([
        {
            "name": "list_tasks",
            "description": "List the open agent tasks with each agent's live status (including parent_task as PROJECT/NAME when spawned by another open task, or parent_label for callback parents, plus watchdog status when active). Pass include_suspended: true to also include explicitly suspended tasks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_suspended": {
                        "type": "boolean",
                        "default": false,
                        "description": "Include explicitly suspended tasks (with status \"suspended\" and any suspended_note) alongside open tasks.",
                    },
                },
            },
            "annotations": { "readOnlyHint": true },
        },
        {
            "name": "list_projects",
            "description": "List the configured catalog projects that spawn_task accepts, in catalog order, each with its hosts and its profile's default_harness (a round-robin pool's current turn, not taken; rotating is true for a pool) and available_harnesses (the only ones spawn_task accepts for it), plus groups (project names by profile, as the spawn picker groups them), recent (projects most recently spawned into first, archived tasks included), and harnesses (every harness and its models; a profile may have some turned off, see available_harnesses).",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true },
        },
        {
            "name": "list_work_items",
            "description": "List a catalog project's open work items: the open cards on its Fizzy board or open issues in its GitHub repo, whichever its tracker uses. Pass an item's url as spawn_task's work_item.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Catalog project: its name (the folder name) or path (see list_projects)." },
                },
                "required": ["project"],
            },
            "annotations": { "readOnlyHint": true },
        },
        {
            "name": "spawn_task",
            "description": "Start an agent task: a new worktree branch of a catalog project \
    (or directly in the project's folder when worktree is false), with an agent working on PROMPT \
    in its own Rex tab. Returns the task's PROJECT/NAME.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Catalog project: its name (the folder name) or path (see list_projects)." },
                    "name": { "type": "string", "description": "Optional task name, normalised as the picker does (lowercase, spaces become dashes); omit or leave empty to auto-name from prompt. For worktree projects, the branch is feature/NAME." },
                    "harness": { "type": "string", "enum": HARNESSES, "description": "Omit for the project's profile default (the config's [harnesses], else claude). Must be one of the project's available_harnesses (see list_projects)." },
                    "model": { "type": "string", "description": model_help() },
                    "prompt": { "type": "string", "description": "The agent's first message." },
                    "host": { "type": "string", "description": "Rex host label, or auto (the default) for the project's least busy host." },
                    "work_item": { "type": "string", "description": "Optional issue or card the work is for (a ref or URL)." },
                    "parent_session": { "type": "string", "description": "Your own Rex session: the REX_SESSION environment variable, if set. With parent_block, the new task is shown under yours in the tab picker and reports parent_task in list_tasks/read_task." },
                    "parent_block": { "type": "string", "description": "Your own Rex pane: the REX_BLOCK environment variable, if set. Cannot be combined with an explicit parent_url." },
                    "parent_url": { "type": "string", "description": "Optional HTTP callback URL (http:// to loopback or tailnet only) for non-Rex callers to receive settle notices and message_parent JSON POSTs. Cannot be combined with an explicit parent_block; overrides X-Parent-Url and ignores Rex headers." },
                    "parent_label": { "type": "string", "description": "Optional human-readable label for a callback parent (e.g. \"marvin\" or \"Marvin #42\"), exposed in list_tasks/read_task summaries. Overrides X-Parent-Label." },
                    "notify_parent": { "type": "boolean", "default": true, "description": "With parent_block or parent_url known, notify the parent each time the task's agent stops working (idle, done, or waiting on a prompt), with its last message, so you needn't poll it or set a timer." },
                    "checkpoint": { "type": "boolean", "description": "Prompt the spawned agent to send a 70% pre-verification checkpoint via message_parent (up to 4 bullets + screenshot or Mermaid diagram) before heavy verification like cargo clippy/test or nix flake check. Defaults to true for worktree projects spawned with a notifiable parent; false otherwise." },
                },
                "required": ["project", "prompt"],
            },
        },
        {
            "name": "read_task",
            "description": "What a task's agent has been saying: its live status, fast status_tags \
    for coordinator triage (ready-to-wrap, blocked-on-auth, stuck-in-clippy, stuck-in-loop, \
    needs-decision, blocked-on-prompt, failing-checks, working, scheduled, error, no-transcript), \
    optional calibrated Clef-flash triage probabilities when configured, \
    parent_task/parent_label when present, model (the spawn's explicit model, else the one its \
    transcript shows; log_model is always the transcript's), tokens (the last turn's context \
    tokens, when its transcript counts them), and the last entries of its transcript (user and \
    assistant messages, tool calls, questions). Pass entries: 0 to get only the summary, \
    status_tags, and triage without raw transcript entries. An agent just spawned may have no \
    transcript yet (transcript_error says why).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task": task,
                    "entries": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": READ_MAX,
                        "default": READ_DEFAULT,
                        "description": "Recent transcript entries to include (0 for compact summary and status_tags only, without raw transcript entries).",
                    },
                },
                "required": ["task"],
            },
            "annotations": { "readOnlyHint": true },
        },
        {
            "name": "message_task",
            "description": "Send text to a task's agent as if typed in its tab: an idle agent starts a turn, \
    a working one takes it in at its next chance. Refused while the agent waits on a prompt.",
            "inputSchema": {
                "type": "object",
                "properties": { "task": task, "text": { "type": "string" } },
                "required": ["task", "text"],
            },
        },
        list_commands_tool(&task),
        message_parent_tool(),
        stop_task_tool(&task),
        suspend_task_tool(&task),
        search_threads_tool(),
        read_thread_tool(),
        resume_task_tool(),
    ])
}

fn list_commands_tool(task: &Value) -> Value {
    json!({
        "name": "list_commands",
        "description": "The slash commands an agent offers (John's own commands, skills, prompt templates, \
    plugins and extensions, not the harness's built-ins), as its prompt box completes them after /. \
    Pass task for an open task's agent, or project (with optional harness and host) for a session \
    not spawned yet. Returns harness, anywhere (whether a command may appear anywhere in a message \
    rather than only at its start) and commands: [{name (without the /), description, hint}]. \
    Asking the harness takes seconds; results are cached for 10 minutes.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": task,
                "project": { "type": "string", "description": "Catalog project, instead of task: its name or path (see list_projects). Commands are probed in the project's folder." },
                "harness": { "type": "string", "enum": HARNESSES, "description": "With project: omit for the project's profile default." },
                "host": { "type": "string", "description": "With project: Rex host label, or auto (the default) for this host when in the project's pool, else the pool's first." },
            },
        },
        "annotations": { "readOnlyHint": true },
    })
}

fn message_parent_tool() -> Value {
    let string_list = json!({ "type": "array", "items": { "type": "string" } });
    json!({
        "name": "message_parent",
        "description": "From a spawned task: send text or a 70% pre-verification checkpoint to its spawner \
    (typed into a Rex parent's tab as message_task does, or POSTed as JSON to its parent_url callback) \
    to report progress or ask it something without ending your turn. For a 70% pre-verification \
    checkpoint before slow build/test loops, pass kind=\"checkpoint\" and/or a structured checkpoint \
    object (up to 4 bullets + screenshot or Mermaid diagram + next_checks). Refused while a Rex parent \
    waits on a prompt.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "text": {
                    "type": "string",
                    "description": "Message text to send to the parent (required unless a non-empty checkpoint object is provided).",
                },
                "kind": {
                    "type": "string",
                    "enum": ["message", "checkpoint"],
                    "default": "message",
                    "description": "Message kind: \"message\" (default) or \"checkpoint\" for a 70% pre-verification checkpoint (implied when checkpoint is provided).",
                },
                "checkpoint": {
                    "type": "object",
                    "description": "Optional structured 70% pre-verification checkpoint payload; formatted cleanly for Rex tabs and callback parents (e.g. Marvin) and recorded on the task.",
                    "properties": {
                        "bullets": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Up to 4 concise bullets on what routes, UI, or architecture were built and why.",
                        },
                        "screenshot": {
                            "type": "string",
                            "description": "Optional screenshot URL or host path (e.g. from voxl or CDP).",
                        },
                        "mermaid": {
                            "type": "string",
                            "description": "Optional Mermaid diagram source for architecture or flow.",
                        },
                        "next_checks": string_list,
                    },
                },
                "session": { "type": "string", "description": "Your own Rex session: the REX_SESSION environment variable." },
                "block": { "type": "string", "description": "Your own Rex pane: the REX_BLOCK environment variable." },
            },
        },
    })
}

fn stop_task_tool(task: &Value) -> Value {
    json!({
        "name": "stop_task",
        "description": "Archive a task and cascade plain-archive to its open child tasks \
    (keeping dirty children and reporting them): close its tab and (for worktree projects) remove its worktree \
    (refused while a worktree has uncommitted changes, owns an active system-config deployment layer, \
    or has open or unverifiable linked Fizzy cards unless allow_open_cards is true). For worktree = false in-place projects, \
    closes the tab and marks the task archived without checking Git status or removing the folder (still guarding open linked Fizzy cards). \
    Pass optional handoff to record your final summary directly in this call.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": task,
                "handoff": {
                    "type": "string",
                    "description": "Optional final handoff summary to record on the archived task and echo in the result.",
                },
                "allow_open_cards": {
                    "type": "boolean",
                    "default": false,
                    "description": "Allow archiving even when linked Fizzy cards are still open or cannot be verified. Leave false during normal /wrap so forgotten cards are caught; pass true only when leaving cards open is intentional (e.g. a review/research child sharing an open card, or John explicitly asked to archive anyway).",
                },
            },
            "required": ["task"],
        },
        "annotations": { "destructiveHint": true },
    })
}

fn suspend_task_tool(task: &Value) -> Value {
    json!({
        "name": "suspend_task",
        "description": "Explicitly suspend an open task: capture its newest agent session, close its Rex tab \
    (and empty project session), and leave its worktree and any uncommitted files untouched so it can \
    be parked indefinitely and reopened later with resume_task.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": task,
                "note": {
                    "type": "string",
                    "description": "Optional parking note explaining why the task is suspended or what it is waiting on.",
                },
            },
            "required": ["task"],
        },
    })
}

fn search_threads_tool() -> Value {
    json!({
        "name": "search_threads",
        "description": "Search past agent transcripts in Atuin Threads (personal and/or work stores, \
    queried read-only in separate processes) and map hits back to Switchyard tasks. \
    Highlight ranges (title_matches, snippet_matches) are UTF-16 code-unit [start, end] pairs.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Search query (words and quoted \"exact phrases\")." },
                "store": { "type": "string", "enum": ["all", "personal", "work"], "default": "all", "description": "Which Atuin store(s) to search: personal (atuin), work (atuin-work), or all (both)." },
                "harness": { "type": "string", "enum": ["claude", "pi", "agy"], "description": "Optional harness filter (claude, pi, or agy)." },
                "limit": { "type": "integer", "minimum": 1, "maximum": SEARCH_MAX, "default": SEARCH_DEFAULT, "description": "Maximum hits returned per store." },
            },
            "required": ["query"],
        },
        "annotations": { "readOnlyHint": true },
    })
}

fn read_thread_tool() -> Value {
    json!({
        "name": "read_thread",
        "description": "Read a specific Atuin thread's metadata and normalized transcript entries \
    (user, assistant, tool, note). Requires an explicit store (personal or work) and never guesses across stores.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "store": { "type": "string", "enum": ["personal", "work"], "description": "Explicit Atuin store (personal or work)." },
                "id": { "type": "string", "description": "Thread atuin_id or agent session_id." },
                "entries": { "type": "integer", "minimum": 1, "maximum": THREAD_MAX, "default": THREAD_DEFAULT, "description": "Maximum transcript entries returned." },
                "around": { "type": "integer", "minimum": 0, "description": "Optional message_index from search_threads to center the returned window around (when omitted, returns the last entries)." },
            },
            "required": ["store", "id"],
        },
        "annotations": { "readOnlyHint": true },
    })
}

fn resume_task_tool() -> Value {
    json!({
        "name": "resume_task",
        "description": "Resume an archived or suspended Switchyard task, reopening its worktree and agent session \
    in a Rex tab on its host. Identify the task by PROJECT/NAME (task) or by (session_id + store).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": { "type": "string", "description": "Archived or suspended Switchyard task as PROJECT/NAME (or unique NAME)." },
                "session_id": { "type": "string", "description": "Agent session_id of an archived or suspended Switchyard task (must be paired with store)." },
                "store": { "type": "string", "enum": ["personal", "work"], "description": "Explicit Atuin store (personal or work) when resuming by session_id." },
            },
        },
    })
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{key} is required"))
}

fn opt_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn label(task: &Value) -> String {
    format!(
        "{}/{}",
        task["project"].as_str().unwrap_or(""),
        task["name"].as_str().unwrap_or("")
    )
}

fn call(name: &str, args: &Value, caller: &Caller, endpoint: &Endpoint) -> Result<Value, String> {
    match name {
        "list_tasks" => {
            let include_suspended = args["include_suspended"].as_bool().unwrap_or(false);
            let open = open_tasks(endpoint)?;
            let mut listed: Vec<Value> = open.iter().map(|t| summary(t, &open)).collect();
            if include_suspended {
                let snap = endpoint.shared.lock().snapshot(Instant::now());
                let all = match snap["tasks"].as_array() {
                    Some(tasks) => tasks.clone(),
                    None => load_tasks()?,
                };
                for task in all
                    .iter()
                    .filter(|t| t["ended_reason"].as_str() == Some("suspended"))
                {
                    listed.push(summary(task, &open));
                }
            }
            Ok(json!({ "tasks": listed }))
        }
        "list_projects" => Ok(projects_list(
            &catalog()?,
            default_harness_rotating,
            &switchyard_core::config::read()
                .map(|c| c.harnesses_off)
                .unwrap_or_default(),
            &recent_projects(&load_tasks()?),
        )),
        "list_work_items" => work_items(find_project(&catalog()?, str_arg(args, "project")?)?),
        "spawn_task" => spawn(args, caller, endpoint),
        "read_task" => {
            let wanted = args["entries"].as_u64().map_or(READ_DEFAULT, |n| {
                usize::try_from(n).unwrap_or(usize::MAX).clamp(0, READ_MAX)
            });
            read_task_with_triage(
                str_arg(args, "task")?,
                wanted,
                open_tasks(endpoint)?,
                load_tasks,
                transcript::fetch_on,
                |t, l| status_tags::classify_with_clef(t, l, now()),
            )
        }
        "list_commands" => {
            let target = commands_target(args, || find_open(str_arg(args, "task")?, endpoint))?;
            COMMANDS.list(&target, commands::fetch)
        }
        "message_task" => message_task(args, endpoint),
        "message_parent" => message_parent(args, caller, endpoint),
        "stop_task" => stop_task(args, endpoint),
        "suspend_task" => suspend_task(args, endpoint),
        "search_threads" => search_threads(args, endpoint),
        "read_thread" => read_thread(args, endpoint),
        "resume_task" => resume_task(args, endpoint),
        _ => Err(format!("unknown tool {name}")),
    }
}

fn parse_usize_arg(
    args: &Value,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| format!("{key} must be a non-negative integer"))?;
            Ok(usize::try_from(n).unwrap_or(usize::MAX).clamp(min, max))
        }
    }
}

fn parse_opt_usize_arg(args: &Value, key: &str) -> Result<Option<usize>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v
                .as_u64()
                .ok_or_else(|| format!("{key} must be a non-negative integer"))?;
            Ok(Some(usize::try_from(n).unwrap_or(usize::MAX)))
        }
    }
}

fn parse_search_stores(args: &Value) -> Result<Vec<Store>, String> {
    match opt_arg(args, "store").unwrap_or("all") {
        "all" => Ok(Store::ALL.to_vec()),
        "personal" => Ok(vec![Store::Personal]),
        "work" => Ok(vec![Store::Work]),
        other => Err(format!(
            "invalid store {other}: expected all, personal, or work"
        )),
    }
}

fn parse_explicit_store(value: &str) -> Result<Store, String> {
    Store::from_label(value)
        .ok_or_else(|| format!("invalid store {value}: expected personal or work"))
}

/// All registry tasks (open and ended), enriched with live status from the
/// server's snapshot when available.
fn all_tasks(endpoint: &Endpoint) -> Result<Vec<Value>, String> {
    let snap = endpoint.shared.lock().snapshot(Instant::now());
    let snap_tasks = snap["tasks"].as_array().cloned();
    match load_tasks() {
        Ok(registry) => Ok(merge_live_status(
            registry,
            snap_tasks.as_deref().unwrap_or(&[]),
        )),
        Err(e) => snap_tasks.ok_or(e),
    }
}

/// Copy live status fields (`status`, `status_msg`, `status_at`, `wake_at`)
/// from snapshot tasks onto matching open registry tasks.
fn merge_live_status(mut registry: Vec<Value>, snap_tasks: &[Value]) -> Vec<Value> {
    if snap_tasks.is_empty() {
        return registry;
    }
    for task in &mut registry {
        if !task["ended_at"].is_null() {
            continue;
        }
        let Some(window) = task["window_id"].as_str().filter(|w| !w.is_empty()) else {
            continue;
        };
        if let Some(live) = snap_tasks
            .iter()
            .find(|s| s["ended_at"].is_null() && in_window(s, window))
        {
            for key in ["status", "status_msg", "status_at", "wake_at", "watchdog"] {
                if let Some(v) = live.get(key).filter(|v| !v.is_null()) {
                    task[key] = v.clone();
                }
            }
        }
    }
    registry
}

fn task_timestamp(task: &Value) -> u64 {
    task["ended_at"]
        .as_u64()
        .or_else(|| task["status_at"].as_u64().filter(|&at| at > 0))
        .or_else(|| task["created_at"].as_u64())
        .unwrap_or(0)
}

/// Match an Atuin thread (`store`, `session_id`) to its best Switchyard task
/// registry record, enforcing store/profile separation (`personal` vs `work`).
///
/// Open tasks beat ended tasks; newer timestamps break ties.
fn match_registry_task<'a>(
    store: Store,
    session_id: &str,
    tasks: &'a [Value],
) -> Option<&'a Value> {
    if session_id.is_empty() {
        return None;
    }
    tasks
        .iter()
        .filter(|t| {
            let agent_session = t["agent_session"].as_str().unwrap_or("");
            let profile = t["profile"].as_str().unwrap_or("");
            !agent_session.is_empty()
                && agent_session == session_id
                && store.matches_profile(profile)
        })
        .max_by_key(|t| (t["ended_at"].is_null(), task_timestamp(t)))
}

/// Compact Switchyard task metadata attached to `search_threads` hits and
/// `read_thread` responses.
fn thread_task_summary(task: &Value) -> Value {
    let open = task["ended_at"].is_null();
    let (state, status, ended_at, resumable) = if open {
        (
            "open",
            task["status"].as_str().map_or(Value::Null, Value::from),
            Value::Null,
            false,
        )
    } else if task["ended_reason"].as_str() == Some("suspended") {
        (
            "suspended",
            Value::from("suspended"),
            task["ended_at"].as_u64().map_or(Value::Null, Value::from),
            true,
        )
    } else {
        let orphaned = task["ended_reason"].as_str() == Some("orphaned");
        (
            "archived",
            Value::Null,
            task["ended_at"].as_u64().map_or(Value::Null, Value::from),
            !orphaned,
        )
    };
    json!({
        "task": label(task),
        "project": task["project"].as_str().unwrap_or(""),
        "name": task["name"].as_str().unwrap_or(""),
        "host": task["host"].as_str().unwrap_or(""),
        "state": state,
        "status": status,
        "branch": task["branch"].as_str().unwrap_or(""),
        "ended_at": ended_at,
        "resumable": resumable,
    })
}

fn search_threads(args: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    search_threads_with(
        args,
        || all_tasks(endpoint).unwrap_or_default(),
        atuin::search,
    )
}

fn search_threads_with(
    args: &Value,
    tasks: impl FnOnce() -> Vec<Value>,
    search: impl FnOnce(&[Store], &str, Option<&str>, usize) -> atuin::SearchResult,
) -> Result<Value, String> {
    let query = str_arg(args, "query")?;
    let stores = parse_search_stores(args)?;
    let harness = opt_arg(args, "harness");
    if let Some(h) = harness
        && !matches!(h, "claude" | "pi" | "agy")
    {
        return Err(format!("invalid harness {h}: expected claude, pi, or agy"));
    }
    let limit = parse_usize_arg(args, "limit", SEARCH_DEFAULT, 1, SEARCH_MAX)?;
    let result = search(&stores, query, harness, limit);
    let registry = tasks();
    let hits: Vec<Value> = result
        .hits
        .into_iter()
        .map(|hit| {
            let title_matches = atuin::byte_ranges_to_utf16(&hit.title, &hit.title_matches);
            let snippet_matches = atuin::byte_ranges_to_utf16(&hit.snippet, &hit.snippet_matches);
            let mut item = json!({
                "store": hit.store.label(),
                "harness": hit.harness,
                "session_id": hit.session_id,
                "atuin_id": hit.atuin_id,
                "cwd": hit.cwd,
                "git_branch": hit.git_branch,
                "model": hit.model,
                "started_at": hit.started_at,
                "updated_at": hit.updated_at,
                "message_count": hit.message_count,
                "title": hit.title,
                "title_matches": title_matches,
                "snippet": hit.snippet,
                "snippet_matches": snippet_matches,
                "first_prompt": hit.first_prompt,
                "last_reply": hit.last_reply,
                "message_index": hit.message_index,
                "score": hit.score,
            });
            if let Some(task) = match_registry_task(hit.store, &hit.session_id, &registry) {
                item["task"] = thread_task_summary(task);
            }
            item
        })
        .collect();
    let errors: Vec<Value> = result
        .errors
        .into_iter()
        .map(|e| {
            json!({
                "store": e.store.label(),
                "message": e.message,
                "missing": e.missing,
            })
        })
        .collect();
    let store_labels: Vec<&'static str> = stores.iter().map(|s| s.label()).collect();
    Ok(json!({
        "query": query,
        "stores": store_labels,
        "hits": hits,
        "errors": errors,
    }))
}

fn read_thread(args: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    read_thread_with(
        args,
        || all_tasks(endpoint).unwrap_or_default(),
        atuin::show_thread,
    )
}

fn read_thread_with(
    args: &Value,
    tasks: impl FnOnce() -> Vec<Value>,
    show: impl FnOnce(Store, &str) -> Result<atuin::ThreadDetail, String>,
) -> Result<Value, String> {
    let store = parse_explicit_store(str_arg(args, "store")?)?;
    let id = str_arg(args, "id")?;
    if id.starts_with('-') {
        return Err(format!("{id:?} isn't a valid thread ID"));
    }
    let wanted = parse_usize_arg(args, "entries", THREAD_DEFAULT, 1, THREAD_MAX)?;
    let around = parse_opt_usize_arg(args, "around")?;
    let detail = show(store, id)?;
    let total_entries = detail.entries.len();
    let (entries, truncated) =
        atuin::slice_thread_entries(&detail.entries, wanted, around, atuin::MAX_THREAD_BYTES);
    let transcript: Vec<Value> = entries
        .into_iter()
        .map(|e| {
            json!({
                "kind": e.kind,
                "text": e.text,
                "message_index": e.message_index,
                "timestamp": e.timestamp,
            })
        })
        .collect();
    let registry = tasks();
    let mut out = json!({
        "store": detail.store.label(),
        "harness": detail.harness,
        "session_id": detail.session_id,
        "atuin_id": detail.atuin_id,
        "title": detail.title,
        "cwd": detail.cwd,
        "git_branch": detail.git_branch,
        "model": detail.model,
        "started_at": detail.started_at,
        "updated_at": detail.updated_at,
        "message_count": detail.message_count,
        "total_entries": total_entries,
        "truncated": truncated,
        "transcript": transcript,
    });
    if let Some(task) = match_registry_task(detail.store, &detail.session_id, &registry) {
        out["task"] = thread_task_summary(task);
    }
    Ok(out)
}

fn resume_task(args: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    resume_task_with(
        args,
        || all_tasks(endpoint),
        |host, session, window| actions::act("resume", host, session, window),
        || {
            let _ = endpoint.asks.refresh.send("mcp");
        },
    )
}

fn resume_task_with(
    args: &Value,
    tasks: impl FnOnce() -> Result<Vec<Value>, String>,
    resume: impl FnOnce(&str, &str, &str) -> Result<String, String>,
    refresh: impl FnOnce(),
) -> Result<Value, String> {
    let wanted_task = opt_arg(args, "task");
    let session_id = opt_arg(args, "session_id");
    let store_arg = opt_arg(args, "store");

    let lookup = match (wanted_task, session_id, store_arg) {
        (Some(_), Some(_), _) => return Err("cannot set both task and session_id".into()),
        (Some(name), None, _) => ResumeLookup::Task(name),
        (None, Some(sid), Some(st)) => ResumeLookup::Session(sid, parse_explicit_store(st)?),
        (None, Some(_), None) => {
            return Err("store is required when resuming by session_id".into());
        }
        (None, None, Some(_)) => {
            return Err("session_id is required when store is given (or pass task)".into());
        }
        (None, None, None) => {
            return Err("task or (session_id and store) is required".into());
        }
    };

    let registry = tasks()?;
    let task = find_archived_task(lookup, &registry)?;
    if task["ended_reason"].as_str() == Some("orphaned") {
        return Err(format!(
            "{} is an orphan worktree with no agent session to resume",
            label(&task)
        ));
    }
    let (host, session, window) = tab(&task);
    let result = resume(host, session, window);
    refresh();
    result.map(|msg| {
        json!({
            "task": label(&task),
            "host": host,
            "message": msg,
        })
    })
}

#[derive(Clone, Copy)]
enum ResumeLookup<'a> {
    Task(&'a str),
    Session(&'a str, Store),
}

fn find_archived_task(lookup: ResumeLookup<'_>, tasks: &[Value]) -> Result<Value, String> {
    match lookup {
        ResumeLookup::Task(wanted) => {
            let matches_name = |t: &&Value| match wanted.split_once('/') {
                Some(_) => label(t) == wanted,
                None => t["name"].as_str() == Some(wanted),
            };
            if let Some(open) = tasks
                .iter()
                .filter(|t| t["ended_at"].is_null())
                .find(matches_name)
            {
                return Err(format!("task {} is already open", label(open)));
            }
            let archived: Vec<&Value> = tasks
                .iter()
                .filter(|t| !t["ended_at"].is_null())
                .filter(matches_name)
                .collect();
            if archived.is_empty() {
                return Err(format!("no archived task {wanted}"));
            }
            // Disallow ambiguous bare NAME across different projects.
            if !wanted.contains('/') {
                let mut distinct: Vec<String> = archived.iter().map(|t| label(t)).collect();
                distinct.sort();
                distinct.dedup();
                if distinct.len() > 1 {
                    return Err(format!(
                        "{wanted} names {} archived tasks ({}); give PROJECT/NAME",
                        distinct.len(),
                        distinct.join(", ")
                    ));
                }
            }
            archived
                .into_iter()
                .max_by_key(|t| task_timestamp(t))
                .cloned()
                .ok_or_else(|| format!("no archived task {wanted}"))
        }
        ResumeLookup::Session(sid, store) => {
            let matching: Vec<&Value> = tasks
                .iter()
                .filter(|t| {
                    let agent_session = t["agent_session"].as_str().unwrap_or("");
                    let profile = t["profile"].as_str().unwrap_or("");
                    !agent_session.is_empty()
                        && agent_session == sid
                        && store.matches_profile(profile)
                })
                .collect();
            if let Some(open) = matching.iter().find(|t| t["ended_at"].is_null()) {
                return Err(format!("task {} is already open", label(open)));
            }
            matching
                .into_iter()
                .filter(|t| !t["ended_at"].is_null())
                .max_by_key(|t| task_timestamp(t))
                .cloned()
                .ok_or_else(|| format!("no archived task for {} session {sid}", store.label()))
        }
    }
}

fn parse_allow_open_cards(args: &Value) -> Result<bool, String> {
    match args.get("allow_open_cards") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err("allow_open_cards must be a boolean".into()),
    }
}

fn stop_task_action(allow_open_cards: bool) -> &'static str {
    if allow_open_cards {
        "archive-open-cards"
    } else {
        "archive"
    }
}

fn stop_task(args: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    let allow_open_cards = parse_allow_open_cards(args)?;
    let action = stop_task_action(allow_open_cards);
    let handoff = opt_arg(args, "handoff");
    let (task, _) = find_open(str_arg(args, "task")?, endpoint)?;
    stop_task_with(
        &task,
        handoff,
        |host, session, window| actions::archive_family(action, host, session, window),
        |t, text| {
            if let Err(e) = set_handoff(t, text) {
                crate::log(&format!("stop_task: handoff save failed: {e}"));
            }
        },
        || {
            let _ = endpoint.asks.refresh.send("mcp");
        },
    )
}

fn stop_task_with(
    task: &Value,
    handoff: Option<&str>,
    archive: impl FnOnce(&str, &str, &str) -> Result<String, String>,
    record_handoff: impl FnOnce(&Value, &str),
    refresh: impl FnOnce(),
) -> Result<Value, String> {
    let (host, session, window) = tab(task);
    let result = archive(host, session, window);
    if result.is_ok()
        && let Some(text) = handoff
    {
        record_handoff(task, text);
    }
    refresh();
    result.map(|msg| {
        let mut out = json!({ "message": msg });
        if let Some(text) = handoff {
            out["handoff"] = text.into();
        }
        out
    })
}

fn suspend_task(args: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    let note = opt_arg(args, "note");
    let (task, _) = find_open(str_arg(args, "task")?, endpoint)?;
    suspend_task_with(&task, note, actions::suspend, || {
        let _ = endpoint.asks.refresh.send("mcp");
    })
}

fn suspend_task_with(
    task: &Value,
    note: Option<&str>,
    suspend: impl FnOnce(&str, &str, &str, Option<&str>) -> Result<String, String>,
    refresh: impl FnOnce(),
) -> Result<Value, String> {
    let (host, session, window) = tab(task);
    let result = suspend(host, session, window, note);
    refresh();
    result.map(|msg| {
        let mut out = json!({
            "task": label(task),
            "host": host,
            "message": msg,
        });
        if let Some(text) = note {
            out["note"] = text.into();
        }
        out
    })
}

#[derive(Debug, PartialEq, Eq)]
enum ParentMessage {
    Plain(String),
    Checkpoint(Checkpoint),
}

fn parse_parent_message(args: &Value, sent_at: u64) -> Result<ParentMessage, String> {
    let kind = opt_arg(args, "kind");
    if let Some(k) = kind
        && !matches!(k, "message" | "checkpoint")
    {
        return Err(format!("invalid kind {k}: expected message or checkpoint"));
    }
    let explicit_cp = match args.get("checkpoint").filter(|v| !v.is_null()) {
        None => None,
        Some(raw) if !raw.is_object() => return Err("checkpoint must be an object".into()),
        Some(raw) => Some(
            serde_json::from_value::<Checkpoint>(raw.clone())
                .map(Checkpoint::cleaned)
                .map_err(|e| format!("invalid checkpoint: {e}"))?,
        ),
    };
    let is_checkpoint = kind == Some("checkpoint") || explicit_cp.is_some();
    if is_checkpoint {
        let cp = Checkpoint::from_parts(explicit_cp, opt_arg(args, "text"), sent_at);
        if cp.is_empty() {
            return Err(
                "checkpoint requires bullets, screenshot, mermaid, next_checks, or text".into(),
            );
        }
        Ok(ParentMessage::Checkpoint(cp))
    } else {
        Ok(ParentMessage::Plain(str_arg(args, "text")?.to_string()))
    }
}

/// Send text or a 70% pre-verification checkpoint to the agent that spawned
/// the caller's task, found from the caller's block.
/// Whether `text` is a pure `/wrap` closeout command rather than a correction
/// nudge (e.g. `"/wrap"`, `"/wrap no-push"`, `"/wrap and archive"`).
fn is_wrap_command(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    if !first.eq_ignore_ascii_case("/wrap") {
        return false;
    }
    words.all(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "no-push" | "--no-push" | "archive" | "and"
        )
    })
}

fn message_task(args: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    let text = str_arg(args, "text")?;
    let (task, _) = find_open(str_arg(args, "task")?, endpoint)?;
    message_task_with(&task, text, actions::message, |t| match record_nudge(t) {
        Ok(count) if count > 0 => {
            endpoint.shared.update(|s| s.set_nudge_count(t, count));
        }
        Ok(_) => {}
        Err(e) => crate::log(&format!("message_task: nudge count save failed: {e}")),
    })
}

fn message_task_with<F, R>(
    task: &Value,
    text: &str,
    send: F,
    mut on_nudge: R,
) -> Result<Value, String>
where
    F: FnOnce(&str, &str, &str, &str) -> Result<String, String>,
    R: FnMut(&Value),
{
    let (host, session, window) = tab(task);
    let msg = send(host, session, window, text)?;
    if !is_wrap_command(text) {
        on_nudge(task);
    }
    Ok(json!({ "message": msg }))
}

fn message_parent(args: &Value, caller: &Caller, endpoint: &Endpoint) -> Result<Value, String> {
    let msg = parse_parent_message(args, now())?;
    let pick = |key: &str, header: &Option<String>| {
        args[key]
            .as_str()
            .and_then(location)
            .or_else(|| header.as_deref().and_then(location))
            .map(String::from)
    };
    let session = pick("session", &caller.session);
    let block = pick("block", &caller.block).ok_or("block is required: pass your REX_BLOCK")?;
    let tab = caller_tab(endpoint, session.as_deref(), Some(&block))
        .ok_or_else(|| format!("no Rex server has block {block}"))?;
    let tasks = load_tasks()?;
    let place = place_of(&tasks, &block, &tab.window).to_string();
    let task = tasks
        .into_iter()
        .find(|t| t["ended_at"].is_null() && in_window(t, &place))
        .ok_or("your tab isn't an open Switchyard task")?;
    message_parent_with(
        &task,
        msg,
        notices::send,
        notices::send_checkpoint,
        |t, cp| {
            if let Err(e) = set_checkpoint(t, cp) {
                crate::log(&format!("message_parent: checkpoint save failed: {e}"));
            }
            if let Ok(val) = serde_json::to_value(cp) {
                endpoint.shared.update(|s| s.set_checkpoint(t, val));
            }
        },
    )
}

fn message_parent_with(
    task: &Value,
    message: ParentMessage,
    send_plain: impl FnOnce(&Value, &str) -> Result<String, String>,
    send_checkpoint: impl FnOnce(&Value, &Checkpoint) -> Result<String, String>,
    record_checkpoint: impl FnOnce(&Value, &Checkpoint),
) -> Result<Value, String> {
    match message {
        ParentMessage::Plain(text) => send_plain(task, &text).map(|msg| json!({ "message": msg })),
        ParentMessage::Checkpoint(cp) => {
            let msg = send_checkpoint(task, &cp)?;
            record_checkpoint(task, &cp);
            let mut out = json!({ "message": msg, "kind": "checkpoint" });
            if let Ok(val) = serde_json::to_value(&cp) {
                out["checkpoint"] = val;
            }
            Ok(out)
        }
    }
}

fn tab(task: &Value) -> (&str, &str, &str) {
    let f = |k: &str| task[k].as_str().unwrap_or("");
    (f("host"), f("session_id"), f("window_id"))
}

fn open_only(tasks: Vec<Value>) -> Vec<Value> {
    tasks
        .into_iter()
        .filter(|t| t["ended_at"].is_null())
        .collect()
}

/// The open tasks with live status: the snapshot's, or a direct look
/// before the server's first check.
fn open_tasks(endpoint: &Endpoint) -> Result<Vec<Value>, String> {
    let snap = endpoint.shared.lock().snapshot(Instant::now());
    let tasks = match snap["tasks"].as_array() {
        Some(tasks) => tasks.clone(),
        None => live_tasks()?,
    };
    Ok(open_only(tasks))
}

/// The open parent task (`PROJECT/NAME`) that spawned `task`, when
/// `parent_window` matches another currently open task's `window_id`.
fn parent_task(task: &Value, open: &[Value]) -> Option<String> {
    let parent_window = task["parent_window"].as_str().filter(|w| !w.is_empty())?;
    if in_window(task, parent_window) {
        return None;
    }
    open.iter()
        .find(|other| other["ended_at"].is_null() && in_window(other, parent_window))
        .map(label)
}

/// What a caller needs of a task record.
fn summary(task: &Value, open: &[Value]) -> Value {
    let mut out = json!({ "task": label(task) });
    for key in [
        "project",
        "name",
        "title",
        "host",
        "harness",
        "model",
        "branch",
        "worktree",
        "in_place",
        "status",
        "status_msg",
        "status_at",
        "wake_at",
        "watchdog",
        "suspended_note",
        "created_at",
        "parent_label",
        "links",
        "checkpoint",
        "triage",
    ] {
        if let Some(v) = task.get(key).filter(|v| !v.is_null()) {
            out[key] = v.clone();
        }
    }
    if task["ended_reason"].as_str() == Some("suspended") {
        out["status"] = "suspended".into();
        if let Some(ended) = task.get("ended_at").filter(|v| !v.is_null()) {
            out["ended_at"] = ended.clone();
        }
    }
    if let Some(parent) = parent_task(task, open) {
        out["parent_task"] = parent.into();
    }
    out
}

/// Response payload for `list_projects`: `harness` gives a profile's
/// default and whether it rotates; `off` the harnesses it can't use; `recent` is the registry's projects,
/// newest first, of which only catalog ones are listed.
fn projects_list(
    projects: &[Project],
    harness: impl Fn(&str) -> (String, bool),
    off: &HarnessesOff,
    recent: &[String],
) -> Value {
    let harnesses: serde_json::Map<String, Value> = HARNESSES
        .iter()
        .map(|&h| (h.to_string(), json!(&models(h)[1..])))
        .collect();
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for p in projects {
        match groups.iter_mut().find(|(profile, _)| *profile == p.profile) {
            Some((_, names)) => names.push(&p.name),
            None => groups.push((&p.profile, vec![&p.name])),
        }
    }
    json!({
        "projects": projects
            .iter()
            .map(|p| {
                let mut out = project_summary(p, harness(&p.profile));
                out["available_harnesses"] = json!(off.available(&p.profile));
                out
            })
            .collect::<Vec<_>>(),
        "groups": groups
            .iter()
            .map(|(profile, names)| json!({ "profile": profile, "projects": names }))
            .collect::<Vec<_>>(),
        "recent": recent
            .iter()
            .filter(|r| projects.iter().any(|p| &p.name == *r))
            .collect::<Vec<_>>(),
        "harnesses": harnesses,
    })
}

/// What a caller needs of a catalog project.
fn project_summary(project: &Project, (default_harness, rotating): (String, bool)) -> Value {
    let mut out = json!({
        "name": project.name,
        "path": project.path,
        "profile": project.profile,
        "default_harness": default_harness,
        "rotating": rotating,
        "worktree": project.worktree,
    });
    if !project.hosts.is_empty() {
        out["hosts"] = json!(project.hosts);
    }
    if !project.tracker.is_empty() {
        out["tracker"] = json!(project.tracker);
    }
    out
}

/// The catalog project named by `wanted`, its name or path.
fn find_project<'a>(projects: &'a [Project], wanted: &str) -> Result<&'a Project, String> {
    projects
        .iter()
        .find(|p| p.name == wanted || p.path == wanted)
        .ok_or_else(|| format!("{wanted} is not a catalog project (see list_projects)"))
}

/// Response payload for `list_work_items`: `project`'s open cards or issues.
fn work_items(project: &Project) -> Result<Value, String> {
    let open = items::list_open(project)?;
    Ok(json!({
        "noun": open.noun,
        "items": open
            .items
            .iter()
            .map(|i| json!({
                "number": i.number,
                "title": i.title,
                "url": i.url,
                "created": i.created,
                "labels": i.labels,
                "assignees": i.assignees,
            }))
            .collect::<Vec<_>>(),
    }))
}

/// The open task `wanted` names (see `find_task`) alongside the open task
/// list it was resolved against: from the snapshot, for its live status, else
/// from the registry, which has a task just spawned before the server's next
/// check does.
fn find_open(wanted: &str, endpoint: &Endpoint) -> Result<(Value, Vec<Value>), String> {
    find_open_with(wanted, open_tasks(endpoint)?, load_tasks)
}

fn find_open_with(
    wanted: &str,
    open: Vec<Value>,
    fallback: impl FnOnce() -> Result<Vec<Value>, String>,
) -> Result<(Value, Vec<Value>), String> {
    match find_task(wanted, &open) {
        Ok(task) => Ok((task, open)),
        Err(e) => {
            let registry = open_only(fallback()?);
            find_task(wanted, &registry)
                .map(|task| (task, registry))
                .map_err(|_| e)
        }
    }
}

#[cfg(test)]
fn read_task_with(
    wanted_task: &str,
    wanted_entries: usize,
    open: Vec<Value>,
    fallback: impl FnOnce() -> Result<Vec<Value>, String>,
    fetch_log: impl FnOnce(&str, &str, &str) -> Value,
) -> Result<Value, String> {
    read_task_with_triage(
        wanted_task,
        wanted_entries,
        open,
        fallback,
        fetch_log,
        |t, l| (status_tags::classify(t, l), None),
    )
}

fn read_task_with_triage(
    wanted_task: &str,
    wanted_entries: usize,
    open: Vec<Value>,
    fallback: impl FnOnce() -> Result<Vec<Value>, String>,
    fetch_log: impl FnOnce(&str, &str, &str) -> Value,
    classify: impl FnOnce(&Value, &Value) -> (Vec<&'static str>, Option<TriageResult>),
) -> Result<Value, String> {
    let (task, open) = match find_task(wanted_task, &open) {
        Ok(task) => (task, open),
        Err(open_err) => {
            let all = fallback()?;
            let registry_open = open_only(all.clone());
            if let Ok(task) = find_task(wanted_task, &registry_open) {
                (task, registry_open)
            } else {
                let suspended: Vec<Value> = all
                    .into_iter()
                    .filter(|t| t["ended_reason"].as_str() == Some("suspended"))
                    .collect();
                let task = find_task(wanted_task, &suspended).map_err(|_| open_err)?;
                let mut out = summary(&task, &registry_open);
                out["status_tags"] = json!(status_tags::classify(&task, &json!({})));
                out["transcript"] = json!([]);
                return Ok(out);
            }
        }
    };
    let (host, session, window) = tab(&task);
    let mut log = fetch_log(host, session, window);
    let mut out = summary(&task, &open);
    // Classify against the full fetched log before slicing `entries`, so
    // `entries: 0` returns the same status_tags and calibrated triage without
    // raw transcript text.
    let (tags, triage) = classify(&task, &log);
    out["status_tags"] = json!(tags);
    if let Some(t) = triage
        && let Ok(val) = serde_json::to_value(t)
    {
        out["triage"] = val;
    }
    log_usage(&mut out, &log);
    // The task is there even when its log isn't (yet: an agent just
    // spawned writes none until it starts), so a poller still gets
    // its status.
    if let Some(entries) = log["entries"].as_array_mut() {
        let skip = entries.len().saturating_sub(wanted_entries);
        out["transcript"] = entries.drain(skip..).collect::<Vec<_>>().into();
    } else {
        out["transcript"] = json!([]);
        out["transcript_error"] = log["error"].take();
    }
    Ok(out)
}

/// Where `list_commands` asks for an agent's commands: host, profile,
/// harness and folder, as `commands::fetch` takes them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CommandsTarget {
    host: String,
    profile: String,
    harness: String,
    dir: String,
}

/// `list_commands`'s target: the open task `args` names (found by
/// `find`), else its catalog project's.
fn commands_target(
    args: &Value,
    find: impl FnOnce() -> Result<(Value, Vec<Value>), String>,
) -> Result<CommandsTarget, String> {
    match (opt_arg(args, "task"), opt_arg(args, "project")) {
        (Some(_), Some(_)) => Err("give task or project, not both".into()),
        (Some(_), None) => Ok(task_commands_target(&find()?.0)),
        (None, Some(project)) => {
            let projects = catalog()?;
            let found = find_project(&projects, project)?;
            let pool: Vec<String> = hosts::pool(found)
                .iter()
                .map(|h| hosts::resolve(h))
                .collect();
            project_commands_target(
                found,
                opt_arg(args, "harness"),
                opt_arg(args, "host"),
                &pool,
                default_harness,
            )
        }
        (None, None) => Err("give task (PROJECT/NAME) or project".into()),
    }
}

/// Where an open task's agent runs, as `transcript::fetch_on` finds it.
fn task_commands_target(task: &Value) -> CommandsTarget {
    let f = |k: &str| task[k].as_str().unwrap_or("").to_string();
    let dir = f("worktree");
    let profile = match f("profile") {
        p if !p.is_empty() => p,
        _ if dir.contains("/dev/src/amfaro") => "work".into(),
        _ => "personal".into(),
    };
    let harness = match split_harness(&f("harness")).0 {
        "" => HARNESSES[0].to_string(),
        h => h.to_string(),
    };
    CommandsTarget {
        host: f("host"),
        profile,
        harness,
        dir,
    }
}

/// Where a session not spawned yet in `project` would run: `host` unless
/// auto, else this host when `pool` (the project's resolved hosts) has it,
/// else the pool's first; the profile default harness (peeked, so no
/// round-robin turn is taken) unless `harness` is given.
fn project_commands_target(
    project: &Project,
    harness: Option<&str>,
    host: Option<&str>,
    pool: &[String],
    default: impl FnOnce(&str) -> String,
) -> Result<CommandsTarget, String> {
    let harness = match harness {
        Some(h) if HARNESSES.contains(&h) => h.to_string(),
        Some(h) => return Err(format!("unknown harness {h}")),
        None => split_harness(&default(&project.profile)).0.to_string(),
    };
    let host = if let Some(h) = host.filter(|h| *h != "auto") {
        hosts::resolve(h)
    } else {
        let here = local_label();
        if pool.contains(&here) {
            here
        } else {
            pool.first()
                .cloned()
                .ok_or_else(|| format!("{} has no hosts", project.name))?
        }
    };
    Ok(CommandsTarget {
        host,
        profile: project.profile.clone(),
        harness,
        dir: project.path.clone(),
    })
}

/// How long `list_commands` keeps a probe's result.
const COMMANDS_TTL: Duration = Duration::from_mins(10);

/// `list_commands`'s results by target, each with when it was fetched.
static COMMANDS: CommandsCache = CommandsCache(Mutex::new(Vec::new()));

struct CommandsCache(Mutex<Vec<(CommandsTarget, Instant, Vec<SlashCommand>)>>);

impl CommandsCache {
    /// `target`'s commands as `list_commands` returns them: cached for
    /// `COMMANDS_TTL`, else fetched (outside the lock, so other targets
    /// aren't held up; failures aren't cached).
    fn list(
        &self,
        target: &CommandsTarget,
        fetch: impl FnOnce(&str, &str, &str, &str) -> Result<Vec<SlashCommand>, String>,
    ) -> Result<Value, String> {
        let cached = {
            let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            entries.retain(|(_, at, _)| at.elapsed() < COMMANDS_TTL);
            entries
                .iter()
                .find(|(t, _, _)| t == target)
                .map(|(_, _, list)| list.clone())
        };
        let list = if let Some(list) = cached {
            list
        } else {
            let list = fetch(&target.host, &target.profile, &target.harness, &target.dir)?;
            let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            entries.retain(|(t, _, _)| t != target);
            entries.push((target.clone(), Instant::now(), list.clone()));
            list
        };
        Ok(json!({
            "harness": target.harness,
            "anywhere": commands::anywhere(&target.harness),
            "commands": list
                .iter()
                .map(|c| json!({ "name": c.name, "description": c.description, "hint": c.hint }))
                .collect::<Vec<_>>(),
        }))
    }
}

/// Copy the transcript log's context usage and model into `out`: `tokens`
/// (the last turn's context tokens) when the log counts them, and the log's
/// assistant model as `log_model`, which also fills `model` when the task
/// wasn't spawned with an explicit one.
fn log_usage(out: &mut Value, log: &Value) {
    if let Some(tokens) = log["tokens"].as_u64() {
        out["tokens"] = tokens.into();
    }
    if let Some(model) = log["model"].as_str().filter(|m| !m.is_empty()) {
        out["log_model"] = model.into();
        if out["model"].as_str().is_none_or(str::is_empty) {
            out["model"] = model.into();
        }
    }
}

/// The open task named `PROJECT/NAME`, or a bare NAME only one has.
fn find_task(wanted: &str, open: &[Value]) -> Result<Value, String> {
    let matches: Vec<&Value> = match wanted.split_once('/') {
        Some(_) => open.iter().filter(|t| label(t) == wanted).collect(),
        None => open
            .iter()
            .filter(|t| t["name"].as_str() == Some(wanted))
            .collect(),
    };
    match matches.as_slice() {
        [task] => Ok((*task).clone()),
        [] => Err(format!("no open task {wanted} (see list_tasks)")),
        _ => Err(format!(
            "{wanted} names {} open tasks; give PROJECT/NAME",
            matches.len()
        )),
    }
}

/// Where a Rex block is: its host's Rex label, session and window.
#[derive(Clone, Debug, PartialEq)]
struct Tab {
    host: String,
    session: String,
    window: String,
}

/// Where `block` is, from the first of `hosts` (Rex server names, `local`
/// for this one) that has it, asking each host's Rex server. A host that
/// fails other than by not having the block (a timeout, say) is logged and
/// asked once more.
fn block_window(hosts: &[String], block: &str) -> Option<Tab> {
    hosts.iter().find_map(|host| {
        let out = (0..2).find_map(|_| {
            let mut cmd = switchyard_core::rex::rex_command();
            if host != "local" {
                cmd.args(["-S", host]);
            }
            let out = cmd
                .args(["--timeout", "5s", "block", "inspect", block, "--json"])
                .stdin(std::process::Stdio::null())
                .output();
            match out {
                Ok(o) if o.status.success() => Some(Some(o.stdout)),
                Ok(o) if String::from_utf8_lossy(&o.stderr).contains("not found") => Some(None),
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr);
                    crate::log(&format!(
                        "mcp: {host}: block inspect {block}: {}",
                        err.trim()
                    ));
                    None
                }
                Err(e) => {
                    crate::log(&format!("mcp: {host}: block inspect {block}: {e}"));
                    None
                }
            }
        })??;
        let info: Value = serde_json::from_slice(&out).ok()?;
        let window = info["block"]["window_id"]
            .as_str()
            .filter(|w| !w.is_empty())?;
        Some(Tab {
            host: host_label(host),
            session: info["session_id"].as_str().unwrap_or("").to_string(),
            window: window.to_string(),
        })
    })
}

/// A watched host's Rex label: `local` is this machine's.
fn host_label(host: &str) -> String {
    if host == "local" {
        local_label()
    } else {
        host.to_string()
    }
}

/// Where the caller's block is, from the given session and block (see
/// `parent_location`): from the watchers' rows, or asking the Rex servers
/// when the rows don't have it (yet).
fn caller_tab(endpoint: &Endpoint, session: Option<&str>, block: Option<&str>) -> Option<Tab> {
    let block = block?;
    let cached = {
        let state = endpoint.shared.lock();
        state
            .block_tab(block)
            .ok_or_else(|| state.hosts_for_session(session.unwrap_or("")))
    };
    let hosts = match cached {
        Ok((host, session, window)) => {
            return Some(Tab {
                host: host_label(&host),
                session,
                window,
            });
        }
        Err(hosts) => hosts,
    };
    let found = block_window(&hosts, block);
    if found.is_none() {
        crate::log(&format!("mcp: no Rex server has block {block}"));
    }
    found
}

/// How `spawn_task` should record the caller as parent.
#[derive(Debug, PartialEq, Eq)]
enum SpawnParent<'a> {
    None,
    Rex {
        session: Option<&'a str>,
        block: &'a str,
    },
    Callback {
        url: &'a str,
        label: Option<&'a str>,
    },
}

/// Resolve the spawner's parent from tool arguments and request headers.
///
/// Explicit tool arguments take precedence over headers. Passing both an
/// explicit `parent_block` and an explicit `parent_url` is rejected. When a
/// callback `parent_url` is selected (by argument or `X-Parent-Url` header),
/// Rex headers are ignored so `parent_window` stays unset.
fn resolve_spawn_parent<'a>(
    args: &'a Value,
    caller: &'a Caller,
) -> Result<SpawnParent<'a>, String> {
    let explicit_block = args["parent_block"].as_str().and_then(location);
    let explicit_url = args["parent_url"].as_str().and_then(location);
    if explicit_block.is_some() && explicit_url.is_some() {
        return Err("cannot set both parent_block and parent_url".into());
    }
    let header_block = caller.block.as_deref().and_then(location);
    let header_url = caller.parent_url.as_deref().and_then(location);
    let label = args["parent_label"]
        .as_str()
        .and_then(location)
        .or_else(|| caller.parent_label.as_deref().and_then(location));
    let session = || {
        args["parent_session"]
            .as_str()
            .and_then(location)
            .or_else(|| caller.session.as_deref().and_then(location))
    };

    if let Some(url) = explicit_url {
        return Ok(SpawnParent::Callback { url, label });
    }
    if let Some(block) = explicit_block {
        return Ok(SpawnParent::Rex {
            session: session(),
            block,
        });
    }
    if let Some(url) = header_url {
        return Ok(SpawnParent::Callback { url, label });
    }
    if let Some(block) = header_block {
        return Ok(SpawnParent::Rex {
            session: session(),
            block,
        });
    }
    Ok(SpawnParent::None)
}

fn normalise(name: &str) -> String {
    name.chars().filter_map(name_char).collect()
}

/// `spawn_task`'s model argument, listing each harness's models.
fn model_help() -> String {
    let list = |h| models(h)[1..].join(", ");
    format!(
        "Optional model for the harness; explicit model skips complexity auto-routing. Omit for the profile/harness default (or Clef-flash complexity tiering when Workers AI is configured; a model alone picks the harness that lists it). claude: {}. pi: {}.",
        list("claude"),
        list("pi")
    )
}

/// Outcome of resolving `spawn_task`'s `HARNESS[:MODEL]` with optional
/// Clef-flash complexity tiering.
#[derive(Debug, PartialEq)]
struct SpawnRouting {
    harness: String,
    default_spec: String,
    score: Option<ComplexityScore>,
}

/// Resolve `spawn_task`'s `HARNESS[:MODEL]`: respect explicit `model` overrides
/// (skipping auto-routing), otherwise score `prompt` with Clef-flash when
/// configured and fail open to the default on any absence or error.
fn resolve_spawn_harness_with(
    harness: Option<&str>,
    model: Option<&str>,
    default: &str,
    prompt: &str,
    work_item: Option<&str>,
    score: impl FnOnce(&str, Option<&str>) -> Option<Result<ComplexityScore, String>>,
) -> SpawnRouting {
    let base = spawn_harness(harness, model, default);
    let explicit_model = model.is_some() || harness.is_some_and(|h| split_harness(h).1.is_some());
    if explicit_model || !HARNESSES.contains(&split_harness(&base).0) {
        return SpawnRouting {
            harness: base.clone(),
            default_spec: base,
            score: None,
        };
    }
    match score(prompt, work_item) {
        None => SpawnRouting {
            harness: base.clone(),
            default_spec: base,
            score: None,
        },
        Some(Err(e)) => {
            crate::log(&format!(
                "mcp: spawn_task complexity routing fell back to {base}: {e}"
            ));
            SpawnRouting {
                harness: base.clone(),
                default_spec: base,
                score: None,
            }
        }
        Some(Ok(scored)) => {
            let routed = route_harness_for_tier(&base, scored.tier);
            if routed == base {
                crate::log(&format!(
                    "mcp: spawn_task kept {routed} (tier={}, score={:.2})",
                    scored.tier.as_str(),
                    scored.score
                ));
            } else {
                crate::log(&format!(
                    "mcp: spawn_task routed {base} -> {routed} (tier={}, score={:.2})",
                    scored.tier.as_str(),
                    scored.score
                ));
            }
            SpawnRouting {
                harness: routed,
                default_spec: base,
                score: Some(scored),
            }
        }
    }
}

/// `spawn_task`'s harness spec: the harness and model asked for, with the
/// project's profile default (`default`) filling in what's left out. A
/// model asked for without a harness goes with the default's harness if
/// that lists it, else the first harness that does.
fn spawn_harness(harness: Option<&str>, model: Option<&str>, default: &str) -> String {
    match (harness, model) {
        (Some(harness), model) => harness_spec(harness, model),
        (None, Some(model)) => {
            let default = split_harness(default).0;
            let harness = std::iter::once(default)
                .chain(HARNESSES)
                .find(|h| models(h).contains(&model))
                .unwrap_or(default);
            harness_spec(harness, Some(model))
        }
        (None, None) => default.to_string(),
    }
}

fn spawn_name(args: &Value) -> String {
    opt_arg(args, "name").map(normalise).unwrap_or_default()
}

fn resolve_spawn_checkpoint(
    args: &Value,
    has_parent: bool,
    notify: bool,
    worktree: bool,
) -> Result<bool, String> {
    let explicit = match args.get("checkpoint") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_bool()
                .ok_or_else(|| "checkpoint must be a boolean".to_string())?,
        ),
    };
    if explicit == Some(true) && !has_parent {
        return Err("checkpoint requires parent_block or parent_url".into());
    }
    Ok(explicit.unwrap_or(has_parent && notify && worktree))
}

fn spawn(args: &Value, caller: &Caller, endpoint: &Endpoint) -> Result<Value, String> {
    let project = str_arg(args, "project")?;
    // As the picker takes typed names: `MCP smoke test` is `mcp-smoke-test`.
    // When omitted or empty, launch_text auto-names the task from `prompt`.
    let name = spawn_name(args);
    let name = name.as_str();
    let prompt = str_arg(args, "prompt")?;
    let host = opt_arg(args, "host").unwrap_or("auto");
    // Validate parent arguments before touching the catalog or opening a tab.
    let spawn_parent = resolve_spawn_parent(args, caller)?;
    if let SpawnParent::Callback { url, .. } = spawn_parent {
        notices::validate_callback_url(url)?;
    }
    let notify = args["notify_parent"].as_bool().unwrap_or(true);
    let has_spawn_parent = !matches!(spawn_parent, SpawnParent::None);
    // Validate explicit checkpoint argument before touching the catalog.
    let _ = resolve_spawn_checkpoint(args, has_spawn_parent, notify, true)?;
    // The spawner's tab, for nesting, notices and message_parent. A child
    // launched without it would be silently orphaned, so fail instead, before
    // taking a round-robin turn or routing.
    let parent_tab;
    let parent = match spawn_parent {
        SpawnParent::None => None,
        SpawnParent::Rex { session, block } => {
            let mut tab = caller_tab(endpoint, session, Some(block))
                .ok_or_else(|| format!("no Rex server has parent block {block}"))?;
            tab.window = place_of(&load_tasks()?, block, &tab.window).to_string();
            parent_tab = tab;
            Some(Parent::Rex {
                host: &parent_tab.host,
                session: &parent_tab.session,
                window: &parent_tab.window,
                notify,
            })
        }
        SpawnParent::Callback { url, label } => Some(Parent::Callback { url, label, notify }),
    };
    // Catalog projects only: a folder outside it would need its host's
    // checkout, which a remote caller can't see.
    let projects = catalog()?;
    let found = find_project(&projects, project)?;
    let work_item = opt_arg(args, "work_item");
    let (harness, model) = (opt_arg(args, "harness"), opt_arg(args, "model"));
    // Only a spawn that asks for nothing takes the profile's round-robin
    // turn; a model alone goes with the default's harness, just peeked; an
    // explicit harness needs no default.
    let default = match (harness, model) {
        (None, None) => next_default_harness(&found.profile),
        (None, Some(_)) => default_harness(&found.profile),
        (Some(_), _) => String::new(),
    };
    let routing =
        resolve_spawn_harness_with(harness, model, &default, prompt, work_item, |p, wi| {
            WorkersAiClient::from_env_for_routing().map(|c| c.score_complexity(p, wi))
        });
    let harness = routing.harness.as_str();
    let checkpoint = if parent.is_some() {
        resolve_spawn_checkpoint(args, true, notify, found.worktree)?
    } else {
        false
    };
    let (host, session, window) = launch_text(
        host,
        &found.path,
        name,
        harness,
        prompt,
        work_item,
        Placement { parent, checkpoint },
    )?;
    let _ = endpoint.asks.refresh.send("mcp");
    // The registry has it now: name it as list_tasks will.
    let label = load_tasks()
        .ok()
        .and_then(|tasks| {
            tasks
                .iter()
                .rev()
                .find(|t| t["ended_at"].is_null() && in_window(t, &window))
                .map(label)
        })
        .unwrap_or_else(|| format!("{}/{name}", found.name));
    let mut out = json!({
        "task": label,
        "host": host,
        "session_id": session,
        "window_id": window,
    });
    if let Some(score) = routing.score {
        out["routing"] = json!({
            "tier": score.tier,
            "score": score.score,
            "default": routing.default_spec,
            "selected": routing.harness,
            "routed": routing.harness != routing.default_spec,
            "scorer": score.model,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn spawn_harness_fills_in_the_profile_default() {
        let d = "agy:gemini-4-neon";
        assert_eq!(super::spawn_harness(None, None, d), d);
        assert_eq!(super::spawn_harness(Some("claude"), None, d), "claude");
        assert_eq!(super::spawn_harness(Some("pi"), Some("x"), d), "pi:x");
        assert_eq!(super::spawn_harness(None, Some("opus"), d), "claude:opus");
        assert_eq!(
            super::spawn_harness(None, Some("gemini-4-neon-xhigh"), d),
            "agy:gemini-4-neon-xhigh"
        );
    }

    #[test]
    fn spawn_complexity_routing_respects_overrides_and_fails_open() {
        use std::collections::BTreeMap;
        use switchyard_core::workers_ai::{CLEF_FLASH_MODEL, ComplexityTier};

        let scored = |tier: ComplexityTier, score: f64| ComplexityScore {
            score,
            tier,
            confidence: 0.6,
            probabilities: BTreeMap::new(),
            model: CLEF_FLASH_MODEL.into(),
        };

        // Explicit model override skips auto-routing completely.
        let explicit = super::resolve_spawn_harness_with(
            None,
            Some("opus"),
            "pi",
            "Fix typo",
            None,
            |_, _| panic!("scorer must not run when model is explicitly specified"),
        );
        assert_eq!(explicit.harness, "claude:opus");
        assert!(explicit.score.is_none());

        // No model override: routes profile default by complexity tier.
        let light = super::resolve_spawn_harness_with(
            None,
            None,
            "claude:opus",
            "Fix typo in README",
            None,
            |_, _| Some(Ok(scored(ComplexityTier::Light, 0.25))),
        );
        assert_eq!(light.harness, "claude:haiku");
        assert_eq!(light.default_spec, "claude:opus");
        assert_eq!(light.score.unwrap().tier, ComplexityTier::Light);

        // Explicit harness without model routes within that harness.
        let harness_only = super::resolve_spawn_harness_with(
            Some("claude"),
            None,
            "pi",
            "Fix typo",
            None,
            |_, _| Some(Ok(scored(ComplexityTier::Light, 0.3))),
        );
        assert_eq!(harness_only.harness, "claude:haiku");

        // Heavy keeps configured default.
        let heavy = super::resolve_spawn_harness_with(
            None,
            None,
            "claude:opus",
            "Design distributed consensus",
            None,
            |_, _| Some(Ok(scored(ComplexityTier::Heavy, 2.9))),
        );
        assert_eq!(heavy.harness, "claude:opus");

        // Unconfigured or API error fails open to default.
        let unconfigured = super::resolve_spawn_harness_with(
            None,
            None,
            "claude:opus",
            "Fix typo",
            None,
            |_, _| None,
        );
        assert_eq!(unconfigured.harness, "claude:opus");
        assert!(unconfigured.score.is_none());

        let errored =
            super::resolve_spawn_harness_with(None, None, "claude", "Fix typo", None, |_, _| {
                Some(Err("timeout".into()))
            });
        assert_eq!(errored.harness, "claude");
        assert!(errored.score.is_none());
    }

    use super::*;
    use std::io::Cursor;
    use std::sync::mpsc;

    fn endpoint() -> Endpoint {
        let (refresh, _) = mpsc::channel();
        let (folders, _) = mpsc::channel();
        Endpoint {
            shared: Arc::new(Shared::new()),
            asks: Asks { refresh, folders },
            mcp_enabled: true,
            access: Arc::default(),
        }
    }

    fn post(body: &str) -> Request {
        Request {
            method: "POST".into(),
            path: "/mcp".into(),
            body: body.as_bytes().to_vec(),
            ..Request::default()
        }
    }

    #[test]
    fn tailnet_and_loopback_peers_only() {
        let ok = |s: &str| allowed_peer(s.parse().unwrap());
        assert!(ok("127.0.0.1:1"));
        assert!(ok("100.95.69.110:1"));
        assert!(ok("[fd7a:115c:a1e0::1]:1"));
        assert!(ok("[::ffff:100.64.0.1]:1"));
        assert!(!ok("100.128.0.1:1"));
        assert!(!ok("192.168.1.10:1"));
        assert!(!ok("[2001:db8::1]:1"));
    }

    #[test]
    fn reads_a_request_and_its_body() {
        let raw = "POST /mcp?x=1 HTTP/1.1\r\nHost: mac\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        let req = read_request(&mut Cursor::new(raw))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            (req.method.as_str(), req.path.as_str(), req.close),
            ("POST", "/mcp", true)
        );
        assert_eq!(req.body, b"{}");
        let chunked = "POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(
            read_request(&mut Cursor::new(chunked))
                .unwrap()
                .unwrap()
                .unwrap_err(),
            411
        );
        assert!(read_request(&mut Cursor::new("")).unwrap().is_none());
    }

    #[test]
    fn reads_the_callers_rex_and_callback_headers() {
        let raw = "POST /mcp HTTP/1.1\r\nx-rex-session: session:a\r\nX-REX-BLOCK:  block:b \r\nX-Parent-Url: http://127.0.0.1:8080/cb \r\nX-Parent-Label: Marvin #42\r\nContent-Length: 0\r\n\r\n";
        let req = read_request(&mut Cursor::new(raw))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            req.caller,
            Caller {
                session: Some("session:a".into()),
                block: Some("block:b".into()),
                parent_url: Some("http://127.0.0.1:8080/cb".into()),
                parent_label: Some("Marvin #42".into()),
            }
        );
        // An unset variable leaves an empty value or the literal placeholder.
        let raw = "POST /mcp HTTP/1.1\r\nX-Rex-Session: ${REX_SESSION}\r\nX-Rex-Block: \r\nX-Parent-Url: ${PARENT_URL}\r\nX-Parent-Label:  \r\n\r\n";
        let req = read_request(&mut Cursor::new(raw))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(req.caller, Caller::default());
    }

    #[test]
    fn spawn_parent_precedence_and_conflict_rules() {
        let rex_headers = Caller {
            session: Some("session:h".into()),
            block: Some("block:h".into()),
            ..Caller::default()
        };
        let cb_headers = Caller {
            parent_url: Some("http://127.0.0.1:8080/hdr".into()),
            parent_label: Some("marvin".into()),
            ..Caller::default()
        };
        let none = json!({});

        // Rex headers fallback & tool arg override
        assert_eq!(
            resolve_spawn_parent(&none, &rex_headers).unwrap(),
            SpawnParent::Rex {
                session: Some("session:h"),
                block: "block:h",
            }
        );
        let both_rex = json!({ "parent_session": "session:a", "parent_block": "block:a" });
        assert_eq!(
            resolve_spawn_parent(&both_rex, &rex_headers).unwrap(),
            SpawnParent::Rex {
                session: Some("session:a"),
                block: "block:a",
            }
        );
        let blank_rex = json!({ "parent_session": " ", "parent_block": "${REX_BLOCK}" });
        assert_eq!(
            resolve_spawn_parent(&blank_rex, &rex_headers).unwrap(),
            SpawnParent::Rex {
                session: Some("session:h"),
                block: "block:h",
            }
        );

        // Callback header fallback & tool arg override
        assert_eq!(
            resolve_spawn_parent(&none, &cb_headers).unwrap(),
            SpawnParent::Callback {
                url: "http://127.0.0.1:8080/hdr",
                label: Some("marvin"),
            }
        );
        let arg_cb = json!({
            "parent_url": "http://127.0.0.1:9090/arg",
            "parent_label": "Marvin #42",
        });
        assert_eq!(
            resolve_spawn_parent(&arg_cb, &cb_headers).unwrap(),
            SpawnParent::Callback {
                url: "http://127.0.0.1:9090/arg",
                label: Some("Marvin #42"),
            }
        );

        // Explicit parent_url ignores Rex headers
        assert_eq!(
            resolve_spawn_parent(&arg_cb, &rex_headers).unwrap(),
            SpawnParent::Callback {
                url: "http://127.0.0.1:9090/arg",
                label: Some("Marvin #42"),
            }
        );
        // Header X-Parent-Url ignores Rex headers too
        let mixed_headers = Caller {
            session: Some("session:h".into()),
            block: Some("block:h".into()),
            parent_url: Some("http://127.0.0.1:8080/hdr".into()),
            parent_label: Some("marvin".into()),
        };
        assert_eq!(
            resolve_spawn_parent(&none, &mixed_headers).unwrap(),
            SpawnParent::Callback {
                url: "http://127.0.0.1:8080/hdr",
                label: Some("marvin"),
            }
        );

        // Passing both explicit parent_block and parent_url is rejected
        let conflict = json!({
            "parent_block": "block:a",
            "parent_url": "http://127.0.0.1:8080/cb",
        });
        assert!(resolve_spawn_parent(&conflict, &Caller::default()).is_err());
        assert_eq!(
            resolve_spawn_parent(&none, &Caller::default()).unwrap(),
            SpawnParent::None
        );
    }

    #[test]
    fn summary_exposes_parent_label_when_set_and_hides_parent_url() {
        let with_cb = json!({
            "project": "switchyard",
            "name": "cb",
            "window_id": "w-cb",
            "parent_url": "http://127.0.0.1:8080/cb",
            "parent_label": "Marvin #42",
        });
        let s = summary(&with_cb, std::slice::from_ref(&with_cb));
        assert_eq!(s["parent_label"], "Marvin #42");
        assert!(s.get("parent_url").is_none());
        assert!(s.get("parent_task").is_none());

        let without = json!({ "project": "switchyard", "name": "plain" });
        let plain = summary(&without, &[]);
        assert!(plain.get("parent_label").is_none());
        assert!(plain.get("parent_task").is_none());
    }

    #[test]
    fn summary_resolves_parent_task_and_omits_unresolved_parents() {
        let root = json!({
            "project": "marvin",
            "name": "lead",
            "window_id": "w-root",
            "ended_at": null,
        });
        let child = json!({
            "project": "switchyard",
            "name": "child",
            "window_id": "w-child",
            "parent_window": "w-root",
            "ended_at": null,
        });
        let grandchild = json!({
            "project": "rex",
            "name": "grand",
            "window_id": "w-grand",
            "parent_window": "w-child",
            "ended_at": null,
        });
        let ended_parent = json!({
            "project": "switchyard",
            "name": "old-parent",
            "window_id": "w-ended",
            "ended_at": 1_700_000_000,
        });
        let after_ended = json!({
            "project": "switchyard",
            "name": "after-ended",
            "window_id": "w-after",
            "parent_window": "w-ended",
            "ended_at": null,
        });
        let missing_parent = json!({
            "project": "switchyard",
            "name": "missing-parent",
            "window_id": "w-missing",
            "parent_window": "w-gone",
            "ended_at": null,
        });
        let empty_parent = json!({
            "project": "switchyard",
            "name": "empty-parent",
            "window_id": "w-empty",
            "parent_window": "",
            "ended_at": null,
        });
        let self_parent = json!({
            "project": "switchyard",
            "name": "self-ref",
            "window_id": "w-self",
            "parent_window": "w-self",
            "ended_at": null,
        });
        let callback_child = json!({
            "project": "switchyard",
            "name": "cb-child",
            "window_id": "w-cb",
            "parent_url": "http://127.0.0.1:8080/cb",
            "parent_label": "Marvin #42",
            "ended_at": null,
        });
        let tasks = vec![
            root.clone(),
            child.clone(),
            grandchild.clone(),
            ended_parent,
            after_ended.clone(),
            missing_parent.clone(),
            empty_parent.clone(),
            self_parent.clone(),
            callback_child.clone(),
        ];

        assert!(summary(&root, &tasks).get("parent_task").is_none());

        let child_summary = summary(&child, &tasks);
        assert_eq!(child_summary["parent_task"], "marvin/lead");
        assert!(child_summary.get("parent_window").is_none());
        assert!(child_summary.get("window_id").is_none());

        let grand_summary = summary(&grandchild, &tasks);
        assert_eq!(grand_summary["parent_task"], "switchyard/child");

        assert!(summary(&after_ended, &tasks).get("parent_task").is_none());
        assert!(
            summary(&missing_parent, &tasks)
                .get("parent_task")
                .is_none()
        );
        assert!(summary(&empty_parent, &tasks).get("parent_task").is_none());
        assert!(summary(&self_parent, &tasks).get("parent_task").is_none());

        let cb_summary = summary(&callback_child, &tasks);
        assert_eq!(cb_summary["parent_label"], "Marvin #42");
        assert!(cb_summary.get("parent_task").is_none());
        assert!(cb_summary.get("parent_url").is_none());
    }

    fn task_record(project: &str, name: &str, window: &str, parent_window: Option<&str>) -> Value {
        let mut task = json!({
            "project": project,
            "name": name,
            "host": "omarchy",
            "session_id": format!("s-{name}"),
            "window_id": window,
            "status": "idle",
            "ended_at": null,
        });
        if let Some(parent) = parent_window {
            task["parent_window"] = parent.into();
        }
        task
    }

    #[test]
    fn list_tasks_and_read_task_resolve_parent_task_consistently() {
        let e = endpoint();
        let ended_parent = json!({
            "project": "switchyard",
            "name": "ended",
            "window_id": "w-ended",
            "ended_at": 1_700_000_000,
        });
        let cb = json!({
            "project": "switchyard",
            "name": "cb",
            "host": "omarchy",
            "session_id": "s-cb",
            "window_id": "w-cb",
            "parent_url": "http://127.0.0.1:8080/cb",
            "parent_label": "Marvin #42",
            "status": "idle",
            "ended_at": null,
        });
        e.shared.lock().set_tasks(
            Ok(vec![
                task_record("marvin", "lead", "w-root", None),
                task_record("switchyard", "child", "w-child", Some("w-root")),
                task_record("rex", "grand", "w-grand", Some("w-child")),
                ended_parent,
                task_record("switchyard", "orphan", "w-orphan", Some("w-ended")),
                task_record("switchyard", "self-ref", "w-self", Some("w-self")),
                cb,
            ]),
            true,
            Instant::now(),
        );

        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "list_tasks", "arguments": {} }
        });
        let reply = route(&post(&body.to_string()), &e).1.unwrap();
        assert_eq!(reply["result"]["isError"], false);
        let listed = reply["result"]["structuredContent"]["tasks"]
            .as_array()
            .unwrap();
        assert_eq!(listed.len(), 6);

        let by_name = |name: &str| listed.iter().find(|t| t["task"] == name).unwrap();
        assert!(by_name("marvin/lead").get("parent_task").is_none());
        assert_eq!(by_name("switchyard/child")["parent_task"], "marvin/lead");
        assert_eq!(by_name("rex/grand")["parent_task"], "switchyard/child");
        assert!(by_name("switchyard/orphan").get("parent_task").is_none());
        assert!(by_name("switchyard/self-ref").get("parent_task").is_none());
        assert!(by_name("switchyard/cb").get("parent_task").is_none());
        assert_eq!(by_name("switchyard/cb")["parent_label"], "Marvin #42");

        // Every summary field in read_task matches list_tasks identically.
        let open = open_tasks(&e).unwrap();
        for item in listed {
            let name = item["task"].as_str().unwrap();
            let mut read = read_task_with(
                name,
                READ_DEFAULT,
                open.clone(),
                || panic!("snapshot hit should not read registry"),
                |_, _, _| json!({ "entries": [] }),
            )
            .unwrap();
            assert_eq!(
                read.as_object_mut().unwrap().remove("transcript"),
                Some(json!([]))
            );
            assert!(
                read.as_object_mut()
                    .unwrap()
                    .remove("status_tags")
                    .is_some_and(|v| v.is_array())
            );
            assert_eq!(&read, item);
        }
    }

    #[test]
    fn read_task_classifies_status_tags_and_supports_zero_entries() {
        let mut child = task_record("switchyard", "triage", "w-triage", None);
        child["status"] = "idle".into();
        let open = vec![child];

        let ready = read_task_with(
            "switchyard/triage",
            0,
            open.clone(),
            || panic!("snapshot hit should not read registry"),
            |_, _, _| {
                json!({
                    "entries": [
                        { "kind": "user", "text": "Add status tags" },
                        { "kind": "assistant", "text": "Implemented status tags; all checks pass, ready to wrap." }
                    ],
                    "checks": [
                        { "command": "cargo clippy --workspace --all-targets -- -D warnings", "passed": true },
                        { "command": "cargo test --workspace", "passed": true }
                    ]
                })
            },
        )
        .unwrap();
        assert_eq!(ready["status_tags"], json!(["ready-to-wrap"]));
        assert_eq!(ready["transcript"], json!([]));

        let clippy = read_task_with(
            "switchyard/triage",
            0,
            open.clone(),
            || panic!("snapshot hit should not read registry"),
            |_, _, _| {
                json!({
                    "entries": [
                        { "kind": "user", "text": "Fix warnings" },
                        { "kind": "assistant", "text": "Clippy still has warnings." }
                    ],
                    "checks": [
                        { "command": "cargo clippy --workspace --all-targets -- -D warnings", "passed": false }
                    ]
                })
            },
        )
        .unwrap();
        assert_eq!(clippy["status_tags"], json!(["stuck-in-clippy"]));
        assert_eq!(clippy["transcript"], json!([]));

        let auth = read_task_with(
            "switchyard/triage",
            1,
            open.clone(),
            || panic!("snapshot hit should not read registry"),
            |_, _, _| {
                json!({
                    "entries": [
                        { "kind": "user", "text": "Check portal" },
                        { "kind": "assistant", "text": "Please log in at https://omarchy.taila14c2.ts.net:6901/ to continue." }
                    ]
                })
            },
        )
        .unwrap();
        assert_eq!(auth["status_tags"], json!(["blocked-on-auth"]));
        assert_eq!(auth["transcript"].as_array().unwrap().len(), 1);

        let decision = read_task_with(
            "switchyard/triage",
            0,
            open,
            || panic!("snapshot hit should not read registry"),
            |_, _, _| {
                json!({
                    "entries": [
                        { "kind": "user", "text": "Refactor storage" },
                        { "kind": "assistant", "text": "Should we keep backward-compatible JSON keys or migrate them?" }
                    ]
                })
            },
        )
        .unwrap();
        assert_eq!(decision["status_tags"], json!(["needs-decision"]));
        assert_eq!(decision["transcript"], json!([]));
    }

    #[test]
    fn read_task_registry_fallback_resolves_parent_task() {
        let root = task_record("marvin", "lead", "w-root", None);
        let ended_parent = json!({
            "project": "switchyard",
            "name": "ended",
            "window_id": "w-ended",
            "ended_at": 1_700_000_000,
        });
        let fresh_child = task_record("switchyard", "fresh", "w-fresh", Some("w-root"));
        let fresh_orphan = task_record("switchyard", "fresh-orphan", "w-fo", Some("w-ended"));
        let snapshot_open = vec![root.clone()];
        let registry = vec![root, ended_parent, fresh_child, fresh_orphan];

        // Freshly spawned child not yet in the snapshot resolves its open parent.
        let read_fresh = read_task_with(
            "switchyard/fresh",
            READ_DEFAULT,
            snapshot_open.clone(),
            || Ok(registry.clone()),
            |_, _, _| json!({ "error": "no log yet" }),
        )
        .unwrap();
        assert_eq!(read_fresh["parent_task"], "marvin/lead");
        assert_eq!(read_fresh["transcript"], json!([]));
        assert_eq!(read_fresh["transcript_error"], "no log yet");
        assert_eq!(read_fresh["status_tags"], json!(["no-transcript"]));

        // Ended parent in the registry is not resolved.
        let read_orphan = read_task_with(
            "switchyard/fresh-orphan",
            READ_DEFAULT,
            snapshot_open,
            || Ok(registry),
            |_, _, _| json!({ "entries": [] }),
        )
        .unwrap();
        assert!(read_orphan.get("parent_task").is_none());

        // Both parent and child freshly spawned before the next snapshot tick.
        let both_fresh = vec![
            task_record("marvin", "fresh-lead", "w-fl", None),
            task_record("switchyard", "fresh-kid", "w-fk", Some("w-fl")),
        ];
        let read_both = read_task_with(
            "switchyard/fresh-kid",
            READ_DEFAULT,
            Vec::new(),
            || Ok(both_fresh),
            |_, _, _| json!({ "entries": [] }),
        )
        .unwrap();
        assert_eq!(read_both["parent_task"], "marvin/fresh-lead");
    }

    #[test]
    fn spawn_task_rejects_bad_parent_url_and_conflicting_parent_args() {
        let e = endpoint();
        let bad_url = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "spawn_task",
                "arguments": {
                    "project": "switchyard",
                    "name": "test",
                    "prompt": "hi",
                    "parent_url": "https://127.0.0.1:8080/cb",
                }
            }
        });
        let reply = route(&post(&bad_url.to_string()), &e).1.unwrap();
        assert_eq!(reply["result"]["isError"], true);
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("http://")
        );

        let conflict = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "spawn_task",
                "arguments": {
                    "project": "switchyard",
                    "name": "test",
                    "prompt": "hi",
                    "parent_block": "block:1",
                    "parent_url": "http://127.0.0.1:8080/cb",
                }
            }
        });
        let reply = route(&post(&conflict.to_string()), &e).1.unwrap();
        assert_eq!(reply["result"]["isError"], true);
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("both parent_block and parent_url")
        );
    }

    #[test]
    fn caller_tab_finds_the_block_in_the_watchers_rows() {
        let e = endpoint();
        e.shared.update(|s| {
            s.set_hosts(&["local".into(), "miller".into()]);
            let now = std::time::Instant::now();
            s.set_rows(
                "local",
                crate::state::split_rows("P\tsession:l\twindow:l\ttiled\tblock:l\t\t\t\n"),
                now,
            );
            s.set_rows(
                "miller",
                crate::state::split_rows("P\tsession:m\twindow:m\ttiled\tblock:m\t\t\t\n"),
                now,
            )
        });
        assert_eq!(
            caller_tab(&e, None, Some("block:m")),
            Some(Tab {
                host: "miller".into(),
                session: "session:m".into(),
                window: "window:m".into(),
            })
        );
        assert_eq!(
            caller_tab(&e, Some("session:l"), Some("block:l")),
            Some(Tab {
                host: local_label(),
                session: "session:l".into(),
                window: "window:l".into(),
            })
        );
    }

    #[test]
    fn spawn_fails_when_the_parent_block_is_nowhere() {
        // No watched hosts: the lookup misses without asking any Rex server.
        let e = endpoint();
        let call = |args: Value| {
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "spawn_task", "arguments": args } })
            .to_string()
        };
        let base = json!({ "project": "switchyard", "name": "test", "prompt": "hi" });
        let mut explicit = base.clone();
        explicit["parent_block"] = "block:gone".into();
        let mut header = post(&call(base));
        header.caller.block = Some("block:gone".into());
        for req in [post(&call(explicit)), header] {
            let reply = route(&req, &e).1.unwrap();
            assert_eq!(reply["result"]["isError"], true);
            assert_eq!(
                reply["result"]["content"][0]["text"],
                "no Rex server has parent block block:gone"
            );
        }
    }

    #[test]
    fn initializes_with_a_version_both_speak() {
        let e = endpoint();
        let init = |v: &str| {
            let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": v, "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } } });
            route(&post(&body.to_string()), &e).1.unwrap()["result"]["protocolVersion"].clone()
        };
        assert_eq!(init("2025-06-18"), "2025-06-18");
        assert_eq!(init("1999-01-01"), VERSIONS[0]);
    }

    #[test]
    fn notifications_get_202_and_unknown_methods_an_error() {
        let e = endpoint();
        let (status, body) = route(
            &post(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            &e,
        );
        assert_eq!((status, body), (202, None));
        let (status, body) = route(&post(r#"{"jsonrpc":"2.0","id":"a","method":"nope"}"#), &e);
        assert_eq!(status, 200);
        assert_eq!(body.unwrap()["error"]["code"], -32601);
        assert_eq!(route(&post("not json"), &e).0, 400);
    }

    #[test]
    fn refuses_browsers_other_paths_and_methods() {
        let e = endpoint();
        let mut req = post("{}");
        req.origin = Some("http://evil.example".into());
        assert_eq!(route(&req, &e).0, 403);
        let get = Request {
            method: "GET".into(),
            path: "/mcp".into(),
            ..Request::default()
        };
        assert_eq!(route(&get, &e).0, 405);
        let other = Request {
            method: "POST".into(),
            path: "/".into(),
            ..Request::default()
        };
        assert_eq!(route(&other, &e).0, 404);
    }

    #[test]
    fn lists_twelve_tools() {
        let e = endpoint();
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let reply = route(&post(&body.to_string()), &e).1.unwrap();
        let tools = reply["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "list_tasks",
                "list_projects",
                "list_work_items",
                "spawn_task",
                "read_task",
                "message_task",
                "list_commands",
                "message_parent",
                "stop_task",
                "suspend_task",
                "search_threads",
                "read_thread",
                "resume_task",
            ]
        );
        let list_tasks = tools.iter().find(|t| t["name"] == "list_tasks").unwrap();
        assert!(
            list_tasks["description"]
                .as_str()
                .unwrap()
                .contains("parent_task")
        );
        let read_task = tools.iter().find(|t| t["name"] == "read_task").unwrap();
        let read_desc = read_task["description"].as_str().unwrap();
        assert!(read_desc.contains("parent_task"));
        assert!(read_desc.contains("status_tags"));
        assert_eq!(
            read_task["inputSchema"]["properties"]["entries"]["minimum"],
            0
        );
        let list_projects = tools.iter().find(|t| t["name"] == "list_projects").unwrap();
        assert_eq!(list_projects["annotations"]["readOnlyHint"], true);
        assert_eq!(
            list_projects["inputSchema"],
            json!({ "type": "object", "properties": {} })
        );
        let spawn = tools.iter().find(|t| t["name"] == "spawn_task").unwrap();
        assert!(
            spawn["inputSchema"]["properties"]["project"]["description"]
                .as_str()
                .unwrap()
                .contains("list_projects")
        );
        assert!(spawn["inputSchema"]["properties"]["parent_url"].is_object());
        assert!(spawn["inputSchema"]["properties"]["parent_label"].is_object());
        assert_eq!(
            spawn["inputSchema"]["properties"]["checkpoint"]["type"],
            "boolean"
        );
        assert_eq!(
            spawn["inputSchema"]["required"],
            json!(["project", "prompt"])
        );
        let msg_parent = tools
            .iter()
            .find(|t| t["name"] == "message_parent")
            .unwrap();
        assert_eq!(
            msg_parent["inputSchema"]["properties"]["kind"]["enum"],
            json!(["message", "checkpoint"])
        );
        assert_eq!(
            msg_parent["inputSchema"]["properties"]["checkpoint"]["type"],
            "object"
        );
        let stop = tools.iter().find(|t| t["name"] == "stop_task").unwrap();
        assert_eq!(stop["inputSchema"]["required"], json!(["task"]));
        assert_eq!(
            stop["inputSchema"]["properties"]["handoff"]["type"],
            "string"
        );
        let search = tools
            .iter()
            .find(|t| t["name"] == "search_threads")
            .unwrap();
        assert_eq!(search["annotations"]["readOnlyHint"], true);
        assert_eq!(search["inputSchema"]["required"], json!(["query"]));
        let read_thread = tools.iter().find(|t| t["name"] == "read_thread").unwrap();
        assert_eq!(read_thread["annotations"]["readOnlyHint"], true);
        assert_eq!(
            read_thread["inputSchema"]["required"],
            json!(["store", "id"])
        );
        let resume = tools.iter().find(|t| t["name"] == "resume_task").unwrap();
        assert!(resume["inputSchema"]["properties"]["task"].is_object());
        assert!(resume["inputSchema"]["properties"]["session_id"].is_object());
        assert!(resume["inputSchema"]["properties"]["store"].is_object());
        assert!(INSTRUCTIONS.contains("list_projects"));
        assert!(INSTRUCTIONS.contains("parent_url"));
        assert!(INSTRUCTIONS.contains("search_threads"));
        assert!(INSTRUCTIONS.contains("read_thread"));
        assert!(INSTRUCTIONS.contains("resume_task"));
    }

    #[test]
    fn read_task_reports_log_tokens_and_model() {
        let mut spawned = task_record("switchyard", "pinned", "w-pinned", None);
        spawned["model"] = "claude-opus-5-5".into();
        let open = vec![task_record("switchyard", "plain", "w-plain", None), spawned];
        let log = |_: &str, _: &str, _: &str| json!({ "entries": [], "tokens": 1215, "model": "claude-sonnet-5-5" });
        let read = |name| read_task_with(name, 0, open.clone(), || unreachable!(), log).unwrap();
        let plain = read("switchyard/plain");
        assert_eq!(plain["tokens"], 1215);
        assert_eq!(plain["model"], "claude-sonnet-5-5");
        assert_eq!(plain["log_model"], "claude-sonnet-5-5");
        let pinned = read("switchyard/pinned");
        assert_eq!(pinned["model"], "claude-opus-5-5");
        assert_eq!(pinned["log_model"], "claude-sonnet-5-5");
        let bare = read_task_with(
            "switchyard/plain",
            0,
            open.clone(),
            || unreachable!(),
            |_, _, _| json!({ "entries": [] }),
        )
        .unwrap();
        assert!(bare.get("tokens").is_none() && bare.get("model").is_none());
    }

    #[test]
    fn list_commands_targets_tasks_and_projects() {
        let mut task = task_record("switchyard", "t", "w-t", None);
        task["harness"] = "pi:gpt-6".into();
        task["worktree"] = "/home/johna/dev/src/amfaro/x".into();
        assert_eq!(
            task_commands_target(&task),
            CommandsTarget {
                host: "omarchy".into(),
                profile: "work".into(),
                harness: "pi".into(),
                dir: "/home/johna/dev/src/amfaro/x".into(),
            }
        );
        let project = Project {
            name: "switchyard".into(),
            path: "~/dev/src/playground/switchyard".into(),
            profile: "personal".into(),
            clone_url: String::new(),
            hosts: Vec::new(),
            tracker: String::new(),
            worktree: true,
        };
        let pool = ["nowhere".to_string(), local_label()];
        let here =
            project_commands_target(&project, None, None, &pool, |_| "agy:x".into()).unwrap();
        assert_eq!(
            (here.host.as_str(), here.harness.as_str()),
            (local_label().as_str(), "agy")
        );
        assert_eq!(here.dir, project.path);
        let there = project_commands_target(
            &project,
            Some("pi"),
            Some("auto"),
            &pool[..1],
            |_| unreachable!(),
        )
        .unwrap();
        assert_eq!(
            (there.host.as_str(), there.harness.as_str()),
            ("nowhere", "pi")
        );
        assert!(
            project_commands_target(&project, Some("vim"), None, &pool, |_| String::new()).is_err()
        );
        assert!(project_commands_target(&project, None, None, &[], |_| "claude".into()).is_err());
        assert!(commands_target(&json!({}), || unreachable!()).is_err());
        assert!(
            commands_target(&json!({ "task": "a/b", "project": "c" }), || unreachable!()).is_err()
        );
    }

    #[test]
    fn list_commands_caches_probes_but_not_failures() {
        let cache = CommandsCache(Mutex::new(Vec::new()));
        let target = CommandsTarget {
            host: "h".into(),
            profile: "personal".into(),
            harness: "claude".into(),
            dir: "/d".into(),
        };
        assert!(
            cache
                .list(&target, |_, _, _, _| Err("down".into()))
                .is_err()
        );
        let wrap = SlashCommand {
            name: "wrap".into(),
            description: "Commit and integrate".into(),
            hint: "[no-push]".into(),
        };
        let first = cache
            .list(&target, |_, _, _, _| Ok(vec![wrap.clone()]))
            .unwrap();
        assert_eq!(
            first,
            json!({
                "harness": "claude",
                "anywhere": true,
                "commands": [{ "name": "wrap", "description": "Commit and integrate", "hint": "[no-push]" }],
            })
        );
        let again = cache.list(&target, |_, _, _, _| unreachable!()).unwrap();
        assert_eq!(again, first);
    }

    #[test]
    fn project_summary_keeps_useful_fields_and_omits_empty_ones() {
        let full = Project {
            name: "switchyard".into(),
            path: "~/dev/src/playground/switchyard".into(),
            profile: "personal".into(),
            clone_url: "git@github.com:johnallen3d/switchyard.git".into(),
            hosts: vec!["omarchy".into(), "config".into()],
            tracker: "fizzy:6284043/board-1".into(),
            worktree: true,
        };
        let minimal = Project {
            name: "rex".into(),
            path: "~/dev/src/rex".into(),
            profile: "work".into(),
            clone_url: "git@github.com:example/rex.git".into(),
            hosts: Vec::new(),
            tracker: String::new(),
            worktree: true,
        };
        let in_place = Project {
            name: "notes".into(),
            path: "~/notes".into(),
            profile: "personal".into(),
            clone_url: String::new(),
            hosts: vec!["omarchy".into()],
            tracker: String::new(),
            worktree: false,
        };
        let expected_harnesses = json!({
            "claude": &models("claude")[1..],
            "pi": &models("pi")[1..],
        });
        assert_eq!(
            projects_list(
                &[full, minimal, in_place],
                |profile| match profile {
                    "personal" => ("agy:gemini-4-neon".into(), true),
                    _ => ("claude".into(), false),
                },
                &HarnessesOff::default(),
                &["notes".into(), "gone".into(), "switchyard".into()],
            ),
            json!({
                "projects": [
                    {
                        "name": "switchyard",
                        "path": "~/dev/src/playground/switchyard",
                        "profile": "personal",
                        "default_harness": "agy:gemini-4-neon",
                        "rotating": true,
                        "available_harnesses": ["claude", "pi"],
                        "worktree": true,
                        "hosts": ["omarchy", "config"],
                        "tracker": "fizzy:6284043/board-1",
                    },
                    {
                        "name": "rex",
                        "path": "~/dev/src/rex",
                        "profile": "work",
                        "default_harness": "claude",
                        "rotating": false,
                        "available_harnesses": ["claude", "pi"],
                        "worktree": true,
                    },
                    {
                        "name": "notes",
                        "path": "~/notes",
                        "profile": "personal",
                        "default_harness": "agy:gemini-4-neon",
                        "rotating": true,
                        "available_harnesses": ["claude", "pi"],
                        "worktree": false,
                        "hosts": ["omarchy"],
                    },
                ],
                "groups": [
                    { "profile": "personal", "projects": ["switchyard", "notes"] },
                    { "profile": "work", "projects": ["rex"] },
                ],
                "recent": ["notes", "switchyard"],
                "harnesses": expected_harnesses,
            })
        );
        assert_eq!(
            projects_list(
                &[],
                |_| ("claude".into(), false),
                &HarnessesOff::default(),
                &[]
            ),
            json!({ "projects": [], "groups": [], "recent": [], "harnesses": expected_harnesses })
        );
    }

    #[test]
    fn spawn_name_is_optional_and_list_tasks_includes_in_place_tasks() {
        assert_eq!(
            spawn_name(&json!({ "project": "notes", "prompt": "hi" })),
            ""
        );
        assert_eq!(
            spawn_name(&json!({ "project": "notes", "name": "   ", "prompt": "hi" })),
            ""
        );
        assert_eq!(
            spawn_name(&json!({ "project": "notes", "name": "Daily Notes!", "prompt": "hi" })),
            "daily-notes"
        );

        let e = endpoint();
        e.shared.lock().set_tasks(
            Ok(vec![json!({
                "project": "notes",
                "name": "chat-1",
                "host": "omarchy",
                "session_id": "s1",
                "window_id": "w1",
                "repo": "/home/johna/notes",
                "worktree": "/home/johna/notes",
                "branch": "",
                "in_place": true,
                "harness": "agy",
                "status": "idle",
                "ended_at": null,
            })]),
            true,
            Instant::now(),
        );
        let body = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": { "name": "list_tasks", "arguments": {} }
        });
        let reply = route(&post(&body.to_string()), &e).1.unwrap();
        let listed = reply["result"]["structuredContent"]["tasks"]
            .as_array()
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["task"], "notes/chat-1");
        assert_eq!(listed[0]["in_place"], true);
        assert_eq!(listed[0]["status"], "idle");
    }

    #[test]
    fn finds_tasks_by_label_or_unique_name() {
        let t = |p: &str, n: &str| json!({ "project": p, "name": n, "ended_at": null });
        let open = vec![t("switchyard", "api"), t("rex", "api"), t("rex", "fix-it")];
        assert_eq!(label(&find_task("rex/api", &open).unwrap()), "rex/api");
        assert_eq!(label(&find_task("fix-it", &open).unwrap()), "rex/fix-it");
        assert!(
            find_task("api", &open)
                .unwrap_err()
                .contains("2 open tasks")
        );
        assert!(find_task("rex/nope", &open).is_err());
    }

    #[test]
    fn normalises_names_as_the_picker_does() {
        assert_eq!(normalise("MCP smoke_test!"), "mcp-smoke-test");
    }

    #[test]
    fn tool_errors_are_results_not_protocol_errors() {
        let e = endpoint();
        let body = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "message_task", "arguments": { "task": "x/y" } } });
        let reply = route(&post(&body.to_string()), &e).1.unwrap();
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(reply["result"]["content"][0]["text"], "text is required");
    }

    #[test]
    fn merge_live_status_enriches_open_registry_tasks_without_touching_ended() {
        let registry = vec![
            json!({
                "project": "switchyard",
                "name": "open-one",
                "window_id": "w1",
                "status": "idle",
                "ended_at": null,
            }),
            json!({
                "project": "switchyard",
                "name": "ended-one",
                "window_id": "w2",
                "ended_at": 1_700_000_000,
            }),
        ];
        let snap = vec![
            json!({
                "window_id": "w1",
                "status": "working",
                "status_msg": "thinking",
                "status_at": 1_700_000_100,
                "ended_at": null,
            }),
            json!({
                "window_id": "w2",
                "status": "working",
                "ended_at": null,
            }),
        ];
        let merged = merge_live_status(registry, &snap);
        assert_eq!(merged[0]["status"], "working");
        assert_eq!(merged[0]["status_msg"], "thinking");
        assert_eq!(merged[0]["status_at"], 1_700_000_100);
        assert!(merged[1]["status"].is_null());
    }

    fn sample_hit(store: Store, session_id: &str, title: &str, snippet: &str) -> atuin::SearchHit {
        let mcp_byte = title.find("MCP").unwrap();
        let sn_byte = snippet.find("mcp").unwrap();
        atuin::SearchHit {
            store,
            harness: "claude".into(),
            session_id: session_id.into(),
            atuin_id: format!("atuin-{session_id}"),
            cwd: "/repo".into(),
            git_branch: "feature/x".into(),
            model: "claude-opus-5-5".into(),
            started_at: 1_700_000_000,
            updated_at: 1_700_000_100,
            message_count: 12,
            title: title.into(),
            title_matches: vec![(mcp_byte, mcp_byte + 3)],
            snippet: snippet.into(),
            snippet_matches: vec![(sn_byte, sn_byte + 3)],
            first_prompt: "prompt".into(),
            last_reply: "reply".into(),
            message_index: Some(7),
            score: 4.5,
        }
    }

    fn sample_search_registry() -> Vec<Value> {
        vec![
            json!({
                "project": "switchyard", "name": "old-run", "host": "omarchy",
                "profile": "personal", "branch": "feature/old", "agent_session": "s-open",
                "ended_at": 1_700_000_010, "ended_reason": "archived",
            }),
            json!({
                "project": "switchyard", "name": "live-run", "host": "omarchy",
                "profile": "personal", "branch": "feature/live", "status": "working",
                "status_at": 1_700_000_020, "agent_session": "s-open", "ended_at": null,
            }),
            json!({
                "project": "amfaro", "name": "work-fix", "host": "mac",
                "profile": "work", "branch": "feature/work-fix", "agent_session": "s-shared",
                "ended_at": 1_700_000_050, "ended_reason": "archived",
            }),
            json!({
                "project": "switchyard", "name": "orphan-one", "host": "omarchy",
                "profile": "", "branch": "feature/orphan", "agent_session": "s-orphan",
                "ended_at": 1_700_000_060, "ended_reason": "orphaned",
            }),
        ]
    }

    #[test]
    fn search_threads_maps_tasks_enforces_profile_isolation_and_utf16_matches() {
        let mk = |store, sid| sample_hit(store, sid, "🚀 MCP search", "…crates/mcp.rs");
        let out = search_threads_with(
            &json!({ "query": "mcp", "store": "all", "harness": "claude", "limit": 20 }),
            sample_search_registry,
            |stores, query, harness, limit| {
                assert_eq!(stores, &[Store::Personal, Store::Work]);
                assert_eq!((query, harness, limit), ("mcp", Some("claude"), 20));
                atuin::SearchResult {
                    hits: vec![
                        mk(Store::Personal, "s-open"),
                        mk(Store::Personal, "s-shared"),
                        mk(Store::Work, "s-shared"),
                        mk(Store::Personal, "s-orphan"),
                    ],
                    errors: vec![atuin::StoreError {
                        store: Store::Work,
                        message: "atuin-work isn't installed".into(),
                        missing: true,
                    }],
                }
            },
        )
        .unwrap();

        assert_eq!(out["query"], "mcp");
        assert_eq!(out["stores"], json!(["personal", "work"]));
        let hits = out["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 4);
        assert_eq!(hits[0]["title_matches"], json!([[3, 6]]));
        assert_eq!(hits[0]["snippet_matches"], json!([[8, 11]]));
        assert_eq!(
            hits[0]["task"],
            json!({
                "task": "switchyard/live-run", "project": "switchyard", "name": "live-run",
                "host": "omarchy", "state": "open", "status": "working",
                "branch": "feature/live", "ended_at": null, "resumable": false,
            })
        );
        // Profile isolation: personal hit must not map to work task.
        assert!(hits[1].get("task").is_none());
        assert_eq!(
            hits[2]["task"],
            json!({
                "task": "amfaro/work-fix", "project": "amfaro", "name": "work-fix",
                "host": "mac", "state": "archived", "status": null,
                "branch": "feature/work-fix", "ended_at": 1_700_000_050, "resumable": true,
            })
        );
        assert_eq!(hits[3]["task"]["state"], "archived");
        assert_eq!(hits[3]["task"]["resumable"], false);
        assert_eq!(
            out["errors"],
            json!([{ "store": "work", "message": "atuin-work isn't installed", "missing": true }])
        );
    }

    #[test]
    fn search_threads_validates_query_store_harness_and_limit() {
        let noop = |_: &[Store], _: &str, _: Option<&str>, _: usize| atuin::SearchResult::default();
        assert!(
            search_threads_with(&json!({}), Vec::new, noop)
                .unwrap_err()
                .contains("query is required")
        );
        assert!(
            search_threads_with(&json!({ "query": "hi", "store": "notes" }), Vec::new, noop)
                .unwrap_err()
                .contains("invalid store")
        );
        assert!(
            search_threads_with(
                &json!({ "query": "hi", "harness": "codex" }),
                Vec::new,
                noop
            )
            .unwrap_err()
            .contains("invalid harness")
        );
        let agy_out = search_threads_with(
            &json!({ "query": "hi", "harness": "agy" }),
            Vec::new,
            |_, _, harness, _| {
                assert_eq!(harness, Some("agy"));
                atuin::SearchResult::default()
            },
        )
        .unwrap();
        assert_eq!(agy_out["hits"], json!([]));
        assert!(
            search_threads_with(&json!({ "query": "hi", "limit": -1 }), Vec::new, noop)
                .unwrap_err()
                .contains("limit")
        );
        // Clamp limit to 1..=100 and single store routing
        let out = search_threads_with(
            &json!({ "query": "hi", "store": "work", "limit": 999 }),
            Vec::new,
            |stores, _, _, limit| {
                assert_eq!(stores, &[Store::Work]);
                assert_eq!(limit, 100);
                atuin::SearchResult::default()
            },
        )
        .unwrap();
        assert_eq!(out["stores"], json!(["work"]));
    }

    #[test]
    fn read_thread_windows_entries_around_index_and_attaches_task() {
        let detail = atuin::ThreadDetail {
            store: Store::Personal,
            harness: "claude".into(),
            session_id: "sess-abc".into(),
            atuin_id: "atuin-xyz".into(),
            title: "Build MCP".into(),
            cwd: "/repo".into(),
            git_branch: "feature/mcp".into(),
            model: "claude-opus-5-5".into(),
            started_at: 1_700_000_000,
            updated_at: 1_700_000_500,
            message_count: 10,
            entries: [0, 2, 4, 6, 8]
                .into_iter()
                .map(|i| atuin::ThreadEntry {
                    kind: if i % 4 == 0 { "user" } else { "assistant" },
                    text: format!("entry-{i}"),
                    message_index: i,
                    timestamp: Some(format!("2026-11-26T00:00:0{i}Z")),
                })
                .collect(),
        };
        let registry = vec![json!({
            "project": "switchyard",
            "name": "mcp",
            "host": "omarchy",
            "profile": "personal",
            "branch": "feature/mcp",
            "agent_session": "sess-abc",
            "ended_at": 1_700_000_600,
            "ended_reason": "archived",
        })];

        let out = read_thread_with(
            &json!({ "store": "personal", "id": "atuin-xyz", "entries": 3, "around": 4 }),
            || registry.clone(),
            |store, id| {
                assert_eq!(store, Store::Personal);
                assert_eq!(id, "atuin-xyz");
                Ok(detail.clone())
            },
        )
        .unwrap();
        assert_eq!(out["store"], "personal");
        assert_eq!(out["total_entries"], 5);
        assert_eq!(out["truncated"], true);
        assert_eq!(out["task"]["task"], "switchyard/mcp");
        assert_eq!(out["task"]["state"], "archived");
        assert_eq!(out["task"]["resumable"], true);
        let transcript = out["transcript"].as_array().unwrap();
        let indices: Vec<u64> = transcript
            .iter()
            .map(|e| e["message_index"].as_u64().unwrap())
            .collect();
        assert_eq!(indices, vec![2, 4, 6]);

        // Work store must not attach personal task
        let mut work_detail = detail;
        work_detail.store = Store::Work;
        let out_work = read_thread_with(
            &json!({ "store": "work", "id": "atuin-xyz" }),
            || registry,
            |store, _| {
                assert_eq!(store, Store::Work);
                Ok(work_detail)
            },
        )
        .unwrap();
        assert!(out_work.get("task").is_none());
        assert_eq!(out_work["truncated"], false);
        assert_eq!(out_work["transcript"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn read_thread_requires_explicit_store_and_validates_args() {
        let never = |_: Store, _: &str| -> Result<atuin::ThreadDetail, String> {
            panic!("should fail validation before calling atuin")
        };
        assert!(
            read_thread_with(&json!({ "id": "abc" }), Vec::new, never)
                .unwrap_err()
                .contains("store is required")
        );
        assert!(
            read_thread_with(&json!({ "store": "all", "id": "abc" }), Vec::new, never)
                .unwrap_err()
                .contains("invalid store")
        );
        assert!(
            read_thread_with(&json!({ "store": "personal" }), Vec::new, never)
                .unwrap_err()
                .contains("id is required")
        );
        assert!(
            read_thread_with(
                &json!({ "store": "personal", "id": "--flag" }),
                Vec::new,
                never
            )
            .unwrap_err()
            .contains("valid thread ID")
        );
        assert!(
            read_thread_with(
                &json!({ "store": "personal", "id": "abc", "around": -1 }),
                Vec::new,
                never
            )
            .unwrap_err()
            .contains("around")
        );
    }

    fn sample_resume_registry() -> Vec<Value> {
        vec![
            json!({
                "project": "switchyard", "name": "open-task", "host": "omarchy",
                "session_id": "rex-s1", "window_id": "w-open", "profile": "personal",
                "agent_session": "agent-open", "ended_at": null,
            }),
            json!({
                "project": "switchyard", "name": "done-task", "host": "omarchy",
                "session_id": "rex-s2", "window_id": "w-old", "profile": "personal",
                "agent_session": "agent-done", "ended_at": 1_700_000_010, "ended_reason": "archived",
            }),
            json!({
                "project": "switchyard", "name": "done-task", "host": "miller",
                "session_id": "rex-s3", "window_id": "w-new", "profile": "personal",
                "agent_session": "agent-done", "ended_at": 1_700_000_090, "ended_reason": "archived",
            }),
            json!({
                "project": "amfaro", "name": "work-task", "host": "mac",
                "session_id": "rex-sw", "window_id": "w-work", "profile": "work",
                "agent_session": "agent-work", "ended_at": 1_700_000_050, "ended_reason": "archived",
            }),
            json!({
                "project": "switchyard", "name": "orphan", "host": "omarchy",
                "session_id": "", "window_id": "w-orphan", "profile": "personal",
                "agent_session": "agent-orphan", "ended_at": 1_700_000_070, "ended_reason": "orphaned",
            }),
            json!({
                "project": "other", "name": "dup", "host": "omarchy",
                "session_id": "s-d1", "window_id": "w-d1", "profile": "personal",
                "ended_at": 1_700_000_010, "ended_reason": "archived",
            }),
            json!({
                "project": "switchyard", "name": "dup", "host": "omarchy",
                "session_id": "s-d2", "window_id": "w-d2", "profile": "personal",
                "ended_at": 1_700_000_020, "ended_reason": "archived",
            }),
        ]
    }

    #[test]
    fn resume_task_by_label_and_by_session_store_triggers_refresh() {
        let mut refreshed = false;
        let out = resume_task_with(
            &json!({ "task": "switchyard/done-task" }),
            || Ok(sample_resume_registry()),
            |host, session, window| {
                assert_eq!((host, session, window), ("miller", "rex-s3", "w-new"));
                Ok("miller\trex-s3\tw-resumed".into())
            },
            || refreshed = true,
        )
        .unwrap();
        assert!(refreshed);
        assert_eq!(
            out,
            json!({
                "task": "switchyard/done-task",
                "host": "miller",
                "message": "miller\trex-s3\tw-resumed",
            })
        );

        let mut refreshed = false;
        let out = resume_task_with(
            &json!({ "session_id": "agent-work", "store": "work" }),
            || Ok(sample_resume_registry()),
            |host, session, window| {
                assert_eq!((host, session, window), ("mac", "rex-sw", "w-work"));
                Ok("mac\trex-sw\tw-work-2".into())
            },
            || refreshed = true,
        )
        .unwrap();
        assert!(refreshed);
        assert_eq!(out["task"], "amfaro/work-task");
        assert_eq!(out["host"], "mac");
    }

    #[test]
    fn resume_task_rejects_invalid_open_orphaned_and_ambiguous_inputs() {
        let never_resume = |_: &str, _: &str, _: &str| -> Result<String, String> {
            panic!("resume should not be called on error")
        };
        for (args, expected) in [
            (
                json!({ "session_id": "agent-work", "store": "personal" }),
                "no archived task",
            ),
            (json!({}), "task or (session_id and store) is required"),
            (
                json!({ "session_id": "agent-done" }),
                "store is required when resuming by session_id",
            ),
            (
                json!({ "store": "personal" }),
                "session_id is required when store is given",
            ),
            (
                json!({ "task": "switchyard/done-task", "session_id": "agent-done", "store": "personal" }),
                "cannot set both task and session_id",
            ),
            (
                json!({ "session_id": "agent-done", "store": "all" }),
                "invalid store",
            ),
            (json!({ "task": "switchyard/open-task" }), "already open"),
            (
                json!({ "session_id": "agent-open", "store": "personal" }),
                "already open",
            ),
            (json!({ "task": "switchyard/missing" }), "no archived task"),
            (json!({ "task": "switchyard/orphan" }), "orphan worktree"),
            (
                json!({ "session_id": "agent-orphan", "store": "personal" }),
                "orphan worktree",
            ),
            (json!({ "task": "dup" }), "give PROJECT/NAME"),
        ] {
            let err = resume_task_with(
                &args,
                || Ok(sample_resume_registry()),
                never_resume,
                || panic!("refresh should not be called on lookup failure"),
            )
            .unwrap_err();
            assert!(
                err.contains(expected),
                "for args {args}: expected error containing {expected:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn stop_task_records_and_guards_handoff() {
        let task = json!({
            "project": "marvin", "name": "tab-stops", "host": "omarchy",
            "session_id": "s1", "window_id": "w1", "created_at": 100,
        });

        let (mut saved_h, mut refreshed) = (None, false);
        let out = stop_task_with(
            &task,
            Some("Merged #1582."),
            |h, s, w| {
                assert_eq!((h, s, w), ("omarchy", "s1", "w1"));
                Ok("archived marvin/tab-stops".into())
            },
            |_, text| saved_h = Some(text.to_string()),
            || refreshed = true,
        )
        .unwrap();
        assert!(refreshed);
        assert_eq!(saved_h.as_deref(), Some("Merged #1582."));
        assert_eq!(out["handoff"], "Merged #1582.");

        // Refusal does not save handoff.
        let mut called_h = false;
        assert_eq!(
            stop_task_with(
                &task,
                Some("nope"),
                |_, _, _| Err("uncommitted changes".into()),
                |_, _| called_h = true,
                || {},
            )
            .unwrap_err(),
            "uncommitted changes"
        );
        assert!(!called_h);
        assert_eq!(
            stop_task_with(&task, None, |_, _, _| Ok("ok".into()), |_, _| {}, || {}).unwrap(),
            json!({ "message": "ok" })
        );
        assert!(!parse_allow_open_cards(&json!({})).unwrap());
        assert!(!parse_allow_open_cards(&json!({ "allow_open_cards": false })).unwrap());
        assert!(parse_allow_open_cards(&json!({ "allow_open_cards": true })).unwrap());
        assert!(parse_allow_open_cards(&json!({ "allow_open_cards": "yes" })).is_err());
        assert_eq!(stop_task_action(false), "archive");
        assert_eq!(stop_task_action(true), "archive-open-cards");
        let schema = stop_task_tool(&json!({ "type": "string" }));
        assert_eq!(
            schema["inputSchema"]["properties"]["allow_open_cards"]["type"],
            "boolean"
        );
        assert!(schema["inputSchema"]["properties"].get("brief").is_none());
    }

    #[test]
    fn resolve_spawn_checkpoint_defaults_and_validates() {
        let empty = json!({});
        // Default on for worktree projects with a notifiable parent.
        assert!(resolve_spawn_checkpoint(&empty, true, true, true).unwrap());
        // Default off for in-place, quiet, or parentless spawns.
        assert!(!resolve_spawn_checkpoint(&empty, true, true, false).unwrap());
        assert!(!resolve_spawn_checkpoint(&empty, true, false, true).unwrap());
        assert!(!resolve_spawn_checkpoint(&empty, false, true, true).unwrap());
        // Explicit overrides work when valid.
        assert!(
            !resolve_spawn_checkpoint(&json!({ "checkpoint": false }), true, true, true).unwrap()
        );
        assert!(
            resolve_spawn_checkpoint(&json!({ "checkpoint": true }), true, false, false).unwrap()
        );
        // Explicit checkpoint: true without a parent or non-bool fails.
        assert!(
            resolve_spawn_checkpoint(&json!({ "checkpoint": true }), false, true, true)
                .unwrap_err()
                .contains("parent_block or parent_url")
        );
        assert!(
            resolve_spawn_checkpoint(&json!({ "checkpoint": "yes" }), true, true, true)
                .unwrap_err()
                .contains("boolean")
        );
    }

    #[test]
    fn message_parent_supports_plain_and_structured_checkpoints() {
        let task = json!({
            "project": "switchyard",
            "name": "checkpoint-hook",
            "host": "omarchy",
            "session_id": "s1",
            "window_id": "w1",
            "parent_url": "http://127.0.0.1:8080/cb",
        });

        // Plain message stays unchanged and never calls record_checkpoint.
        let plain = parse_parent_message(&json!({ "text": "quick update" }), 100).unwrap();
        let mut recorded = false;
        let out = message_parent_with(
            &task,
            plain,
            |_, text| {
                assert_eq!(text, "quick update");
                Ok("delivered to parent callback".into())
            },
            |_, _| unreachable!(),
            |_, _| recorded = true,
        )
        .unwrap();
        assert_eq!(out, json!({ "message": "delivered to parent callback" }));
        assert!(!recorded);

        // Structured checkpoint delivers, records, and echoes checkpoint payload.
        let cp_msg = parse_parent_message(
            &json!({
                "kind": "checkpoint",
                "checkpoint": {
                    "bullets": ["Added checkpoint schema", "Wired --checkpoint flag"],
                    "mermaid": "flowchart LR\n  A --> B",
                    "next_checks": ["cargo clippy", "nix flake check"],
                }
            }),
            555,
        )
        .unwrap();
        let mut saved: Option<Checkpoint> = None;
        let out = message_parent_with(
            &task,
            cp_msg,
            |_, _| unreachable!(),
            |_, cp| {
                assert_eq!(cp.sent_at, 555);
                assert_eq!(cp.bullets.len(), 2);
                Ok("delivered checkpoint to parent callback".into())
            },
            |_, cp| saved = Some(cp.clone()),
        )
        .unwrap();
        assert_eq!(out["kind"], "checkpoint");
        assert_eq!(out["checkpoint"]["sent_at"], 555);
        assert_eq!(
            saved.as_ref().unwrap().bullets[0],
            "Added checkpoint schema"
        );

        // Implied kind when checkpoint object is passed without explicit kind.
        assert!(matches!(
            parse_parent_message(&json!({ "checkpoint": { "bullets": ["Built UI"] } }), 600)
                .unwrap(),
            ParentMessage::Checkpoint(_)
        ));
        // Freeform kind: "checkpoint" with text only.
        assert!(matches!(
            parse_parent_message(&json!({ "kind": "checkpoint", "text": "- Built UI" }), 601)
                .unwrap(),
            ParentMessage::Checkpoint(_)
        ));

        // Delivery failure does not record checkpoint.
        let mut failed_recorded = false;
        let cp_fail =
            parse_parent_message(&json!({ "checkpoint": { "bullets": ["Built UI"] } }), 700)
                .unwrap();
        assert_eq!(
            message_parent_with(
                &task,
                cp_fail,
                |_, _| unreachable!(),
                |_, _| Err("callback down".into()),
                |_, _| failed_recorded = true,
            )
            .unwrap_err(),
            "callback down"
        );
        assert!(!failed_recorded);

        // Validation errors.
        assert!(parse_parent_message(&json!({ "kind": "bogus", "text": "x" }), 1).is_err());
        assert!(parse_parent_message(&json!({ "checkpoint": "nope" }), 1).is_err());
        assert!(parse_parent_message(&json!({ "kind": "checkpoint" }), 1).is_err());
        assert!(parse_parent_message(&json!({}), 1).is_err());

        // Task summary exposes recorded checkpoint.
        let mut with_cp = task;
        with_cp["checkpoint"] = json!({ "bullets": ["Built UI"], "sent_at": 555 });
        assert_eq!(summary(&with_cp, &[])["checkpoint"]["sent_at"], 555);
    }

    #[test]
    fn suspend_task_and_watchdog_summary() {
        let task = json!({
            "host": "omarchy",
            "session_id": "s-1",
            "window_id": "w-1",
            "project": "switchyard",
            "name": "park-me",
            "ended_at": null,
            "watchdog": {
                "retries": 2,
                "max_retries": 3,
                "last_at": 1_700_000_000,
                "reason": "transient rate-limit/network error",
                "exhausted": false,
            }
        });
        assert_eq!(summary(&task, &[])["watchdog"]["retries"], 2);

        let mut refreshed = false;
        let out = suspend_task_with(
            &task,
            Some("waiting on review"),
            |host, session, window, note| {
                assert_eq!(
                    (host, session, window, note),
                    ("omarchy", "s-1", "w-1", Some("waiting on review"))
                );
                Ok("suspended switchyard/park-me (worktree preserved)".into())
            },
            || refreshed = true,
        )
        .unwrap();
        assert!(refreshed);
        assert_eq!(out["task"], "switchyard/park-me");
        assert_eq!(out["note"], "waiting on review");
    }

    #[test]
    fn list_and_read_suspended_tasks() {
        // Suspended task appears in list_tasks only when include_suspended is true,
        // and read_task returns status "suspended" and ["suspended"] tags without fetching logs.
        let suspended = json!({
            "host": "omarchy",
            "session_id": "s-1",
            "window_id": "w-1",
            "project": "switchyard",
            "name": "park-me",
            "ended_at": 1_700_000_500,
            "ended_reason": "suspended",
            "suspended_note": "waiting on review",
        });
        assert_eq!(thread_task_summary(&suspended)["state"], "suspended");
        assert_eq!(thread_task_summary(&suspended)["resumable"], true);

        let e = endpoint();
        e.shared
            .lock()
            .set_tasks(Ok(vec![suspended.clone()]), true, Instant::now());
        let list_default = route(
            &post(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": "list_tasks", "arguments": {} }
                })
                .to_string(),
            ),
            &e,
        )
        .1
        .unwrap();
        let default_payload: Value = serde_json::from_str(
            list_default["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(default_payload["tasks"], json!([]));

        let list_with_susp = route(
            &post(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": { "name": "list_tasks", "arguments": { "include_suspended": true } }
                })
                .to_string(),
            ),
            &e,
        )
        .1
        .unwrap();
        let susp_payload: Value = serde_json::from_str(
            list_with_susp["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(susp_payload["tasks"][0]["task"], "switchyard/park-me");
        assert_eq!(susp_payload["tasks"][0]["status"], "suspended");
        assert_eq!(
            susp_payload["tasks"][0]["suspended_note"],
            "waiting on review"
        );

        let read = read_task_with(
            "switchyard/park-me",
            20,
            vec![],
            || Ok(vec![suspended]),
            |_, _, _| panic!("should not fetch live pane log for suspended task"),
        )
        .unwrap();
        assert_eq!(read["status"], "suspended");
        assert_eq!(read["status_tags"], json!(["suspended"]));
        assert_eq!(read["suspended_note"], "waiting on review");
        assert_eq!(read["transcript"], json!([]));
    }

    #[test]
    fn message_task_counts_corrections_and_ignores_wrap_or_failed_sends() {
        let task = json!({
            "host": "omarchy",
            "session_id": "s-1",
            "window_id": "w-1",
            "project": "switchyard",
            "name": "child",
        });
        let mut nudges = 0;

        // Normal correction counts as a nudge.
        let res = message_task_with(
            &task,
            "Fix the clippy warning in usage.rs",
            |_, _, _, _| Ok("sent".into()),
            |_| nudges += 1,
        )
        .unwrap();
        assert_eq!(res["message"], "sent");
        assert_eq!(nudges, 1);

        // Pure /wrap commands do not count as correction nudges.
        for wrap_cmd in [
            "/wrap",
            "  /wrap no-push ",
            "/WRAP --no-push",
            "/wrap and archive",
        ] {
            assert!(is_wrap_command(wrap_cmd), "{wrap_cmd}");
            message_task_with(
                &task,
                wrap_cmd,
                |_, _, _, _| Ok("sent".into()),
                |_| nudges += 1,
            )
            .unwrap();
        }
        assert_eq!(nudges, 1);

        // Corrections that mention /wrap still count as nudges.
        assert!(!is_wrap_command("/wrap after fixing the typo"));
        assert!(!is_wrap_command("Fix the typo then /wrap"));
        message_task_with(
            &task,
            "Fix the typo then /wrap",
            |_, _, _, _| Ok("sent".into()),
            |_| nudges += 1,
        )
        .unwrap();
        assert_eq!(nudges, 2);

        // Failed message delivery does not count as a nudge.
        let err = message_task_with(
            &task,
            "Please retry",
            |_, _, _, _| Err("blocked on prompt".into()),
            |_| nudges += 1,
        );
        assert!(err.is_err());
        assert_eq!(nudges, 2);
    }

    #[test]
    fn read_task_attaches_calibrated_clef_triage_even_with_zero_entries() {
        use std::collections::BTreeMap;
        use switchyard_core::workers_ai::{CLEF_FLASH_MODEL, TriageLabel};

        let mut child = task_record("switchyard", "clef-triage", "w-clef", None);
        child["status"] = "idle".into();
        let out = read_task_with_triage(
            "switchyard/clef-triage",
            0,
            vec![child],
            || Ok(vec![]),
            |_, _, _| {
                json!({
                    "entries": [
                        { "kind": "user", "text": "Fix clippy" },
                        { "kind": "assistant", "text": "Retrying the same lint error again." }
                    ]
                })
            },
            |t, l| {
                status_tags::classify_with_clef_fn(t, l, |_, _| {
                    Some(TriageResult {
                        label: TriageLabel::StuckInLoop,
                        top_prob: 0.87,
                        confidence: 0.66,
                        probabilities: BTreeMap::from([
                            ("stuck_in_loop".into(), 0.87),
                            ("ready_to_wrap".into(), 0.05),
                        ]),
                        threshold: 0.75,
                        confident: true,
                        model: CLEF_FLASH_MODEL.into(),
                        generated_at: 1234,
                    })
                })
            },
        )
        .unwrap();

        assert_eq!(out["transcript"], json!([]));
        assert_eq!(out["status_tags"], json!(["stuck-in-loop"]));
        assert_eq!(out["triage"]["label"], "stuck_in_loop");
        assert_eq!(out["triage"]["top_prob"], 0.87);
        assert_eq!(out["triage"]["confident"], true);
    }
}
