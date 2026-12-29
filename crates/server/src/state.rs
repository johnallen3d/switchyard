//! What the server knows, shared by its threads: each Rex server's rows
//! (from its watcher) and the task registry (from the last reconcile), and
//! the subscribers to tell when either changes. Every client gets the same
//! snapshot, built here.
//!
//! A snapshot is one JSON object:
//!
//! - `seq`: counts changes since the server started.
//! - `hosts`: one object per Rex server, the config host first as `local`
//!   then `rex.servers()` order: `host`, `rows` (`host_rows.lua`'s output, as
//!   the picker's `rows` paste carries it), `age_ms` (since the rows were
//!   last read; null before the first), `error` (the last failure, cleared
//!   by the next rows; old rows stay) and `watching` (a watcher is running).
//! - `tasks`: the registry as `switchyard task list` prints it, with each open
//!   task's live agent status from the rows, and `scheduled` for one with a
//!   timer pending (see `wakes`). Null when unreadable.
//! - `tasks_checked`: whether the tasks have been checked against their
//!   hosts (worktrees, ended tabs) yet: true is the picker's `tasks` paste,
//!   false its `live` one.
//! - `tasks_age_ms`, `tasks_error`: as for a host.
//!
//! Subscribers get one at once and another per change, or, when they ask for
//! deltas, only what changed since the last (see core's `deltas`).
//!
//! The state also keeps what the spawn picker and `auto` ask for apart from
//! snapshots (see `hostinfo`): each host's zoxide folders and each dev
//! host's load and memory. Those change no snapshot and are never pushed.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use serde_json::{Value, json};
use switchyard_core::deltas;
use switchyard_core::hosts::Metrics;
use switchyard_core::panes::{self, Pane, parse_pane};
use switchyard_core::server::Fields;
use switchyard_core::tasks::{TabStatus, apply_live, keep_last_known, parse_window_status};

use crate::notices;
use crate::wakes::{self, Wake};
use crate::watchdog::{self, StallKind};

/// How long a server-broadcast alert stays in snapshots so newly opened or
/// reconnecting pickers still see it.
const ALERT_TTL: std::time::Duration = std::time::Duration::from_secs(15);

/// A duration in whole milliseconds for a client, saturating (never reached).
fn millis(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// The rows and live status `host_rows.lua` (run with `status=yes`) gave for
/// one Rex server: its W, P and B rows split out of the rows the pickers
/// read.
#[derive(Debug, Default, PartialEq)]
pub struct Rows {
    pub text: String,
    pub live: HashMap<String, TabStatus>,
    pub panes: Vec<Pane>,
    /// Panes with an agent working or blocked.
    pub busy: u32,
}

pub fn split_rows(output: &str) -> Rows {
    let mut rows = Rows::default();
    for line in output.lines() {
        if let Some(status) = line.strip_prefix("W\t") {
            let (window, status) = parse_window_status(status);
            rows.live.insert(window, status);
        } else if let Some(pane) = line.strip_prefix("P\t") {
            if let Some(pane) = parse_pane(pane) {
                rows.live.insert(pane.block.clone(), pane.status.clone());
                rows.panes.push(pane);
            }
        } else if let Some(busy) = line.strip_prefix("B\t") {
            rows.busy = busy.trim().parse().unwrap_or(0);
        } else {
            rows.text.push_str(line);
            rows.text.push('\n');
        }
    }
    rows
}

/// Whether the rows have a session labelled `label`: the project's session
/// that makes a host warm for `auto`.
fn has_session(text: &str, label: &str) -> bool {
    text.lines()
        .any(|l| l.starts_with("S\t") && l.split('\t').nth(4) == Some(label))
}

/// The last attempt at something the server lists over SSH: the last good
/// value, when the attempt ended, and its error (None when it worked).
pub struct Listing<T> {
    pub value: Option<T>,
    pub at: Option<Instant>,
    pub error: Option<String>,
    /// An attempt is running; don't start another.
    pub running: bool,
    /// A client found the value stale; list again now.
    pub wanted: bool,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Listing {
            value: None,
            at: None,
            error: None,
            running: false,
            wanted: false,
        }
    }
}

impl<T> Listing<T> {
    /// Whether to start an attempt: none yet, wanted, or the last is `every`
    /// old, and none running.
    pub fn due(&self, now: Instant, every: std::time::Duration) -> bool {
        !self.running
            && (self.wanted
                || self
                    .at
                    .is_none_or(|at| now.saturating_duration_since(at) >= every))
    }

    pub fn set(&mut self, got: Result<T, String>, now: Instant) {
        match got {
            Ok(v) => {
                self.value = Some(v);
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
        self.at = Some(now);
        self.running = false;
    }
}

/// The dev hosts' (and the config host's) listings, and which hosts the
/// config says to keep them for.
#[derive(Default)]
pub struct HostInfo {
    /// This machine's Rex label, whose rows are `local`'s.
    pub local: String,
    pub folders: HashMap<String, Listing<String>>,
    pub metrics: HashMap<String, Listing<Metrics>>,
}

impl HostInfo {
    /// Keep listings for these hosts only, keeping what's known of them.
    pub fn track(&mut self, local: &str, folder_hosts: &[String], probe_hosts: &[String]) {
        self.local = local.to_string();
        self.folders.retain(|h, _| folder_hosts.contains(h));
        self.metrics.retain(|h, _| probe_hosts.contains(h));
        for h in folder_hosts {
            self.folders.entry(h.clone()).or_default();
        }
        for h in probe_hosts {
            self.metrics.entry(h.clone()).or_default();
        }
    }
}

#[derive(Default)]
struct Host {
    name: String,
    rows: Rows,
    read_at: Option<Instant>,
    error: Option<String>,
    watching: bool,
}

#[derive(Default)]
struct Tasks {
    /// The registry as last read or reconciled, before live status.
    list: Option<Vec<Value>>,
    checked: bool,
    read_at: Option<Instant>,
    error: Option<String>,
}

struct Alert {
    id: u64,
    text: String,
    at: Instant,
}

#[derive(Default)]
pub struct State {
    hosts: Vec<Host>,
    tasks: Tasks,
    pub info: HostInfo,
    /// What each open task's log said of a timer, by window (see `wakes`).
    waits: HashMap<String, Wake>,
    /// The last status seen of each open task with a parent, by window
    /// (see `notices`).
    seen: HashMap<String, String>,
    /// Per-window auto-resume stall tracking (see `watchdog`).
    watchdog: watchdog::Tracker,
    alert_seq: u64,
    alert: Option<Alert>,
    seq: u64,
    subscribers: Vec<Sender<String>>,
    /// The subscribers that take deltas, and what of the tasks they get, and
    /// the snapshot they all have (or have a part of).
    delta_subscribers: Vec<(Sender<String>, Fields)>,
    base: Option<Value>,
}

impl State {
    /// Set the Rex servers to watch, keeping what's known of the ones that
    /// stay, in the given order.
    pub fn set_hosts(&mut self, names: &[String]) {
        let mut old = std::mem::take(&mut self.hosts);
        self.hosts = names
            .iter()
            .map(|name| match old.iter().position(|h| &h.name == name) {
                Some(i) => old.swap_remove(i),
                None => Host {
                    name: name.clone(),
                    ..Host::default()
                },
            })
            .collect();
    }

    fn host(&mut self, name: &str) -> Option<&mut Host> {
        self.hosts.iter_mut().find(|h| h.name == name)
    }

    /// New rows from a host's watcher; whether anything a client sees
    /// changed (the safety timer mostly sends the same rows again).
    pub fn set_rows(&mut self, name: &str, rows: Rows, now: Instant) -> bool {
        let Some(host) = self.host(name) else {
            return false;
        };
        host.read_at = Some(now);
        let changed = host.rows != rows || host.error.is_some();
        host.rows = rows;
        host.error = None;
        changed
    }

    pub fn set_error(&mut self, name: &str, error: String) -> bool {
        let local = self.info.local.clone();
        self.watchdog.on_host_error(name, &local);
        let Some(host) = self.host(name) else {
            return false;
        };
        let changed = host.error.as_deref() != Some(&error);
        host.error = Some(error);
        changed
    }

    pub fn set_watching(&mut self, name: &str, watching: bool) -> bool {
        let Some(host) = self.host(name) else {
            return false;
        };
        let changed = host.watching != watching;
        host.watching = watching;
        changed
    }

    /// The registry, read (`checked` false) or reconciled (true); whether
    /// a client would see a difference (most timed checks change nothing).
    /// A failed read keeps the last good list along with the error.
    pub fn set_tasks(
        &mut self,
        got: Result<Vec<Value>, String>,
        checked: bool,
        now: Instant,
    ) -> bool {
        match got {
            Ok(list) => {
                let changed = self.tasks.list.as_ref() != Some(&list)
                    || self.tasks.checked != checked
                    || self.tasks.error.is_some();
                self.tasks = Tasks {
                    list: Some(list),
                    checked,
                    read_at: Some(now),
                    error: None,
                };
                changed
            }
            Err(e) => {
                let changed = self.tasks.error.as_deref() != Some(&e);
                self.tasks.error = Some(e);
                changed
            }
        }
    }

    /// Fill in what a check of `tasks` couldn't read from a host that is away
    /// with what was last read, for clients to show: without it a task with
    /// uncommitted work would look clean. Never for deciding a removal.
    pub fn keep_last_known(&self, tasks: &mut [Value]) {
        keep_last_known(tasks, self.tasks.list.as_deref().unwrap_or_default());
    }

    /// The watched Rex servers, the one whose rows list session `session`
    /// first: where to look for a block in it.
    pub fn hosts_for_session(&self, session: &str) -> Vec<String> {
        let has = |h: &Host| {
            h.rows
                .text
                .lines()
                .any(|l| l.starts_with("S\t") && l.split('\t').nth(3) == Some(session))
        };
        let (mut first, rest): (Vec<&Host>, Vec<&Host>) = self.hosts.iter().partition(|h| has(h));
        first.extend(rest);
        first.into_iter().map(|h| h.name.clone()).collect()
    }

    /// Which watched host has `block`, and its session and window there, from
    /// the hosts' last rows.
    pub fn block_tab(&self, block: &str) -> Option<(String, String, String)> {
        self.hosts.iter().find_map(|h| {
            let pane = h.rows.panes.iter().find(|p| p.block == block)?;
            Some((h.name.clone(), pane.session.clone(), pane.window.clone()))
        })
    }

    /// Every host's live status, by place (see core's `panes`).
    fn live(&self) -> HashMap<String, TabStatus> {
        let mut live = HashMap::new();
        for host in &self.hosts {
            live.extend(host.rows.live.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        live
    }

    /// The logs to read for timers (see `wakes::due`).
    pub fn due_wakes(&mut self) -> Vec<wakes::Job> {
        let live = self.live();
        match &self.tasks.list {
            Some(list) => wakes::due(&mut self.waits, list, &live),
            None => Vec::new(),
        }
    }

    /// The notices to send parents (see `notices::due`).
    pub fn due_notices(&mut self) -> Vec<notices::Job> {
        let live = self.live();
        match &self.tasks.list {
            Some(list) => notices::due(&mut self.seen, list, &live),
            None => Vec::new(),
        }
    }

    /// What a tab's log said of a timer for its status at `at`; whether a
    /// client would see a difference.
    pub fn set_wake(&mut self, window: &str, at: u64, wake: Option<(u64, String)>) -> bool {
        match self.waits.get_mut(window) {
            Some(w) if w.at == at && w.pending != wake => {
                w.pending = wake;
                true
            }
            _ => false,
        }
    }

    /// A tab's session title, as its log said; whether a client would see a
    /// difference. A read that found none keeps the title there was.
    pub fn set_title(&mut self, window: &str, title: Option<String>) -> bool {
        match (self.waits.get_mut(window), title) {
            (Some(w), Some(t)) if w.title.as_ref() != Some(&t) => {
                w.title = Some(t);
                true
            }
            _ => false,
        }
    }

    /// Record a freshly computed calibrated `triage` verdict on a task in
    /// memory so connected pickers and MCP callers see it immediately.
    pub fn set_triage(&mut self, task: &Value, triage: Value) -> bool {
        self.set_task_field(task, "triage", triage)
    }

    /// Record a newly sent 70% pre-verification `checkpoint` on a task in
    /// memory so connected pickers and MCP callers see it immediately without
    /// waiting for the next registry poll.
    pub fn set_checkpoint(&mut self, task: &Value, checkpoint: Value) -> bool {
        self.set_task_field(task, "checkpoint", checkpoint)
    }

    /// Record an updated parent-to-child `nudge_count` on a task in memory so
    /// usage snapshots reflect `message_task` corrections immediately.
    pub fn set_nudge_count(&mut self, task: &Value, count: u64) -> bool {
        self.set_task_field(task, "nudge_count", count.into())
    }

    /// Record when a task settled (`working -> idle | done`) in memory so
    /// usage snapshots reflect clean settles immediately.
    pub fn set_settled_at(&mut self, task: &Value, stamp: u64) -> bool {
        self.set_task_field(task, "settled_at", stamp.into())
    }

    fn set_task_field(&mut self, task: &Value, key: &str, value: Value) -> bool {
        let Some(list) = self.tasks.list.as_mut() else {
            return false;
        };
        if let Some(entry) = list
            .iter_mut()
            .find(|t| switchyard_core::tasks::same_task(t, task))
            && entry.get(key) != Some(&value)
        {
            entry[key] = value;
            return true;
        }
        false
    }

    /// Record a user-facing alert for connected pickers to show as an error
    /// toast, kept in snapshots for `ALERT_TTL`.
    pub fn set_alert(&mut self, text: &str, now: Instant) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        self.alert_seq += 1;
        self.alert = Some(Alert {
            id: self.alert_seq,
            text: text.to_string(),
            at: now,
        });
        true
    }

    /// The snapshot as clients get it.
    pub fn snapshot(&self, now: Instant) -> Value {
        let age = |at: Option<Instant>| at.map(|at| millis(now.saturating_duration_since(at)));
        let tasks = self.tasks.list.as_deref().unwrap_or_default();
        let hosts: Vec<Value> = self
            .hosts
            .iter()
            .map(|h| {
                json!({
                    "host": h.name,
                    "rows": panes::split_rows(&h.rows.text, &h.rows.panes, tasks),
                    "age_ms": age(h.read_at),
                    "error": h.error,
                    "watching": h.watching,
                })
            })
            .collect();
        let tasks = self.tasks.list.as_ref().map(|list| {
            let mut list = list.clone();
            apply_live(&mut list, &self.live());
            wakes::apply(&mut list, &self.waits);
            apply_waiting(&mut list);
            self.watchdog.apply(&mut list);
            list
        });
        let alert = self
            .alert
            .as_ref()
            .filter(|a| now.saturating_duration_since(a.at) < ALERT_TTL)
            .map(|a| json!({ "id": a.id, "text": a.text }));
        json!({
            "seq": self.seq,
            "server_host": self.info.local,
            "hosts": hosts,
            "tasks": tasks,
            "tasks_checked": self.tasks.checked,
            "tasks_age_ms": age(self.tasks.read_at),
            "tasks_error": self.tasks.error,
            "alert": alert,
        })
    }

    /// The reply to `folders` for `host` (see core's `server`), and whether
    /// the listing is older than `stale`, so worth listing again.
    pub fn folders_reply(
        &self,
        host: &str,
        now: Instant,
        stale: std::time::Duration,
    ) -> (Value, bool) {
        let Some(l) = self.info.folders.get(host) else {
            return (
                json!({ "error": format!("no folders kept for {host}") }),
                false,
            );
        };
        let age = l.at.map(|at| now.saturating_duration_since(at));
        let stale = age.is_some_and(|a| a >= stale);
        let reply = match (&l.value, &l.error, age) {
            (_, Some(e), _) => json!({ "error": format!("{host}: {e}") }),
            (Some(text), None, Some(age)) => {
                json!({ "host": host, "folders": text, "age_ms": millis(age) })
            }
            _ => json!({ "error": format!("{host}: not listed yet") }),
        };
        (reply, stale)
    }

    /// The reply to `probes` for `project` (see core's `server`): each
    /// dev host's last measurement with busy agents and the project's
    /// session from its rows.
    pub fn probes_reply(&self, project: &str, now: Instant) -> Value {
        let mut names: Vec<&String> = self.info.metrics.keys().collect();
        names.sort();
        let probes: Vec<Value> = names
            .into_iter()
            .map(|name| {
                let l = &self.info.metrics[name];
                let rows_name = if *name == self.info.local {
                    "local"
                } else {
                    name.as_str()
                };
                let rows = self
                    .hosts
                    .iter()
                    .find(|h| h.name == rows_name && h.read_at.is_some() && h.error.is_none())
                    .map(|h| &h.rows);
                json!({
                    "host": name,
                    "load": l.value.map(|m| m.load),
                    "mem_gib": l.value.map(|m| m.mem_gib),
                    "age_ms": l.at.map(|at| millis(now.saturating_duration_since(at))),
                    "error": l.error,
                    "agents": rows.map(|r| r.busy),
                    "warm": rows.map(|r| has_session(&r.text, project)),
                })
            })
            .collect();
        json!({ "probes": probes })
    }

    /// Send `tx` every change from now on, as deltas if it takes them; the
    /// snapshot they follow, which it needs first. Deltas and their snapshot
    /// have only `fields` of the tasks.
    pub fn subscribe(
        &mut self,
        tx: Sender<String>,
        deltas: bool,
        fields: Fields,
        now: Instant,
    ) -> Value {
        let mut snap = self.snapshot(now);
        if deltas {
            // Not every change to the state is published (an expired alert,
            // say), so this can differ from what the others have. One base
            // serves them all: bring them up to it.
            self.send_deltas(&snap, false);
            self.delta_subscribers.push((tx, fields));
            self.base = Some(snap.clone());
            if fields == Fields::Open {
                snap = deltas::open_only(&snap);
            }
            if fields != Fields::All {
                deltas::make_lean(&mut snap);
            }
        } else {
            self.subscribers.push(tx);
        }
        snap
    }

    /// Count a change and send it to every subscriber, dropping the ones
    /// that have gone.
    pub fn publish(&mut self, now: Instant) {
        self.seq += 1;
        if self.subscribers.is_empty() && self.delta_subscribers.is_empty() {
            return;
        }
        let snap = self.snapshot(now);
        if !self.subscribers.is_empty() {
            let line = snap.to_string();
            self.subscribers.retain(|tx| tx.send(line.clone()).is_ok());
        }
        self.send_deltas(&snap, true);
        // Nobody's base: don't keep a copy of the registry for it.
        self.base = (!self.delta_subscribers.is_empty()).then_some(snap);
    }

    /// Send what makes `snap` of the base to those that have it. Unless it's
    /// a `counted` change, only if a host or task differs. The caller
    /// replaces the base.
    fn send_deltas(&mut self, snap: &Value, counted: bool) {
        let Some(base) = self.base.as_ref() else {
            return;
        };
        let mut delta = deltas::diff(base, snap);
        if counted || deltas::changes_lists(&delta) {
            let wanted = |fields| self.delta_subscribers.iter().any(|(_, f)| *f == fields);
            let full = delta.to_string();
            let lean = wanted(Fields::Lean).then(|| {
                deltas::make_lean(&mut delta);
                delta.to_string()
            });
            let open = wanted(Fields::Open).then(|| {
                let mut delta = deltas::diff(&deltas::open_only(base), &deltas::open_only(snap));
                deltas::make_lean(&mut delta);
                delta.to_string()
            });
            self.delta_subscribers.retain(|(tx, fields)| {
                let line = match fields {
                    Fields::All => None,
                    Fields::Lean => lean.as_ref(),
                    Fields::Open => open.as_ref(),
                };
                tx.send(line.unwrap_or(&full).clone()).is_ok()
            });
        }
    }
}

/// The state behind one lock. Holders only update fields or build a
/// snapshot, never wait on a host.
pub struct Shared(Mutex<State>);

impl Shared {
    pub fn new() -> Self {
        Shared(Mutex::new(State::default()))
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        // A panicked holder leaves plain data behind; keep serving it.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Run `f` on the state and publish when it reports a change.
    pub fn update(&self, f: impl FnOnce(&mut State) -> bool) {
        let mut state = self.lock();
        if f(&mut state) {
            state.publish(Instant::now());
        }
    }

    /// Read the logs of tabs that have settled for timers, and tell
    /// parents of their child tasks that have, in the background (see
    /// `wakes` and `notices`): after new rows or tasks.
    pub fn check_wakes(self: &Arc<Self>) {
        let (jobs, notes) = {
            let mut state = self.lock();
            (state.due_wakes(), state.due_notices())
        };
        wakes::start(self, jobs);
        notices::start(self, notes);
    }

    /// Update the watchdog tracker from current tasks and live host status,
    /// returning jobs ready for out-of-lock transcript inspection.
    pub fn collect_watchdog_jobs(
        &self,
        cfg: &switchyard_core::config::Watchdog,
        mono_now: Instant,
        wall_now: u64,
    ) -> Vec<watchdog::Job> {
        let mut state = self.lock();
        state.watchdog.check_sleep_jump(mono_now, wall_now);
        let Some(raw_list) = state.tasks.list.clone() else {
            return Vec::new();
        };
        let live = state.live();
        let mut tasks = raw_list;
        apply_live(&mut tasks, &live);
        wakes::apply(&mut tasks, &state.waits);
        apply_waiting(&mut tasks);
        let errored_hosts: HashSet<String> = state
            .hosts
            .iter()
            .filter(|h| h.error.is_some())
            .map(|h| h.name.clone())
            .collect();
        let local = state.info.local.clone();
        let (jobs, changed) = state.watchdog.collect_jobs(
            cfg,
            &tasks,
            &live,
            &errored_hosts,
            &local,
            mono_now,
            wall_now,
        );
        if changed {
            state.publish(mono_now);
        }
        jobs
    }

    /// Re-verify under the lock that `window` is still open and still sitting
    /// in the same non-working/non-blocked/non-scheduled status before nudging.
    pub fn watchdog_still_stalled(&self, window: &str, expected_status_at: u64) -> bool {
        let state = self.lock();
        let Some(raw_list) = state.tasks.list.as_ref() else {
            return false;
        };
        let live = state.live();
        let Some(live_status) = live.get(window) else {
            return false;
        };
        if live_status.at != expected_status_at {
            return false;
        }
        let mut tasks = raw_list.clone();
        apply_live(&mut tasks, &live);
        wakes::apply(&mut tasks, &state.waits);
        apply_waiting(&mut tasks);
        tasks.iter().any(|t| {
            t["ended_at"].is_null()
                && t["window_id"].as_str() == Some(window)
                && matches!(t["status"].as_str(), Some("error" | "idle" | "done"))
        })
    }

    pub fn watchdog_mark_healthy(&self, window: &str, status_at: u64) {
        let mut state = self.lock();
        state.watchdog.mark_healthy(window, status_at);
    }

    pub fn watchdog_mark_nudged(
        &self,
        window: &str,
        kind: StallKind,
        max_retries: u32,
        mono_now: Instant,
        wall_now: u64,
    ) {
        self.update(|s| {
            s.watchdog
                .mark_nudged(window, kind, max_retries, mono_now, wall_now)
        });
    }

    pub fn watchdog_mark_send_failed(&self, window: &str, mono_now: Instant) {
        let mut state = self.lock();
        state.watchdog.mark_send_failed(window, mono_now);
    }

    pub fn watchdog_mark_exhausted(
        &self,
        window: &str,
        kind: StallKind,
        max_retries: u32,
        alert: &str,
    ) {
        self.update(|s| {
            let changed = s.watchdog.mark_exhausted(window, kind, max_retries);
            let alerted = if changed {
                s.set_alert(alert, Instant::now())
            } else {
                false
            };
            changed || alerted
        });
    }

    pub fn watchdog_mark_aborted(&self, window: &str) {
        let mut state = self.lock();
        state.watchdog.mark_aborted(window);
    }
}

/// Mark each open task whose agent is idle, done or scheduled while a task
/// it spawned (`parent_window`), or one of theirs in turn, is working, as
/// `working` too: it is waiting on them. Run after `wakes::apply`.
fn apply_waiting(tasks: &mut [Value]) {
    let open = || tasks.iter().filter(|t| t["ended_at"].is_null());
    let parents: HashMap<&str, &str> = open()
        .filter_map(|t| Some((t["window_id"].as_str()?, t["parent_window"].as_str()?)))
        .filter(|(_, up)| !up.is_empty())
        .collect();
    // Every spawner above a working task.
    let mut waiting: HashSet<String> = HashSet::new();
    for t in open().filter(|t| t["status"] == "working") {
        let mut at = t["window_id"].as_str().unwrap_or("");
        while let Some(&up) = parents.get(at) {
            if !waiting.insert(up.to_string()) {
                break;
            }
            at = up;
        }
    }
    for t in tasks.iter_mut().filter(|t| t["ended_at"].is_null()) {
        let settled = matches!(t["status"].as_str(), Some("idle" | "done" | "scheduled"));
        if settled && t["window_id"].as_str().is_some_and(|w| waiting.contains(w)) {
            t["status"] = "working".into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const OUTPUT: &str = "S\t-\tlocal\tsession:1\tagents\n\
        T\twindow:a\tworking\tclaude\t~/dev\n\
        W\twindow:a\tworking\t2026-11-07T15:40:18.29-05:00\tthinking\n\
        T\twindow:b\t\tshell\t~\n\
        W\twindow:b\tidle\t\t\n\
        B\t2\n";

    #[test]
    fn spawners_of_working_tasks_count_as_working() {
        let task = |w: &str, up: &str, status: &str| json!({"window_id": w, "parent_window": up, "status": status, "ended_at": null});
        let mut tasks = vec![
            task("lead", "", "done"),
            task("kid", "lead", "idle"),
            task("grand", "kid", "working"),
            task("calm", "", "idle"),
            task("still", "calm", "idle"),
            task("ask", "", "blocked"),
            task("q", "ask", "working"),
            json!({"window_id": "old", "parent_window": "calm", "status": "working", "ended_at": 5}),
        ];
        apply_waiting(&mut tasks);
        let status: Vec<&str> = tasks
            .iter()
            .map(|t| t["status"].as_str().unwrap())
            .collect();
        assert_eq!(
            status,
            [
                "working", "working", "working", "idle", "idle", "blocked", "working", "working"
            ]
        );
    }

    #[test]
    fn split_rows_keeps_the_picker_rows_and_takes_the_status() {
        let rows = split_rows(OUTPUT);
        assert_eq!(
            rows.text,
            "S\t-\tlocal\tsession:1\tagents\nT\twindow:a\tworking\tclaude\t~/dev\nT\twindow:b\t\tshell\t~\n"
        );
        let a = &rows.live["window:a"];
        assert_eq!(
            (a.state.as_str(), a.at, a.msg.as_str()),
            ("working", 1_794_084_018, "thinking")
        );
        assert_eq!(
            rows.live["window:b"],
            TabStatus {
                state: "idle".into(),
                at: 0,
                msg: String::new()
            }
        );
        assert_eq!(rows.busy, 2);
    }

    #[test]
    fn folders_come_from_the_last_good_listing() {
        let mut s = state();
        let t0 = Instant::now();
        s.info.track("mac", &["mac".into(), "miller".into()], &[]);
        let stale = std::time::Duration::from_secs(60);
        assert_eq!(
            s.folders_reply("miller", t0, stale).0["error"],
            "miller: not listed yet"
        );
        assert_eq!(
            s.folders_reply("nas", t0, stale).0["error"],
            "no folders kept for nas"
        );
        s.info
            .folders
            .get_mut("miller")
            .unwrap()
            .set(Ok("/home/j/dev\n".into()), t0);
        let t1 = t0 + std::time::Duration::from_secs(61);
        let (reply, stale_now) = s.folders_reply("miller", t1, stale);
        assert_eq!(
            (
                reply["folders"].as_str(),
                reply["age_ms"].as_u64(),
                stale_now
            ),
            (Some("/home/j/dev\n"), Some(61000), true)
        );
        // A failed listing is an error until the next good one.
        s.info
            .folders
            .get_mut("miller")
            .unwrap()
            .set(Err("couldn't reach miller".into()), t1);
        assert_eq!(
            s.folders_reply("miller", t1, stale).0["error"],
            "miller: couldn't reach miller"
        );
        // Hosts the config drops go.
        s.info.track("mac", &["mac".into()], &[]);
        assert!(
            s.folders_reply("miller", t1, stale).0["error"]
                .as_str()
                .unwrap()
                .starts_with("no folders")
        );
    }

    #[test]
    fn listings_are_due_when_old_wanted_or_new_but_not_twice() {
        let mut l: Listing<String> = Listing::default();
        let t0 = Instant::now();
        let every = std::time::Duration::from_secs(30);
        assert!(l.due(t0, every));
        l.running = true;
        assert!(!l.due(t0, every));
        l.set(Ok("x".into()), t0);
        assert!(!l.due(t0 + std::time::Duration::from_secs(29), every));
        assert!(l.due(t0 + every, every));
        l.wanted = true;
        assert!(l.due(t0, every));
    }

    #[test]
    fn probes_take_agents_and_sessions_from_the_rows() {
        let mut s = state();
        let now = Instant::now();
        s.info.track(
            "mac",
            &[],
            &["miller".into(), "mac".into(), "drummer".into()],
        );
        s.info.metrics.get_mut("miller").unwrap().set(
            Ok(Metrics {
                load: 0.5,
                mem_gib: 30.0,
            }),
            now,
        );
        s.info
            .metrics
            .get_mut("drummer")
            .unwrap()
            .set(Err("couldn't reach drummer".into()), now);
        s.set_rows("miller", split_rows(OUTPUT), now);
        s.set_rows("local", split_rows("S\t-\tlocal\ts\tother\nB\t0\n"), now);
        let reply = s.probes_reply("agents", now);
        let p = reply["probes"].as_array().unwrap();
        let names: Vec<_> = p.iter().map(|e| e["host"].as_str().unwrap()).collect();
        assert_eq!(names, ["drummer", "mac", "miller"]);
        assert_eq!(p[2]["load"], 0.5);
        assert_eq!(
            (p[2]["agents"].as_u64(), p[2]["warm"].as_bool()),
            (Some(2), Some(true))
        );
        // The config host's rows are `local`'s.
        assert_eq!(
            (p[1]["agents"].as_u64(), p[1]["warm"].as_bool()),
            (Some(0), Some(false))
        );
        assert!(p[1]["age_ms"].is_null() && p[1]["load"].is_null());
        // No rows read for drummer: nothing to say about its agents.
        assert_eq!(p[0]["error"], "couldn't reach drummer");
        assert!(p[0]["agents"].is_null() && p[0]["warm"].is_null());
    }

    fn state() -> State {
        let mut s = State::default();
        s.set_hosts(&["local".into(), "miller".into()]);
        s
    }

    #[test]
    fn unchanged_rows_refresh_the_age_without_a_change() {
        let mut s = state();
        let t0 = Instant::now();
        assert!(s.set_rows("local", split_rows(OUTPUT), t0));
        let t1 = t0 + std::time::Duration::from_secs(5);
        assert!(!s.set_rows("local", split_rows(OUTPUT), t1));
        assert_eq!(s.snapshot(t1)["hosts"][0]["age_ms"], 0);
        // A recovery clears the error, which clients see.
        assert!(s.set_error("local", "gone".into()));
        assert!(!s.set_error("local", "gone".into()));
        assert!(s.set_rows("local", split_rows(OUTPUT), t1));
        assert!(s.snapshot(t1)["hosts"][0]["error"].is_null());
        assert!(
            !s.set_rows("nas", Rows::default(), t1),
            "unknown hosts are ignored"
        );
    }

    #[test]
    fn errors_keep_the_last_rows() {
        let mut s = state();
        let now = Instant::now();
        s.set_rows("miller", split_rows(OUTPUT), now);
        s.set_error("miller", "miller: connection lost".into());
        let snap = s.snapshot(now);
        assert_eq!(snap["hosts"][1]["error"], "miller: connection lost");
        assert!(
            snap["hosts"][1]["rows"]
                .as_str()
                .unwrap()
                .starts_with("S\t")
        );
        assert!(snap["hosts"][0]["age_ms"].is_null());
    }

    #[test]
    fn hosts_for_session_puts_the_one_listing_it_first() {
        let mut s = State::default();
        let now = Instant::now();
        s.set_hosts(&["local".into(), "miller".into()]);
        s.set_rows(
            "miller",
            split_rows("S\tmiller\tmiller\tsession:x\tproj\nT\twindow:a\tidle\tname\t~\n"),
            now,
        );
        assert_eq!(s.hosts_for_session("session:x"), ["miller", "local"]);
        assert_eq!(s.hosts_for_session("session:y"), ["local", "miller"]);
    }

    #[test]
    fn block_tab_finds_a_pane_from_the_rows() {
        let mut s = State::default();
        s.set_hosts(&["local".into(), "miller".into()]);
        let rows = split_rows(
            "S\tmiller\tmiller\tsession:x\tproj\nT\twindow:a\tidle\tname\t~\nP\tsession:x\twindow:a\ttiled\tblock:1\t\t\t\n",
        );
        assert!(!rows.text.contains("P\t"));
        s.set_rows("miller", rows, Instant::now());
        assert_eq!(
            s.block_tab("block:1"),
            Some(("miller".into(), "session:x".into(), "window:a".into()))
        );
        assert_eq!(s.block_tab("block:2"), None);
    }

    #[test]
    fn set_hosts_keeps_known_hosts_in_the_new_order() {
        let mut s = state();
        s.set_rows("miller", split_rows(OUTPUT), Instant::now());
        s.set_hosts(&["local".into(), "drummer".into(), "miller".into()]);
        let snap = s.snapshot(Instant::now());
        let names: Vec<_> = snap["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["host"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["local", "drummer", "miller"]);
        assert_ne!(snap["hosts"][2]["rows"], "");
    }

    #[test]
    fn tasks_get_live_status_from_the_rows() {
        let mut s = state();
        let now = Instant::now();
        let tasks = serde_json::json!([
            {"window_id": "window:a", "status": "done", "status_at": 1},
            {"window_id": "window:c", "status": "blocked", "status_at": 2},
            {"window_id": "window:b", "ended_at": 5},
        ]);
        assert!(s.set_tasks(Ok(tasks.as_array().unwrap().clone()), true, now));
        assert!(
            !s.set_tasks(Ok(tasks.as_array().unwrap().clone()), true, now),
            "the same tasks again"
        );
        s.set_rows("local", split_rows(OUTPUT), now);
        let snap = s.snapshot(now);
        let t = &snap["tasks"];
        assert_eq!(
            (t[0]["status"].as_str(), t[0]["status_msg"].as_str()),
            (Some("working"), Some("thinking"))
        );
        // No listed tab: the reconcile's status stays.
        assert_eq!(t[1]["status"], "blocked");
        // Ended tasks get no status.
        assert!(t[2]["status"].is_null());
        assert_eq!(snap["tasks_checked"], true);
        // A failed read keeps the last list.
        assert!(s.set_tasks(Err("bad json".into()), false, now));
        let snap = s.snapshot(now);
        assert_eq!(snap["tasks_error"], "bad json");
        assert_eq!(snap["tasks"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn publish_counts_changes_and_drops_gone_subscribers() {
        let mut s = state();
        let (tx, rx) = mpsc::channel();
        let (gone, gone_rx) = mpsc::channel();
        drop(gone_rx);
        s.subscribe(tx, false, Fields::All, Instant::now());
        s.subscribe(gone, false, Fields::All, Instant::now());
        s.publish(Instant::now());
        let got: Value = serde_json::from_str(&rx.recv().unwrap()).unwrap();
        assert_eq!(got["seq"], 1);
        assert_eq!(s.subscribers.len(), 1);
    }

    #[test]
    fn delta_subscribers_share_a_base_and_others_get_full_snapshots() {
        let mut s = state();
        let t0 = Instant::now();
        let long = "x".repeat(10_000);
        let tasks = json!([{"window_id": "window:a", "brief": long}]);
        s.set_tasks(Ok(tasks.as_array().unwrap().clone()), true, t0);
        let next = |rx: &mpsc::Receiver<String>| rx.try_recv().unwrap();
        let apply = |snap: &mut Value, line: &str| {
            let mut msg: Value = serde_json::from_str(line).unwrap();
            deltas::apply(snap, msg["delta"].take()).unwrap();
        };

        let ((old_tx, old), (a_tx, a), (b_tx, b)) =
            (mpsc::channel(), mpsc::channel(), mpsc::channel());
        s.subscribe(old_tx, false, Fields::All, t0);
        let mut a_snap = s.subscribe(a_tx, true, Fields::All, t0);
        assert_eq!(a_snap["tasks"][0]["brief"], long.as_str());

        // Rows set but not yet published when another subscribes: the first
        // is brought up to the same snapshot.
        s.set_rows("miller", split_rows("S\tx\n"), t0);
        let mut b_snap = s.subscribe(b_tx, true, Fields::All, t0);
        apply(&mut a_snap, &next(&a));
        assert_eq!(a_snap, b_snap);
        assert!(b.try_recv().is_err());

        let t1 = t0 + std::time::Duration::from_secs(3);
        s.set_rows("local", split_rows("S\ty\n"), t1);
        s.publish(t1);
        let line = next(&a);
        assert!(line.len() < 1000, "{line}");
        apply(&mut a_snap, &line);
        apply(&mut b_snap, &next(&b));
        assert_eq!(a_snap, s.snapshot(t1));
        assert_eq!(b_snap, a_snap);
        // One that didn't ask gets the lot.
        assert_eq!(serde_json::from_str::<Value>(&next(&old)).unwrap(), a_snap);

        // The last one gone, the base goes too.
        drop((a, b));
        s.publish(t1);
        assert!(s.delta_subscribers.is_empty() && s.base.is_none());
    }

    #[test]
    fn alerts_increment_id_and_expire_after_ttl() {
        let mut s = state();
        let t0 = Instant::now();
        assert!(!s.set_alert("   ", t0));
        assert!(s.snapshot(t0)["alert"].is_null());

        assert!(s.set_alert("claude autoname failed: 503", t0));
        let snap = s.snapshot(t0 + std::time::Duration::from_secs(5));
        assert_eq!(snap["alert"]["id"], 1);
        assert_eq!(snap["alert"]["text"], "claude autoname failed: 503");

        assert!(s.snapshot(t0 + ALERT_TTL)["alert"].is_null());

        assert!(s.set_alert("second", t0 + ALERT_TTL));
        let snap = s.snapshot(t0 + ALERT_TTL);
        assert_eq!(snap["alert"]["id"], 2);
        assert_eq!(snap["alert"]["text"], "second");
    }
}
