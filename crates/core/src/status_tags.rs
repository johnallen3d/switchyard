//! Fast, deterministic status classification tags for Switchyard tasks.
//!
//! Computes compact coordinator-triage tags (`ready-to-wrap`,
//! `blocked-on-auth`, `stuck-in-clippy`, `needs-decision`, etc.) directly
//! from a task's live snapshot record and already-fetched transcript JSON —
//! with zero LLM calls and zero extra host round-trips — so coordinators
//! (`shepherd`, `marvin`) can triage many child tasks without pulling raw
//! transcripts into context.

use serde_json::Value;

use crate::transcript::{CheckRun, normalize_checks};
use crate::workers_ai::{TriageLabel, TriageResult, WorkersAiClient, build_triage_state};

/// Task is blocked waiting on login, 2FA, CAPTCHA, SSO, token, or SSH auth.
pub const BLOCKED_ON_AUTH: &str = "blocked-on-auth";
/// Agent pane is blocked on a non-auth, non-question terminal approval prompt.
pub const BLOCKED_ON_PROMPT: &str = "blocked-on-prompt";
/// Agent asked a question or hit a blocker requiring human/coordinator input.
pub const NEEDS_DECISION: &str = "needs-decision";
/// Agent pane reports an `error` state.
pub const ERROR: &str = "error";
/// Unresolved `clippy` failure or repeated `clippy` retry loop in current turn.
pub const STUCK_IN_CLIPPY: &str = "stuck-in-clippy";
/// Agent is stuck in a retry/error loop (detected by Clef-flash triage).
pub const STUCK_IN_LOOP: &str = "stuck-in-loop";
/// Unresolved non-clippy verification check failure (tests, fmt, build, flake).
pub const FAILING_CHECKS: &str = "failing-checks";
/// Agent is actively running.
pub const WORKING: &str = "working";
/// Agent is paused on a timer or background job (`wake`).
pub const SCHEDULED: &str = "scheduled";
/// Task is explicitly suspended (tab closed, worktree and session parked).
pub const SUSPENDED: &str = "suspended";
/// Settled task with completion evidence and no unresolved failures or blockers.
pub const READY_TO_WRAP: &str = "ready-to-wrap";
/// Transcript could not be loaded (e.g., freshly spawned or unreachable host).
pub const NO_TRANSCRIPT: &str = "no-transcript";

const TAG_ORDER: &[&str] = &[
    BLOCKED_ON_AUTH,
    BLOCKED_ON_PROMPT,
    NEEDS_DECISION,
    ERROR,
    STUCK_IN_CLIPPY,
    STUCK_IN_LOOP,
    FAILING_CHECKS,
    WORKING,
    SCHEDULED,
    SUSPENDED,
    READY_TO_WRAP,
    NO_TRANSCRIPT,
];

/// Classify a task and its transcript JSON into ordered, deduplicated triage
/// tags (highest-urgency action tags first).
#[must_use]
pub fn classify(task: &Value, log: &Value) -> Vec<&'static str> {
    if task["ended_reason"].as_str() == Some("suspended") {
        return vec![SUSPENDED];
    }
    let ctx = Context::from_inputs(task, log);

    let blocked_on_auth = ctx.detect_blocked_on_auth();
    let needs_decision = !blocked_on_auth && ctx.detect_needs_decision();
    let blocked_on_prompt = ctx.state == LiveState::Blocked && !blocked_on_auth && !needs_decision;

    let stuck_in_clippy = ctx.checks.clippy.is_failed()
        || (!ctx.checks.clippy.is_passed() && ctx.clippy_tool_calls >= 2)
        || (ctx.state != LiveState::Working
            && !ctx.checks.clippy.is_passed()
            && ctx.last_assistant.is_some_and(text_stuck_in_clippy));

    let failing_checks = ctx.checks.other.is_failed();

    let has_completion_evidence = ctx.checks.any_passed()
        || (ctx.brief.has_content && !ctx.brief.has_failed_risk)
        || ctx.last_assistant.is_some_and(text_indicates_ready_to_wrap);

    let ready_to_wrap = ctx.state == LiveState::Settled
        && !blocked_on_auth
        && !blocked_on_prompt
        && !needs_decision
        && !stuck_in_clippy
        && !failing_checks
        && (!ctx.has_transcript_error || ctx.brief.has_content)
        && !ctx.last_assistant.is_some_and(text_has_active_blocker)
        && has_completion_evidence;

    let mut tags = Vec::new();
    for (present, tag) in [
        (blocked_on_auth, BLOCKED_ON_AUTH),
        (blocked_on_prompt, BLOCKED_ON_PROMPT),
        (needs_decision, NEEDS_DECISION),
        (ctx.state == LiveState::Error, ERROR),
        (stuck_in_clippy, STUCK_IN_CLIPPY),
        (failing_checks, FAILING_CHECKS),
        (ctx.state == LiveState::Working, WORKING),
        (ctx.state == LiveState::Scheduled, SCHEDULED),
        (ready_to_wrap, READY_TO_WRAP),
        (ctx.has_transcript_error, NO_TRANSCRIPT),
    ] {
        if present {
            tags.push(tag);
        }
    }
    tags
}

/// Whether `task` and `log` represent a settled task with readable content
/// worth classifying via `@cf/cloudflare/clef-flash`.
///
/// Active (`working`), `scheduled`, `suspended`, and unreadable transcripts
/// stay on the zero-latency deterministic path.
#[must_use]
pub fn should_run_clef_triage(task: &Value, log: &Value) -> bool {
    if task["ended_reason"].as_str() == Some("suspended") {
        return false;
    }
    let status = task["status"].as_str().unwrap_or("");
    if LiveState::from_inputs(status, log) != LiveState::Settled {
        return false;
    }
    let has_error = log["error"].as_str().is_some_and(|s| !s.trim().is_empty());
    if has_error {
        return false;
    }
    build_triage_state(task, log).is_some()
}

/// Merge a calibrated [`TriageResult`] into deterministic `status_tags`.
///
/// - When `triage.confident` is `false` (`top_prob < threshold`), deterministic
///   tags are returned unchanged.
/// - Hard deterministic failures/blockers (`blocked-on-auth`, `failing-checks`,
///   `stuck-in-clippy`, `error`, etc.) are never overridden into
///   `ready-to-wrap`.
/// - Confident non-wrap Clef verdicts (`needs_human_decision`,
///   `stuck_in_loop`, `blocked_on_prompt`) add the corresponding action tag and
///   suppress `ready-to-wrap`.
#[must_use]
pub fn merge_clef_triage(mut tags: Vec<&'static str>, triage: &TriageResult) -> Vec<&'static str> {
    if !triage.confident {
        return tags;
    }
    let has = |list: &[&str], tag: &str| list.contains(&tag);
    match triage.label {
        TriageLabel::ReadyToWrap => {
            let blocked_or_failed = tags.iter().any(|t| {
                matches!(
                    *t,
                    BLOCKED_ON_AUTH
                        | BLOCKED_ON_PROMPT
                        | NEEDS_DECISION
                        | ERROR
                        | STUCK_IN_CLIPPY
                        | STUCK_IN_LOOP
                        | FAILING_CHECKS
                        | WORKING
                        | SCHEDULED
                        | SUSPENDED
                )
            });
            if !blocked_or_failed && !has(&tags, READY_TO_WRAP) {
                tags.push(READY_TO_WRAP);
            }
        }
        TriageLabel::NeedsHumanDecision => {
            tags.retain(|t| *t != READY_TO_WRAP);
            if !has(&tags, BLOCKED_ON_AUTH) && !has(&tags, NEEDS_DECISION) {
                tags.push(NEEDS_DECISION);
            }
        }
        TriageLabel::StuckInLoop => {
            tags.retain(|t| *t != READY_TO_WRAP);
            if !has(&tags, STUCK_IN_LOOP) {
                tags.push(STUCK_IN_LOOP);
            }
        }
        TriageLabel::BlockedOnPrompt => {
            tags.retain(|t| *t != READY_TO_WRAP);
            if !has(&tags, BLOCKED_ON_AUTH) && !has(&tags, BLOCKED_ON_PROMPT) {
                tags.push(BLOCKED_ON_PROMPT);
            }
        }
    }
    canonical_order(&tags)
}

/// Classify `task` and `log` using deterministic rules enhanced with
/// `@cf/cloudflare/clef-flash` when configured in the environment.
///
/// Reuses a fresh persisted `task["triage"]` when its `generated_at` is at or
/// after `task["status_at"]`, avoiding duplicate network calls right after a
/// task settles. Falls back cleanly to deterministic tags when credentials are
/// absent or any network/API error occurs.
#[must_use]
pub fn classify_with_clef(
    task: &Value,
    log: &Value,
    generated_at: u64,
) -> (Vec<&'static str>, Option<TriageResult>) {
    classify_with_clef_fn(task, log, |t, l| {
        let client = WorkersAiClient::from_env()?;
        client.triage_task(t, l, generated_at).ok()
    })
}

/// Testable variant of [`classify_with_clef`] taking an injectable Clef runner.
#[must_use]
pub fn classify_with_clef_fn<F>(
    task: &Value,
    log: &Value,
    run_clef: F,
) -> (Vec<&'static str>, Option<TriageResult>)
where
    F: FnOnce(&Value, &Value) -> Option<TriageResult>,
{
    let deterministic = classify(task, log);
    let persisted = task
        .get("triage")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value::<TriageResult>(v.clone()).ok());

    if !should_run_clef_triage(task, log) {
        return (deterministic, persisted);
    }

    if let Some(ref saved) = persisted
        && is_fresh_triage(task, saved)
    {
        return (merge_clef_triage(deterministic, saved), persisted);
    }

    if let Some(fresh) = run_clef(task, log) {
        let merged = merge_clef_triage(deterministic, &fresh);
        return (merged, Some(fresh));
    }

    // Fallback when Clef is unconfigured or unavailable: keep deterministic tags
    // (preserving any already-persisted triage metadata without forcing stale
    // tag mutations).
    (deterministic, persisted)
}

fn is_fresh_triage(task: &Value, triage: &TriageResult) -> bool {
    let status_at = task["status_at"].as_u64().unwrap_or(0);
    triage.generated_at > 0 && status_at > 0 && triage.generated_at >= status_at
}

fn canonical_order(tags: &[&'static str]) -> Vec<&'static str> {
    let mut out = Vec::with_capacity(tags.len());
    for &canonical in TAG_ORDER {
        if tags.contains(&canonical) {
            out.push(canonical);
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LiveState {
    Working,
    Blocked,
    Error,
    Settled,
    Scheduled,
    Other,
}

impl LiveState {
    fn from_inputs(status: &str, log: &Value) -> Self {
        match status {
            "working" => Self::Working,
            "blocked" => Self::Blocked,
            "error" => Self::Error,
            "scheduled" => Self::Scheduled,
            _ if log["wake"].is_object() => Self::Scheduled,
            "idle" | "done" => Self::Settled,
            _ => Self::Other,
        }
    }
}

struct Context<'a> {
    state: LiveState,
    status_msg: &'a str,
    has_transcript_error: bool,
    log: &'a Value,
    last_assistant: Option<&'a str>,
    last_ask: Option<&'a str>,
    ends_with_ask: bool,
    has_question: bool,
    clippy_tool_calls: usize,
    checks: CheckSummary,
    brief: BriefSignals<'a>,
}

impl<'a> Context<'a> {
    fn from_inputs(task: &'a Value, log: &'a Value) -> Self {
        let status = task["status"].as_str().unwrap_or("");
        let entries = log["entries"].as_array().map_or(&[][..], Vec::as_slice);
        let turn = current_turn(entries);
        Self {
            state: LiveState::from_inputs(status, log),
            status_msg: task["status_msg"].as_str().unwrap_or("").trim(),
            has_transcript_error: log["error"].as_str().is_some_and(|s| !s.trim().is_empty()),
            log,
            last_assistant: last_entry_text(turn, "assistant"),
            last_ask: last_entry_text(turn, "ask"),
            ends_with_ask: turn.last().is_some_and(|e| e["kind"] == "ask"),
            has_question: log["question"].as_array().is_some_and(|q| !q.is_empty()),
            clippy_tool_calls: count_clippy_tool_calls(turn),
            checks: summarize_checks(task, log),
            brief: BriefSignals::from_task(task),
        }
    }

    fn detect_blocked_on_auth(&self) -> bool {
        if self.state == LiveState::Blocked {
            return is_auth_prompt(self.status_msg)
                || question_prompts_indicate_auth(self.log)
                || self.last_ask.is_some_and(text_indicates_auth_block);
        }
        if matches!(self.state, LiveState::Working | LiveState::Scheduled) {
            return false;
        }
        is_auth_prompt(self.status_msg)
            || self.last_ask.is_some_and(text_indicates_auth_block)
            || self.last_assistant.is_some_and(text_indicates_auth_block)
            || self
                .brief
                .risks
                .iter()
                .any(|r| text_indicates_auth_block(r))
    }

    fn detect_needs_decision(&self) -> bool {
        if self.has_question {
            return true;
        }
        if self.state == LiveState::Blocked {
            return self.ends_with_ask || is_question_status_msg(self.status_msg);
        }
        if matches!(self.state, LiveState::Working | LiveState::Scheduled) {
            return false;
        }
        self.ends_with_ask || self.last_assistant.is_some_and(text_needs_decision)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum CheckOutcome {
    #[default]
    None,
    Passed,
    Failed,
}

impl CheckOutcome {
    fn record(&mut self, passed: Option<bool>) {
        match passed {
            Some(false) => *self = Self::Failed,
            Some(true) if *self != Self::Failed => *self = Self::Passed,
            _ => {}
        }
    }

    fn is_passed(self) -> bool {
        self == Self::Passed
    }

    fn is_failed(self) -> bool {
        self == Self::Failed
    }
}

#[derive(Default)]
struct CheckSummary {
    clippy: CheckOutcome,
    other: CheckOutcome,
}

impl CheckSummary {
    fn any_passed(&self) -> bool {
        self.clippy.is_passed() || self.other.is_passed()
    }

    fn record(&mut self, command: &str, passed: Option<bool>) {
        if is_clippy_command(command) {
            self.clippy.record(passed);
        } else {
            self.other.record(passed);
        }
    }
}

struct BriefSignals<'a> {
    has_content: bool,
    has_failed_risk: bool,
    risks: Vec<&'a str>,
}

impl<'a> BriefSignals<'a> {
    fn from_task(task: &'a Value) -> Self {
        let Some(brief) = task.get("brief").filter(|v| v.is_object()) else {
            return Self {
                has_content: false,
                has_failed_risk: false,
                risks: Vec::new(),
            };
        };
        let has_behavior = brief["behavior_changed"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
            || brief["summary"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty());
        let has_checks = brief["checks_run"]
            .as_array()
            .is_some_and(|a| !a.is_empty());
        let risks: Vec<&str> = brief["shortcuts_risks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let has_failing_checks = brief["failing_checks"]
            .as_array()
            .is_some_and(|a| !a.is_empty());
        let has_failed_risk = has_failing_checks
            || risks
                .iter()
                .any(|r| r.to_ascii_lowercase().starts_with("failed check:"));
        Self {
            has_content: has_behavior || has_checks,
            has_failed_risk,
            risks,
        }
    }
}

fn summarize_checks(task: &Value, log: &Value) -> CheckSummary {
    let mut summary = CheckSummary::default();
    if let Some(arr) = log["checks"].as_array().filter(|a| !a.is_empty()) {
        let raw: Vec<CheckRun> = arr
            .iter()
            .filter_map(|item| {
                let cmd = item["command"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                Some(CheckRun {
                    command: cmd.to_string(),
                    passed: item["passed"].as_bool(),
                })
            })
            .collect();
        for run in normalize_checks(raw) {
            summary.record(&run.command, run.passed);
        }
        return summary;
    }
    if let Some(arr) = task["brief"]["checks_run"].as_array() {
        for item in arr.iter().filter_map(Value::as_str) {
            let trimmed = item.trim();
            if let Some(cmd) = trimmed.strip_suffix(" (pass)") {
                summary.record(cmd, Some(true));
            } else if let Some(cmd) = trimmed.strip_suffix(" (fail)") {
                summary.record(cmd, Some(false));
            }
        }
    }
    summary
}

/// Slice of transcript entries after the last `user` entry.
fn current_turn(entries: &[Value]) -> &[Value] {
    let mut start = 0;
    for (i, entry) in entries.iter().enumerate() {
        if entry["kind"] == "user" {
            start = i + 1;
        }
    }
    &entries[start..]
}

fn last_entry_text<'a>(entries: &'a [Value], kind: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .filter(|e| e["kind"] == kind)
        .filter_map(|e| e["text"].as_str())
        .map(str::trim)
        .find(|s| !s.is_empty())
}

fn count_clippy_tool_calls(turn: &[Value]) -> usize {
    turn.iter()
        .filter(|e| e["kind"] == "tool")
        .filter_map(|e| e["text"].as_str())
        .filter(|text| is_clippy_command(text))
        .count()
}

fn is_clippy_command(text: &str) -> bool {
    contains_word(&text.to_ascii_lowercase(), "clippy")
}

fn is_auth_prompt(text: &str) -> bool {
    const DIRECT: &[&str] = &[
        ":6901",
        "log in",
        "sign in",
        "login",
        "auth",
        "2fa",
        "mfa",
        "captcha",
        "sso",
        "oauth",
        "token",
        "credential",
        "password",
        "passkey",
        "keychain",
    ];
    if text.is_empty() {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    DIRECT.iter().any(|needle| {
        if needle.len() <= 4 && needle.chars().all(|c| c.is_ascii_alphanumeric()) {
            contains_word(&lower, needle)
        } else {
            lower.contains(needle)
        }
    })
}

fn question_prompts_indicate_auth(log: &Value) -> bool {
    let Some(questions) = log["question"].as_array() else {
        return false;
    };
    questions.iter().any(|q| {
        q["question"]
            .as_str()
            .is_some_and(|s| is_auth_prompt(s) || text_indicates_auth_block(s))
    })
}

fn text_indicates_auth_block(text: &str) -> bool {
    const UNAMBIGUOUS: &[&str] = &[
        ":6901",
        "blocked on auth",
        "blocked by auth",
        "auth blocked",
        "please log in",
        "please sign in",
        "please authenticate",
        "please re-authenticate",
        "please reauthenticate",
        "please run gh auth",
        "please run aws sso",
        "please run fizzy auth",
        "need you to log in",
        "need you to sign in",
        "need you to authenticate",
        "waiting for you to log in",
        "waiting for login",
        "waiting on login",
        "waiting for auth",
        "waiting on auth",
        "waiting for 2fa",
        "waiting on 2fa",
        "waiting for captcha",
        "waiting on captcha",
        "complete login",
        "complete the login",
        "complete 2fa",
        "complete the 2fa",
        "complete mfa",
        "complete the captcha",
        "solve the captcha",
        "hit a captcha",
        "blocked by captcha",
        "blocked by a captcha",
        "permission denied (publickey)",
    ];
    const CONTEXTUAL_AUTH: &[&str] = &[
        "authentication required",
        "authentication failed",
        "not authenticated",
        "not logged in",
        "re-authenticate",
        "reauthenticate",
        "sso expired",
        "token expired",
        "session expired",
        "credentials expired",
        "missing credentials",
        "invalid credentials",
        "login required",
        "401 unauthorized",
        "403 forbidden",
        "gh auth login",
        "aws sso login",
        "fizzy auth login",
        "captcha",
        "2fa",
        "mfa",
    ];
    const BLOCKER_FRAMING: &[&str] = &[
        "blocked",
        "cannot",
        "can't",
        "couldn't",
        "could not",
        "unable",
        "failed",
        "failing",
        "error",
        "please",
        "need ",
        "needs ",
        "waiting",
        "stopped",
        "hit ",
        "requires",
        "denied",
    ];

    for line in prose_lines(text) {
        let lower = line.to_ascii_lowercase();
        if UNAMBIGUOUS.iter().any(|p| lower.contains(p)) {
            return true;
        }
        let has_auth_term = CONTEXTUAL_AUTH.iter().any(|p| {
            if p.len() <= 3 {
                contains_word(&lower, p)
            } else {
                lower.contains(p)
            }
        });
        if has_auth_term
            && BLOCKER_FRAMING.iter().any(|b| lower.contains(b))
            && !looks_like_code_change_summary(&lower)
        {
            return true;
        }
    }
    false
}

fn looks_like_code_change_summary(lower: &str) -> bool {
    const SUMMARY_PREFIXES: &[&str] = &[
        "fixed ",
        "fix ",
        "implemented ",
        "added ",
        "updated ",
        "handled ",
        "tested ",
    ];
    let stripped = lower
        .trim_start_matches(['-', '*', '•', ' '])
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ')')
        .trim_start();
    SUMMARY_PREFIXES.iter().any(|p| stripped.starts_with(p))
}

fn is_question_status_msg(status_msg: &str) -> bool {
    let lower = status_msg.to_ascii_lowercase();
    ["question", "ask", "choice", "decision", "choose"]
        .iter()
        .any(|k| contains_word(&lower, k))
}

fn text_needs_decision(text: &str) -> bool {
    const DECISION_PHRASES: &[&str] = &[
        "wrap blocked",
        "needs decision",
        "need a decision",
        "need your decision",
        "need your input",
        "need clarification",
        "before i proceed",
        "before proceeding",
        "how would you like",
        "how should i",
        "which approach",
        "which option",
        "which would you prefer",
        "do you prefer",
        "would you prefer",
        "please confirm",
        "please advise",
        "please let me know which",
        "confirm whether",
    ];

    let lines = prose_lines(text);
    for line in &lines {
        let lower = line.to_ascii_lowercase();
        if DECISION_PHRASES.iter().any(|p| lower.contains(p)) {
            return true;
        }
    }

    // Look for substantive questions near the end of prose (ignoring pure wrap/commit offers).
    lines
        .iter()
        .rev()
        .take(6)
        .any(|line| has_substantive_question(line))
}

fn has_substantive_question(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('?') {
        return false;
    }
    let mut in_code = false;
    let mut clause_start = 0usize;
    for (idx, ch) in trimmed.char_indices() {
        match ch {
            '`' => in_code = !in_code,
            '.' | '!' if !in_code => {
                // Advance sentence boundary only when followed by whitespace (not URLs/decimals).
                if trimmed[idx + 1..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
                {
                    clause_start = idx + 1;
                }
            }
            '?' if !in_code => {
                let next_ok = trimmed[idx + 1..].chars().next().is_none_or(|c| {
                    c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '*' | '_')
                });
                let clause = trimmed[clause_start..idx].trim();
                let in_url = clause
                    .split_whitespace()
                    .last()
                    .is_some_and(|w| w.contains("://"));
                clause_start = idx + 1;
                if next_ok
                    && !in_url
                    && !clause.is_empty()
                    && !is_wrap_or_handoff_offer(&clause.to_ascii_lowercase())
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

pub(crate) fn is_wrap_or_handoff_offer(lower: &str) -> bool {
    const OFFERS: &[&str] = &[
        "want me to /wrap",
        "want me to run /wrap",
        "want me to wrap",
        "like me to /wrap",
        "like me to run /wrap",
        "like me to wrap",
        "should i /wrap",
        "should i run /wrap",
        "should i wrap",
        "shall i /wrap",
        "shall i run /wrap",
        "shall i wrap",
        "ready to wrap",
        "ready for /wrap",
        "want me to commit",
        "like me to commit",
        "should i commit",
        "shall i commit",
        "want me to push",
        "like me to push",
        "should i push",
        "want me to archive",
        "like me to archive",
        "should i archive",
        "shall i archive",
        "anything else",
        "want any changes",
        "any changes you",
        "like anything changed",
    ];
    OFFERS.iter().any(|o| lower.contains(o))
}

fn text_stuck_in_clippy(text: &str) -> bool {
    const FAIL_WORDS: &[&str] = &[
        "fail", "error", "warning", "stuck", "blocked", "still", "won't", "cannot", "can't",
    ];
    const CLEAN_WORDS: &[&str] = &[
        "clean",
        "pass",
        "passed",
        "passing",
        "0 warnings",
        "no warnings",
        "fixed",
        "resolved",
    ];
    for line in prose_lines(text) {
        let lower = line.to_ascii_lowercase();
        if contains_word(&lower, "clippy")
            && FAIL_WORDS.iter().any(|w| lower.contains(w))
            && !CLEAN_WORDS.iter().any(|w| lower.contains(w))
        {
            return true;
        }
    }
    false
}

fn text_has_active_blocker(text: &str) -> bool {
    const BLOCKERS: &[&str] = &[
        "wrap blocked",
        "blocked:",
        "blocked on ",
        "cannot proceed",
        "can't proceed",
        "unable to complete",
        "still failing",
        "not ready to wrap",
    ];
    prose_lines(text).iter().any(|line| {
        let lower = line.to_ascii_lowercase();
        BLOCKERS.iter().any(|b| lower.contains(b))
    })
}

fn text_indicates_ready_to_wrap(text: &str) -> bool {
    const SIGNALS: &[&str] = &[
        "ready to wrap",
        "ready for /wrap",
        "ready for review",
        "ready to merge",
        "all tests pass",
        "all checks pass",
        "tests pass",
        "checks pass",
        "clippy is clean",
        "clippy clean",
        "implementation complete",
        "changes are ready",
        "built and verified",
        "built and tested",
        "all done",
    ];
    prose_lines(text).iter().any(|line| {
        let lower = line.to_ascii_lowercase();
        SIGNALS.iter().any(|s| lower.contains(s))
    })
}

/// Non-empty lines outside fenced code blocks (` ``` `).
fn prose_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && !trimmed.is_empty() {
            out.push(trimmed);
        }
    }
    out
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(word) {
        let start = offset + pos;
        let end = start + word.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn task(status: &str) -> Value {
        json!({ "status": status })
    }

    #[test]
    fn ready_to_wrap_from_passing_checks_and_idle_status() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Fix bug" },
                { "kind": "assistant", "text": "Implemented the fix and verified with tests." }
            ],
            "checks": [
                { "command": "cargo clippy --workspace --all-targets -- -D warnings", "passed": true },
                { "command": "cargo test --workspace", "passed": true }
            ]
        });
        assert_eq!(classify(&t, &log), vec![READY_TO_WRAP]);
    }

    #[test]
    fn ready_to_wrap_ignores_pure_wrap_offer_question() {
        let t = task("done");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Implement status tags" },
                { "kind": "assistant", "text": "All tests pass and clippy is clean. Want me to run /wrap?" }
            ],
            "checks": [
                { "command": "cargo test", "passed": true }
            ]
        });
        assert_eq!(classify(&t, &log), vec![READY_TO_WRAP]);
    }

    #[test]
    fn ready_to_wrap_from_settled_brief_even_without_checks() {
        let t = json!({
            "status": "idle",
            "brief": {
                "behavior_changed": ["Updated README MCP section"],
                "source": "settled",
                "generated_at": 100
            }
        });
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Update docs" },
                { "kind": "assistant", "text": "Updated README.md with the new flags." }
            ]
        });
        assert_eq!(classify(&t, &log), vec![READY_TO_WRAP]);
    }

    #[test]
    fn untouched_idle_task_without_evidence_is_not_ready_to_wrap() {
        let t = task("idle");
        let log = json!({ "entries": [] });
        assert_eq!(classify(&t, &log), Vec::<&str>::new());
    }

    #[test]
    fn blocked_on_auth_from_shared_browser_vnc_prompt() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Check vendor portal" },
                { "kind": "assistant", "text": "Hit a CAPTCHA gate. Please finish login at https://omarchy.taila14c2.ts.net:6901/ and confirm." }
            ]
        });
        assert_eq!(classify(&t, &log), vec![BLOCKED_ON_AUTH]);
    }

    #[test]
    fn blocked_on_auth_from_cli_token_expiry() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Open PR" },
                { "kind": "assistant", "text": "Blocked: GitHub CLI returned 401 Unauthorized (token expired). Run `gh auth login`." }
            ]
        });
        assert_eq!(classify(&t, &log), vec![BLOCKED_ON_AUTH]);
    }

    #[test]
    fn auth_feature_implementation_does_not_false_positive_blocked_on_auth() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Fix OAuth refresh" },
                { "kind": "assistant", "text": "Fixed 401 Unauthorized handling when an OAuth token expired.\nAll tests pass, ready to wrap." }
            ],
            "checks": [
                { "command": "cargo test", "passed": true }
            ]
        });
        assert_eq!(classify(&t, &log), vec![READY_TO_WRAP]);
    }

    #[test]
    fn old_turn_auth_block_does_not_leak_after_user_reply() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Check portal" },
                { "kind": "assistant", "text": "Please log in at https://omarchy.taila14c2.ts.net:6901/" },
                { "kind": "user", "text": "Done, logged in" },
                { "kind": "assistant", "text": "Fetched the report and updated the parser. All checks pass." }
            ],
            "checks": [
                { "command": "cargo test", "passed": true }
            ]
        });
        assert_eq!(classify(&t, &log), vec![READY_TO_WRAP]);
    }

    #[test]
    fn stuck_in_clippy_from_failed_check() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Refactor parser" },
                { "kind": "assistant", "text": "Ran clippy and hit pedantic warnings." }
            ],
            "checks": [
                { "command": "cargo clippy --workspace --all-targets -- -D warnings", "passed": false }
            ]
        });
        assert_eq!(classify(&t, &log), vec![STUCK_IN_CLIPPY]);
    }

    #[test]
    fn stuck_in_clippy_during_repeated_working_loop() {
        let t = task("working");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Fix lints" },
                { "kind": "tool", "text": "Bash: cargo clippy --workspace --all-targets -- -D warnings" },
                { "kind": "tool", "text": "Edit: crates/core/src/foo.rs" },
                { "kind": "tool", "text": "Bash: cargo clippy --workspace --all-targets -- -D warnings" }
            ],
            "checks": [
                { "command": "cargo clippy --workspace --all-targets -- -D warnings", "passed": null }
            ]
        });
        assert_eq!(classify(&t, &log), vec![STUCK_IN_CLIPPY, WORKING]);
    }

    #[test]
    fn recovered_clippy_is_not_stuck_in_clippy() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Fix lints" },
                { "kind": "tool", "text": "Bash: cargo clippy --workspace --all-targets -- -D warnings" },
                { "kind": "tool", "text": "Edit: crates/core/src/foo.rs" },
                { "kind": "tool", "text": "Bash: cargo clippy --workspace --all-targets -- -D warnings" },
                { "kind": "assistant", "text": "Fixed all clippy warnings; clippy is clean." }
            ],
            "checks": [
                { "command": "cargo clippy --workspace --all-targets -- -D warnings", "passed": false },
                { "command": "cargo clippy --workspace --all-targets -- -D warnings", "passed": true }
            ]
        });
        assert_eq!(classify(&t, &log), vec![READY_TO_WRAP]);
    }

    #[test]
    fn failing_non_clippy_checks_tagged_separately() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Implement feature" },
                { "kind": "assistant", "text": "Two unit tests are still failing." }
            ],
            "checks": [
                { "command": "cargo clippy --workspace", "passed": true },
                { "command": "cargo test --workspace", "passed": false }
            ]
        });
        assert_eq!(classify(&t, &log), vec![FAILING_CHECKS]);
    }

    #[test]
    fn needs_decision_from_substantive_question_even_when_mentioning_wrap() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Add status tags" },
                { "kind": "assistant", "text": "Tests pass, but before wrapping: should we persist status_tags to tasks.json or compute them dynamically on read?" }
            ],
            "checks": [
                { "command": "cargo test", "passed": true }
            ]
        });
        assert_eq!(classify(&t, &log), vec![NEEDS_DECISION]);
    }

    #[test]
    fn needs_decision_from_ask_entry_and_agy_question() {
        let t = json!({ "status": "blocked", "status_msg": "waiting on question" });
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Design API" },
                { "kind": "ask", "text": "Which storage backend?" }
            ],
            "question": [{ "question": "Which storage backend?", "options": ["SQLite", "JSON"] }]
        });
        assert_eq!(classify(&t, &log), vec![NEEDS_DECISION]);
    }

    #[test]
    fn needs_decision_on_wrap_blocked() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "/wrap" },
                { "kind": "assistant", "text": "WRAP BLOCKED: rebase conflict in crates/server/src/mcp.rs." }
            ],
            "checks": [
                { "command": "cargo test", "passed": true }
            ]
        });
        assert_eq!(classify(&t, &log), vec![NEEDS_DECISION]);
    }

    #[test]
    fn blocked_on_prompt_for_terminal_approval() {
        let t = json!({ "status": "blocked", "status_msg": "approve bash" });
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Run deploy" },
                { "kind": "tool", "text": "Bash: nixos-rebuild switch" }
            ]
        });
        assert_eq!(classify(&t, &log), vec![BLOCKED_ON_PROMPT]);
    }

    #[test]
    fn working_and_no_transcript_for_fresh_spawn() {
        let t = task("working");
        let log = json!({ "error": "no claude session log for /tmp/wt" });
        assert_eq!(classify(&t, &log), vec![WORKING, NO_TRANSCRIPT]);
    }

    #[test]
    fn scheduled_from_status_or_wake() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Wait for CI" },
                { "kind": "assistant", "text": "Waiting on CI timer." }
            ],
            "wake": { "at": 1_800_000_000, "reason": "CI" }
        });
        assert_eq!(classify(&t, &log), vec![SCHEDULED]);
    }

    #[test]
    fn ignores_question_marks_inside_fenced_code_blocks_inline_code_and_urls() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Fix link" },
                {
                    "kind": "assistant",
                    "text": "Updated URL parser (see https://example.com/search?q=1 and `foo?`).\n```rust\nlet x = foo()?;\n```\nAll tests pass, ready to wrap."
                }
            ],
            "checks": [
                { "command": "cargo test", "passed": true }
            ]
        });
        assert_eq!(classify(&t, &log), vec![READY_TO_WRAP]);
    }

    #[test]
    fn suspended_task_classifies_only_as_suspended() {
        let t = json!({
            "ended_at": 1_700_000_000,
            "ended_reason": "suspended",
            "status": "idle",
        });
        let log = json!({ "error": "no live pane" });
        assert_eq!(classify(&t, &log), vec![SUSPENDED]);
    }

    fn mk_triage(label: TriageLabel, top_prob: f64, confident: bool, at: u64) -> TriageResult {
        use std::collections::BTreeMap;
        let mut probs = BTreeMap::new();
        probs.insert(label.as_str().to_string(), top_prob);
        TriageResult {
            label,
            top_prob,
            confidence: 0.55,
            probabilities: probs,
            threshold: 0.75,
            confident,
            model: crate::workers_ai::CLEF_FLASH_MODEL.to_string(),
            generated_at: at,
        }
    }

    #[test]
    fn clef_triage_enhances_settled_tags_when_confident_and_preserves_safety_invariants() {
        // 1. Confident ready_to_wrap adds ready-to-wrap when deterministic prose had no keyword.
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Refactor parser" },
                { "kind": "assistant", "text": "Refactored the parser into smaller helpers." }
            ]
        });
        let (tags, triage) = classify_with_clef_fn(&t, &log, |_, _| {
            Some(mk_triage(TriageLabel::ReadyToWrap, 0.88, true, 100))
        });
        assert_eq!(tags, vec![READY_TO_WRAP]);
        assert!(triage.unwrap().confident);

        // 2. Hard deterministic failure MUST NOT be overridden into ready-to-wrap.
        let failing_log = json!({
            "entries": [
                { "kind": "user", "text": "Fix tests" },
                { "kind": "assistant", "text": "Done refactoring." }
            ],
            "checks": [{ "command": "cargo test", "passed": false }]
        });
        let (tags, _) = classify_with_clef_fn(&t, &failing_log, |_, _| {
            Some(mk_triage(TriageLabel::ReadyToWrap, 0.95, true, 100))
        });
        assert_eq!(tags, vec![FAILING_CHECKS]);

        // 3. Confident stuck_in_loop or needs_human_decision overrides deterministic ready-to-wrap.
        let ready_log = json!({
            "entries": [
                { "kind": "user", "text": "Build" },
                { "kind": "assistant", "text": "Tests pass, retrying the flaky harness." }
            ],
            "checks": [{ "command": "cargo test", "passed": true }]
        });
        let (tags, _) = classify_with_clef_fn(&t, &ready_log, |_, _| {
            Some(mk_triage(TriageLabel::StuckInLoop, 0.84, true, 100))
        });
        assert_eq!(tags, vec![STUCK_IN_LOOP]);

        // 4. Unconfident (top_prob < threshold) Clef prediction leaves deterministic tags untouched.
        let (tags, triage) = classify_with_clef_fn(&t, &ready_log, |_, _| {
            Some(mk_triage(TriageLabel::NeedsHumanDecision, 0.62, false, 100))
        });
        assert_eq!(tags, vec![READY_TO_WRAP]);
        assert!(!triage.unwrap().confident);
    }

    #[test]
    fn clef_triage_falls_back_cleanly_when_unconfigured_and_skips_active_tasks() {
        let t = task("idle");
        let log = json!({
            "entries": [
                { "kind": "user", "text": "Do work" },
                { "kind": "assistant", "text": "All tests pass, ready to wrap." }
            ]
        });
        let (tags, triage) = classify_with_clef_fn(&t, &log, |_, _| None);
        assert_eq!(tags, vec![READY_TO_WRAP]);
        assert!(triage.is_none());

        // Working tasks never invoke Clef.
        let working = task("working");
        let mut called = false;
        let (tags, _) = classify_with_clef_fn(&working, &log, |_, _| {
            called = true;
            Some(mk_triage(TriageLabel::StuckInLoop, 0.99, true, 100))
        });
        assert!(!called);
        assert_eq!(tags, vec![WORKING]);

        // Fresh persisted triage on task is reused without calling Clef again.
        let saved = mk_triage(TriageLabel::BlockedOnPrompt, 0.91, true, 500);
        let settled = json!({
            "status": "idle",
            "status_at": 450,
            "triage": serde_json::to_value(&saved).unwrap(),
        });
        let mut invoked = false;
        let (tags, got) = classify_with_clef_fn(&settled, &log, |_, _| {
            invoked = true;
            None
        });
        assert!(!invoked);
        assert_eq!(tags, vec![BLOCKED_ON_PROMPT]);
        assert_eq!(got, Some(saved));
    }
}
