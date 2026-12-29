//! Read-only subscription and session accounting. No credentials or prompts are
//! exported: hosts return only quota fields and usage counters. Quota is an
//! account snapshot (never summed); session events are deduplicated across
//! copied logs/hosts. Prices are optional runtime settings, not billing claims.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{config, rex, server};

pub const PERIOD: u64 = 7 * 86400;
pub const STALE: u64 = 300;
pub const STALE_WORKTREE: u64 = 48 * 3600;
pub const REFRESH: Duration = Duration::from_secs(60);
/// How long, in seconds, a host's answer serves every picker: less than
/// REFRESH, so one that asks each REFRESH always gets a new one.
const RECENT: u64 = 45;
/// How long, in seconds, before asking a host that failed again.
const RETRY: u64 = 300;

fn default_stale_worktree_secs() -> u64 {
    STALE_WORKTREE
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// None uses only this process's active profiles. An empty list disables it.
    pub sessions: Option<Vec<SessionSource>>,
    pub quotas: Option<Vec<QuotaSource>>,
    pub rates: Vec<Rate>,
    /// Hours of inactivity before an open idle or suspended worktree counts as
    /// stale (defaults to 48 when unset).
    pub stale_worktree_hours: Option<u64>,
}

impl Settings {
    #[must_use]
    pub fn stale_worktree_secs(&self) -> u64 {
        self.stale_worktree_hours
            .map_or(STALE_WORKTREE, |h| h.saturating_mul(3600))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionSource {
    /// claude, pi, codex, or agy. Path is the sessions/projects directory
    /// (Antigravity's `brain`).
    pub harness: String,
    pub path: String,
    pub account: String,
    #[serde(default)]
    pub profile: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuotaSource {
    pub path: String,
    pub account: String,
    #[serde(default)]
    pub profile: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct Rate {
    pub model: String,
    /// Empty matches any provider. All four prices must be supplied.
    pub provider: String,
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Tokens {
    #[must_use]
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    fn add(&mut self, t: &Self) {
        self.input = self.input.saturating_add(t.input);
        self.output = self.output.saturating_add(t.output);
        self.cache_read = self.cache_read.saturating_add(t.cache_read);
        self.cache_write = self.cache_write.saturating_add(t.cache_write);
    }

    fn delta(&self, old: &Self) -> Self {
        // A context reset starts a new cumulative counter.
        if self.total() < old.total() {
            return self.clone();
        }
        Self {
            input: self.input.saturating_sub(old.input),
            output: self.output.saturating_sub(old.output),
            cache_read: self.cache_read.saturating_sub(old.cache_read),
            cache_write: self.cache_write.saturating_sub(old.cache_write),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sample {
    pub id: String,
    pub harness: String,
    pub account: String,
    pub profile: String,
    pub model: String,
    pub provider: String,
    pub at: u64,
    pub tokens: Tokens,
    pub cost: Option<f64>,
    pub hosts: Vec<String>,
}

impl Sample {
    /// The session it is from, which its ID starts with.
    fn session(&self) -> &str {
        self.id.split(':').next().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Window {
    pub label: String,
    pub used: Option<f64>,
    pub reset: Option<u64>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Quota {
    pub account: String,
    pub profile: String,
    pub provider: String,
    pub plan: String,
    pub status: String,
    pub fetched: u64,
    pub windows: Vec<Window>,
    pub credits: Option<String>,
    pub hosts: Vec<String>,
}

/// Hands-off task metrics per `(profile, harness, model)` over the rolling
/// 7-day window: parent-to-child `message_task` correction nudges and
/// clean-settle rate.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Autonomy {
    pub profile: String,
    pub harness: String,
    pub model: String,
    /// Parented (or nudged) tasks in the rolling 7-day window.
    pub tasks: usize,
    /// Tasks in that window that have settled or ended (clean-settle denominator).
    pub settled: usize,
    /// Settled/ended tasks that finished cleanly with zero nudges.
    pub clean_settles: usize,
    /// Total parent-to-child `message_task` correction nudges (excluding `/wrap`).
    pub nudges: u64,
    /// Tasks that received at least one correction nudge.
    pub nudged_tasks: usize,
    pub hosts: Vec<String>,
}

/// A linked worktree that looks abandoned or stale: an orphan, a closed tab's
/// leftover worktree, or a suspended/idle worktree past the inactivity
/// threshold.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleWorktree {
    pub profile: String,
    pub host: String,
    pub project: String,
    pub name: String,
    pub branch: String,
    pub worktree: String,
    /// Why it is flagged: `"orphaned"`, `"abandoned"`, `"suspended"`, or `"idle"`.
    pub reason: String,
    /// Seconds since last activity (`ended_at`, `status_at`, `settled_at`, or `created_at`).
    pub age_secs: u64,
    /// Uncommitted file count from the last reconcile, if known.
    pub dirty: Option<u64>,
    /// Merge state from the last reconcile (`"merged"`, `"unmerged"`, `"new"`, or `""`).
    pub merged: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub fetched: u64,
    pub samples: Vec<Sample>,
    /// Of requests not in `samples`, already deduplicated.
    #[serde(default)]
    pub totals: Vec<Total>,
    pub quotas: Vec<Quota>,
    #[serde(default)]
    pub autonomy: Vec<Autonomy>,
    #[serde(default)]
    pub stale_worktrees: Vec<StaleWorktree>,
    #[serde(default = "default_stale_worktree_secs")]
    pub stale_after_secs: u64,
    pub warnings: Vec<String>,
}

/// What the Usage view renders: per-model totals instead of raw samples. The
/// float receives this as one paste, so it must stay small; raw samples (the
/// `--local` collector protocol) are needed only to deduplicate across hosts.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub fetched: u64,
    pub totals: Vec<Total>,
    pub quotas: Vec<Quota>,
    #[serde(default)]
    pub autonomy: Vec<Autonomy>,
    #[serde(default)]
    pub stale_worktrees: Vec<StaleWorktree>,
    #[serde(default = "default_stale_worktree_secs")]
    pub stale_after_secs: u64,
    pub warnings: Vec<String>,
}

fn string(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn number(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap_or(0)
}

fn finite(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

fn timestamp(v: &Value) -> u64 {
    if let Some(n) = v.as_u64() {
        return if n > 10_000_000_000 { n / 1000 } else { n };
    }
    v.as_str()
        .and_then(|s| {
            time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
        })
        .and_then(|t| u64::try_from(t.unix_timestamp()).ok())
        .unwrap_or(0)
}

fn expand(path: &str) -> PathBuf {
    if path == "~" {
        rex::home()
    } else if let Some(p) = path.strip_prefix("~/") {
        rex::home().join(p)
    } else {
        PathBuf::from(path)
    }
}

fn active(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .filter(|p| !p.is_empty())
        .map_or_else(|| expand(fallback), PathBuf::from)
}

fn defaults() -> Vec<SessionSource> {
    [
        (
            "claude",
            active("CLAUDE_CONFIG_DIR", "~/.claude"),
            "projects",
        ),
        (
            "pi",
            active("PI_CODING_AGENT_DIR", "~/.config/pi"),
            "sessions",
        ),
        ("codex", active("CODEX_HOME", "~/.codex"), "sessions"),
        // Antigravity has no profile variable; both profiles share it.
        ("agy", expand("~/.gemini/antigravity-cli"), "brain"),
    ]
    .into_iter()
    .map(|(harness, dir, sub)| SessionSource {
        harness: harness.into(),
        account: format!(
            "{} (unmapped)",
            dir.file_name().unwrap_or_default().to_string_lossy()
        ),
        profile: String::new(),
        path: dir.join(sub).display().to_string(),
    })
    .collect()
}

fn default_quota() -> QuotaSource {
    let dir = active("XDG_CACHE_HOME", "~/.cache");
    QuotaSource {
        path: dir.join("llm-usage/usage.json").display().to_string(),
        account: "unmapped account".into(),
        profile: String::new(),
    }
}

/// A log file as last parsed: its length and modification time when read,
/// what it held, and how many of its lines were malformed.
struct ParsedLog {
    len: u64,
    modified: SystemTime,
    samples: Vec<Sample>,
    quotas: Vec<Quota>,
    bad: usize,
}

/// What a host (or the control plane, for them all) last answered.
#[derive(Default)]
struct Held {
    asked: u64,
    snap: Snapshot,
    /// Why it didn't answer the last time.
    error: Option<String>,
}

impl Held {
    fn take(&mut self, answer: Result<Snapshot, String>, now: u64) {
        self.asked = now;
        self.error = None;
        match answer {
            Ok(snap) => self.snap = snap,
            Err(e) => self.error = Some(e),
        }
    }

    /// Whether to ask again: a host that failed, which can hold every picker
    /// up until it times out, less often.
    fn due(&self, now: u64) -> bool {
        let wait = if self.error.is_some() { RETRY } else { RECENT };
        now.saturating_sub(self.asked) >= wait
    }

    /// Add its figures to `snap`, the last ones when it didn't answer.
    fn add_to(&self, snap: &mut Snapshot, host: &str, now: u64) {
        let last = &self.snap;
        if let Some(e) = &self.error {
            let minutes = now.saturating_sub(last.fetched) / 60;
            snap.warnings.push(if last.fetched == 0 {
                format!("{host}: {e}; not counted")
            } else {
                format!("{host}: {e}; figures from {minutes}m ago")
            });
        }
        snap.totals.extend_from_slice(&last.totals);
        snap.samples.extend_from_slice(&last.samples);
        snap.quotas.extend_from_slice(&last.quotas);
        snap.warnings.extend_from_slice(&last.warnings);
    }
}

/// Cache parsed files and other hosts' answers between refreshes. No cache or
/// source file is written.
#[derive(Default)]
pub struct Collector {
    files: HashMap<PathBuf, ParsedLog>,
    hosts: HashMap<String, Held>,
    /// The control plane's answer, for all of them.
    control: Held,
}

impl Collector {
    pub fn local(&mut self, settings: &Settings, host: &str, now: u64) -> Snapshot {
        let mut snap = Snapshot {
            fetched: now,
            stale_after_secs: settings.stale_worktree_secs(),
            ..Snapshot::default()
        };
        let mut seen = Vec::new();
        if settings.sessions.is_none() || settings.quotas.is_none() {
            snap.warnings.push(format!(
                "{host}: account mapping not configured; defaults cover active profiles only"
            ));
        }
        add_quota_files(settings, host, &mut snap);
        for mut source in settings.sessions.clone().unwrap_or_else(defaults) {
            if settings.sessions.is_none() {
                source.account = format!("{} on {host}", source.account);
            }
            self.add_session_logs(&source, host, now, &mut snap, &mut seen);
        }
        self.files.retain(|p, _| seen.contains(p));
        for sample in &mut snap.samples {
            if sample.cost.is_none() {
                sample.cost = estimate(
                    &sample.tokens,
                    &sample.model,
                    &sample.provider,
                    &settings.rates,
                );
            }
        }
        snap.dedup();
        snap
    }

    /// Add the samples and quotas of `source`'s recent logs to `snap`,
    /// parsing only files that changed since the last refresh, and note each
    /// log path in `seen` so the cache keeps it.
    fn add_session_logs(
        &mut self,
        source: &SessionSource,
        host: &str,
        now: u64,
        snap: &mut Snapshot,
        seen: &mut Vec<PathBuf>,
    ) {
        if !matches!(source.harness.as_str(), "claude" | "pi" | "codex" | "agy") {
            snap.warnings
                .push(format!("{host}: unsupported harness {}", source.harness));
            return;
        }
        let mut paths = Vec::new();
        // A profile that has never run on this host has no log directory yet.
        match files(&expand(&source.path), &mut paths) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                snap.warnings.push(format!(
                    "{host}: {} {} logs: {e}",
                    source.account, source.harness
                ));
            }
            _ => {}
        }
        // Antigravity writes each conversation's steps to several logs and
        // chunks; `transcript.jsonl` has every step's usage once.
        if source.harness == "agy" {
            paths.retain(|p| p.file_name().is_some_and(|n| n == "transcript.jsonl"));
        }
        let mut malformed = 0;
        for path in paths {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if modified
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                < now.saturating_sub(PERIOD)
            {
                continue;
            }
            seen.push(path.clone());
            let fresh = self
                .files
                .get(&path)
                .is_some_and(|log| log.len == meta.len() && log.modified == modified);
            if !fresh {
                match parse_log(&path, source, host) {
                    Ok((samples, quotas, bad)) => {
                        self.files.insert(
                            path.clone(),
                            ParsedLog {
                                len: meta.len(),
                                modified,
                                samples,
                                quotas,
                                bad,
                            },
                        );
                    }
                    Err(e) => {
                        snap.warnings
                            .push(format!("{host}: {} log: {e}", source.harness));
                        continue;
                    }
                }
            }
            if let Some(log) = self.files.get(&path) {
                malformed += log.bad;
                snap.quotas.extend(log.quotas.iter().cloned().map(|mut q| {
                    q.account.clone_from(&source.account);
                    q.profile.clone_from(&source.profile);
                    q
                }));
                // Remap cached samples if the declarative account labels changed.
                snap.samples.extend(
                    log.samples
                        .iter()
                        .filter(|s| s.at >= now.saturating_sub(PERIOD) && s.at <= now)
                        .cloned()
                        .map(|mut s| {
                            s.account.clone_from(&source.account);
                            s.profile.clone_from(&source.profile);
                            s
                        }),
                );
            }
        }
        if malformed > 0 {
            snap.warnings.push(format!(
                "{host}: {}: {malformed} malformed/incomplete log lines skipped",
                source.account
            ));
        }
    }

    /// This host's usage with every other's. Those come from the control
    /// plane, so a picker on a slow link neither asks them itself nor
    /// downloads their samples; without one (or an older one), from the hosts
    /// directly.
    ///
    /// `tasks` gets the server's snapshot, for the tasks in it.
    pub fn collect(&mut self, tasks: impl FnOnce() -> Result<Value, String>) -> Summary {
        let now = rex::now();
        let host = rex::local_label();
        let config = config::read();
        let settings = config.map(|c| c.usage);
        let mut snap = self.local(&settings.clone().unwrap_or_default(), &host, now);
        if let Err(e) = settings {
            snap.warnings.push(e);
        }
        let sessions: BTreeSet<_> = snap.samples.iter().map(Sample::session).collect();
        let answer = match server::usage(&host, &sessions) {
            Err(e) if server::remote_url().is_none() || e.contains("unknown rpc command") => {
                Ok(self.others(&host, &sessions))
            }
            answer => answer,
        };
        self.control.take(answer, now);
        self.control.add_to(&mut snap, "control plane", now);
        if let Some((tasks, checked)) = collect_tasks(tasks(), &mut snap.warnings) {
            (snap.autonomy, snap.stale_worktrees) =
                summarize_tasks(&tasks, checked, now, snap.stale_after_secs);
        }
        snap.summary()
    }

    /// The usage of every configured host but `viewer`, which adds its own.
    /// `sessions` are the ones `viewer` has logs of: a session moved between
    /// hosts has its log on both, so its samples come whole, for `viewer` to
    /// deduplicate, and all others as totals.
    ///
    /// Hosts are runtime settings, never a compiled-in pool. Missing binaries,
    /// old protocols and unreachable hosts remain visible as partial coverage,
    /// and a host that answered before keeps what it said then. Each is asked
    /// only when its last answer isn't recent, so pickers share them.
    pub fn others(&mut self, viewer: &str, sessions: &BTreeSet<&str>) -> Snapshot {
        let now = rex::now();
        let mut snap = Snapshot {
            fetched: now,
            ..Snapshot::default()
        };
        let config = match config::read() {
            Ok(config) => config,
            Err(e) => {
                snap.warnings.push(e);
                return snap;
            }
        };
        let me = rex::local_label();
        let mut names: BTreeSet<String> = config.hosts.into_iter().collect();
        names.insert(me.clone());
        names.retain(|h| h != "config" && h != viewer);
        let due = |h: &&String| self.hosts.get(*h).is_none_or(|held| held.due(now));
        let answers: Vec<_> = thread::scope(|scope| {
            let jobs: Vec<_> = names
                .iter()
                .filter(due)
                .map(|h| (h, (*h != me).then(|| scope.spawn(move || remote(h)))))
                .collect();
            jobs.into_iter()
                .map(|(h, job)| (h, job.map(thread::ScopedJoinHandle::join)))
                .collect()
        });
        for (host, answer) in answers {
            let answer = match answer {
                None => Ok(self.local(&config.usage, &me, now)),
                Some(answer) => answer.unwrap_or_else(|_| Err("collector failed".into())),
            };
            self.hosts
                .entry(host.clone())
                .or_default()
                .take(answer, now);
        }
        for host in &names {
            self.hosts[host].add_to(&mut snap, host, now);
        }
        snap.samples.retain(|s| s.at >= now.saturating_sub(PERIOD));
        for sample in &mut snap.samples {
            if sample.cost.is_none() {
                sample.cost = estimate(
                    &sample.tokens,
                    &sample.model,
                    &sample.provider,
                    &config.usage.rates,
                );
            }
        }
        snap.total_but(sessions);
        snap
    }
}

/// The control-plane task list for autonomy and stale-worktree metrics.
/// Prefers `snapshot`, `switchyard-server`'s reconciled one (which carries live
/// status and verified `worktree_left` / `dirty_count` / `branch_merged`),
/// falling back to the local registry on the control-plane host.
fn collect_tasks(
    snapshot: Result<Value, String>,
    warnings: &mut Vec<String>,
) -> Option<(Vec<Value>, bool)> {
    match snapshot {
        Ok(snap) => {
            let checked = snap["tasks_checked"].as_bool().unwrap_or(false);
            if let Some(tasks) = snap["tasks"].as_array() {
                return Some((tasks.clone(), checked));
            }
            if let Some(err) = snap["tasks_error"].as_str().filter(|s| !s.is_empty()) {
                warnings.push(format!("tasks: {err}"));
            }
            None
        }
        Err(e) => {
            if !config::is_control_plane() {
                warnings.push(format!("tasks: {e}"));
                return None;
            }
            match crate::tasks::load_tasks() {
                Ok(tasks) => {
                    warnings.push(
                        "tasks: switchyard-server unavailable; stale worktree disk state unverified"
                            .into(),
                    );
                    Some((tasks, false))
                }
                Err(load_err) => {
                    warnings.push(format!("tasks: {load_err}"));
                    None
                }
            }
        }
    }
}

fn has_parent(task: &Value) -> bool {
    !string(task, "parent_window").is_empty() || !string(task, "parent_url").is_empty()
}

fn is_orphan(task: &Value) -> bool {
    task["orphan"].as_bool() == Some(true) || task["ended_reason"].as_str() == Some("orphaned")
}

/// Aggregate rolling 7-day parent-to-child nudge / clean-settle metrics per
/// `(profile, harness, model)` and list stale or abandoned worktrees from
/// `tasks`.
///
/// When `checked` is true, `tasks` comes from a reconciled server snapshot so
/// `worktree_left` positively confirms leftover worktrees on disk.
#[must_use]
pub fn summarize_tasks(
    tasks: &[Value],
    checked: bool,
    now: u64,
    stale_after_secs: u64,
) -> (Vec<Autonomy>, Vec<StaleWorktree>) {
    let cutoff = now.saturating_sub(PERIOD);
    let mut autonomy: BTreeMap<(String, String, String), Autonomy> = BTreeMap::new();
    let mut stale = Vec::new();
    for t in tasks {
        record_autonomy(t, cutoff, &mut autonomy);
        if let Some(w) = stale_worktree(t, checked, now, stale_after_secs) {
            stale.push(w);
        }
    }
    stale.sort_by(|a, b| {
        b.age_secs
            .cmp(&a.age_secs)
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.project.cmp(&b.project))
            .then_with(|| a.branch.cmp(&b.branch))
    });
    (autonomy.into_values().collect(), stale)
}

fn record_autonomy(t: &Value, cutoff: u64, out: &mut BTreeMap<(String, String, String), Autonomy>) {
    if is_orphan(t) {
        return;
    }
    let harness = string(t, "harness");
    if harness.is_empty() {
        return;
    }
    let nudges = number(t, "nudge_count");
    if !has_parent(t) && nudges == 0 {
        return;
    }
    let at = t["ended_at"]
        .as_u64()
        .or_else(|| t["settled_at"].as_u64().filter(|&n| n > 0))
        .or_else(|| t["status_at"].as_u64().filter(|&n| n > 0))
        .unwrap_or_else(|| number(t, "created_at"));
    if at < cutoff {
        return;
    }
    let profile = string(t, "profile");
    let model = string(t, "model");
    let entry = out
        .entry((profile.clone(), harness.clone(), model.clone()))
        .or_insert_with(|| Autonomy {
            profile,
            harness,
            model,
            ..Autonomy::default()
        });
    entry.tasks += 1;
    entry.nudges = entry.nudges.saturating_add(nudges);
    if nudges > 0 {
        entry.nudged_tasks += 1;
    }
    let host = string(t, "host");
    if !host.is_empty() {
        union(&mut entry.hosts, &[host]);
    }
    if t["ended_at"].as_u64().is_some() {
        match t["ended_reason"].as_str() {
            Some("suspended") => {}
            Some("merged" | "archived") => {
                entry.settled += 1;
                if nudges == 0 {
                    entry.clean_settles += 1;
                }
            }
            _ => {
                entry.settled += 1;
            }
        }
    } else {
        let status = t["status"].as_str().unwrap_or("");
        let has_settled =
            t["settled_at"].as_u64().is_some_and(|n| n > 0) || matches!(status, "idle" | "done");
        if !matches!(status, "working" | "scheduled") && has_settled {
            entry.settled += 1;
            if nudges == 0 && !matches!(status, "error" | "blocked") {
                entry.clean_settles += 1;
            }
        }
    }
}

fn stale_worktree(
    t: &Value,
    checked: bool,
    now: u64,
    stale_after_secs: u64,
) -> Option<StaleWorktree> {
    if t["in_place"].as_bool() == Some(true) {
        return None;
    }
    let worktree = string(t, "worktree");
    let repo = string(t, "repo");
    if worktree.is_empty() || worktree.trim_end_matches('/') == repo.trim_end_matches('/') {
        return None;
    }
    let left = t["worktree_left"].as_bool() == Some(true);
    let (reason, age_secs) = if let Some(ended_at) = t["ended_at"].as_u64() {
        let last = if ended_at > 0 {
            ended_at
        } else {
            number(t, "created_at")
        };
        let age = now.saturating_sub(last);
        match t["ended_reason"].as_str() {
            Some("orphaned") if left || !checked => ("orphaned", age),
            Some("tab closed" | "session closed") if left => ("abandoned", age),
            Some("suspended") if (left || !checked) && age >= stale_after_secs => {
                ("suspended", age)
            }
            _ => return None,
        }
    } else {
        let status = t["status"].as_str().unwrap_or("");
        if matches!(status, "working" | "scheduled") {
            return None;
        }
        let last = t["status_at"]
            .as_u64()
            .filter(|&n| n > 0)
            .or_else(|| t["settled_at"].as_u64().filter(|&n| n > 0))
            .unwrap_or_else(|| number(t, "created_at"));
        if last == 0 {
            return None;
        }
        let age = now.saturating_sub(last);
        if age < stale_after_secs {
            return None;
        }
        ("idle", age)
    };
    Some(StaleWorktree {
        profile: string(t, "profile"),
        host: string(t, "host"),
        project: string(t, "project"),
        name: string(t, "name"),
        branch: string(t, "branch"),
        worktree,
        reason: reason.into(),
        age_secs,
        dirty: t["dirty_count"].as_u64(),
        merged: string(t, "branch_merged"),
    })
}

/// Add the quotas of each llm-usage file `settings` names to `snap`, or a
/// warning for each that can't be read.
fn add_quota_files(settings: &Settings, host: &str, snap: &mut Snapshot) {
    for mut source in settings
        .quotas
        .clone()
        .unwrap_or_else(|| vec![default_quota()])
    {
        if settings.quotas.is_none() {
            source.account = format!("unmapped account on {host}");
        }
        match fs::read_to_string(expand(&source.path)) {
            Ok(text) => match parse_quota(&text, &source, host) {
                Ok(quotas) => snap.quotas.extend(quotas),
                Err(e) => snap
                    .warnings
                    .push(format!("{host}: quota {}: {e}", source.account)),
            },
            Err(e) => snap
                .warnings
                .push(format!("{host}: quota {}: {e}", source.account)),
        }
    }
}

fn files(root: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    // Do not follow symlinks: profile boundaries must stay explicit.
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files(&entry.path(), out)?;
        } else if kind.is_file() && entry.path().extension().is_some_and(|e| e == "jsonl") {
            out.push(entry.path());
        }
    }
    Ok(())
}

/// The quotas in llm-usage's JSON `text` from `source` on `host`.
///
/// # Errors
///
/// Fails when `text` isn't JSON, isn't schema version 2, or has no
/// providers.
pub fn parse_quota(text: &str, source: &QuotaSource, host: &str) -> Result<Vec<Quota>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if v["schema_version"] != 2 {
        return Err("unsupported llm-usage schema (expected 2)".into());
    }
    let providers = v["providers"].as_array().ok_or("missing providers")?;
    Ok(providers
        .iter()
        .map(|p| Quota {
            account: source.account.clone(),
            profile: source.profile.clone(),
            provider: string(p, "provider"),
            plan: string(p, "plan"),
            status: if p["available"] == false {
                "unavailable".into()
            } else if p["display"]["exhausted"] == true {
                "exhausted".into()
            } else {
                string(p, "status")
            },
            fetched: p["fetched_at"]
                .as_u64()
                .unwrap_or_else(|| number(&v, "fetched_at")),
            windows: p["windows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| Window {
                    label: string(w, "label"),
                    used: finite(&w["used_percent"]),
                    reset: w["reset_at"].as_u64(),
                    status: if w["limit_reached"] == true {
                        "limit reached".into()
                    } else {
                        string(w, "status")
                    },
                })
                .collect(),
            credits: p
                .get("credits")
                .filter(|c| !c.is_null())
                .map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_string)),
            hosts: vec![host.into()],
        })
        .collect())
}

fn parse_log(
    path: &Path,
    source: &SessionSource,
    host: &str,
) -> std::io::Result<(Vec<Sample>, Vec<Quota>, usize)> {
    let file = fs::File::open(path)?;
    // Antigravity's log is `brain/CONVERSATION/.system_generated/logs/transcript.jsonl`.
    let named = if source.harness == "agy" {
        path.ancestors().nth(3)
    } else {
        Some(path)
    };
    let mut parser = LogParser::new(
        source,
        host,
        named
            .and_then(|p| p.file_stem())
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
    );
    let mut bad = 0;
    for line in BufReader::new(file).lines() {
        let line = line?;
        match serde_json::from_str::<Value>(&line) {
            Ok(v) => parser.push(&v),
            Err(_) => bad += 1,
        }
    }
    Ok((parser.samples, parser.quota.into_iter().collect(), bad))
}

struct LogParser<'a> {
    source: &'a SessionSource,
    host: &'a str,
    session: String,
    model: String,
    previous: Tokens,
    samples: Vec<Sample>,
    quota: Option<Quota>,
}

impl<'a> LogParser<'a> {
    fn new(source: &'a SessionSource, host: &'a str, session: String) -> Self {
        Self {
            source,
            host,
            session,
            model: "unknown".into(),
            previous: Tokens::default(),
            samples: Vec::new(),
            quota: None,
        }
    }

    fn push(&mut self, v: &Value) {
        let harness = self.source.harness.as_str();
        if harness == "pi"
            && v["type"] == "session"
            && let Some(id) = v["id"].as_str()
        {
            self.session = id.into();
        }
        if harness == "codex" {
            self.push_codex(v);
            return;
        }
        if harness == "agy" {
            self.push_agy(v);
            return;
        }
        let m = &v["message"];
        let u = &m["usage"];
        if m["role"] != "assistant" || !u.is_object() || m["model"] == "<synthetic>" {
            return;
        }
        let (tokens, id, provider, cost) = if harness == "pi" {
            let cost = finite(&u["cost"]["total"])
                .filter(|c| *c > 0.0 || u["cost"]["totalFromProvider"] == true);
            (
                Tokens {
                    input: number(u, "input"),
                    output: number(u, "output"),
                    cache_read: number(u, "cacheRead"),
                    cache_write: number(u, "cacheWrite"),
                },
                string(v, "id"),
                string(m, "provider"),
                cost,
            )
        } else {
            self.session = v["sessionId"].as_str().unwrap_or(&self.session).to_string();
            (
                Tokens {
                    input: number(u, "input_tokens"),
                    output: number(u, "output_tokens"),
                    cache_read: number(u, "cache_read_input_tokens"),
                    cache_write: number(u, "cache_creation_input_tokens"),
                },
                string(m, "id"),
                "anthropic".into(),
                finite(&v["costUSD"]),
            )
        };
        if id.is_empty() || tokens.total() == 0 {
            return;
        }
        self.sample(
            format!("{}:{id}", self.session),
            string(m, "model"),
            provider,
            timestamp(&v["timestamp"]),
            tokens,
            cost,
        );
    }

    /// An Antigravity step: a model response with its own token counts,
    /// numbered within the conversation. It runs every model under the
    /// Antigravity plan, so that is the provider.
    fn push_agy(&mut self, v: &Value) {
        if v["type"] != "PLANNER_RESPONSE" {
            return;
        }
        let Some(step) = v["step_index"].as_u64() else {
            return;
        };
        let tokens = Tokens {
            input: number(v, "input_tokens"),
            output: number(v, "output_tokens"),
            cache_read: number(v, "cache_read_tokens"),
            cache_write: 0,
        };
        if tokens.total() == 0 {
            return;
        }
        self.sample(
            format!("{}:{step}", self.session),
            v["model"].as_str().unwrap_or("unknown").into(),
            "antigravity".into(),
            timestamp(&v["created_at"]),
            tokens,
            None,
        );
    }

    /// A Codex log line: its session, model, rate limits and token counts.
    fn push_codex(&mut self, v: &Value) {
        let p = &v["payload"];
        if v["type"] == "session_meta"
            && let Some(id) = p["id"].as_str()
        {
            self.session = id.into();
        }
        if v["type"] == "turn_context" {
            self.model = p["model"].as_str().unwrap_or("unknown").into();
        }
        if v["type"] != "event_msg" || p["type"] != "token_count" {
            return;
        }
        let limits = &p["rate_limits"];
        if limits.is_object() {
            self.quota = Some(self.codex_quota(limits, &v["timestamp"]));
        }
        let u = &p["info"]["total_token_usage"];
        if !u.is_object() {
            return;
        }
        let cumulative = Tokens {
            input: number(u, "input_tokens").saturating_sub(number(u, "cached_input_tokens")),
            output: number(u, "output_tokens"),
            cache_read: number(u, "cached_input_tokens"),
            cache_write: number(u, "cache_write_input_tokens"),
        };
        let tokens = cumulative.delta(&self.previous);
        let id = format!(
            "{}:{}:{}/{}/{}/{}",
            self.session,
            v["timestamp"],
            cumulative.input,
            cumulative.output,
            cumulative.cache_read,
            cumulative.cache_write
        );
        self.previous = cumulative;
        if tokens.total() > 0 {
            self.sample(
                id,
                self.model.clone(),
                "openai".into(),
                timestamp(&v["timestamp"]),
                tokens,
                None,
            );
        }
    }

    /// The quota a Codex `token_count` event's `rate_limits` give, as of
    /// `at`.
    fn codex_quota(&self, limits: &Value, at: &Value) -> Quota {
        let windows = [("primary", "primary"), ("secondary", "secondary")]
            .into_iter()
            .filter_map(|(key, label)| {
                let w = &limits[key];
                w.is_object().then(|| Window {
                    label: w["window_minutes"]
                        .as_u64()
                        .map_or_else(|| label.into(), |m| format!("{m}m")),
                    used: finite(&w["used_percent"]),
                    reset: w["resets_at"].as_u64(),
                    status: "ok".into(),
                })
            })
            .collect();
        let credits = &limits["credits"];
        let balance = credits["balance"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n >= 0.0)
            .or_else(|| finite(&credits["balance"]));
        Quota {
            account: self.source.account.clone(),
            profile: self.source.profile.clone(),
            provider: limits["limit_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("codex")
                .into(),
            plan: string(limits, "plan_type"),
            status: "ok".into(),
            fetched: timestamp(at),
            windows,
            credits: if credits["unlimited"] == true {
                Some("unlimited".into())
            } else {
                balance.map(|n| format!("{n:.4}"))
            },
            hosts: vec![self.host.into()],
        }
    }

    fn sample(
        &mut self,
        id: String,
        model: String,
        provider: String,
        at: u64,
        tokens: Tokens,
        cost: Option<f64>,
    ) {
        self.samples.push(Sample {
            id,
            harness: self.source.harness.clone(),
            account: self.source.account.clone(),
            profile: self.source.profile.clone(),
            model,
            provider,
            at,
            tokens,
            cost,
            hosts: vec![self.host.into()],
        });
    }
}

fn estimate(tokens: &Tokens, model: &str, provider: &str, rates: &[Rate]) -> Option<f64> {
    let r = rates
        .iter()
        .filter(|r| r.model == model && (r.provider.is_empty() || r.provider == provider))
        .max_by_key(|r| !r.provider.is_empty())?;
    let prices = [r.input?, r.output?, r.cache_read?, r.cache_write?];
    if prices.iter().any(|p| !p.is_finite() || *p < 0.0) {
        return None;
    }
    Some(
        (approx(tokens.input) * prices[0]
            + approx(tokens.output) * prices[1]
            + approx(tokens.cache_read) * prices[2]
            + approx(tokens.cache_write) * prices[3])
            / 1_000_000.0,
    )
}

/// A token count as f64 for a cost estimate.
// Counts past 2^53 would round, but no log holds that many tokens, and an
// estimate in dollars has no use for that precision anyway.
#[allow(clippy::cast_precision_loss)]
fn approx(tokens: u64) -> f64 {
    tokens as f64
}

fn union(a: &mut Vec<String>, b: &[String]) {
    a.extend_from_slice(b);
    a.sort();
    a.dedup();
}

impl Snapshot {
    pub fn dedup(&mut self) {
        let mut samples: BTreeMap<(String, String, String), Sample> = BTreeMap::new();
        for s in self.samples.drain(..) {
            let key = (s.harness.clone(), s.account.clone(), s.id.clone());
            if let Some(old) = samples.get_mut(&key) {
                let mut hosts = old.hosts.clone();
                union(&mut hosts, &s.hosts);
                // Claude emits the same request with multiple content blocks.
                // The largest counter is the completed request, not new spend.
                if s.tokens.total() > old.tokens.total()
                    || (s.tokens.total() == old.tokens.total()
                        && old.cost.is_none()
                        && s.cost.is_some())
                {
                    *old = s;
                }
                old.hosts = hosts;
            } else {
                samples.insert(key, s);
            }
        }
        self.samples = samples.into_values().collect();
        let mut quotas: BTreeMap<(String, String), Quota> = BTreeMap::new();
        for q in self.quotas.drain(..) {
            let key = (q.account.clone(), q.provider.clone());
            if let Some(old) = quotas.get_mut(&key) {
                let mut hosts = old.hosts.clone();
                union(&mut hosts, &q.hosts);
                if q.fetched > old.fetched {
                    *old = q;
                }
                old.hosts = hosts;
            } else {
                quotas.insert(key, q);
            }
        }
        self.quotas = quotas.into_values().collect();
        self.warnings.sort();
        self.warnings.dedup();
    }

    #[must_use]
    pub fn totals(&self) -> Vec<Total> {
        let key = |t: &Total| {
            (
                t.profile.clone(),
                t.account.clone(),
                t.harness.clone(),
                t.provider.clone(),
                t.model.clone(),
            )
        };
        let mut totals: BTreeMap<_, Total> =
            self.totals.iter().map(|t| (key(t), t.clone())).collect();
        for s in &self.samples {
            let new = Total {
                profile: s.profile.clone(),
                account: s.account.clone(),
                harness: s.harness.clone(),
                provider: s.provider.clone(),
                model: s.model.clone(),
                ..Total::default()
            };
            let t = totals.entry(key(&new)).or_insert(new);
            t.tokens.add(&s.tokens);
            t.requests += 1;
            union(&mut t.hosts, &s.hosts);
            if let Some(cost) = s.cost {
                t.cost += cost;
            } else {
                t.unpriced += 1;
            }
        }
        totals.into_values().collect()
    }

    /// Turn the samples into totals, but for those of `sessions`.
    fn total_but(&mut self, sessions: &BTreeSet<&str>) {
        self.dedup();
        let shared;
        (shared, self.samples) = std::mem::take(&mut self.samples)
            .into_iter()
            .partition(|s| sessions.contains(s.session()));
        self.totals = self.totals();
        self.samples = shared;
    }

    /// Aggregate after deduplication; samples from every host must be present.
    #[must_use]
    pub fn summary(mut self) -> Summary {
        self.dedup();
        Summary {
            fetched: self.fetched,
            totals: self.totals(),
            quotas: self.quotas,
            autonomy: self.autonomy,
            stale_worktrees: self.stale_worktrees,
            stale_after_secs: self.stale_after_secs,
            warnings: self.warnings,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Total {
    pub profile: String,
    pub account: String,
    pub harness: String,
    pub provider: String,
    pub model: String,
    pub tokens: Tokens,
    pub requests: usize,
    pub cost: f64,
    pub unpriced: usize,
    pub hosts: Vec<String>,
}

/// Bound the entire remote command, not only SSH's connection handshake.
/// Only sanitized accounting JSON crosses the connection, never raw logs.
fn remote(host: &str) -> Result<Snapshot, String> {
    let mut child = rex::ssh(host)
        .arg("PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:/etc/profiles/per-user/$(id -un)/bin:$PATH\" sh -c 'exec switchyard usage --local'")
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().ok_or("no collector output")?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader
                    .join()
                    .map_err(|_| "collector reader failed")?
                    .map_err(|e| e.to_string())?;
                if !status.success() {
                    return Err(
                        "usage collector unavailable (install matching Switchyard on this host)"
                            .into(),
                    );
                }
                if bytes.len() > 32 * 1024 * 1024 {
                    return Err("usage collector response too large".into());
                }
                return serde_json::from_slice(&bytes)
                    .map_err(|_| "incompatible usage collector response".into());
            }
            Ok(None) if started.elapsed() < Duration::from_secs(30) => {
                thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("usage collector timed out/unreachable".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source(harness: &str) -> SessionSource {
        SessionSource {
            harness: harness.into(),
            account: "work".into(),
            profile: "work".into(),
            path: String::new(),
        }
    }

    #[test]
    fn timestamps_accept_cli_and_pi_formats() {
        assert_eq!(timestamp(&json!("2026-11-10T19:14:46.503Z")), 1_794_338_086);
        assert_eq!(timestamp(&json!(1_794_338_086_503_u64)), 1_794_338_086);
        assert_eq!(timestamp(&json!("not a date")), 0);
    }

    #[test]
    fn agy_steps_count_once_per_model_response() {
        let src = source("agy");
        let mut parser = LogParser::new(&src, "mac", "conversation".into());
        for line in [
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-11-21T14:39:11Z","content":"<USER_REQUEST>\nPRIVATE\n</USER_REQUEST>"}"#,
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-21T14:39:11Z","model":"gemini-3.8-flash-low","input_tokens":8761,"cache_read_tokens":0,"output_tokens":34,"tool_calls":[{"name":"run_command","args":{"CommandLine":"\"ls\""}}]}"#,
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-11-21T14:39:13Z","content":"Command exited with code 0."}"#,
            r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-11-21T14:39:13Z","model":"gemini-3.8-flash-low","input_tokens":2164,"cache_read_tokens":6720,"output_tokens":1,"content":"Done"}"#,
        ] {
            parser.push(&serde_json::from_str(line).unwrap());
        }
        let s = &parser.samples;
        assert_eq!(s.len(), 2);
        assert_eq!(s[1].id, "conversation:3");
        assert_eq!(s[1].model, "gemini-3.8-flash-low");
        assert_eq!(s[1].provider, "antigravity");
        assert_eq!(
            (
                s[1].tokens.input,
                s[1].tokens.cache_read,
                s[1].tokens.output
            ),
            (2164, 6720, 1)
        );
        assert_eq!(s[1].at, 1_795_271_953);
    }

    #[test]
    fn claude_blocks_and_copied_host_logs_are_not_added_twice() {
        let src = source("claude");
        let mut parser = LogParser::new(&src, "mac", "file".into());
        for output in [10, 30] {
            parser.push(&json!({"type":"assistant", "sessionId":"session", "timestamp":"2026-11-10T19:00:00Z",
                "message":{"id":"request", "role":"assistant", "model":"opus", "content":"PRIVATE PROMPT MUST NOT LEAVE HOST", "usage":{
                    "input_tokens":100,"output_tokens":output,"cache_read_input_tokens":200,"cache_creation_input_tokens":40}}}));
        }
        let mut copy = parser.samples[1].clone();
        copy.hosts = vec!["linux".into()];
        let mut snap = Snapshot {
            samples: parser.samples,
            ..Snapshot::default()
        };
        snap.samples.push(copy);
        snap.dedup();
        let totals = snap.totals();
        assert_eq!(snap.samples.len(), 1);
        assert_eq!(totals[0].tokens.total(), 370);
        assert_eq!(totals[0].hosts, ["linux", "mac"]);
        assert_eq!(totals[0].unpriced, 1);
        assert!(
            !serde_json::to_string(&snap)
                .unwrap()
                .contains("PRIVATE PROMPT")
        );
    }

    #[test]
    fn summary_aggregates_samples_into_one_total_per_model() {
        let src = source("claude");
        let mut parser = LogParser::new(&src, "mac", "file".into());
        for i in 0..500 {
            parser.push(&json!({"type":"assistant", "sessionId":"session", "timestamp":"2026-11-10T19:00:00Z",
                "message":{"id":format!("request-{i}"), "role":"assistant", "model":"opus", "usage":{
                    "input_tokens":1,"output_tokens":1,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}));
        }
        let mut snap = Snapshot {
            samples: parser.samples,
            ..Snapshot::default()
        };
        // A copied log on another host repeats every request.
        let copies: Vec<_> = snap
            .samples
            .iter()
            .cloned()
            .map(|mut s| {
                s.hosts = vec!["linux".into()];
                s
            })
            .collect();
        snap.samples.extend(copies);
        let raw = serde_json::to_string(&snap).unwrap().len();
        let summary = snap.summary();
        assert_eq!(summary.totals.len(), 1);
        assert_eq!(summary.totals[0].requests, 500);
        assert_eq!(summary.totals[0].tokens.total(), 1000);
        assert_eq!(summary.totals[0].hosts, ["linux", "mac"]);
        assert!(serde_json::to_string(&summary).unwrap().len() * 100 < raw);
    }

    #[test]
    fn totals_from_the_server_give_the_same_figures_as_every_sample() {
        let sample = |host: &str, id: &str, output: u64| Sample {
            id: id.into(),
            harness: "claude".into(),
            account: "a".into(),
            profile: "personal".into(),
            model: "opus".into(),
            provider: "anthropic".into(),
            at: 1,
            tokens: Tokens {
                output,
                ..Tokens::default()
            },
            cost: None,
            hosts: vec![host.into()],
        };
        // `moved` has a log on both hosts, longer where it went on.
        let own = vec![sample("mac", "s:1", 5), sample("mac", "moved:1", 7)];
        let mut work = sample("linux", "w:1", 50);
        work.profile = "work".into();
        let theirs = vec![
            sample("linux", "moved:1", 7),
            sample("linux", "moved:2", 11),
            sample("linux", "t:1", 100),
            work,
        ];
        let snap = |samples: &[Sample]| Snapshot {
            samples: samples.to_vec(),
            ..Snapshot::default()
        };
        let sessions = own.iter().map(Sample::session).collect();
        let mut others = snap(&theirs);
        others.total_but(&sessions);
        assert_eq!(others.samples.len(), 2);
        let mut merged = snap(&own);
        let held = Held {
            snap: others,
            ..Held::default()
        };
        held.add_to(&mut merged, "server", 1);
        let merged = merged.summary();
        let all = snap(&[own, theirs].concat()).summary();
        assert_eq!(merged.totals.len(), 2);
        assert_eq!(json!(merged.totals), json!(all.totals));
    }

    #[test]
    fn a_host_that_stops_answering_keeps_its_figures_and_says_so() {
        let answer = Snapshot {
            fetched: 2800,
            quotas: vec![Quota {
                account: "a".into(),
                profile: "personal".into(),
                provider: "claude-code".into(),
                plan: String::new(),
                status: "ok".into(),
                fetched: 1,
                windows: Vec::new(),
                credits: None,
                hosts: vec!["mac".into()],
            }],
            ..Snapshot::default()
        };
        let mut held = Held::default();
        let shown = |held: &Held| {
            let mut snap = Snapshot::default();
            held.add_to(&mut snap, "mac", 10_000);
            (snap.quotas.len(), snap.warnings)
        };
        held.take(Err("unreachable".into()), 1000);
        assert_eq!(
            shown(&held),
            (0, vec!["mac: unreachable; not counted".into()])
        );
        held.take(Ok(answer), 2800);
        assert_eq!(shown(&held), (1, vec![]));
        held.take(Err("unreachable".into()), 9000);
        assert!(!held.due(9000 + RECENT) && held.due(9000 + RETRY));
        assert_eq!(
            shown(&held),
            (1, vec!["mac: unreachable; figures from 120m ago".into()])
        );
    }

    #[test]
    fn pi_zero_placeholder_is_not_a_free_request() {
        let src = source("pi");
        let mut parser = LogParser::new(&src, "mac", "file".into());
        parser.push(&json!({"type":"session", "id":"session"}));
        for (id, cost, reported) in [("a", 0.0, false), ("b", 0.0, true), ("c", 0.25, false)] {
            parser.push(&json!({"type":"message", "id":id,"timestamp":"2026-11-10T19:00:00Z", "message":{
                "role":"assistant","model":"model","provider":"provider", "usage":{"input":10,"output":20,
                "cacheRead":30,"cacheWrite":40,"reasoning":10,"totalTokens":100,
                "cost":{"total":cost,"totalFromProvider":reported}}}}));
        }
        assert_eq!(parser.samples[0].tokens.total(), 100); // reasoning is already in output
        assert!(parser.samples[0].cost.is_none());
        assert_eq!(parser.samples[1].cost, Some(0.0));
        assert_eq!(parser.samples[2].cost, Some(0.25));
    }

    #[test]
    fn codex_uses_cumulative_deltas_not_repeated_last_turns() {
        let src = source("codex");
        let mut parser = LogParser::new(&src, "linux", "file".into());
        parser.push(&json!({"type":"session_meta", "payload":{"id":"session"}}));
        parser.push(&json!({"type":"turn_context", "payload":{"model":"gpt"}}));
        for (input, cached, output) in [(100, 80, 10), (100, 80, 10), (150, 100, 20)] {
            parser.push(&json!({"type":"event_msg", "timestamp":"2026-11-10T19:00:00Z", "payload":{
                "type":"token_count", "info":{"total_token_usage":{"input_tokens":input,"cached_input_tokens":cached,
                "output_tokens":output,"reasoning_output_tokens":5}}, "rate_limits":{"limit_id":"codex", "plan_type":"team",
                "primary":{"used_percent":50,"window_minutes":300,"resets_at":1_794_350_000},
                "credits":{"unlimited":false,"balance":"1324.062595"}}}}));
        }
        assert_eq!(parser.samples.len(), 2);
        let snap = Snapshot {
            samples: parser.samples,
            ..Snapshot::default()
        };
        let total = &snap.totals()[0];
        assert_eq!(total.tokens.total(), 170);
        assert_eq!(total.tokens.input, 50); // cached input is a subset, not extra tokens
        assert_eq!(total.model, "gpt");
        let quota = parser.quota.unwrap();
        assert_eq!(quota.credits.as_deref(), Some("1324.0626"));
        assert_eq!(quota.windows[0].used, Some(50.0));
    }

    #[test]
    fn quota_uses_latest_account_snapshot_not_sum_or_first_host() {
        let src = QuotaSource {
            path: String::new(),
            account: "work".into(),
            profile: "work".into(),
        };
        let text = json!({"schema_version":2,"fetched_at":100,"providers":[{"provider":"codex","status":"ok",
            "windows":[{"label":"5h","used_percent":50,"reset_at":200,"status":"ok"}]}]})
        .to_string();
        let mut quotas = parse_quota(&text, &src, "mac").unwrap();
        let mut newer = quotas[0].clone();
        newer.fetched = 150;
        newer.windows[0].used = Some(60.0);
        newer.hosts = vec!["linux".into()];
        quotas.push(newer);
        let mut other = quotas[0].clone();
        other.account = "personal".into();
        quotas.push(other);
        let mut snap = Snapshot {
            quotas,
            ..Snapshot::default()
        };
        snap.dedup();
        assert_eq!(snap.quotas.len(), 2);
        let work = snap.quotas.iter().find(|q| q.account == "work").unwrap();
        assert_eq!(work.windows[0].used, Some(60.0));
        assert_eq!(work.hosts, ["linux", "mac"]);
        assert!(parse_quota(r#"{"schema_version":3}"#, &src, "mac").is_err());
    }

    #[test]
    fn rates_require_exact_models_and_all_token_categories() {
        let tokens = Tokens {
            input: 1_000_000,
            output: 100_000,
            cache_read: 1_000_000,
            cache_write: 100_000,
        };
        let rate = Rate {
            model: "model".into(),
            input: Some(1.0),
            output: Some(10.0),
            cache_read: Some(0.1),
            cache_write: Some(2.0),
            ..Rate::default()
        };
        assert_eq!(
            estimate(&tokens, "model", "provider", std::slice::from_ref(&rate)),
            Some(2.3)
        );
        assert!(
            estimate(
                &tokens,
                "new-model",
                "provider",
                std::slice::from_ref(&rate)
            )
            .is_none()
        );
        assert!(
            estimate(
                &tokens,
                "model",
                "provider",
                &[Rate {
                    cache_read: None,
                    ..rate
                }]
            )
            .is_none()
        );
    }

    #[test]
    fn counter_reset_does_not_underflow() {
        let before = Tokens {
            input: 100,
            ..Tokens::default()
        };
        let after = Tokens {
            input: 20,
            ..Tokens::default()
        };
        assert_eq!(after.delta(&before).input, 20);
    }

    #[test]
    fn settings_accept_explicit_empty_sources_and_do_not_select_other_profiles() {
        let c: config::Config = toml::from_str("[usage]\nsessions=[]\nquotas=[]").unwrap();
        let snap = Collector::default().local(&c.usage, "test-host", 1_794_338_086);
        assert!(snap.samples.is_empty() && snap.quotas.is_empty() && snap.warnings.is_empty());
    }

    #[test]
    fn missing_log_directory_is_not_a_warning() {
        let source = SessionSource {
            harness: "claude".into(),
            path: "/nonexistent/switchyard-test/projects".into(),
            account: "personal".into(),
            profile: "personal".into(),
        };
        let settings = Settings {
            sessions: Some(vec![source]),
            quotas: Some(vec![]),
            rates: vec![],
            stale_worktree_hours: None,
        };
        let snap = Collector::default().local(&settings, "test-host", 1_794_338_086);
        assert!(snap.samples.is_empty() && snap.warnings.is_empty());
    }

    #[test]
    fn summarize_tasks_computes_nudges_and_clean_settle_rate() {
        let now = 1_800_000_000_u64;
        let tasks = vec![
            // Clean merged child on agy
            json!({
                "host": "omarchy", "profile": "personal", "harness": "agy",
                "model": "gemini-4-neon-high", "parent_window": "w-p",
                "created_at": now - 3600, "ended_at": now - 1000, "ended_reason": "merged",
            }),
            // Nudged merged child on agy (2 nudges)
            json!({
                "host": "miller", "profile": "personal", "harness": "agy",
                "model": "gemini-4-neon-high", "parent_url": "http://127.0.0.1/cb",
                "created_at": now - 7200, "ended_at": now - 2000, "ended_reason": "merged",
                "nudge_count": 2,
            }),
            // Discarded child on agy (0 nudges, not clean)
            json!({
                "host": "omarchy", "profile": "personal", "harness": "agy",
                "model": "gemini-4-neon-high", "parent_window": "w-p",
                "created_at": now - 5000, "ended_at": now - 4000, "ended_reason": "discarded",
            }),
            // Open working child on agy (not counted in settled yet, but its nudge counts)
            json!({
                "host": "omarchy", "profile": "personal", "harness": "agy",
                "model": "gemini-4-neon-high", "parent_window": "w-p",
                "created_at": now - 600, "ended_at": null, "status": "working",
                "nudge_count": 1,
            }),
            // Standalone task with no nudges: excluded from child/nudged autonomy
            json!({
                "host": "omarchy", "profile": "personal", "harness": "agy",
                "model": "gemini-4-neon-high",
                "created_at": now - 3600, "ended_at": now - 1000, "ended_reason": "merged",
            }),
            // Standalone task that WAS nudged via message_task: included
            json!({
                "host": "drummer", "profile": "work", "harness": "claude", "model": "opus",
                "created_at": now - 3600, "ended_at": now - 500, "ended_reason": "archived",
                "nudge_count": 1,
            }),
            // Open settled child (done, 0 nudges): clean settle
            json!({
                "host": "drummer", "profile": "work", "harness": "claude", "model": "opus",
                "parent_window": "w-p", "created_at": now - 3600, "ended_at": null,
                "status": "done", "settled_at": now - 300,
            }),
            // Older than 7 days: excluded
            json!({
                "host": "omarchy", "profile": "personal", "harness": "agy",
                "model": "gemini-4-neon-high", "parent_window": "w-p",
                "created_at": now - PERIOD - 1000, "ended_at": now - PERIOD - 500,
                "ended_reason": "merged",
            }),
            // Orphan: excluded from autonomy
            json!({
                "host": "omarchy", "profile": "personal", "orphan": true,
                "created_at": now - 1000, "ended_at": now - 1000, "ended_reason": "orphaned",
            }),
        ];

        let (autonomy, _) = summarize_tasks(&tasks, true, now, STALE_WORKTREE);
        assert_eq!(autonomy.len(), 2);

        let agy = autonomy.iter().find(|a| a.harness == "agy").unwrap();
        assert_eq!(agy.tasks, 4);
        assert_eq!(agy.settled, 3);
        assert_eq!(agy.clean_settles, 1);
        assert_eq!(agy.nudges, 3);
        assert_eq!(agy.nudged_tasks, 2);
        assert_eq!(agy.hosts, vec!["miller", "omarchy"]);

        let claude = autonomy.iter().find(|a| a.harness == "claude").unwrap();
        assert_eq!(claude.tasks, 2);
        assert_eq!(claude.settled, 2);
        assert_eq!(claude.clean_settles, 1);
        assert_eq!(claude.nudges, 1);
        assert_eq!(claude.nudged_tasks, 1);
    }

    #[test]
    fn summarize_tasks_flags_abandoned_orphaned_suspended_and_idle_worktrees() {
        let now = 1_800_000_000_u64;
        let threshold = 48 * 3600;
        let tasks = vec![
            // Abandoned tab-closed worktree still on disk
            json!({
                "host": "drummer", "profile": "work", "project": "dataops",
                "name": "old-branch", "branch": "feature/old-branch",
                "repo": "/repo", "worktree": "/repo/.worktrees/old-branch",
                "ended_at": now - 3600, "ended_reason": "tab closed",
                "worktree_left": true, "dirty_count": 0, "branch_merged": "new",
            }),
            // Tab-closed on unreachable host (worktree_left absent while checked=true): skipped
            json!({
                "host": "m4-mbp", "profile": "personal", "project": "sys",
                "name": "unverified", "branch": "feature/unverified",
                "repo": "/repo", "worktree": "/repo/.worktrees/unverified",
                "ended_at": now - 90_000, "ended_reason": "tab closed",
            }),
            // Orphaned worktree still on disk
            json!({
                "host": "omarchy", "profile": "personal", "project": "switchyard",
                "name": "stray", "branch": "feature/stray",
                "repo": "/repo", "worktree": "/repo/.worktrees/stray",
                "orphan": true, "ended_at": now - 10_000, "ended_reason": "orphaned",
                "worktree_left": true, "dirty_count": 2, "branch_merged": "unmerged",
            }),
            // Suspended worktree older than threshold: stale
            json!({
                "host": "omarchy", "profile": "personal", "project": "switchyard",
                "name": "parked-old", "branch": "feature/parked-old",
                "repo": "/repo", "worktree": "/repo/.worktrees/parked-old",
                "ended_at": now - threshold - 100, "ended_reason": "suspended",
                "worktree_left": true, "dirty_count": 1, "branch_merged": "unmerged",
            }),
            // Recently suspended worktree: NOT stale yet
            json!({
                "host": "omarchy", "profile": "personal", "project": "switchyard",
                "name": "parked-fresh", "branch": "feature/parked-fresh",
                "repo": "/repo", "worktree": "/repo/.worktrees/parked-fresh",
                "ended_at": now - 3600, "ended_reason": "suspended",
                "worktree_left": true,
            }),
            // Open idle worktree older than threshold: stale
            json!({
                "host": "miller", "profile": "work", "project": "calc",
                "name": "forgotten", "branch": "feature/forgotten",
                "repo": "/repo", "worktree": "/repo/.worktrees/forgotten",
                "ended_at": null, "status": "idle", "status_at": now - threshold - 500,
                "dirty_count": 0, "branch_merged": "merged",
            }),
            // Open working task older than threshold: NOT stale
            json!({
                "host": "miller", "profile": "work", "project": "calc",
                "name": "active", "branch": "feature/active",
                "repo": "/repo", "worktree": "/repo/.worktrees/active",
                "ended_at": null, "status": "working", "status_at": now - threshold - 500,
            }),
            // In-place task (e.g. notes): NOT a worktree
            json!({
                "host": "omarchy", "profile": "personal", "project": "notes",
                "name": "daily", "branch": "", "in_place": true,
                "repo": "/notes", "worktree": "/notes",
                "ended_at": now - 90_000, "ended_reason": "tab closed", "worktree_left": true,
            }),
        ];

        let (_, stale) = summarize_tasks(&tasks, true, now, threshold);
        assert_eq!(stale.len(), 4);
        // Sorted oldest-first
        assert_eq!(stale[0].name, "forgotten");
        assert_eq!(stale[0].reason, "idle");
        assert_eq!(stale[0].merged, "merged");
        assert_eq!(stale[1].name, "parked-old");
        assert_eq!(stale[1].reason, "suspended");
        assert_eq!(stale[1].dirty, Some(1));
        assert_eq!(stale[2].name, "stray");
        assert_eq!(stale[2].reason, "orphaned");
        assert_eq!(stale[2].dirty, Some(2));
        assert_eq!(stale[3].name, "old-branch");
        assert_eq!(stale[3].reason, "abandoned");
    }
}
