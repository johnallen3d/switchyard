//! Remote control-plane HTTP API (`/api/snapshot`, `/api/subscribe`,
//! `/api/rpc`), served on the same loopback + tailnet HTTP listener as `/mcp`.
//!
//! Client hosts with `[control_plane] url` configured (such as the Mac when
//! `switchyard-server` runs on Omarchy) use these endpoints in place of the
//! local Unix socket and direct `spawn-tasks.json` access.

use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use switchyard_core::links::Unlinked;
use switchyard_core::server::Fields;
use switchyard_core::usage::Collector;
use switchyard_core::{
    actions, changes, config, deflate, deltas, folders, launch, naming, tasks, transcript,
};

use crate::hostinfo::FOLDERS_STALE;
use crate::mcp::{Endpoint, Request};
use crate::state::Shared;

/// Periodic blank-line keepalive on `/api/subscribe` so gone tailnet clients
/// (e.g. a sleeping laptop) are noticed promptly.
const KEEPALIVE: Duration = Duration::from_secs(30);

/// Whether the request's query has `option`.
fn has_option(req: &Request, option: &str) -> bool {
    req.query.split('&').any(|q| q == option)
}

/// What of the tasks a request asks for.
fn fields(req: &Request) -> Fields {
    if has_option(req, "open=1") {
        Fields::Open
    } else if has_option(req, "lean=1") {
        Fields::Lean
    } else {
        Fields::All
    }
}

/// `GET /api/snapshot`: the current snapshot JSON. With `?lean=1`, without
/// the task fields the pickers don't read, and with `?open=1`, without the
/// ended tasks either (see core's `deltas`).
pub fn route_snapshot(req: &Request, endpoint: &Endpoint) -> (u16, Option<Value>) {
    if req.method != "GET" {
        return (405, None);
    }
    let mut snap = endpoint.shared.lock().snapshot(Instant::now());
    let fields = fields(req);
    if fields == Fields::Open {
        snap = deltas::open_only(&snap);
    }
    if fields != Fields::All {
        deltas::make_lean(&mut snap);
    }
    (200, Some(snap))
}

/// `GET /api/subscribe`: stream the initial snapshot and each subsequent
/// change as newline-delimited JSON, with periodic blank keepalive lines.
/// With `?deltas=1`, each change is a delta (see core's `deltas`), and with
/// `lean=1` or `open=1` too, it all comes as `route_snapshot` has it.
/// Compressed when the client takes that, flushed at each message.
pub fn subscribe(mut out: impl Write, shared: &Arc<Shared>, req: &Request) -> io::Result<()> {
    let deltas = has_option(req, "deltas=1");
    let (tx, rx) = mpsc::channel();
    let first = shared
        .lock()
        .subscribe(tx, deltas, fields(req), Instant::now());
    out.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-cache\r\nConnection: close\r\n",
    )?;
    if req.deflate {
        out.write_all(b"Content-Encoding: deflate\r\n\r\n")?;
        stream(deflate::writer(out), &first, &rx)
    } else {
        out.write_all(b"\r\n")?;
        stream(out, &first, &rx)
    }
}

fn stream(mut out: impl Write, first: &Value, rx: &Receiver<String>) -> io::Result<()> {
    writeln!(out, "{first}")?;
    out.flush()?;
    loop {
        match rx.recv_timeout(KEEPALIVE) {
            Ok(update) => {
                writeln!(out, "{update}")?;
                out.flush()?;
            }
            Err(RecvTimeoutError::Timeout) => {
                out.write_all(b"\n")?;
                out.flush()?;
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// `POST /api/rpc`: one JSON request `{ "cmd": "...", ... }` returning one
/// JSON reply (or `{ "error": "..." }`).
pub fn route_rpc(req: &Request, endpoint: &Endpoint) -> (u16, Option<Value>) {
    if req.method != "POST" {
        return (405, None);
    }
    let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
        return (400, Some(json!({ "error": "invalid JSON body" })));
    };
    let cmd = body["cmd"].as_str().unwrap_or("");
    let reply = match dispatch(cmd, &body, endpoint) {
        Ok(v) => v,
        Err(e) => json!({ "error": e }),
    };
    (200, Some(reply))
}

fn str_field<'a>(body: &'a Value, key: &str) -> Result<&'a str, String> {
    body[key]
        .as_str()
        .ok_or_else(|| format!("missing string field {key}"))
}

fn opt_str<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body[key].as_str().filter(|s| !s.is_empty())
}

fn tab_fields(body: &Value) -> Result<(&str, &str, &str), String> {
    Ok((
        str_field(body, "host")?,
        str_field(body, "session")?,
        str_field(body, "window")?,
    ))
}

fn dispatch(cmd: &str, body: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    match cmd {
        "snapshot" => Ok(endpoint.shared.lock().snapshot(Instant::now())),
        "folders" => Ok(rpc_folders(body, endpoint)),
        "probes" => {
            let project = body["project"].as_str().unwrap_or("");
            Ok(endpoint.shared.lock().probes_reply(project, Instant::now()))
        }
        "default_harnesses" => Ok(default_harnesses()),
        "usage" => Ok(usage(body)),
        "refresh" => {
            let _ = endpoint.asks.refresh.send("refresh");
            Ok(json!({ "ok": true }))
        }
        "alert" => {
            let text = str_field(body, "text")?;
            endpoint
                .shared
                .update(|s| s.set_alert(text, Instant::now()));
            Ok(json!({ "ok": true }))
        }
        "tasks" => {
            let list = if body["live"].as_bool().unwrap_or(false) {
                tasks::live_tasks()?
            } else {
                tasks::reconcile_tasks()?
            };
            Ok(tasks_reply(&endpoint.shared, list))
        }
        "transcript" => {
            let (host, session, window) = tab_fields(body)?;
            Ok(json!({ "result": transcript::fetch_on(host, session, window) }))
        }
        "changes" => {
            let (host, session, window) = tab_fields(body)?;
            Ok(json!({ "result": changes::fetch_on(host, session, window) }))
        }
        "task_dir" => {
            let (host, session, window) = tab_fields(body)?;
            Ok(json!({ "dir": changes::task_dir(host, session, window)? }))
        }
        "open" => {
            let (host, dir) = (str_field(body, "host")?, str_field(body, "dir")?);
            let (host, session) = folders::open_on(host, dir)?;
            Ok(json!({ "host": host, "session": session }))
        }
        "launch" => rpc_launch(body, endpoint),
        "act" | "archive_family" | "snooze" | "suspend" | "interrupt" | "switch" | "move" => {
            rpc_action(cmd, body, endpoint)
        }
        "message" => rpc_message(body),
        "answer" => rpc_answer(body, endpoint),
        "unlink" => rpc_unlink(body, endpoint),
        _ => Err(format!("unknown rpc command: {cmd}")),
    }
}

/// The other hosts' usage for a picker on `host` (see core's `usage`). The
/// collector is kept for every picker, and waits on hosts, so it has its own
/// lock.
pub fn usage(body: &Value) -> Value {
    static COLLECTOR: LazyLock<Mutex<Collector>> = LazyLock::new(Mutex::default);
    let sessions = body["sessions"].as_array().into_iter().flatten();
    let sessions = sessions.filter_map(Value::as_str).collect();
    let others = COLLECTOR
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .others(body["host"].as_str().unwrap_or(""), &sessions);
    serde_json::to_value(others).unwrap_or_else(|e| json!({ "error": e.to_string() }))
}

/// The reply to `tasks`: `list` as just read, with what is last known of the
/// tasks whose host didn't answer.
fn tasks_reply(shared: &Shared, mut list: Vec<Value>) -> Value {
    shared.lock().keep_last_known(&mut list);
    json!({ "tasks": list })
}

fn rpc_folders(body: &Value, endpoint: &Endpoint) -> Value {
    let host = body["host"].as_str().unwrap_or("");
    let (reply, stale) = {
        let mut guard = endpoint.shared.lock();
        let (reply, stale) = guard.folders_reply(host, Instant::now(), FOLDERS_STALE);
        if stale && let Some(l) = guard.info.folders.get_mut(host) {
            l.wanted = true;
        }
        (reply, stale)
    };
    if stale {
        let _ = endpoint.asks.folders.send(());
    }
    reply
}

fn rpc_action(cmd: &str, body: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    let (result, should_refresh) = match cmd {
        "act" => {
            let action = str_field(body, "action")?;
            let (host, session, window) = tab_fields(body)?;
            let started = Instant::now();
            let res = actions::act(action, host, session, window);
            log_rpc_action("act", action, host, window, started, &res);
            (res?, action != "link")
        }
        "archive_family" => {
            let action = str_field(body, "action")?;
            let (host, session, window) = tab_fields(body)?;
            let started = Instant::now();
            let res = actions::archive_family(action, host, session, window);
            log_rpc_action("archive_family", action, host, window, started, &res);
            (res?, true)
        }
        "snooze" => {
            let window = str_field(body, "window")?;
            let until = body["until"]
                .as_u64()
                .ok_or("missing integer field until")?;
            (actions::snooze(window, until)?, true)
        }
        "suspend" => {
            let (host, session, window) = tab_fields(body)?;
            let note = opt_str(body, "note");
            let started = Instant::now();
            let res = actions::suspend(host, session, window, note);
            log_rpc_action("suspend", "suspend", host, window, started, &res);
            (res?, true)
        }
        "interrupt" => {
            let (host, session, window) = tab_fields(body)?;
            (actions::interrupt(host, session, window)?, false)
        }
        "switch" => {
            let (host, session, window) = tab_fields(body)?;
            let harness = str_field(body, "harness")?;
            (
                actions::switch_harness(host, session, window, harness)?,
                true,
            )
        }
        "move" => {
            let (host, session, window) = tab_fields(body)?;
            let target = str_field(body, "target")?;
            (actions::move_host(host, session, window, target)?, true)
        }
        _ => return Err(format!("unknown rpc command: {cmd}")),
    };
    if should_refresh {
        let _ = endpoint.asks.refresh.send("refresh");
    }
    Ok(json!({ "result": result }))
}

fn format_rpc_action_log(
    cmd: &str,
    action: &str,
    host: &str,
    window: &str,
    took_ms: u128,
    res: &Result<String, String>,
) -> String {
    match res {
        Ok(msg) => format!("rpc: {cmd} {action} {host}/{window} ok ({took_ms} ms): {msg}"),
        Err(e) => format!("rpc: {cmd} {action} {host}/{window} failed ({took_ms} ms): {e}"),
    }
}

fn log_rpc_action(
    cmd: &str,
    action: &str,
    host: &str,
    window: &str,
    started: Instant,
    res: &Result<String, String>,
) {
    crate::log(&format_rpc_action_log(
        cmd,
        action,
        host,
        window,
        started.elapsed().as_millis(),
        res,
    ));
}

/// Each configured profile's current default harness (a pool's turn,
/// peeked), for pickers on other hosts.
fn default_harnesses() -> Value {
    let harnesses: serde_json::Map<String, Value> = config::read()
        .map(|c| {
            c.harnesses
                .keys()
                .map(|profile| {
                    let spec = naming::default_harness_in(&c, profile);
                    (profile.clone(), Value::String(spec))
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "harnesses": harnesses })
}

fn rpc_launch(body: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    let host = str_field(body, "host")?;
    let path = str_field(body, "path")?;
    let name = body["name"].as_str().unwrap_or("");
    let harness = body["harness"].as_str().unwrap_or("");
    let work_item = opt_str(body, "work_item");
    let from_host = opt_str(body, "from_host");
    let (host, session, window) = if let Some(prompt_ref) = opt_str(body, "prompt_ref") {
        launch::launch_from(
            host,
            path,
            name,
            harness,
            Some(prompt_ref),
            from_host,
            work_item,
            None,
        )?
    } else {
        let prompt = body["prompt"].as_str().unwrap_or("");
        launch::launch_text_from(
            host,
            path,
            name,
            harness,
            prompt,
            from_host,
            work_item,
            launch::Placement::default(),
        )?
    };
    let _ = endpoint.asks.refresh.send("refresh");
    Ok(json!({ "host": host, "session": session, "window": window }))
}

fn rpc_message(body: &Value) -> Result<Value, String> {
    let host = str_field(body, "host")?;
    let session = str_field(body, "session")?;
    let window = str_field(body, "window")?;
    let from = opt_str(body, "from_host");
    let result = if let Some(prompt_ref) = opt_str(body, "prompt_ref") {
        actions::message_ref_from(from, host, session, window, prompt_ref)?
    } else {
        let text = str_field(body, "text")?;
        if let Some(from) = from {
            actions::message_from(from, host, session, window, text)?
        } else {
            actions::message(host, session, window, text)?
        }
    };
    Ok(json!({ "result": result }))
}

fn rpc_answer(body: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    let (host, session, window) = tab_fields(body)?;
    let response: actions::QuestionResponse = serde_json::from_value(body["response"].clone())
        .map_err(|e| format!("invalid answer response: {e}"))?;
    let result = actions::answer_question(host, session, window, &response)?;
    let _ = endpoint.asks.refresh.send("refresh");
    Ok(json!({ "result": result }))
}

fn rpc_unlink(body: &Value, endpoint: &Endpoint) -> Result<Value, String> {
    let host = str_field(body, "host")?;
    let worktree = str_field(body, "worktree")?;
    let refs: Vec<&str> = body["refs"]
        .as_array()
        .ok_or("missing array field refs")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let outcomes = tasks::unlink_task_refs_on(host, worktree, &refs)?;
    let _ = endpoint.asks.refresh.send("refresh");
    let names: Vec<&str> = outcomes
        .into_iter()
        .map(|o| match o {
            Unlinked::Removed => "removed",
            Unlinked::Derived => "derived",
            Unlinked::Absent => "absent",
        })
        .collect();
    Ok(json!({ "outcomes": names }))
}

#[cfg(test)]
mod tests {
    use super::tasks_reply;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use switchyard_core::server::{self, Fields};

    use crate::mcp::{Endpoint, accept_once};
    use crate::socket::Asks;
    use crate::state::{Shared, split_rows};

    fn test_server() -> (
        String,
        Arc<Shared>,
        mpsc::Receiver<&'static str>,
        mpsc::Receiver<()>,
    ) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Shared::new());
        {
            let mut s = shared.lock();
            s.info.local = "omarchy".into();
            s.info.track("omarchy", &["omarchy".into()], &[]);
            s.info
                .folders
                .get_mut("omarchy")
                .unwrap()
                .set(Ok("/home/johna/dev\n".into()), Instant::now());
            s.set_hosts(&["local".into()]);
            s.set_rows(
                "local",
                split_rows("S\t-\tlocal\ts1\tmarvin\nT\tw1\tworking\tchat\t~\n"),
                Instant::now(),
            );
            s.set_tasks(Ok(vec![json!({"window_id": "w1"})]), true, Instant::now());
        }
        let (refresh_tx, refresh_rx) = mpsc::channel();
        let (folders_tx, folders_rx) = mpsc::channel();
        let endpoint = Endpoint {
            shared: shared.clone(),
            asks: Asks {
                refresh: refresh_tx,
                folders: folders_tx,
            },
            mcp_enabled: false,
            access: Arc::default(),
        };
        thread::spawn(move || {
            for _ in 0..8 {
                if !accept_once(&listener, &endpoint) {
                    break;
                }
            }
        });
        (
            format!("http://127.0.0.1:{port}"),
            shared,
            refresh_rx,
            folders_rx,
        )
    }

    #[test]
    fn tasks_on_a_host_that_is_away_dont_look_clean() {
        let shared = Shared::new();
        let task = json!({"host": "mac", "window_id": "w", "created_at": 1, "ended_at": null});
        let mut before = task.clone();
        before["dirty_count"] = 2.into();
        shared.update(|s| s.set_tasks(Ok(vec![before]), true, Instant::now()));
        // The check couldn't read the first; it read the second as clean.
        let mut read = task.clone();
        read["dirty_count"] = 0.into();
        let reply = |t: Value| tasks_reply(&shared, vec![t])["tasks"][0]["dirty_count"].clone();
        assert_eq!((reply(task), reply(read)), (json!(2), json!(0)));
    }

    #[test]
    fn http_snapshot_and_rpc_round_trip() {
        let (url, _, refresh_rx, _) = test_server();
        let snap = server::snapshot_at(&url, Fields::All).unwrap();
        assert_eq!(snap["server_host"], "omarchy");
        assert_eq!(snap["tasks"][0]["window_id"], "w1");

        let folders = server::rpc_at(
            &url,
            &json!({ "cmd": "folders", "host": "omarchy" }),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(folders["folders"], "/home/johna/dev\n");

        let ok =
            server::rpc_at(&url, &json!({ "cmd": "refresh" }), Duration::from_secs(2)).unwrap();
        assert_eq!(ok["ok"], true);
        assert_eq!(
            refresh_rx.recv_timeout(Duration::from_secs(1)),
            Ok("refresh")
        );

        let alert = server::rpc_at(
            &url,
            &json!({ "cmd": "alert", "text": "claude autoname failed: 503" }),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(alert["ok"], true);

        let err =
            server::rpc_at(&url, &json!({ "cmd": "nope" }), Duration::from_secs(2)).unwrap_err();
        assert!(err.contains("unknown rpc command"), "{err}");
    }

    #[test]
    fn api_routes_reject_wrong_methods_and_invalid_json() {
        let (refresh_tx, _) = mpsc::channel();
        let (folders_tx, _) = mpsc::channel();
        let ep = Endpoint {
            shared: Arc::new(Shared::new()),
            asks: Asks {
                refresh: refresh_tx,
                folders: folders_tx,
            },
            mcp_enabled: false,
            access: Arc::default(),
        };
        let req = |method: &str, path: &str, body: &[u8]| {
            let mut r = crate::mcp::Request::default();
            r.method = method.into();
            r.path = path.into();
            r.body = body.to_vec();
            r
        };
        assert_eq!(
            super::route_snapshot(&req("POST", "/api/snapshot", b""), &ep).0,
            405
        );
        assert_eq!(super::route_rpc(&req("GET", "/api/rpc", b""), &ep).0, 405);
        assert_eq!(
            super::route_rpc(&req("POST", "/api/rpc", b"{not json"), &ep).0,
            400
        );
    }

    #[test]
    fn http_subscribe_streams_initial_snapshot_and_updates() {
        let (url, shared, _, _) = test_server();
        let mut sub = server::subscribe_at(&url, Fields::Lean).unwrap();
        let first = sub.next().unwrap().unwrap();
        assert_eq!(first["seq"], 0);
        assert_eq!(first["server_host"], "omarchy");

        shared.update(|s| {
            s.set_rows(
                "local",
                split_rows("S\t-\tlocal\ts1\tmarvin\nT\tw1\tidle\tchat\t~\n"),
                Instant::now(),
            )
        });
        let second = sub.next().unwrap().unwrap();
        assert_eq!(second["seq"], 1);
        assert!(
            second["hosts"][0]["rows"]
                .as_str()
                .unwrap()
                .contains("\tidle\t")
        );
    }

    /// The JSON lines of a raw subscription to `target`, as they're sent.
    fn raw_lines(url: &str, target: &str) -> impl Iterator<Item = Value> {
        let mut stream = TcpStream::connect(url.trim_start_matches("http://")).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        BufReader::new(stream)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str(&line).ok())
    }

    #[test]
    fn http_replies_are_lean_and_compressed_only_when_asked() {
        let (url, shared, _, _) = test_server();
        let long = "x".repeat(20_000);
        let set = |status: &str| {
            let task = json!({ "window_id": "w1", "status": status, "handoff": long });
            shared.update(|s| s.set_tasks(Ok(vec![task]), true, Instant::now()));
        };
        set("idle");
        let get = |target: &str, accept: &str| {
            let mut stream = TcpStream::connect(url.trim_start_matches("http://")).unwrap();
            write!(
                stream,
                "GET {target} HTTP/1.1\r\n{accept}Connection: close\r\n\r\n"
            )
            .unwrap();
            let mut got = Vec::new();
            stream.read_to_end(&mut got).unwrap();
            got
        };
        // One that asks for nothing gets it all, as it is.
        let plain = String::from_utf8(get("/api/snapshot", "")).unwrap();
        assert!(plain.contains(&long) && !plain.contains("Content-Encoding"));
        assert!(get("/api/snapshot", "Accept-Encoding: gzip, deflate\r\n").len() < 2000);

        let handoff = |snap: &Value| snap["tasks"][0].get("handoff").is_some();
        assert!(handoff(&server::snapshot_at(&url, Fields::All).unwrap()));
        assert!(!handoff(&server::snapshot_at(&url, Fields::Lean).unwrap()));
        // Both kinds of subscriber, each update arriving as it's sent.
        let mut all = server::subscribe_at(&url, Fields::All).unwrap();
        let mut lean = server::subscribe_at(&url, Fields::Lean).unwrap();
        assert!(handoff(&all.next().unwrap().unwrap()));
        assert!(!handoff(&lean.next().unwrap().unwrap()));
        for status in ["working", "done"] {
            set(status);
            let (all, lean) = (all.next().unwrap().unwrap(), lean.next().unwrap().unwrap());
            assert_eq!(all["tasks"][0]["status"], status);
            assert_eq!(lean["tasks"][0]["status"], status);
            assert!(handoff(&all) && !handoff(&lean));
        }
    }

    #[test]
    fn a_float_gets_only_the_open_tasks() {
        let (url, shared, _, _) = test_server();
        let set = |status: &str, ended: Option<u64>| {
            let tasks = vec![
                json!({ "window_id": "old", "ended_at": 5 }),
                json!({ "window_id": "w1", "status": status, "ended_at": ended }),
                json!({ "window_id": "w2" }),
            ];
            shared.update(|s| s.set_tasks(Ok(tasks), true, Instant::now()));
        };
        set("idle", None);
        let windows = |snap: &Value| -> Vec<String> {
            let tasks = snap["tasks"].as_array().unwrap();
            tasks.iter().map(|t| t["window_id"].to_string()).collect()
        };
        let mut sub = server::subscribe_at(&url, Fields::Open).unwrap();
        assert_eq!(
            windows(&sub.next().unwrap().unwrap()),
            [r#""w1""#, r#""w2""#]
        );
        set("working", None);
        let snap = sub.next().unwrap().unwrap();
        assert_eq!(snap["tasks"][0]["status"], "working");
        // One that ends leaves the list.
        set("working", Some(9));
        assert_eq!(windows(&sub.next().unwrap().unwrap()), [r#""w2""#]);
        let polled = server::snapshot_at(&url, Fields::Open).unwrap();
        assert_eq!(windows(&polled), [r#""w2""#]);
    }

    #[test]
    fn http_subscribe_sends_deltas_only_when_asked() {
        let (url, shared, _, _) = test_server();
        let mut old = raw_lines(&url, "/api/subscribe");
        let mut new = raw_lines(&url, "/api/subscribe?deltas=1");
        assert_eq!(old.next().unwrap()["seq"], 0);
        assert_eq!(new.next().unwrap()["seq"], 0);
        shared.update(|s| s.set_error("local", "gone".into()));
        let full = old.next().unwrap();
        assert_eq!((&full["seq"], full["tasks"].is_array()), (&json!(1), true));
        let delta = new.next().unwrap();
        assert_eq!(delta["delta"]["from"], 0);
        assert!(delta["delta"].get("tasks").is_none());
    }

    #[test]
    fn client_takes_full_snapshots_and_recovers_from_a_missed_update() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let full = |seq: u64| json!({ "seq": seq, "hosts": [], "tasks": [] });
        // An older server's full snapshots, then a gap in the deltas.
        let gap = json!({ "delta": { "from": 7, "fields": { "seq": 8 }, "host_ages": [] } });
        let sent = [vec![full(1), full(2), gap], vec![full(8)]];
        thread::spawn(move || {
            for lines in sent {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    reader.read_line(&mut head).unwrap();
                }
                write!(stream, "HTTP/1.1 200 OK\r\n\r\n").unwrap();
                for line in lines {
                    writeln!(stream, "{line}").unwrap();
                }
            }
        });
        let mut sub = server::subscribe_at(&url, Fields::Lean).unwrap();
        assert_eq!(sub.next().unwrap().unwrap(), full(1));
        assert_eq!(sub.next().unwrap().unwrap(), full(2));
        assert!(sub.next().unwrap().is_err());
        assert!(sub.next().is_none());
        let mut again = server::subscribe_at(&url, Fields::Lean).unwrap();
        assert_eq!(again.next().unwrap().unwrap(), full(8));
    }

    #[test]
    fn rpc_action_log_formats_ok_and_failed_outcomes() {
        let ok = super::format_rpc_action_log(
            "archive_family",
            "force-archive",
            "omarchy",
            "orphan:omarchy:/r/.worktrees/x",
            42,
            &Ok("archived system-config/x".into()),
        );
        assert_eq!(
            ok,
            "rpc: archive_family force-archive omarchy/orphan:omarchy:/r/.worktrees/x ok (42 ms): archived system-config/x"
        );

        let err = super::format_rpc_action_log(
            "act",
            "archive",
            "omarchy",
            "w1",
            7,
            &Err("Archive refused: live layer".into()),
        );
        assert_eq!(
            err,
            "rpc: act archive omarchy/w1 failed (7 ms): Archive refused: live layer"
        );
    }
}
