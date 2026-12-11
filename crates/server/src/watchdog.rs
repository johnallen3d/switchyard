//! Watchdog auto-resume for non-interactive stalls.
//!
//! Periodically inspects open tasks in `switchyard-server` to detect tasks left
//! sitting `idle`/`error` by transient SSH or network hiccups, rate limits,
//! mid-turn stream drops, or host sleep — strictly distinct from tasks blocked
//! on human input, auth, decisions, scheduled wakes, or already ready to wrap.
//!
//! Every candidate passes hard exclusion guards (including `status_tags`
//! classification and permanent auth/billing checks) and must match a positive
//! non-interactive stall signal for at least `watchdog.stall_secs` before a
//! resume nudge is sent. Retries back off exponentially up to
//! `watchdog.max_retries`, after which the watchdog pauses and publishes an
//! alert for connected pickers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use switchyard_core::config::Watchdog as WatchdogConfig;
use switchyard_core::rex::now as unix_now;
use switchyard_core::status_tags::{
    self, BLOCKED_ON_AUTH, BLOCKED_ON_PROMPT, NEEDS_DECISION, READY_TO_WRAP, SCHEDULED, SUSPENDED,
    WORKING,
};
use switchyard_core::tasks::TabStatus;

use crate::state::Shared;

/// How often the watchdog wakes up to evaluate open tasks.
const TICK_INTERVAL: Duration = Duration::from_secs(15);

/// Excess wall-clock or monotonic gap over `TICK_INTERVAL` treated as a host
/// sleep/suspend event.
const SLEEP_JUMP_SECS: u64 = 60;

/// Maximum exponential backoff delay between retries on the same task (30 min).
const MAX_BACKOFF_SECS: u64 = 1800;

/// How long a task must stay `"working"` before its retry counter resets, so a
/// nudge that fails again within seconds does not reset the retry cap.
const SUSTAINED_WORKING: Duration = Duration::from_secs(20);

/// Positive non-interactive stall categories the watchdog can auto-resume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StallKind {
    /// Agent pane reported `"error"` without permanent auth/billing markers.
    PaneError,
    /// Status message or last assistant output shows a transient rate-limit,
    /// upstream 5xx, network, or SSH error.
    TransientError,
    /// Task went `"idle"` mid-turn (after a user prompt or tool call with no
    /// assistant reply).
    InterruptedTurn,
    /// Host watcher disconnected or machine slept while the task was working,
    /// and it came back `"idle"` without finishing or asking a question.
    HostRecovery,
}

impl StallKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::PaneError => "agent error",
            Self::TransientError => "transient rate-limit/network error",
            Self::InterruptedTurn => "interrupted turn",
            Self::HostRecovery => "host disconnect/sleep recovery",
        }
    }
}

/// Lifecycle phase of a tracked window in the watchdog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    InFlight,
    Exhausted,
}

/// Per-window watchdog state tracked inside `State`.
#[derive(Clone, Debug)]
struct Entry {
    host: String,
    last_state: String,
    last_status_at: u64,
    working_since: Option<Instant>,
    ever_working: bool,
    disrupted: bool,
    stalled_since: Option<Instant>,
    /// `status_at` value already checked and confirmed healthy (not stalled).
    checked_status_at: Option<u64>,
    phase: Phase,
    retries: u32,
    max_retries: u32,
    last_attempt_at: u64,
    last_attempt_instant: Option<Instant>,
    last_reason: String,
}

impl Entry {
    fn new(host: String) -> Self {
        Self {
            host,
            last_state: String::new(),
            last_status_at: 0,
            working_since: None,
            ever_working: false,
            disrupted: false,
            stalled_since: None,
            checked_status_at: None,
            phase: Phase::Idle,
            retries: 0,
            max_retries: 0,
            last_attempt_at: 0,
            last_attempt_instant: None,
            last_reason: String::new(),
        }
    }

    fn is_exhausted(&self) -> bool {
        self.phase == Phase::Exhausted
    }

    fn ready_for_check(&mut self, cfg: &WatchdogConfig, mono_now: Instant) -> bool {
        let since = *self.stalled_since.get_or_insert(mono_now);
        let wait = if self.retries == 0 {
            Duration::from_secs(cfg.stall_secs)
        } else {
            backoff_duration(cfg.cooldown_secs, self.retries)
        };
        let elapsed = if let Some(last) = self.last_attempt_instant.filter(|_| self.retries > 0) {
            mono_now.saturating_duration_since(last)
        } else {
            mono_now.saturating_duration_since(since)
        };
        elapsed >= wait
    }

    fn clear_episode(&mut self) -> bool {
        let changed = self.retries > 0 || self.is_exhausted() || !self.last_reason.is_empty();
        self.retries = 0;
        self.max_retries = 0;
        self.last_attempt_at = 0;
        self.last_attempt_instant = None;
        self.last_reason.clear();
        if self.phase == Phase::Exhausted {
            self.phase = Phase::Idle;
        }
        self.disrupted = false;
        self.stalled_since = None;
        changed
    }
}

/// A candidate task ready for out-of-lock transcript inspection and optional
/// auto-resume nudge.
#[derive(Clone, Debug)]
pub struct Job {
    pub window: String,
    pub host: String,
    pub session: String,
    pub label: String,
    pub task: Value,
    pub status_at: u64,
    pub disrupted: bool,
    pub retries: u32,
    pub max_retries: u32,
}

/// In-memory watchdog tracker owned by `State`.
#[derive(Default)]
pub struct Tracker {
    entries: HashMap<String, Entry>,
    last_mono: Option<Instant>,
    last_wall: Option<u64>,
}

impl Tracker {
    /// Record that a host's Rex watcher hit an error/disconnect: any task on
    /// that host that was `"working"` is marked disrupted for recovery checks.
    pub fn on_host_error(&mut self, host: &str, local_label: &str) {
        for entry in self.entries.values_mut() {
            let same_host = entry.host == host || (host == "local" && entry.host == local_label);
            if same_host && (entry.last_state == "working" || entry.working_since.is_some()) {
                entry.disrupted = true;
                entry.checked_status_at = None;
            }
        }
    }

    /// Detect a host sleep/suspend jump between ticks and mark working tasks
    /// disrupted.
    pub fn check_sleep_jump(&mut self, mono_now: Instant, wall_now: u64) -> bool {
        let jumped = match (self.last_mono, self.last_wall) {
            (Some(prev_mono), Some(prev_wall)) => {
                let mono_delta = mono_now.saturating_duration_since(prev_mono).as_secs();
                let wall_delta = wall_now.saturating_sub(prev_wall);
                wall_delta > mono_delta.saturating_add(SLEEP_JUMP_SECS)
                    || mono_delta > TICK_INTERVAL.as_secs().saturating_add(SLEEP_JUMP_SECS)
            }
            _ => false,
        };
        self.last_mono = Some(mono_now);
        self.last_wall = Some(wall_now);
        if jumped {
            for entry in self.entries.values_mut() {
                if entry.last_state == "working" || entry.working_since.is_some() {
                    entry.disrupted = true;
                    entry.checked_status_at = None;
                }
            }
        }
        jumped
    }

    /// Attach watchdog telemetry (`retries`, `max_retries`, `last_at`,
    /// `reason`, `exhausted`) to open tasks in snapshots when active.
    pub fn apply(&self, tasks: &mut [Value]) {
        for task in tasks.iter_mut() {
            if !task["ended_at"].is_null() {
                continue;
            }
            let Some(window) = task["window_id"].as_str() else {
                continue;
            };
            let Some(entry) = self.entries.get(window) else {
                continue;
            };
            if entry.retries == 0 && !entry.is_exhausted() {
                continue;
            }
            task["watchdog"] = json!({
                "retries": entry.retries,
                "max_retries": entry.max_retries,
                "last_at": entry.last_attempt_at,
                "reason": entry.last_reason,
                "exhausted": entry.is_exhausted(),
            });
        }
    }

    /// Update tracked state from current open tasks and live statuses, and
    /// return jobs that are due for transcript verification/nudge.
    ///
    /// Returns `(jobs, snapshot_changed)`.
    #[allow(clippy::too_many_arguments)]
    pub fn collect_jobs(
        &mut self,
        cfg: &WatchdogConfig,
        tasks: &[Value],
        live: &HashMap<String, TabStatus>,
        errored_hosts: &HashSet<String>,
        local_label: &str,
        mono_now: Instant,
        wall_now: u64,
    ) -> (Vec<Job>, bool) {
        let mut changed = false;
        let open_windows: HashSet<&str> = tasks
            .iter()
            .filter(|t| t["ended_at"].is_null())
            .filter_map(|t| t["window_id"].as_str())
            .filter(|w| !w.is_empty())
            .collect();
        let before = self.entries.len();
        self.entries
            .retain(|w, _| open_windows.contains(w.as_str()));
        if self.entries.len() != before {
            changed = true;
        }

        if !cfg.enabled || cfg.max_retries == 0 {
            return (Vec::new(), changed);
        }

        let mut jobs = Vec::new();
        for task in tasks.iter().filter(|t| t["ended_at"].is_null()) {
            let (job, task_changed) = self.evaluate_task(
                cfg,
                task,
                live,
                errored_hosts,
                local_label,
                mono_now,
                wall_now,
            );
            changed |= task_changed;
            if let Some(job) = job {
                jobs.push(job);
            }
        }
        (jobs, changed)
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_task(
        &mut self,
        cfg: &WatchdogConfig,
        task: &Value,
        live: &HashMap<String, TabStatus>,
        errored_hosts: &HashSet<String>,
        local_label: &str,
        mono_now: Instant,
        wall_now: u64,
    ) -> (Option<Job>, bool) {
        let window = task["window_id"].as_str().unwrap_or("");
        if window.is_empty() {
            return (None, false);
        }
        let Some(live_status) = live.get(window) else {
            return (None, false);
        };
        let host = task["host"].as_str().unwrap_or("").to_string();
        let session = task["session_id"].as_str().unwrap_or("").to_string();
        // Effective status after wakes::apply (so "scheduled" is honored).
        let state = task["status"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(live_status.state.as_str())
            .to_string();
        let status_msg = task["status_msg"]
            .as_str()
            .unwrap_or(live_status.msg.as_str());
        let status_at = live_status.at;

        let entry = self
            .entries
            .entry(window.to_string())
            .or_insert_with(|| Entry::new(host.clone()));
        entry.host.clone_from(&host);

        if entry.last_status_at != status_at || entry.last_state != state {
            entry.last_status_at = status_at;
            entry.last_state.clone_from(&state);
            entry.stalled_since = None;
            if !matches!(state.as_str(), "idle" | "done" | "error") {
                entry.checked_status_at = None;
            }
        }

        // Track sustained working / human-input states.
        if state == "working" {
            entry.ever_working = true;
            entry.checked_status_at = None;
            entry.stalled_since = None;
            let started = *entry.working_since.get_or_insert(mono_now);
            let cleared = mono_now.saturating_duration_since(started) >= SUSTAINED_WORKING
                && entry.clear_episode();
            return (None, cleared);
        }
        entry.working_since = None;

        if matches!(state.as_str(), "blocked" | "scheduled") {
            return (None, entry.clear_episode());
        }

        // Snoozed tasks are intentionally parked by the user.
        if task["snoozed_until"]
            .as_u64()
            .is_some_and(|until| until > wall_now)
        {
            entry.stalled_since = None;
            return (None, false);
        }

        // Wait for host watcher to recover before nudging.
        let host_down = errored_hosts.contains(&host)
            || (host == local_label && errored_hosts.contains("local"));
        if host_down || entry.phase != Phase::Idle {
            return (None, false);
        }

        if !matches!(state.as_str(), "error" | "idle" | "done") {
            return (None, false);
        }

        // Fast pre-filter: only inspect transcripts for tasks with a potential
        // non-interactive stall signal or a newly settled turn after working.
        let potential = state == "error"
            || has_transient_error(status_msg)
            || entry.disrupted
            || entry.retries > 0
            || (entry.ever_working && entry.checked_status_at != Some(status_at));
        if !potential
            || (entry.checked_status_at == Some(status_at)
                && !entry.disrupted
                && entry.retries == 0)
        {
            return (None, false);
        }

        if !entry.ready_for_check(cfg, mono_now) {
            return (None, false);
        }

        entry.phase = Phase::InFlight;
        let label = format!(
            "{}/{}",
            task["project"].as_str().unwrap_or(""),
            task["name"].as_str().unwrap_or("")
        );
        (
            Some(Job {
                window: window.to_string(),
                host,
                session,
                label,
                task: task.clone(),
                status_at,
                disrupted: entry.disrupted,
                retries: entry.retries,
                max_retries: cfg.max_retries,
            }),
            false,
        )
    }

    /// Record that a transcript check found no non-interactive stall.
    pub fn mark_healthy(&mut self, window: &str, status_at: u64) {
        if let Some(entry) = self.entries.get_mut(window) {
            entry.phase = Phase::Idle;
            entry.disrupted = false;
            entry.stalled_since = None;
            entry.checked_status_at = Some(status_at);
        }
    }

    /// Record a successful watchdog resume nudge.
    pub fn mark_nudged(
        &mut self,
        window: &str,
        kind: StallKind,
        max_retries: u32,
        mono_now: Instant,
        wall_now: u64,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(window) else {
            return false;
        };
        entry.phase = Phase::Idle;
        entry.disrupted = false;
        entry.stalled_since = None;
        entry.checked_status_at = None;
        entry.retries = entry.retries.saturating_add(1);
        entry.max_retries = max_retries;
        entry.last_attempt_at = wall_now;
        entry.last_attempt_instant = Some(mono_now);
        entry.last_reason = kind.label().to_string();
        true
    }

    /// Record that a nudge attempt failed (back off before retrying).
    pub fn mark_send_failed(&mut self, window: &str, mono_now: Instant) {
        if let Some(entry) = self.entries.get_mut(window) {
            entry.phase = Phase::Idle;
            entry.last_attempt_instant = Some(mono_now);
            entry.stalled_since = Some(mono_now);
        }
    }

    /// Record that retries are exhausted for this stall episode.
    pub fn mark_exhausted(&mut self, window: &str, kind: StallKind, max_retries: u32) -> bool {
        let Some(entry) = self.entries.get_mut(window) else {
            return false;
        };
        entry.max_retries = max_retries;
        entry.last_reason = kind.label().to_string();
        let changed = entry.phase != Phase::Exhausted;
        entry.phase = Phase::Exhausted;
        changed
    }

    /// Clear in-flight state without recording a nudge (e.g. task changed state
    /// while inspecting its transcript).
    pub fn mark_aborted(&mut self, window: &str) {
        if let Some(entry) = self.entries.get_mut(window)
            && entry.phase == Phase::InFlight
        {
            entry.phase = Phase::Idle;
        }
    }
}

/// Exponential backoff duration for retry `retries` (1-indexed), capped at
/// `MAX_BACKOFF_SECS`.
#[must_use]
pub fn backoff_duration(cooldown_secs: u64, retries: u32) -> Duration {
    let shift = retries.saturating_sub(1).min(10);
    let factor = 1_u64.checked_shl(shift).unwrap_or(u64::MAX);
    let secs = cooldown_secs.saturating_mul(factor).min(MAX_BACKOFF_SECS);
    Duration::from_secs(secs)
}

/// Build the message sent to a stalled agent pane.
#[must_use]
pub fn resume_prompt(kind: StallKind, retry: u32, max_retries: u32) -> String {
    format!(
        "[switchyard watchdog] Detected a non-interactive stall ({}; retry {retry}/{max_retries}). \
         Please check your current state and resume the task. \
         If you are finished or need human input, say so clearly.",
        kind.label()
    )
}

/// Pure classifier deciding whether a task and its transcript represent a
/// non-interactive stall safe to auto-resume.
///
/// Returns `None` whenever the task is working, ended, suspended, scheduled,
/// blocked on human input/auth/decision, ready to wrap, empty, or hit a
/// permanent auth/billing/quota error.
#[must_use]
pub fn classify_stall(task: &Value, log: &Value, disrupted: bool) -> Option<StallKind> {
    if !task["ended_at"].is_null() {
        return None;
    }
    let status = task["status"].as_str().unwrap_or("");
    if matches!(status, "working" | "blocked" | "scheduled") {
        return None;
    }
    if log["wake"].is_object() {
        return None;
    }
    if log["question"].as_array().is_some_and(|q| !q.is_empty()) {
        return None;
    }

    let tags = status_tags::classify(task, log);
    if tags.iter().any(|t| {
        matches!(
            *t,
            BLOCKED_ON_AUTH
                | BLOCKED_ON_PROMPT
                | NEEDS_DECISION
                | READY_TO_WRAP
                | SCHEDULED
                | SUSPENDED
                | WORKING
        )
    }) {
        return None;
    }

    let status_msg = task["status_msg"].as_str().unwrap_or("").trim();
    let log_error = log["error"].as_str().is_some_and(|s| !s.trim().is_empty());
    let entries = log["entries"].as_array().map_or(&[][..], Vec::as_slice);
    let last_turn_idx = entries.iter().rposition(|e| {
        e["kind"]
            .as_str()
            .is_some_and(switchyard_core::transcript::is_turn_start)
    });
    let has_turn_entry = last_turn_idx.is_some();
    let turn = match last_turn_idx {
        Some(i) => &entries[i + 1..],
        None => &[][..],
    };

    if turn.last().is_some_and(|e| e["kind"] == "ask") {
        return None;
    }

    let last_assistant = turn
        .iter()
        .rev()
        .find(|e| e["kind"] == "assistant")
        .and_then(|e| e["text"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Permanent auth, credential, billing, or human-gate failures never
    // benefit from blind retries.
    if has_permanent_error(status_msg) || last_assistant.is_some_and(has_permanent_error) {
        return None;
    }

    // 1. Explicit pane error state.
    if status == "error" && (has_turn_entry || !status_msg.is_empty()) {
        return Some(StallKind::PaneError);
    }

    // 2. Explicit transient rate-limit / network / upstream error in status
    //    message or last assistant turn.
    if (has_transient_error(status_msg) || last_assistant.is_some_and(has_transient_error))
        && (has_turn_entry || !status_msg.is_empty())
    {
        return Some(StallKind::TransientError);
    }

    // Beyond explicit error messages, require a readable transcript with at
    // least one turn input so we never nudge an empty or unreadable session.
    if log_error || !has_turn_entry {
        return None;
    }

    // 3. Interrupted mid-turn: idle right after a user prompt or tool call with
    //    no assistant reply.
    if status == "idle" && (turn.is_empty() || turn.last().is_some_and(|e| e["kind"] == "tool")) {
        return Some(StallKind::InterruptedTurn);
    }

    // 4. Host disconnect or sleep recovery: task was actively working before
    //    disruption and came back idle without finishing or asking a question.
    if disrupted && status == "idle" {
        return Some(StallKind::HostRecovery);
    }

    None
}

const TRANSIENT_MARKERS: &[&str] = &[
    "rate limit",
    "rate_limit",
    "ratelimit",
    "too many requests",
    "overloaded",
    "service unavailable",
    "bad gateway",
    "gateway timeout",
    "internal server error",
    "server error",
    "api error",
    "econnreset",
    "etimedout",
    "epipe",
    "econnrefused",
    "ehostunreach",
    "enetunreach",
    "broken pipe",
    "connection reset",
    "connection refused",
    "connection closed",
    "socket hang up",
    "fetch failed",
    "network error",
    "stream interrupted",
    "stream ended unexpectedly",
    "unexpected eof",
    "timed out",
    "request timeout",
    "ssh connection",
    "try again later",
    "temporarily unavailable",
    "http 429",
    "http 500",
    "http 502",
    "http 503",
    "http 529",
    "status 429",
    "status 500",
    "status 502",
    "status 503",
    "status 529",
    "error 429",
    "error 500",
    "error 502",
    "error 503",
    "error 529",
    "code 429",
    "code 503",
    "code 529",
];

const PERMANENT_MARKERS: &[&str] = &[
    "unauthorized",
    "forbidden",
    "invalid api key",
    "invalid_api_key",
    "authentication failed",
    "auth failed",
    "credit balance",
    "insufficient_quota",
    "insufficient quota",
    "billing",
    "payment required",
    "account suspended",
    "account disabled",
    "captcha",
    "2fa",
    "two-factor",
    "please log in",
    "please login",
    "re-authenticate",
    "sign in",
    "sso expired",
    "token expired",
    "oauth",
    "permission denied",
    "http 401",
    "http 403",
    "status 401",
    "status 403",
    "error 401",
    "error 403",
];

/// Whether `text` indicates a transient rate-limit, API, network, timeout, or
/// SSH failure that is safe to retry.
#[must_use]
pub fn has_transient_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    TRANSIENT_MARKERS.iter().any(|m| lower.contains(m))
        || has_word(&lower, "429")
        || has_word(&lower, "529")
        || (lower.contains("ssh")
            && (lower.contains("disconnect")
                || lower.contains("closed")
                || lower.contains("reset")
                || lower.contains("timeout")
                || lower.contains("lost")))
}

/// Whether `text` indicates a permanent auth, credential, billing, or human
/// verification error that must NOT be auto-retried.
#[must_use]
pub fn has_permanent_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    PERMANENT_MARKERS.iter().any(|m| lower.contains(m))
}

fn has_word(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == needle)
}

/// Background watchdog loop run by `switchyard-server`.
pub fn run(shared: &Arc<Shared>, pokes: &Receiver<()>) {
    loop {
        match pokes.recv_timeout(TICK_INTERVAL) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while pokes.try_recv().is_ok() {}
        step(shared);
    }
}

fn step(shared: &Arc<Shared>) {
    let cfg = switchyard_core::config::read()
        .map(|c| c.watchdog)
        .unwrap_or_default();
    let mono_now = Instant::now();
    let wall_now = unix_now();
    let jobs = shared.collect_watchdog_jobs(&cfg, mono_now, wall_now);
    for job in &jobs {
        process_job(shared, job);
    }
}

fn process_job(shared: &Arc<Shared>, job: &Job) {
    let log = switchyard_core::transcript::fetch_on(&job.host, &job.session, &job.window);
    let Some(kind) = classify_stall(&job.task, &log, job.disrupted) else {
        shared.watchdog_mark_healthy(&job.window, job.status_at);
        return;
    };

    if job.retries >= job.max_retries {
        let alert = format!(
            "watchdog paused on {} after {} retries ({})",
            job.label,
            job.max_retries,
            kind.label()
        );
        crate::log(&alert);
        shared.watchdog_mark_exhausted(&job.window, kind, job.max_retries, &alert);
        return;
    }

    // Re-check live state right before sending so we never interrupt a task
    // that resumed or blocked while we were reading its transcript.
    if !shared.watchdog_still_stalled(&job.window, job.status_at) {
        shared.watchdog_mark_aborted(&job.window);
        return;
    }

    let next_retry = job.retries + 1;
    let prompt = resume_prompt(kind, next_retry, job.max_retries);
    match switchyard_core::actions::message(&job.host, &job.session, &job.window, &prompt) {
        Ok(_) => {
            crate::log(&format!(
                "watchdog nudged {} (retry {next_retry}/{}: {})",
                job.label,
                job.max_retries,
                kind.label()
            ));
            shared.watchdog_mark_nudged(
                &job.window,
                kind,
                job.max_retries,
                Instant::now(),
                unix_now(),
            );
        }
        Err(e) => {
            crate::log(&format!("watchdog nudge failed for {}: {e}", job.label));
            shared.watchdog_mark_send_failed(&job.window, Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_task(status: &str, status_msg: &str) -> Value {
        json!({
            "host": "omarchy",
            "session_id": "s-1",
            "window_id": "w-1",
            "project": "switchyard",
            "name": "worker",
            "status": status,
            "status_msg": status_msg,
            "ended_at": null,
        })
    }

    fn tab(state: &str, msg: &str, at: u64) -> TabStatus {
        TabStatus {
            state: state.into(),
            msg: msg.into(),
            at,
        }
    }

    #[test]
    fn classifies_pane_error_and_transient_rate_limit_and_ssh_errors() {
        let user_log = json!({
            "entries": [
                { "kind": "user", "text": "Implement feature X" },
                { "kind": "assistant", "text": "API error: 429 Too Many Requests, please try again later." }
            ]
        });
        assert_eq!(
            classify_stall(&open_task("error", "request failed"), &user_log, false),
            Some(StallKind::PaneError)
        );
        assert_eq!(
            classify_stall(&open_task("idle", ""), &user_log, false),
            Some(StallKind::TransientError)
        );

        let ssh_task = open_task("idle", "ssh connection reset by peer");
        let plain_log = json!({
            "entries": [
                { "kind": "user", "text": "Run tests" },
                { "kind": "assistant", "text": "Starting test run." }
            ]
        });
        assert_eq!(
            classify_stall(&ssh_task, &plain_log, false),
            Some(StallKind::TransientError)
        );
    }

    #[test]
    fn classifies_interrupted_turn_after_tool_or_user_prompt() {
        let tool_tail = json!({
            "entries": [
                { "kind": "user", "text": "Fix bug" },
                { "kind": "tool", "text": "Bash: cargo test" }
            ]
        });
        assert_eq!(
            classify_stall(&open_task("idle", ""), &tool_tail, false),
            Some(StallKind::InterruptedTurn)
        );

        let user_tail = json!({
            "entries": [
                { "kind": "user", "text": "Fix bug" }
            ]
        });
        assert_eq!(
            classify_stall(&open_task("idle", ""), &user_tail, false),
            Some(StallKind::InterruptedTurn)
        );
    }

    #[test]
    fn classifies_host_recovery_only_when_disrupted_and_not_finished() {
        let mid_log = json!({
            "entries": [
                { "kind": "user", "text": "Refactor module" },
                { "kind": "assistant", "text": "Working through the first batch of edits." }
            ]
        });
        assert_eq!(
            classify_stall(&open_task("idle", ""), &mid_log, false),
            None
        );
        assert_eq!(
            classify_stall(&open_task("idle", ""), &mid_log, true),
            Some(StallKind::HostRecovery)
        );
    }

    #[test]
    fn never_resumes_blocked_prompt_auth_decision_ready_scheduled_suspended_or_empty() {
        let normal_log = json!({
            "entries": [
                { "kind": "user", "text": "Do work" },
                { "kind": "assistant", "text": "Working on it." }
            ]
        });

        // Blocked on terminal approval prompt.
        assert_eq!(
            classify_stall(&open_task("blocked", "approve bash"), &normal_log, true),
            None
        );

        // Blocked on auth / 2FA / permanent billing error.
        let auth_log = json!({
            "entries": [
                { "kind": "user", "text": "Deploy" },
                { "kind": "assistant", "text": "Blocked: please log in / complete 2FA in browser." }
            ]
        });
        assert_eq!(
            classify_stall(&open_task("idle", ""), &auth_log, true),
            None
        );
        assert_eq!(
            classify_stall(
                &open_task("error", "401 Unauthorized: invalid API key"),
                &normal_log,
                true
            ),
            None
        );
        assert_eq!(
            classify_stall(
                &open_task("error", "insufficient credit balance"),
                &normal_log,
                true
            ),
            None
        );

        // Needs human decision / question.
        let question_log = json!({
            "entries": [
                { "kind": "user", "text": "Design API" },
                { "kind": "assistant", "text": "Should we use REST or GraphQL for this endpoint?" }
            ]
        });
        assert_eq!(
            classify_stall(&open_task("idle", ""), &question_log, true),
            None
        );

        // Ready to wrap.
        let done_log = json!({
            "entries": [
                { "kind": "user", "text": "Add tests" },
                { "kind": "assistant", "text": "All tests pass, ready to wrap." }
            ],
            "checks": [{ "command": "cargo test", "passed": true }]
        });
        assert_eq!(
            classify_stall(&open_task("idle", ""), &done_log, true),
            None
        );

        // Scheduled wake.
        let wake_log = json!({
            "entries": [
                { "kind": "user", "text": "Watch CI" },
                { "kind": "assistant", "text": "Checking back in 5m." }
            ],
            "wake": { "at": 1_800_000_000, "reason": "CI" }
        });
        assert_eq!(
            classify_stall(&open_task("idle", ""), &wake_log, true),
            None
        );
        assert_eq!(
            classify_stall(&open_task("scheduled", "CI"), &normal_log, true),
            None
        );

        // Suspended / ended task.
        let mut suspended = open_task("idle", "");
        suspended["ended_at"] = 1_700_000_000.into();
        suspended["ended_reason"] = "suspended".into();
        assert_eq!(classify_stall(&suspended, &normal_log, true), None);

        // Empty session with no user prompts.
        let empty_log = json!({ "entries": [] });
        assert_eq!(
            classify_stall(&open_task("idle", ""), &empty_log, true),
            None
        );
    }

    #[test]
    fn tracker_respects_stall_delay_backoff_retry_cap_and_sustained_working_reset() {
        let cfg = WatchdogConfig {
            enabled: true,
            stall_secs: 120,
            cooldown_secs: 180,
            max_retries: 2,
        };
        let mut tracker = Tracker::default();
        let t0 = Instant::now();
        let tasks = vec![open_task("error", "429 rate limit")];
        let mut live = HashMap::new();
        live.insert("w-1".into(), tab("error", "429 rate limit", 100));
        let no_errs = HashSet::new();

        // First seen at t0: not stalled long enough yet.
        let (jobs, _) = tracker.collect_jobs(&cfg, &tasks, &live, &no_errs, "omarchy", t0, 1000);
        assert!(jobs.is_empty());

        // Still under 120s at t0 + 119s.
        let (jobs, _) = tracker.collect_jobs(
            &cfg,
            &tasks,
            &live,
            &no_errs,
            "omarchy",
            t0 + Duration::from_secs(119),
            1119,
        );
        assert!(jobs.is_empty());

        // Due at t0 + 120s.
        let t1 = t0 + Duration::from_secs(120);
        let (jobs, _) = tracker.collect_jobs(&cfg, &tasks, &live, &no_errs, "omarchy", t1, 1120);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].retries, 0);
        assert!(tracker.mark_nudged("w-1", StallKind::TransientError, 2, t1, 1120));

        // Verify snapshot telemetry is attached.
        let mut snap_tasks = tasks.clone();
        tracker.apply(&mut snap_tasks);
        assert_eq!(snap_tasks[0]["watchdog"]["retries"], 1);
        assert_eq!(snap_tasks[0]["watchdog"]["max_retries"], 2);
        assert_eq!(snap_tasks[0]["watchdog"]["exhausted"], false);

        // Next retry waits cooldown_secs (180s).
        let (jobs, _) = tracker.collect_jobs(
            &cfg,
            &tasks,
            &live,
            &no_errs,
            "omarchy",
            t1 + Duration::from_secs(179),
            1299,
        );
        assert!(jobs.is_empty());

        let t2 = t1 + Duration::from_secs(180);
        let (jobs, _) = tracker.collect_jobs(&cfg, &tasks, &live, &no_errs, "omarchy", t2, 1300);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].retries, 1);
        assert!(tracker.mark_nudged("w-1", StallKind::TransientError, 2, t2, 1300));

        // Backoff doubles for retry 2 -> 360s, capped at 30m.
        assert_eq!(backoff_duration(180, 1), Duration::from_secs(180));
        assert_eq!(backoff_duration(180, 2), Duration::from_secs(360));
        assert_eq!(backoff_duration(180, 5), Duration::from_mins(30));

        // Brief 5-second "working" blip must NOT reset retries.
        let working_tasks = vec![open_task("working", "")];
        let mut working_live = HashMap::new();
        working_live.insert("w-1".into(), tab("working", "", 200));
        let t3 = t2 + Duration::from_secs(10);
        let (_, _) = tracker.collect_jobs(
            &cfg,
            &working_tasks,
            &working_live,
            &no_errs,
            "omarchy",
            t3,
            1310,
        );
        let (_, _) = tracker.collect_jobs(
            &cfg,
            &working_tasks,
            &working_live,
            &no_errs,
            "omarchy",
            t3 + Duration::from_secs(5),
            1315,
        );
        let mut check_tasks = working_tasks.clone();
        tracker.apply(&mut check_tasks);
        assert_eq!(check_tasks[0]["watchdog"]["retries"], 2);

        // Sustained 20s working DOES reset the episode.
        let (_, changed) = tracker.collect_jobs(
            &cfg,
            &working_tasks,
            &working_live,
            &no_errs,
            "omarchy",
            t3 + SUSTAINED_WORKING,
            1330,
        );
        assert!(changed);
        let mut check_tasks = working_tasks;
        tracker.apply(&mut check_tasks);
        assert!(check_tasks[0].get("watchdog").is_none());
    }

    #[test]
    fn tracker_marks_working_tasks_disrupted_on_host_error_and_sleep_jump() {
        let cfg = WatchdogConfig::default();
        let mut tracker = Tracker::default();
        let t0 = Instant::now();
        let working = vec![open_task("working", "")];
        let mut live = HashMap::new();
        live.insert("w-1".into(), tab("working", "", 100));
        let no_errs = HashSet::new();

        tracker.collect_jobs(&cfg, &working, &live, &no_errs, "omarchy", t0, 1000);
        tracker.on_host_error("local", "omarchy");

        // Host recovers and task is now idle.
        let idle = vec![open_task("idle", "")];
        live.insert("w-1".into(), tab("idle", "", 200));
        let t1 = t0 + Duration::from_secs(10);
        let (jobs, _) = tracker.collect_jobs(&cfg, &idle, &live, &no_errs, "omarchy", t1, 1010);
        assert!(jobs.is_empty());

        let t2 = t1 + Duration::from_secs(cfg.stall_secs);
        let (jobs, _) = tracker.collect_jobs(&cfg, &idle, &live, &no_errs, "omarchy", t2, 1130);
        assert_eq!(jobs.len(), 1);
        assert!(jobs[0].disrupted);

        // Sleep jump test: wall clock jumps 300s while monotonic advances 15s.
        let mut sleep_tracker = Tracker::default();
        sleep_tracker.collect_jobs(
            &cfg,
            &working,
            &live_working(),
            &no_errs,
            "omarchy",
            t0,
            1000,
        );
        assert!(!sleep_tracker.check_sleep_jump(t0, 1000));
        assert!(sleep_tracker.check_sleep_jump(t0 + Duration::from_secs(15), 1300));
        assert!(sleep_tracker.entries["w-1"].disrupted);
    }

    #[test]
    fn interrupted_turn_after_notice_is_detected() {
        let task = open_task("idle", "");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Shepherd child" },
                { "kind": "assistant", "text": "Waiting on child." },
                { "kind": "notice", "text": "[switchyard] Your child task app/fix is done." }
            ]
        });
        assert_eq!(
            classify_stall(&task, &log, false),
            Some(StallKind::InterruptedTurn)
        );
    }

    fn live_working() -> HashMap<String, TabStatus> {
        let mut live = HashMap::new();
        live.insert("w-1".into(), tab("working", "", 100));
        live
    }
}
