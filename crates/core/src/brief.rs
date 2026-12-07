//! Structured executive brief for settled and archived Switchyard tasks.
//!
//! Built deterministically from a task's transcript JSON, git changes JSON,
//! and optional handoff note. Serializes to the shared JSON contract consumed
//! by `cmd+i`, Switchyard MCP (`list_tasks`/`read_task`/`stop_task`), parent
//! callbacks, and downstream consumers such as Marvin.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::status_tags::is_wrap_or_handoff_offer;
use crate::transcript::{CheckRun, normalize_checks};
use crate::workers_ai::{ClairicBriefExtraction, WorkersAiClient};

const MAX_BEHAVIOR: usize = 4;
/// Soft cap on model-extracted change items (variable length, no hard 4).
const MAX_CLAIRIC_CHANGES: usize = 6;
const MAX_CHECKS: usize = 8;
const MAX_RISKS: usize = 6;
const MAX_QUESTIONS: usize = 6;
const MAX_BULLET_CHARS: usize = 180;
/// Change bullets get a looser clip so they are not cut mid-thought.
const MAX_BEHAVIOR_CHARS: usize = 400;
const MAX_SUMMARY_CHARS: usize = 600;
const MAX_STATUS_CHARS: usize = 60;

const BOILERPLATE_PHRASES: &[&str] = &[
    "all tests pass",
    "tests pass",
    "all checks pass",
    "checks pass",
    "ready to wrap",
    "ready for review",
    "ready to merge",
    "clippy is clean",
    "clippy clean",
    "looks good",
    "lgtm",
    "done",
    "all done",
    "all set",
    "finished",
    "completed",
];

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if requires &T
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Structured executive brief attached to a task on `settled` or `stop_task`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutiveBrief {
    /// 1-3 plain sentences on what the task accomplished and why (or, when
    /// nothing changed, what was found or answered).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Substantive changes, each explaining what changed and why. Rendered
    /// under the Summary header; kept under this name for compatibility.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behavior_changed: Vec<String>,
    /// Terse bookkeeping outcomes (e.g. `merged`, `pushed`, `#1772 closed`,
    /// `deployed Mac`), rendered as one ` · `-joined Status line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks_run: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing_checks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_cause: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_questions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shortcuts_risks: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub generated_at: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

impl ExecutiveBrief {
    /// Whether all content sections are empty. An empty brief is omitted from
    /// task records and callback payloads.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.summary.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.behavior_changed.is_empty()
            && self.status.is_empty()
            && self.checks_run.is_empty()
            && self.failing_checks.is_empty()
            && self
                .root_cause
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && self.open_questions.is_empty()
            && self.shortcuts_risks.is_empty()
    }

    /// Clean caller-supplied arrays (trimming whitespace and dropping empty
    /// items).
    #[must_use]
    pub fn cleaned(mut self) -> Self {
        for list in [
            &mut self.behavior_changed,
            &mut self.status,
            &mut self.checks_run,
            &mut self.failing_checks,
            &mut self.open_questions,
            &mut self.shortcuts_risks,
        ] {
            *list = list
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        self.root_cause = self
            .root_cause
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.summary = self
            .summary
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.source = self.source.trim().to_string();
        self
    }

    /// Build a brief deterministically from transcript JSON, optional git
    /// changes JSON, and optional handoff text.
    #[must_use]
    pub fn extract(
        transcript: &Value,
        changes: Option<&Value>,
        handoff: Option<&str>,
        source: &str,
        generated_at: u64,
    ) -> Self {
        let valid_changes = changes.filter(|c| c.is_object() && c["error"].is_null());
        let (checks_run, failed_checks) = extract_checks(transcript);
        let assistant_text = substantive_assistant_text(transcript);
        let behavior_changed = extract_behavior(handoff, assistant_text.as_deref(), valid_changes);
        let open_questions = extract_open_questions(transcript, handoff, assistant_text.as_deref());
        let shortcuts_risks = extract_risks(
            handoff,
            assistant_text.as_deref(),
            valid_changes,
            &failed_checks,
        );
        Self {
            summary: None,
            behavior_changed,
            status: Vec::new(),
            checks_run,
            failing_checks: failed_checks,
            root_cause: None,
            open_questions,
            shortcuts_risks,
            generated_at,
            source: source.to_string(),
        }
    }

    /// Build an executive brief using `@cf/cloudflare/clairic` when Cloudflare
    /// Workers AI credentials are configured in the environment, falling back
    /// cleanly to [`Self::extract`] when unconfigured or on any error.
    #[must_use]
    pub fn extract_with_clairic(
        transcript: &Value,
        changes: Option<&Value>,
        handoff: Option<&str>,
        source: &str,
        generated_at: u64,
    ) -> Self {
        Self::extract_with_clairic_fn(
            transcript,
            changes,
            handoff,
            source,
            generated_at,
            |t, c, h| {
                let client = WorkersAiClient::from_env()?;
                client.extract_brief(t, c, h).ok()
            },
        )
    }

    /// Testable variant of [`Self::extract_with_clairic`] taking an injectable
    /// Clairic extraction runner.
    #[must_use]
    pub fn extract_with_clairic_fn<F>(
        transcript: &Value,
        changes: Option<&Value>,
        handoff: Option<&str>,
        source: &str,
        generated_at: u64,
        run_clairic: F,
    ) -> Self
    where
        F: FnOnce(&Value, Option<&Value>, Option<&str>) -> Option<ClairicBriefExtraction>,
    {
        let mut brief = Self::extract(transcript, changes, handoff, source, generated_at);
        let Some(ext) = run_clairic(transcript, changes, handoff) else {
            return brief;
        };

        let summary = ext
            .summary
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !is_generic_boilerplate(s))
            .map(|s| clip_markdown(&s, MAX_SUMMARY_CHARS));
        let mut clairic_behavior = Vec::new();
        for item in ext.behavior_changed {
            let trimmed = item.trim();
            if trimmed.is_empty() || is_generic_boilerplate(trimmed) {
                continue;
            }
            push_unique_ci(
                &mut clairic_behavior,
                clip_markdown(trimmed, MAX_BEHAVIOR_CHARS),
            );
        }
        clairic_behavior.truncate(MAX_CLAIRIC_CHANGES);
        if !clairic_behavior.is_empty() {
            brief.behavior_changed = clairic_behavior;
        } else if let Some(s) = &summary {
            // Nothing substantive changed (investigation or answer-only task):
            // keep `behavior_changed` populated for legacy consumers with the
            // summary instead of chopped bookkeeping bullets.
            // format_compact and the cmd+i renderer drop this repeated bullet.
            brief.behavior_changed = vec![s.clone()];
        }
        brief.summary = summary;
        for item in ext.status {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                push_unique_ci(&mut brief.status, clip_markdown(trimmed, MAX_STATUS_CHARS));
            }
        }

        let passed_cmds: Vec<String> = brief
            .checks_run
            .iter()
            .filter_map(|c| c.strip_suffix(" (pass)"))
            .map(|c| c.trim().to_ascii_lowercase())
            .collect();
        for cmd in ext.failing_checks {
            let trimmed = cmd.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            // Do not contradict a deterministically observed passing check.
            if passed_cmds.iter().any(|p| p == &lower) {
                continue;
            }
            push_unique(
                &mut brief.failing_checks,
                clip_markdown(trimmed, MAX_BULLET_CHARS),
            );
        }
        brief.failing_checks.truncate(MAX_CHECKS);

        if let Some(rc) = ext
            .root_cause
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            brief.root_cause = Some(clip_markdown(&rc, MAX_BULLET_CHARS));
        }

        let mut clairic_questions = Vec::new();
        for q in ext.open_questions {
            let trimmed = q.trim();
            if trimmed.is_empty()
                || is_generic_boilerplate(trimmed)
                || is_wrap_or_handoff_offer(&trimmed.to_ascii_lowercase())
            {
                continue;
            }
            push_unique_ci(
                &mut clairic_questions,
                clip_markdown(trimmed, MAX_BULLET_CHARS),
            );
        }
        clairic_questions.truncate(MAX_QUESTIONS);
        if !clairic_questions.is_empty() {
            brief.open_questions = clairic_questions;
        }

        brief
    }

    /// Merge an explicit caller-provided brief with a live auto-extracted brief
    /// and an optional previously saved brief (e.g. from `settled`).
    ///
    /// Explicit non-empty fields win. For `behavior_changed`, an empty live
    /// extraction falls back to `existing`. `checks_run`, `failing_checks`,
    /// `root_cause`, `open_questions`, and `shortcuts_risks` never carry over
    /// stale values from `existing`.
    #[must_use]
    pub fn merge_with_override(
        explicit: Option<Self>,
        extracted: Self,
        existing: Option<&Self>,
        source: &str,
        generated_at: u64,
    ) -> Self {
        let explicit = explicit.map(Self::cleaned).unwrap_or_default();
        let pick = |exp: Vec<String>, ext: Vec<String>, old: Option<&Vec<String>>| {
            if !exp.is_empty() {
                exp
            } else if !ext.is_empty() {
                ext
            } else {
                old.cloned().unwrap_or_default()
            }
        };
        // The summary describes the same work as `behavior_changed`, so it only
        // carries over from `existing` when the behavior list does.
        let fresh_behavior =
            !explicit.behavior_changed.is_empty() || !extracted.behavior_changed.is_empty();
        let summary = explicit.summary.or(extracted.summary).or_else(|| {
            existing
                .filter(|_| !fresh_behavior)
                .and_then(|b| b.summary.clone())
        });
        Self {
            summary,
            behavior_changed: pick(
                explicit.behavior_changed,
                extracted.behavior_changed,
                existing.map(|b| &b.behavior_changed),
            ),
            status: pick(explicit.status, extracted.status, None),
            checks_run: pick(explicit.checks_run, extracted.checks_run, None),
            failing_checks: pick(explicit.failing_checks, extracted.failing_checks, None),
            root_cause: explicit.root_cause.or(extracted.root_cause),
            open_questions: pick(explicit.open_questions, extracted.open_questions, None),
            shortcuts_risks: pick(explicit.shortcuts_risks, extracted.shortcuts_risks, None),
            generated_at,
            source: source.to_string(),
        }
    }

    /// Compact plain-text rendering suitable for callback `last_message` or
    /// Rex parent notifications.
    #[must_use]
    pub fn format_compact(&self) -> String {
        let mut out = String::new();
        let summary = self
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        // Skip a bullet that only repeats the summary (answer-only tasks).
        let bullets: Vec<&String> = self
            .behavior_changed
            .iter()
            .filter(|b| summary.is_none_or(|s| !b.trim().eq_ignore_ascii_case(s)))
            .collect();
        if let Some(s) = summary {
            let _ = writeln!(out, "Summary: {s}");
        } else if !bullets.is_empty() {
            out.push_str("Summary:\n");
        }
        for b in bullets {
            let _ = writeln!(out, "- {b}");
        }
        if !self.status.is_empty() {
            let _ = writeln!(out, "Status: {}", self.status.join(" · "));
        }
        if !self.checks_run.is_empty() {
            let _ = writeln!(out, "Checks: {}", self.checks_run.join(", "));
        }
        if !self.failing_checks.is_empty() {
            let _ = writeln!(out, "Failing: {}", self.failing_checks.join(", "));
        }
        if let Some(rc) = self.root_cause.as_deref().filter(|s| !s.trim().is_empty()) {
            let _ = writeln!(out, "Root cause: {rc}");
        }
        if !self.open_questions.is_empty() {
            let _ = writeln!(out, "Open questions: {}", self.open_questions.join("; "));
        }
        if !self.shortcuts_risks.is_empty() {
            let _ = writeln!(out, "Risks: {}", self.shortcuts_risks.join("; "));
        }
        out.trim_end().to_string()
    }
}

/// Whether `text` is a short generic sign-off with no substantive summary
/// (e.g. `"All tests pass, ready to wrap"` or `"Done!"`).
#[must_use]
pub fn is_generic_boilerplate(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.chars().count() >= 100
        || trimmed.contains('?')
        || trimmed.contains('`')
        || trimmed.contains('/')
    {
        return false;
    }
    let clauses: Vec<String> = trimmed
        .split(['.', '!', ',', ';', '\n', '—', '-'])
        .flat_map(|c| c.split(" and "))
        .map(|c| {
            c.to_ascii_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|c| !c.is_empty())
        .collect();
    !clauses.is_empty()
        && clauses.iter().all(|c| {
            let c = c.strip_prefix("now ").unwrap_or(c);
            BOILERPLATE_PHRASES
                .iter()
                .any(|p| c == *p || c == format!("{p} now"))
        })
}

fn extract_checks(transcript: &Value) -> (Vec<String>, Vec<String>) {
    let Some(arr) = transcript["checks"].as_array() else {
        return (Vec::new(), Vec::new());
    };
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
    let normalized = normalize_checks(raw);
    let mut checks = Vec::new();
    let mut failed = Vec::new();
    for run in normalized {
        let label = match run.passed {
            Some(true) => format!("{} (pass)", run.command),
            Some(false) => {
                failed.push(run.command.clone());
                format!("{} (fail)", run.command)
            }
            None => run.command,
        };
        checks.push(label);
    }
    if checks.len() > MAX_CHECKS {
        checks.drain(..checks.len() - MAX_CHECKS);
    }
    (checks, failed)
}

/// Slice of transcript entries in the active turn phase: after the last `user`
/// entry, and after any answered `ask` entry (an `ask` followed by a later
/// non-`ask` entry such as a tool call or assistant response).
pub(crate) fn current_turn_entries(transcript: &Value) -> &[Value] {
    let entries = transcript["entries"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let mut turn_start = 0;
    for (i, e) in entries.iter().enumerate() {
        if e["kind"] == "user" {
            turn_start = i + 1;
        }
    }
    let turn = &entries[turn_start..];
    // Answering an interactive `ask_question` / `AskUserQuestion` tool call
    // records a tool result rather than a `user` entry, so `turn` still spans
    // both sides of the answer. Advance past any `ask` that has a subsequent
    // non-`ask` entry (meaning the agent received the answer and continued).
    if let Some(last_non_ask) = turn.iter().rposition(|e| e["kind"] != "ask")
        && let Some(answered_ask) = turn[..last_non_ask]
            .iter()
            .rposition(|e| e["kind"] == "ask")
    {
        return &turn[answered_ask + 1..];
    }
    turn
}

/// Walk backwards through assistant entries in the current turn (since the last
/// `user` entry) to find the last non-boilerplate assistant message.
fn substantive_assistant_text(transcript: &Value) -> Option<String> {
    current_turn_entries(transcript)
        .iter()
        .rev()
        .filter(|e| e["kind"] == "assistant")
        .filter_map(|e| e["text"].as_str().map(str::trim))
        .find(|t| !is_generic_boilerplate(t))
        .map(String::from)
}

fn extract_behavior(
    handoff: Option<&str>,
    assistant_text: Option<&str>,
    changes: Option<&Value>,
) -> Vec<String> {
    if let Some(h) = handoff
        .map(str::trim)
        .filter(|h| !is_generic_boilerplate(h))
    {
        let items = extract_prose_items(h, MAX_BEHAVIOR);
        if !items.is_empty() {
            return items;
        }
    }
    if let Some(text) = assistant_text {
        let items = extract_prose_items(text, MAX_BEHAVIOR);
        if !items.is_empty() {
            return items;
        }
    }
    changes
        .and_then(|c| c["commits"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|c| c["subject"].as_str().map(str::trim))
        .filter(|s| !s.is_empty())
        .take(MAX_BEHAVIOR)
        .map(|s| clip_markdown(s, MAX_BEHAVIOR_CHARS))
        .collect()
}

fn extract_prose_items(text: &str, max: usize) -> Vec<String> {
    extract_markdown_items(text, false, max, MAX_BEHAVIOR_CHARS)
}

fn extract_risks(
    handoff: Option<&str>,
    assistant_text: Option<&str>,
    changes: Option<&Value>,
    failed_checks: &[String],
) -> Vec<String> {
    let mut risks = Vec::new();
    if let Some(dirty) = changes.and_then(|c| c["dirty"].as_u64()).filter(|&n| n > 0) {
        let noun = if dirty == 1 { "file" } else { "files" };
        risks.push(format!("{dirty} uncommitted {noun} in worktree"));
    }
    for cmd in failed_checks {
        push_unique(&mut risks, format!("Failed check: {cmd}"));
    }
    for source in [handoff, assistant_text].into_iter().flatten() {
        for line in extract_heading_risks(source) {
            push_unique(&mut risks, line);
        }
    }
    risks.truncate(MAX_RISKS);
    risks
}

fn extract_open_questions(
    transcript: &Value,
    handoff: Option<&str>,
    assistant_text: Option<&str>,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(questions) = transcript["question"].as_array() {
        for q in questions {
            if let Some(text) = q["question"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                push_question_item(&mut out, text);
            }
        }
    }
    for entry in current_turn_entries(transcript) {
        if entry["kind"] == "ask"
            && let Some(text) = entry["text"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            for item in extract_ask_questions(text) {
                push_question_item(&mut out, &item);
            }
        }
    }
    for source in [handoff, assistant_text].into_iter().flatten() {
        for item in extract_text_questions(source, Section::Behavior) {
            push_question_item(&mut out, &item);
        }
    }
    out.truncate(MAX_QUESTIONS);
    out
}

/// Extract question prompts from a transcript `ask` entry while skipping the
/// indented multiple-choice option lines (`  - ...`) emitted by `push_tool`.
fn extract_ask_questions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let (indent, line) = strip_blockquote_indent(raw);
        if line.is_empty() || indent > 0 {
            continue;
        }
        let (_, body) = strip_bullet_flag(line);
        let cleaned = unwrap_file_links(body);
        let cleaned = cleaned.trim();
        if !cleaned.is_empty() {
            out.push(cleaned.to_string());
            if out.len() >= MAX_QUESTIONS {
                break;
            }
        }
    }
    out
}

fn push_question_item(out: &mut Vec<String>, raw: &str) {
    if out.len() >= MAX_QUESTIONS {
        return;
    }
    let cleaned = strip_trailing_colon(&unwrap_file_links(raw.trim()));
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return;
    }
    let visible = visible_inline_text(trimmed);
    let lower = visible.trim().to_ascii_lowercase();
    if lower.is_empty()
        || matches!(lower.as_str(), "none" | "none." | "n/a" | "n/a.")
        || is_generic_boilerplate(&visible)
        || is_wrap_or_handoff_offer(&lower)
    {
        return;
    }
    push_unique_ci(out, clip_markdown(trimmed, MAX_BULLET_CHARS));
}

struct MarkdownScan {
    in_fence: bool,
    section: Section,
    in_table: bool,
    skip_deeper_than: Option<usize>,
}

struct ScannedLine<'a> {
    indent: usize,
    line: &'a str,
    is_table_data: bool,
}

impl MarkdownScan {
    fn new(section: Section) -> Self {
        Self {
            in_fence: false,
            section,
            in_table: false,
            skip_deeper_than: None,
        }
    }

    /// Advance past fences, blank lines, horizontal rules, table headers/dividers,
    /// and section headings. Returns `Some(ScannedLine)` for content lines, or
    /// `None` when the line was structural (with `heading_changed = true` when a
    /// heading switched sections).
    fn step<'a>(
        &mut self,
        lines: &[&'a str],
        idx: usize,
        heading_changed: &mut bool,
    ) -> Option<ScannedLine<'a>> {
        *heading_changed = false;
        let raw = lines[idx];
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            self.in_fence = !self.in_fence;
            self.in_table = false;
            self.skip_deeper_than = None;
            return None;
        }
        if self.in_fence || trimmed.is_empty() {
            self.in_table = false;
            return None;
        }
        let (indent, line) = strip_blockquote_indent(raw);
        if line.is_empty() || is_horizontal_rule(line) {
            self.in_table = false;
            self.skip_deeper_than = None;
            return None;
        }
        if is_table_separator(line) {
            self.in_table = true;
            self.skip_deeper_than = None;
            return None;
        }
        if line.contains('|') && next_is_table_separator(lines, idx) {
            self.in_table = false;
            self.skip_deeper_than = None;
            return None;
        }
        if let Some(heading) = heading_text(line) {
            self.section = classify_heading(heading);
            self.in_table = false;
            self.skip_deeper_than = None;
            *heading_changed = true;
            return None;
        }
        let is_table_data = if self.in_table && has_unquoted_pipe(line) {
            true
        } else {
            self.in_table = false;
            looks_like_table_row(line)
        };
        Some(ScannedLine {
            indent,
            line,
            is_table_data,
        })
    }
}

fn extract_text_questions(text: &str, default_section: Section) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut scan = MarkdownScan::new(default_section);
    let mut saw_question_in_section = false;

    for i in 0..lines.len() {
        let mut heading_changed = false;
        let Some(scanned) = scan.step(&lines, i, &mut heading_changed) else {
            if heading_changed {
                saw_question_in_section = false;
            }
            continue;
        };
        if scanned.is_table_data || scan.section == Section::Skip {
            continue;
        }
        if let Some(parent_indent) = scan.skip_deeper_than {
            if scanned.indent > parent_indent {
                continue;
            }
            scan.skip_deeper_than = None;
        }
        let (is_bullet, body) = strip_bullet_flag(scanned.line);
        let cleaned = unwrap_file_links(body);
        let cleaned = cleaned.trim();
        if cleaned.is_empty() || is_lead_in_label(cleaned) {
            continue;
        }
        if scan.section == Section::Question {
            if saw_question_in_section && is_option_bullet(cleaned) {
                continue;
            }
            out.push(cleaned.to_string());
            saw_question_in_section = true;
            scan.skip_deeper_than = Some(scanned.indent);
        } else {
            let questions = extract_question_sentences(cleaned);
            if !questions.is_empty() {
                out.extend(questions);
                scan.skip_deeper_than = is_bullet.then_some(scanned.indent);
            }
        }
        if out.len() >= MAX_QUESTIONS {
            break;
        }
    }
    out
}

fn extract_question_sentences(line: &str) -> Vec<String> {
    extract_question_clauses(line, true)
}

fn extract_question_clauses(line: &str, include_context: bool) -> Vec<String> {
    if !line.contains('?') {
        return Vec::new();
    }
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut prev_sentences: Vec<&str> = Vec::new();
    let mut i = 0usize;
    let mut clause_start = 0usize;
    let mut in_double_quote = false;
    let mut paren_depth = 0usize;

    while i < line.len() {
        match bytes[i] {
            b'\\' => {
                i = next_escaped_end(line, i);
                continue;
            }
            b'`' => {
                if let Some((end, _, _)) = parse_code_span(line, i) {
                    i = end;
                    continue;
                }
            }
            b'[' => {
                if let Some((end, _, _, _)) = parse_link(line, i) {
                    i = end;
                    continue;
                }
            }
            b'"' => {
                if in_double_quote {
                    in_double_quote = false;
                } else {
                    let prev_ok = i == 0
                        || line[..i].chars().next_back().is_some_and(|c| {
                            c.is_whitespace() || matches!(c, '(' | '[' | ':' | '-' | '—' | '–')
                        });
                    if prev_ok && line[i + 1..].contains('"') {
                        in_double_quote = true;
                    }
                }
            }
            b'(' if !in_double_quote => paren_depth += 1,
            b')' if !in_double_quote => paren_depth = paren_depth.saturating_sub(1),
            b'.' | b'!' if !in_double_quote && paren_depth == 0 => {
                if is_sentence_boundary(line, i, clause_start) {
                    let prev = line[clause_start..=i].trim();
                    if !prev.is_empty() {
                        prev_sentences.push(prev);
                    }
                    clause_start = i + 1;
                }
            }
            b'?' if !in_double_quote => {
                let next_ch = line[i + 1..].chars().next();
                let closing_paren = next_ch == Some(')') && paren_depth > 0;
                let next_ok = !closing_paren
                    && next_ch.is_none_or(|c| {
                        c.is_whitespace() || matches!(c, ')' | ']' | '*' | '_' | '\'')
                    });
                let mut end = i + 1;
                while end < line.len() && matches!(bytes[end], b'*' | b'_') {
                    end += 1;
                }
                let raw_clause = line[clause_start..end].trim();
                let before_q = line[clause_start..i].trim();
                let in_url = before_q
                    .split_whitespace()
                    .last()
                    .is_some_and(|w| w.contains("://") || w.starts_with("www."));
                if next_ok && !in_url && is_substantive_question_clause(raw_clause) {
                    let item = if include_context {
                        prepend_question_context(raw_clause, &prev_sentences)
                    } else {
                        raw_clause.to_string()
                    };
                    out.push(item);
                }
                prev_sentences.clear();
                clause_start = end;
                paren_depth = 0;
                i = end;
                continue;
            }
            _ => {}
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn question_needs_context(clause: &str) -> bool {
    let visible = visible_inline_text(clause);
    let words: Vec<String> = visible
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’')
                .to_ascii_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() <= 3 {
        return true;
    }
    if words
        .first()
        .is_some_and(|w| matches!(w.as_str(), "so" | "or"))
    {
        return true;
    }
    words.iter().any(|w| {
        matches!(
            w.as_str(),
            "that"
                | "that's"
                | "that’s"
                | "this"
                | "it"
                | "it's"
                | "it’s"
                | "its"
                | "these"
                | "those"
                | "them"
        )
    })
}

fn visible_len(s: &str) -> usize {
    let mut segs = Vec::new();
    tokenize_inline(s, &mut segs);
    segs.iter().map(Seg::vis).sum()
}

fn prepend_question_context(raw_clause: &str, prev_sentences: &[&str]) -> String {
    const MAX_CONTEXT_SENTENCES: usize = 2;

    if prev_sentences.is_empty() || !question_needs_context(raw_clause) {
        return raw_clause.to_string();
    }
    let mut used = visible_len(raw_clause);
    let mut chosen: Vec<&str> = Vec::new();
    for &sent in prev_sentences.iter().rev().take(MAX_CONTEXT_SENTENCES) {
        let sent_vis = visible_len(sent);
        if used + 1 + sent_vis <= MAX_BULLET_CHARS {
            chosen.push(sent);
            used += 1 + sent_vis;
        } else {
            break;
        }
    }
    if chosen.is_empty() {
        return raw_clause.to_string();
    }
    chosen.reverse();
    let mut combined = chosen.join(" ");
    combined.push(' ');
    combined.push_str(raw_clause);
    combined
}

fn is_sentence_boundary(line: &str, punct_idx: usize, clause_start: usize) -> bool {
    if !line[punct_idx + 1..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
    {
        return false;
    }
    let word = line[clause_start..=punct_idx]
        .split_whitespace()
        .last()
        .unwrap_or("");
    if word.ends_with("..") {
        return false;
    }
    if line.as_bytes()[punct_idx] == b'.' {
        let lower = word
            .trim_matches(|c: char| matches!(c, '*' | '_' | '(' | ')' | '"'))
            .to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "e.g." | "i.e." | "etc." | "vs." | "mr." | "mrs." | "ms." | "dr."
        ) {
            return false;
        }
        let stem = lower.trim_end_matches('.');
        if !stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    true
}

fn is_substantive_question_clause(clause: &str) -> bool {
    let visible = visible_inline_text(clause);
    let trimmed = visible.trim();
    if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    if trimmed.split_whitespace().count() < 2 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    !is_wrap_or_handoff_offer(&lower) && !is_rhetorical_heading_question(trimmed)
}

fn is_pure_question_line(cleaned: &str) -> bool {
    let qs = extract_question_clauses(cleaned, false);
    qs.first().is_some_and(|first| {
        let trimmed = cleaned.trim();
        trimmed.starts_with(first.as_str())
    })
}

fn is_option_bullet(cleaned: &str) -> bool {
    let visible = visible_inline_text(cleaned);
    let lower = visible.trim_start().to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("option ") else {
        return false;
    };
    let mut chars = rest.chars();
    let Some(tag) = chars.next() else {
        return false;
    };
    tag.is_ascii_alphanumeric()
        && chars
            .next()
            .is_some_and(|c| matches!(c, ':' | ')' | '.' | ' ' | '-' | '—' | '–'))
}

fn is_rhetorical_heading_question(text: &str) -> bool {
    let trimmed = text.trim().trim_end_matches('?').trim();
    let lower = trimmed.to_ascii_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 {
        return false;
    }
    matches!(
        lower.as_str(),
        "why"
            | "what changed"
            | "what was fixed"
            | "what was changed"
            | "what's next"
            | "whats next"
            | "what next"
            | "how it works"
            | "how does it work"
            | "so what"
    )
}

fn extract_heading_risks(text: &str) -> Vec<String> {
    extract_markdown_items(text, true, MAX_RISKS, MAX_BULLET_CHARS)
}

fn extract_markdown_items(
    text: &str,
    want_risks: bool,
    max: usize,
    max_chars: usize,
) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut scan = MarkdownScan::new(Section::Behavior);
    let mut after_question = false;
    for i in 0..lines.len() {
        let mut heading_changed = false;
        let Some(scanned) = scan.step(&lines, i, &mut heading_changed) else {
            if heading_changed {
                after_question = false;
            }
            continue;
        };
        let target_section = if want_risks {
            scan.section == Section::Risk
        } else {
            scan.section == Section::Behavior
        };
        if !target_section {
            continue;
        }
        let (is_bullet, cleaned) = if scanned.is_table_data {
            scan.skip_deeper_than = None;
            let Some(row) = format_table_row(scanned.line) else {
                continue;
            };
            (false, unwrap_file_links(&row))
        } else {
            if let Some(parent_indent) = scan.skip_deeper_than {
                if scanned.indent > parent_indent {
                    if let Some(prev) = out.last_mut() {
                        *prev = strip_trailing_colon(prev);
                    }
                    continue;
                }
                scan.skip_deeper_than = None;
            }
            let (is_bullet, body) = strip_bullet_flag(scanned.line);
            (is_bullet, unwrap_file_links(body))
        };
        let cleaned = cleaned.trim();
        if !scanned.is_table_data && is_lead_in_label(cleaned) {
            continue;
        }
        if !want_risks && !scanned.is_table_data {
            if is_pure_question_line(cleaned) {
                after_question = true;
                scan.skip_deeper_than = is_bullet.then_some(scanned.indent);
                continue;
            }
            if after_question && is_option_bullet(cleaned) {
                scan.skip_deeper_than = is_bullet.then_some(scanned.indent);
                continue;
            }
            after_question = false;
        }
        if should_keep_item(cleaned, want_risks) {
            out.push(cleaned.to_string());
            scan.skip_deeper_than = is_bullet.then_some(scanned.indent);
            if out.len() >= max {
                break;
            }
        }
    }
    if let Some(last) = out.last_mut() {
        *last = strip_trailing_colon(last);
    }
    out.into_iter()
        .map(|item| clip_markdown(&item, max_chars))
        .collect()
}

fn next_is_table_separator(lines: &[&str], idx: usize) -> bool {
    lines
        .get(idx + 1)
        .is_some_and(|next| is_table_separator(strip_blockquote(next.trim())))
}

fn should_keep_item(cleaned: &str, want_risks: bool) -> bool {
    if cleaned.is_empty() {
        return false;
    }
    if want_risks {
        let lower = cleaned.to_ascii_lowercase();
        !matches!(lower.as_str(), "none" | "none." | "n/a" | "n/a.")
    } else {
        !is_generic_boilerplate(cleaned)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Behavior,
    Risk,
    Question,
    Skip,
}

fn classify_heading(heading: &str) -> Section {
    if is_question_heading(heading) {
        Section::Question
    } else if is_risk_heading(heading) {
        Section::Risk
    } else if is_skip_heading(heading) {
        Section::Skip
    } else {
        Section::Behavior
    }
}

fn is_question_heading(heading: &str) -> bool {
    const EXACT: &[&str] = &[
        "question",
        "questions",
        "open question",
        "open questions",
        "one question",
        "a question",
        "decision needed",
        "decisions needed",
        "needs decision",
        "need decision",
        "needs your decision",
        "needs input",
        "needs your input",
        "you decide",
        "your decision",
        "your call",
        "clarification needed",
        "needs clarification",
    ];
    let lower = heading.trim().trim_end_matches(':').to_ascii_lowercase();
    if EXACT.contains(&lower.as_str()) {
        return true;
    }
    [
        "open question",
        "unresolved question",
        "question for ",
        "questions for ",
        "decision needed",
        "decisions needed",
        "needs decision",
        "needs your decision",
        "needs input",
        "needs your input",
        "you decide",
        "for you to decide",
        "clarification needed",
        "needs clarification",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

fn is_skip_heading(heading: &str) -> bool {
    const EXACT: &[&str] = &[
        "checks",
        "checks run",
        "checks actually run",
        "verification",
        "validation",
        "local validation",
        "tests",
        "tests run",
        "testing",
        "test results",
        "commands",
        "commands run",
        "files",
        "files changed",
        "changed files",
        "files touched",
        "modified files",
        "changed paths",
        "attribution",
        "implementation attribution",
        "handoff",
        "how to try",
        "try it",
        "try the change",
        "commands to try",
        "checkout",
        "checkout & commands",
        "next steps",
        "links",
        "references",
    ];
    let lower = heading.trim().trim_end_matches(':').to_ascii_lowercase();
    if EXACT.contains(&lower.as_str()) {
        return true;
    }
    [
        "checks run",
        "checks actually run",
        "implementation attribution",
        "changed paths",
        "files changed",
        "changed files",
        "files touched",
        "how to try",
        "commands to try",
        "local validation",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

fn heading_text(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix('#') {
        let text = rest.trim_start_matches('#').trim();
        return (!text.is_empty()).then_some(text);
    }
    if let Some(inner) = line
        .strip_prefix("**")
        .and_then(|s| s.strip_suffix("**:").or_else(|| s.strip_suffix("**")))
    {
        let text = inner.trim_end_matches(':').trim();
        if !text.is_empty()
            && !text.contains("**")
            && (!text.ends_with('?') || is_rhetorical_heading_question(text))
        {
            return Some(text);
        }
    }
    None
}

fn is_risk_heading(heading: &str) -> bool {
    let lower = heading.to_ascii_lowercase();
    ["risk", "caveat", "gap", "shortcut"]
        .iter()
        .any(|k| lower.contains(k))
}

/// Strip leading markdown blockquote `> ` markers.
#[must_use]
pub fn strip_blockquote(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix('>') {
            line = rest.trim_start();
        } else {
            return trimmed;
        }
    }
}

/// Strip leading blockquote `>` prefixes while preserving the remaining
/// line's indentation column count (spaces = 1, tabs = 4) and trimmed content.
fn strip_blockquote_indent(mut line: &str) -> (usize, &str) {
    loop {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix('>') {
            line = rest.strip_prefix(' ').unwrap_or(rest);
        } else {
            break;
        }
    }
    let mut indent = 0usize;
    let mut byte_idx = 0usize;
    for (i, ch) in line.char_indices() {
        match ch {
            ' ' => {
                indent += 1;
                byte_idx = i + 1;
            }
            '\t' => {
                indent += 4;
                byte_idx = i + 1;
            }
            _ => break,
        }
    }
    (indent, line[byte_idx..].trim_end())
}

/// Whether `line` is a markdown thematic break / horizontal rule (`---`, `***`, `___`).
#[must_use]
pub fn is_horizontal_rule(line: &str) -> bool {
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for ch in line.chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        if matches!(ch, '-' | '*' | '_') {
            match marker {
                None => {
                    marker = Some(ch);
                    count = 1;
                }
                Some(m) if m == ch => count += 1,
                Some(_) => return false,
            }
        } else {
            return false;
        }
    }
    count >= 3
}

/// Whether `line` is a GFM markdown table separator row (e.g. `| --- | :---: |`),
/// including legacy rows clipped with a trailing ellipsis.
#[must_use]
pub fn is_table_separator(line: &str) -> bool {
    let trimmed = line.trim().trim_end_matches('…').trim();
    if !trimmed.contains('|') {
        return false;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut saw_cell = false;
    for raw_cell in inner.split('|') {
        let cell = raw_cell.trim();
        if cell.is_empty() {
            return false;
        }
        let body = cell.strip_prefix(':').unwrap_or(cell);
        let body = body.strip_suffix(':').unwrap_or(body);
        if body.is_empty() || !body.chars().all(|c| c == '-') {
            return false;
        }
        saw_cell = true;
    }
    saw_cell
}

/// Whether `line` looks like a standalone pipe-delimited markdown table row
/// (e.g. `| col1 | col2 |` or a legacy clipped row `| col1 | col2…`).
#[must_use]
pub fn looks_like_table_row(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('|') && (trimmed.ends_with('|') || trimmed.matches('|').count() >= 2)
}

fn has_unquoted_pipe(line: &str) -> bool {
    let mut in_code = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && !in_code && chars.peek() == Some(&'|') {
            chars.next();
        } else if c == '`' {
            in_code = !in_code;
        } else if c == '|' && !in_code {
            return true;
        }
    }
    false
}

/// Format a pipe-delimited markdown table row by joining non-empty trimmed cells
/// with ` · `, respecting inline code spans and escaped `\|`.
#[must_use]
pub fn format_table_row(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut in_code = false;
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && !in_code && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
        } else if c == '`' {
            in_code = !in_code;
            cur.push(c);
        } else if c == '|' && !in_code {
            let cell = cur.trim();
            if !cell.is_empty() {
                cells.push(cell.to_string());
            }
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    let cell = cur.trim();
    if !cell.is_empty() {
        cells.push(cell.to_string());
    }
    (!cells.is_empty()).then(|| cells.join(" · "))
}

fn strip_bullet_flag(line: &str) -> (bool, &str) {
    if let Some(rest) = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("• "))
    {
        return (true, rest.trim());
    }
    // Strip numbered list prefix like "1. " or "2) ".
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && let Some(rest) = line[digits..]
            .strip_prefix(". ")
            .or_else(|| line[digits..].strip_prefix(") "))
    {
        return (true, rest.trim());
    }
    (false, line.trim())
}

/// Replace local `[label](file://...)` markdown links with just `label` while
/// leaving inline code spans and web links (`http://`/`https://`) untouched.
#[must_use]
pub fn unwrap_file_links(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match bytes[i] {
            b'\\' => {
                let end = next_escaped_end(s, i);
                out.push_str(&s[i..end]);
                i = end;
            }
            b'`' => {
                if let Some((end, _, _)) = parse_code_span(s, i) {
                    out.push_str(&s[i..end]);
                    i = end;
                } else {
                    out.push('`');
                    i += 1;
                }
            }
            b'[' => {
                if let Some((end, label, url, _)) = parse_link(s, i) {
                    if url.len() >= 7 && url[..7].eq_ignore_ascii_case("file://") {
                        out.push_str(label);
                    } else {
                        out.push_str(&s[i..end]);
                    }
                    i = end;
                } else {
                    out.push('[');
                    i += 1;
                }
            }
            _ => {
                let Some(ch) = s[i..].chars().next() else {
                    break;
                };
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

fn visible_inline_text(s: &str) -> String {
    let mut segs = Vec::new();
    tokenize_inline(s.trim(), &mut segs);
    let mut visible = String::new();
    for seg in &segs {
        match *seg {
            Seg::Space(sp) | Seg::Plain(sp) => visible.push_str(sp),
            Seg::Code { raw, ticks, .. } => visible.push_str(&raw[ticks..raw.len() - ticks]),
            Seg::Link { label, .. } => visible.push_str(label),
            Seg::Open(_) | Seg::Close(_) => {}
        }
    }
    visible
}

/// Whether `s` is a pure label or short lead-in ending in `:` (such as
/// `Today:`, `What the helpers found:`, `**These break for sure:**`, or
/// `**a.rs** & **b.rs**:`) rather than a substantive standalone summary item.
#[must_use]
pub fn is_lead_in_label(s: &str) -> bool {
    let mut segs = Vec::new();
    tokenize_inline(s.trim(), &mut segs);
    let visible = visible_inline_text(s);
    let trimmed = visible.trim();
    let Some(body) = trimmed.strip_suffix(':') else {
        return false;
    };
    let body = body.trim();
    if body.is_empty() {
        return true;
    }
    let words = body.split_whitespace().count();
    if words <= 5 && body.chars().count() <= 45 {
        return true;
    }
    // Styled group header (e.g. `**crates/core/src/a.rs** & **crates/core/src/b.rs**:`):
    // every non-connector token is inside bold, inline code, or a link.
    let mut bold_depth = 0usize;
    let mut saw_styled = false;
    for seg in &segs {
        match *seg {
            Seg::Open("**" | "__" | "***") => bold_depth += 1,
            Seg::Close("**" | "__" | "***") => {
                bold_depth = bold_depth.saturating_sub(1);
            }
            Seg::Code { .. } | Seg::Link { .. } => saw_styled = true,
            Seg::Plain(_) if bold_depth > 0 => saw_styled = true,
            Seg::Plain(text) => {
                let core = text.trim_matches(|c: char| matches!(c, ':' | ',' | ';' | '(' | ')'));
                let lower = core.to_ascii_lowercase();
                if !core.is_empty()
                    && !matches!(
                        lower.as_str(),
                        "&" | "/" | "+" | "-" | "—" | "–" | "and" | "or" | "in" | "for" | "with"
                    )
                {
                    return false;
                }
            }
            Seg::Space(_) | Seg::Open(_) | Seg::Close(_) => {}
        }
    }
    saw_styled
}

/// Remove a dangling trailing `:` from a standalone summary bullet.
#[must_use]
pub fn strip_trailing_colon(s: &str) -> String {
    let trimmed = s.trim_end();
    if let Some(stripped) = trimmed.strip_suffix(':') {
        stripped.trim_end().to_string()
    } else {
        trimmed.to_string()
    }
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !item.is_empty() && !list.iter().any(|existing| existing == &item) {
        list.push(item);
    }
}

fn push_unique_ci(list: &mut Vec<String>, item: String) {
    if !item.is_empty()
        && !list
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&item))
    {
        list.push(item);
    }
}

#[derive(Debug)]
enum Seg<'a> {
    Space(&'a str),
    Plain(&'a str),
    Code {
        raw: &'a str,
        ticks: usize,
        vis: usize,
    },
    Link {
        raw: &'a str,
        label: &'a str,
        url: &'a str,
        vis: usize,
    },
    Open(&'a str),
    Close(&'a str),
}

impl Seg<'_> {
    fn vis(&self) -> usize {
        match self {
            Self::Space(s) | Self::Plain(s) => s.chars().count(),
            Self::Code { vis, .. } | Self::Link { vis, .. } => *vis,
            Self::Open(_) | Self::Close(_) => 0,
        }
    }
}

fn tokenize_inline<'a>(s: &'a str, out: &mut Vec<Seg<'a>>) {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap();
        if ch == ' ' || ch == '\t' {
            let start = i;
            while i < s.len() && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            out.push(Seg::Space(&s[start..i]));
            continue;
        }
        if ch == '`'
            && let Some((end, ticks, vis)) = parse_code_span(s, i)
        {
            out.push(Seg::Code {
                raw: &s[i..end],
                ticks,
                vis,
            });
            i = end;
            continue;
        }
        if ch == '['
            && let Some((end, label, url, vis)) = parse_link(s, i)
        {
            out.push(Seg::Link {
                raw: &s[i..end],
                label,
                url,
                vis,
            });
            i = end;
            continue;
        }
        if matches!(ch, '*' | '~' | '_')
            && let Some((delim, inner_end, close_end)) = parse_delim_span(s, i)
        {
            out.push(Seg::Open(delim));
            tokenize_inline(&s[i + delim.len()..inner_end], out);
            out.push(Seg::Close(delim));
            i = close_end;
            continue;
        }
        let start = i;
        i += ch.len_utf8();
        while i < s.len() {
            let next = s[i..].chars().next().unwrap();
            if matches!(next, ' ' | '\t' | '`' | '[' | '*' | '~' | '_') {
                break;
            }
            i += next.len_utf8();
        }
        out.push(Seg::Plain(&s[start..i]));
    }
}

fn parse_code_span(s: &str, start: usize) -> Option<(usize, usize, usize)> {
    let bytes = s.as_bytes();
    let mut ticks = 0;
    while start + ticks < bytes.len() && bytes[start + ticks] == b'`' {
        ticks += 1;
    }
    let mut i = start + ticks;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - run_start == ticks {
                let inner = &s[start + ticks..run_start];
                return Some((i, ticks, inner.chars().count()));
            }
        } else {
            i += 1;
        }
    }
    None
}

fn next_escaped_end(s: &str, backslash: usize) -> usize {
    backslash + 1 + s[backslash + 1..].chars().next().map_or(0, char::len_utf8)
}

fn parse_link(s: &str, start: usize) -> Option<(usize, &str, &str, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut i = start + 1;
    let mut brackets = 1usize;
    while i < s.len() {
        match bytes[i] {
            b'\\' => i = next_escaped_end(s, i),
            b'`' => {
                if let Some((end, _, _)) = parse_code_span(s, i) {
                    i = end;
                } else {
                    i += 1;
                }
            }
            b'[' => {
                brackets += 1;
                i += 1;
            }
            b']' => {
                brackets -= 1;
                if brackets == 0 {
                    break;
                }
                i += 1;
            }
            _ => i += s[i..].chars().next().map_or(1, char::len_utf8),
        }
    }
    if brackets != 0 || bytes.get(i + 1) != Some(&b'(') {
        return None;
    }
    let label = &s[start + 1..i];
    let url_start = i + 2;
    let mut j = url_start;
    let mut parens = 1usize;
    while j < s.len() {
        match bytes[j] {
            b'\\' => j = next_escaped_end(s, j),
            b' ' | b'\t' | b'\n' | b'\r' => return None,
            b'(' => {
                parens += 1;
                j += 1;
            }
            b')' => {
                parens -= 1;
                if parens == 0 {
                    break;
                }
                j += 1;
            }
            _ => j += s[j..].chars().next().map_or(1, char::len_utf8),
        }
    }
    if parens != 0 || j == url_start {
        return None;
    }
    let url = &s[url_start..j];
    let mut label_segs = Vec::new();
    tokenize_inline(label, &mut label_segs);
    let vis: usize = label_segs.iter().map(Seg::vis).sum();
    Some((j + 1, label, url, vis))
}

fn parse_delim_span(s: &str, start: usize) -> Option<(&'static str, usize, usize)> {
    const DELIMS: &[&str] = &["***", "**", "~~", "__", "*", "_"];
    let rest = &s[start..];
    let delim = *DELIMS.iter().find(|&&d| rest.starts_with(d))?;
    let is_underscore = delim.starts_with('_');
    if is_underscore
        && s[..start]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    let after_open = start + delim.len();
    let first_inner = s[after_open..].chars().next()?;
    if first_inner.is_whitespace() || rest[delim.len()..].starts_with(delim) {
        return None;
    }
    let mut i = after_open;
    let bytes = s.as_bytes();
    while i < s.len() {
        if bytes[i] == b'\\' {
            i = next_escaped_end(s, i);
            continue;
        }
        if bytes[i] == b'`'
            && let Some((end, _, _)) = parse_code_span(s, i)
        {
            i = end;
            continue;
        }
        if bytes[i] == b'['
            && let Some((end, _, _, _)) = parse_link(s, i)
        {
            i = end;
            continue;
        }
        if s[i..].starts_with(delim) {
            let prev = s[after_open..i].chars().next_back();
            let close_end = i + delim.len();
            let next = s[close_end..].chars().next();
            let same_delim_char = delim.as_bytes()[0];
            let extra_same = bytes.get(close_end) == Some(&same_delim_char) && delim.len() < 3;
            let underscore_ok = !is_underscore || !next.is_some_and(char::is_alphanumeric);
            if !extra_same && underscore_ok && prev.is_some_and(|c| !c.is_whitespace()) {
                return Some((delim, i, close_end));
            }
        }
        i += s[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Clip `s` to at most `max` visible characters at a word boundary without
/// breaking inline markdown (`code`, `**bold**`, `*italic*`, `[label](url)`).
/// Link destination URLs do not count against the visible character budget.
fn clip_markdown(s: &str, max: usize) -> String {
    let mut segs = Vec::new();
    tokenize_inline(s, &mut segs);
    let total_vis: usize = segs.iter().map(Seg::vis).sum();
    if total_vis <= max {
        return s.to_string();
    }

    let mut out = String::new();
    let mut open_delims: Vec<&str> = Vec::new();
    let mut used = 0usize;
    let mut pending_space: Option<&str> = None;
    let mut last_sentence_end: Option<(usize, usize)> = None;
    let mut idx = 0;

    while idx < segs.len() {
        if let Seg::Space(sp) = segs[idx] {
            pending_space = Some(sp);
            idx += 1;
            continue;
        }
        let group_start = idx;
        let mut group_vis = 0usize;
        while idx < segs.len() && !matches!(segs[idx], Seg::Space(_)) {
            group_vis += segs[idx].vis();
            idx += 1;
        }
        let group = &segs[group_start..idx];
        let space_vis = pending_space.map_or(0, |sp| sp.chars().count());
        if used + space_vis + group_vis <= max {
            if let Some(sp) = pending_space.take() {
                out.push_str(sp);
                used += space_vis;
            }
            for seg in group {
                emit_seg(seg, &mut out, &mut open_delims);
            }
            used += group_vis;
            if open_delims.is_empty() && idx < segs.len() && group_ends_sentence(group) {
                last_sentence_end = Some((out.len(), used));
            }
        } else {
            if let Some((byte_len, sent_vis)) = last_sentence_end
                && sent_vis * 2 >= max
            {
                out.truncate(byte_len);
                return out;
            }
            if used == 0 {
                clip_first_group(group, max, &mut out, &mut open_delims);
            }
            break;
        }
    }

    while let Some(d) = open_delims.pop() {
        out.push_str(d);
    }
    out.push('…');
    out
}

fn group_ends_sentence(group: &[Seg<'_>]) -> bool {
    let last_content = group
        .iter()
        .rev()
        .find(|s| !matches!(s, Seg::Close(_) | Seg::Open(_)));
    let Some(Seg::Plain(tail)) = last_content else {
        return false;
    };
    let Some(punct) = tail.chars().next_back() else {
        return false;
    };
    if !matches!(punct, '.' | '!' | '?') || tail.ends_with("..") {
        return false;
    }
    if punct == '.' {
        let lower = tail.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "e.g." | "i.e." | "etc." | "vs." | "mr." | "mrs." | "ms." | "dr."
        ) {
            return false;
        }
        let stem = &tail[..tail.len() - 1];
        if !stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    true
}

fn emit_seg<'a>(seg: &Seg<'a>, out: &mut String, open_delims: &mut Vec<&'a str>) {
    match *seg {
        Seg::Space(s) | Seg::Plain(s) | Seg::Code { raw: s, .. } | Seg::Link { raw: s, .. } => {
            out.push_str(s);
        }
        Seg::Open(d) => {
            open_delims.push(d);
            out.push_str(d);
        }
        Seg::Close(d) => {
            if open_delims.last() == Some(&d) {
                open_delims.pop();
            }
            out.push_str(d);
        }
    }
}

fn clip_first_group<'a>(
    group: &[Seg<'a>],
    max: usize,
    out: &mut String,
    open_delims: &mut Vec<&'a str>,
) {
    let mut rem = max;
    for (idx, seg) in group.iter().enumerate() {
        match *seg {
            Seg::Open(d) => {
                let has_visible_ahead = group[idx + 1..].iter().any(|s| s.vis() > 0);
                if rem > 0 && has_visible_ahead {
                    open_delims.push(d);
                    out.push_str(d);
                }
            }
            Seg::Close(d) => {
                if open_delims.last() == Some(&d) {
                    open_delims.pop();
                    out.push_str(d);
                }
            }
            Seg::Space(s) | Seg::Plain(s) => {
                let take: String = s.chars().take(rem).collect();
                let took = take.chars().count();
                out.push_str(&take);
                rem = rem.saturating_sub(took);
                if rem == 0 {
                    break;
                }
            }
            Seg::Code { raw, ticks, vis } => {
                if rem == 0 {
                    break;
                }
                if vis <= rem {
                    out.push_str(raw);
                    rem -= vis;
                } else {
                    let delim = &raw[..ticks];
                    let inner = &raw[ticks..raw.len() - ticks];
                    let take: String = inner.chars().take(rem).collect();
                    out.push_str(delim);
                    out.push_str(&take);
                    out.push_str(delim);
                    break;
                }
            }
            Seg::Link {
                raw,
                label,
                url,
                vis,
            } => {
                if rem == 0 {
                    break;
                }
                if vis <= rem {
                    out.push_str(raw);
                    rem -= vis;
                } else {
                    let clipped = clip_markdown(label, rem);
                    let trimmed = clipped.trim_end_matches('…');
                    if !trimmed.is_empty() {
                        let _ = write!(out, "[{trimmed}]({url})");
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn boilerplate_detection_filters_signoffs_but_keeps_real_messages() {
        assert!(is_generic_boilerplate(""));
        assert!(is_generic_boilerplate("Done!"));
        assert!(is_generic_boilerplate("All tests pass, ready to wrap."));
        assert!(is_generic_boilerplate(
            "Clippy is clean and ready for review"
        ));
        assert!(!is_generic_boilerplate("Should I do A or B?"));
        assert!(!is_generic_boilerplate(
            "Updated crates/server/src/notices.rs"
        ));
        assert!(!is_generic_boilerplate("Added `ExecutiveBrief` extraction"));
    }

    #[test]
    fn extract_walks_past_boilerplate_and_extracts_checks_and_risks() {
        let changes = json!({
            "dirty": 2,
            "files": [{"path": "src/f0.rs", "added": 14, "removed": 0}],
            "commits": [{"subject": "Fallback commit subject"}]
        });
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Implement brief"},
                {"kind": "assistant", "text": "Wired executive brief extraction.\n\n## Validation gaps\n- Live float not tested locally"},
                {"kind": "assistant", "text": "All tests pass, ready to wrap!"}
            ],
            "checks": [
                {"command": "cargo fmt --all && cargo test --workspace", "passed": false},
                {"command": "nix --extra-experimental-features 'nix-command flakes' develop --command bash -c 'cargo fmt --all --check && cargo test --workspace'", "passed": true},
                {"command": "cargo clippy --workspace", "passed": false}
            ]
        });
        let brief = ExecutiveBrief::extract(&transcript, Some(&changes), None, "settled", 100);
        assert_eq!(
            brief.behavior_changed,
            vec!["Wired executive brief extraction."]
        );
        assert_eq!(
            brief.checks_run,
            vec![
                "cargo fmt --all --check (pass)",
                "cargo test --workspace (pass)",
                "cargo clippy --workspace (fail)"
            ]
        );
        assert_eq!(
            brief.shortcuts_risks,
            vec![
                "2 uncommitted files in worktree",
                "Failed check: cargo clippy --workspace",
                "Live float not tested locally",
            ]
        );
        let compact = brief.format_compact();
        assert!(compact.contains("Summary:\n- Wired executive brief extraction."));
        assert!(compact.contains("Risks: 2 uncommitted files in worktree"));
        assert!(!compact.contains("Files:"));
    }

    #[test]
    fn docs_only_task_without_checks_reports_no_spurious_risk() {
        let changes = json!({
            "dirty": 0,
            "files": [{"path": "README.md", "added": 5, "removed": 1}],
            "commits": [{"subject": "Document executive brief"}]
        });
        let brief = ExecutiveBrief::extract(&json!({}), Some(&changes), None, "settled", 10);
        assert_eq!(brief.behavior_changed, vec!["Document executive brief"]);
        assert_eq!(brief.checks_run, Vec::<String>::new());
        assert_eq!(brief.shortcuts_risks, Vec::<String>::new());
    }

    #[test]
    fn merge_with_override_does_not_carry_stale_risks_or_checks() {
        let existing = ExecutiveBrief {
            summary: Some("Old settled paragraph.".into()),
            behavior_changed: vec!["Old settled summary".into()],
            status: vec!["pushed".into()],
            checks_run: vec!["cargo test (fail)".into()],
            failing_checks: vec!["cargo test".into()],
            root_cause: Some("Old root cause".into()),
            open_questions: vec!["Old question?".into()],
            shortcuts_risks: vec!["2 uncommitted files in worktree".into()],
            generated_at: 50,
            source: "settled".into(),
        };
        let extracted = ExecutiveBrief {
            generated_at: 100,
            source: "stop_task".into(),
            ..Default::default()
        };
        let explicit = ExecutiveBrief {
            behavior_changed: vec!["Caller summary".into()],
            ..Default::default()
        };
        let merged = ExecutiveBrief::merge_with_override(
            Some(explicit),
            extracted,
            Some(&existing),
            "stop_task",
            100,
        );
        assert_eq!(merged.behavior_changed, vec!["Caller summary"]);
        // A stale summary must not sit above fresh behavior bullets.
        assert_eq!(merged.summary, None);
        assert_eq!(merged.status, Vec::<String>::new());
        assert_eq!(merged.checks_run, Vec::<String>::new());
        assert_eq!(merged.shortcuts_risks, Vec::<String>::new());
        assert_eq!(merged.source, "stop_task");

        // Empty live extraction still falls back to existing behavior_changed.
        let fallback = ExecutiveBrief::merge_with_override(
            None,
            ExecutiveBrief::default(),
            Some(&existing),
            "stop_task",
            100,
        );
        assert_eq!(fallback.behavior_changed, vec!["Old settled summary"]);
        assert_eq!(fallback.summary.as_deref(), Some("Old settled paragraph."));
        assert_eq!(fallback.checks_run, Vec::<String>::new());
        assert_eq!(fallback.shortcuts_risks, Vec::<String>::new());
    }

    #[test]
    fn empty_brief_omits_empty_fields_in_json_and_deserializes_legacy_files_touched() {
        let empty = ExecutiveBrief::default();
        assert!(empty.is_empty());
        assert_eq!(serde_json::to_value(&empty).unwrap(), json!({}));

        let legacy = json!({
            "files_touched": ["crates/core/src/brief.rs (+12 -3)"],
            "behavior_changed": ["Kept legacy task records readable"],
            "checks_run": ["cargo test --workspace (pass)"],
            "generated_at": 1234,
            "source": "settled"
        });
        let parsed: ExecutiveBrief = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            parsed,
            ExecutiveBrief {
                behavior_changed: vec!["Kept legacy task records readable".into()],
                checks_run: vec!["cargo test --workspace (pass)".into()],
                generated_at: 1234,
                source: "settled".into(),
                ..Default::default()
            }
        );
        let serialized = serde_json::to_value(&parsed).unwrap();
        assert!(serialized.get("files_touched").is_none());
    }

    #[test]
    fn skips_markdown_noise_and_formats_table_rows_and_blockquotes() {
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Summarize"},
                {
                    "kind": "assistant",
                    "text": "\
---
***
___
- - -

| Repo | Status | Notes |
| :--- | :---: | ---: |
| `switchyard` | deployed | `a | b` ok |
| `system-config` | pending | |

> - Quoted summary item
**Switchyard** now handles **tables** cleanly.

## Shortcuts & risks
| Check | Gap |
| --- | --- |
| `live-float` | Not exercised locally |
> Deferred until rollout"
                }
            ]
        });
        let brief = ExecutiveBrief::extract(&transcript, None, None, "settled", 200);
        assert_eq!(
            brief.behavior_changed,
            vec![
                "`switchyard` · deployed · `a | b` ok",
                "`system-config` · pending",
                "Quoted summary item",
                "**Switchyard** now handles **tables** cleanly.",
            ]
        );
        assert_eq!(
            brief.shortcuts_risks,
            vec![
                "`live-float` · Not exercised locally",
                "Deferred until rollout"
            ]
        );
    }

    #[test]
    fn markdown_aware_clipping_preserves_tokens_and_visible_budget() {
        // Long URL destinations should not consume the visible character budget.
        let with_urls = "\
Fixed [#1659](https://app.fizzy.do/6284043/cards/1659/very/long/path/segment) \
and [#1660](https://app.fizzy.do/6284043/cards/1660/another/long/path/segment) \
in **Switchyard** (`crates/core/src/brief.rs`) without truncating.";
        assert!(with_urls.chars().count() > MAX_BULLET_CHARS);
        assert_eq!(clip_markdown(with_urls, MAX_BULLET_CHARS), with_urls);

        // Never slice mid-code-span or leave an unclosed backtick.
        let code_line = "(Bonus: Omarchy's freshly deployed `switchyard-server` on port 8080)";
        assert_eq!(
            clip_markdown(code_line, 45),
            "(Bonus: Omarchy's freshly deployed…"
        );

        // Never slice mid-link.
        let link_line = "See [#1659](https://app.fizzy.do/6284043/cards/1659) for details";
        assert_eq!(clip_markdown(link_line, 7), "See…");
        assert_eq!(
            clip_markdown(link_line, 10),
            "See [#1659](https://app.fizzy.do/6284043/cards/1659)…"
        );

        // Clipping inside bold closes the delimiter cleanly.
        let bold_line = "Updated **a very long bold phrase here** and more";
        assert_eq!(clip_markdown(bold_line, 22), "Updated **a very long**…");

        // Snake-case identifiers are not treated as italic spans.
        let snake = "Updated brief_card_lines and brief_lines rendering";
        assert_eq!(clip_markdown(snake, 28), "Updated brief_card_lines and…");

        // Oversized single first token closes inline code cleanly.
        let huge_code = "`very_long_single_identifier_name`";
        assert_eq!(clip_markdown(huge_code, 10), "`very_long_`…");

        // Backslash before multi-byte UTF-8 characters inside bold and links does not panic.
        let escaped_utf8 = "**alpha \\— beta** and [caf\\é](https://example.com/\\é) extra";
        assert_eq!(
            clip_markdown(escaped_utf8, 26),
            "**alpha \\— beta** and [caf\\é](https://example.com/\\é)…"
        );

        // Prefer a complete sentence boundary in the second half of the budget
        // over chopping a new sentence mid-clause.
        let sentences = "\
`mise run update-bases-list` (`dataops/mise.toml:76-78`) runs `src/common/update_bases_list.py:19`. \
That script copies global-catalog's root `bases.json` through `gh api`. \
RWX runs it on a nightly schedule and fails if stale.";
        assert_eq!(
            clip_markdown(sentences, MAX_BULLET_CHARS),
            "`mise run update-bases-list` (`dataops/mise.toml:76-78`) runs `src/common/update_bases_list.py:19`. That script copies global-catalog's root `bases.json` through `gh api`."
        );

        // Common abbreviations like `e.g.` are not treated as sentence endings.
        let abbrev =
            "Updates all configured hosts, e.g. Omarchy, Miller, Drummer, and Mac during rollout.";
        assert_eq!(
            clip_markdown(abbrev, 50),
            "Updates all configured hosts, e.g. Omarchy,…"
        );
    }

    #[test]
    fn extracts_readable_behavior_from_nested_markdown_and_skips_noise_sections() {
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Implement status tags"},
                {
                    "kind": "assistant",
                    "text": "\
Added fast, deterministic status tags (`status_tags`) to MCP `read_task` for [fizzy:1660](https://app.fizzy.do/6284043/cards/1660).

- **[crates/core/src/status_tags.rs](file:///home/johna/dev/src/playground/switchyard/.worktrees/t/crates/core/src/status_tags.rs)** & **[crates/core/src/lib.rs](file:///home/johna/dev/src/playground/switchyard/.worktrees/t/crates/core/src/lib.rs)**:
  - Added zero-LLM deterministic `status_tags::classify(&task, &log)` returning ordered triage tags (highest urgency first):
    - `blocked-on-auth` (shared browser `:6901`/CAPTCHA/2FA blockers)
    - `stuck-in-clippy` (repeated clippy errors)
- **[crates/server/src/mcp.rs](file:///home/johna/dev/src/playground/switchyard/.worktrees/t/crates/server/src/mcp.rs)**:
  - Attached `status_tags` to `read_task` and lowered `entries` minimum from `1` to `0`.
- **[README.md](file:///home/johna/dev/src/playground/switchyard/.worktrees/t/README.md)**:
  - Documented `status_tags` and `entries: 0` in [README.md](file:///home/johna/dev/src/playground/switchyard/.worktrees/t/README.md).

## Checks run
- `cargo test --workspace`

## Implementation attribution
- Branch: `feature/read-task-status-tags`

## Validation gaps
- Not tested against a live running `switchyard-server`."
                }
            ]
        });
        let brief = ExecutiveBrief::extract(&transcript, None, None, "settled", 300);
        assert_eq!(
            brief.behavior_changed,
            vec![
                "Added fast, deterministic status tags (`status_tags`) to MCP `read_task` for [fizzy:1660](https://app.fizzy.do/6284043/cards/1660).",
                "Added zero-LLM deterministic `status_tags::classify(&task, &log)` returning ordered triage tags (highest urgency first)",
                "Attached `status_tags` to `read_task` and lowered `entries` minimum from `1` to `0`.",
                "Documented `status_tags` and `entries: 0` in README.md.",
            ]
        );
        assert_eq!(
            brief.shortcuts_risks,
            vec!["Not tested against a live running `switchyard-server`."]
        );
    }

    #[test]
    fn skips_short_lead_ins_and_non_behavior_sections() {
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Report findings"},
                {
                    "kind": "assistant",
                    "text": "\
Done: **Q1 = A.** Supplier keys are unique across all partners.

What the helpers found:
- `ag_vend` is the real data key.
- **These break for sure:**
  - `intake/app/workflows.py` assumes `agvend`.

Today:
I told her to:

## Changed files
- `crates/core/src/brief.rs`

## How to try
- Run `cargo test`"
                }
            ]
        });
        let brief = ExecutiveBrief::extract(&transcript, None, None, "settled", 301);
        assert_eq!(
            brief.behavior_changed,
            vec![
                "Done: **Q1 = A.** Supplier keys are unique across all partners.",
                "`ag_vend` is the real data key.",
                "`intake/app/workflows.py` assumes `agvend`.",
            ]
        );
    }

    #[test]
    fn extract_with_clairic_merges_fields_and_falls_back_cleanly() {
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Fix timeout bug"},
                {"kind": "assistant", "text": "Fixed socket timeout handling. All tests pass."}
            ],
            "checks": [
                {"command": "cargo test --workspace", "passed": true},
                {"command": "cargo clippy --workspace", "passed": false}
            ]
        });
        let changes = json!({
            "branch": "feature/timeout",
            "base": "main",
            "dirty": 0,
            "commits": [{"subject": "fix: bound socket read timeout"}]
        });

        // 1. Mocked Clairic extraction enriches behavior_changed, failing_checks,
        //    root_cause, and open_questions while rejecting boilerplate / already-passed checks.
        let brief = ExecutiveBrief::extract_with_clairic_fn(
            &transcript,
            Some(&changes),
            None,
            "settled",
            500,
            |_, _, _| {
                Some(ClairicBriefExtraction {
                    summary: Some(
                        "Stalled tailnet peers no longer hang the control-plane client.".into(),
                    ),
                    behavior_changed: vec![
                        "Bounded TCP read timeout to 5s in control-plane client".into(),
                        "All tests pass".into(), // boilerplate filtered
                    ],
                    status: vec!["merged".into(), " pushed ".into(), "Merged".into()],
                    failing_checks: vec![
                        "cargo test --workspace".into(), // already passed deterministically -> ignored
                        "nix flake check".into(),
                    ],
                    root_cause: Some(
                        "Missing read_timeout allowed stalled tailnet peers to hang indefinitely"
                            .into(),
                    ),
                    open_questions: vec![
                        "Should timeout_secs be configurable per host?".into(),
                        "Want me to /wrap?".into(), // wrap offer filtered
                    ],
                })
            },
        );
        assert_eq!(
            brief.behavior_changed,
            vec!["Bounded TCP read timeout to 5s in control-plane client"]
        );
        assert_eq!(
            brief.failing_checks,
            vec!["cargo clippy --workspace", "nix flake check"]
        );
        assert_eq!(
            brief.root_cause.as_deref(),
            Some("Missing read_timeout allowed stalled tailnet peers to hang indefinitely")
        );
        assert_eq!(
            brief.open_questions,
            vec!["Should timeout_secs be configurable per host?"]
        );
        assert_eq!(
            brief.summary.as_deref(),
            Some("Stalled tailnet peers no longer hang the control-plane client.")
        );
        assert_eq!(brief.status, vec!["merged", "pushed"]);
        let compact = brief.format_compact();
        assert!(compact.starts_with(
            "Summary: Stalled tailnet peers no longer hang the control-plane client.\n\
             - Bounded TCP read timeout"
        ));
        assert!(compact.contains("Status: merged · pushed"));
        assert!(compact.contains("Failing: cargo clippy --workspace, nix flake check"));
        assert!(compact.contains("Root cause: Missing read_timeout"));
        assert!(compact.contains("Open questions: Should timeout_secs"));

        // 2. Fallback when Clairic returns None (unconfigured / error) keeps deterministic brief.
        let fallback = ExecutiveBrief::extract_with_clairic_fn(
            &transcript,
            Some(&changes),
            None,
            "settled",
            500,
            |_, _, _| None,
        );
        assert_eq!(
            fallback.behavior_changed,
            vec!["Fixed socket timeout handling. All tests pass."]
        );
        assert_eq!(fallback.failing_checks, vec!["cargo clippy --workspace"]);
        assert_eq!(fallback.root_cause, None);
        assert_eq!(fallback.open_questions, Vec::<String>::new());
    }

    #[test]
    fn clairic_summary_without_changes_replaces_bookkeeping_bullets() {
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Why does the float flicker?"},
                {"kind": "assistant", "text": "- Card #1772 is closed\n- Mac: Done, coordinator shows main"}
            ]
        });
        let summary = "Nothing was changed; the flicker comes from Rex redrawing on focus.";
        let brief = ExecutiveBrief::extract_with_clairic_fn(
            &transcript,
            None,
            None,
            "settled",
            1,
            |_, _, _| {
                Some(ClairicBriefExtraction {
                    summary: Some(summary.into()),
                    status: vec!["#1772 closed".into()],
                    ..Default::default()
                })
            },
        );
        assert_eq!(brief.summary.as_deref(), Some(summary));
        // Legacy consumers still get a populated behavior_changed.
        assert_eq!(brief.behavior_changed, vec![summary]);
        assert_eq!(brief.status, vec!["#1772 closed"]);
        // The summary is not repeated as a bullet.
        assert_eq!(
            brief.format_compact(),
            format!("Summary: {summary}\nStatus: #1772 closed")
        );
    }

    #[test]
    fn deterministic_behavior_bullets_are_not_clipped_at_180_chars() {
        let long = format!(
            "Reworked the brief renderer so {}.",
            "each bullet keeps its full explanation "
                .repeat(6)
                .trim_end()
        );
        assert!(long.chars().count() > 180 && long.chars().count() < 400);
        let brief =
            ExecutiveBrief::extract(&json!({}), None, Some(&format!("- {long}")), "settled", 1);
        assert_eq!(brief.behavior_changed, vec![long]);
    }

    #[test]
    fn extract_captures_open_questions_from_prose_sections_asks_and_prompts() {
        // Real-world regression: agent asked a decision question below 4 behavior bullets.
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Trim and run real-world tests"},
                {
                    "kind": "assistant",
                    "text": "\
I made the cuts and ran the real-world tests. PR #2762 is updated: https://github.com/amfaro/global-catalog/pull/2762

**What I did**
- Sol (`gpt-6.1-sol`) reviewed the code and found about 125 lines to cut. It did not change files.
- A second agent made the cuts. The diff went from +391 −176 to +265 −173. All 324 tests pass.
- The cuts:
  - The benchmark script is gone. Its results stay in the PR text.
  - Request files no longer store the extra Clairic data.
- I pushed the commit to the PR and updated the PR text.

**You decide (one question):** should \"USA\" or \"Plant Care\" count as words to drop?
- **Option A:** add them to the naming rule. That is one line of text, and Clef will then pick \"Andermatt\" and \"Lallemand\".
- **Option B:** leave it as it is. A person checks each request PR anyway.

I would pick **A** if you want the short brand name every time.

**Credit:** Claude Opus 5.5 wrote both commits.

The two helper agents are done but still open in Switchyard. Tell me if you want me to archive them."
                }
            ]
        });
        let brief = ExecutiveBrief::extract(&transcript, None, None, "settled", 600);
        assert_eq!(
            brief.open_questions,
            vec![
                "**You decide (one question):** should \"USA\" or \"Plant Care\" count as words to drop?"
            ]
        );
        assert!(brief.format_compact().contains("Open questions:"));

        // Clairic replaces deterministic phrasing when non-empty (no duplicate), and
        // preserves deterministic questions when Clairic returns empty or None.
        let with_clairic = ExecutiveBrief::extract_with_clairic_fn(
            &transcript,
            None,
            None,
            "settled",
            600,
            |_, _, _| {
                Some(ClairicBriefExtraction {
                    open_questions: vec![
                        "should \"USA\" or \"Plant Care\" count as words to drop?".into(),
                    ],
                    ..Default::default()
                })
            },
        );
        assert_eq!(
            with_clairic.open_questions,
            vec!["should \"USA\" or \"Plant Care\" count as words to drop?"]
        );

        let clairic_empty = ExecutiveBrief::extract_with_clairic_fn(
            &transcript,
            None,
            None,
            "settled",
            600,
            |_, _, _| Some(ClairicBriefExtraction::default()),
        );
        assert_eq!(
            clairic_empty.open_questions,
            vec![
                "**You decide (one question):** should \"USA\" or \"Plant Care\" count as words to drop?"
            ]
        );
    }

    #[test]
    fn extract_open_questions_handles_sections_bold_prompts_and_avoids_false_positives() {
        let transcript = json!({
            "question": [
                {"question": "Target staging or production first?"}
            ],
            "entries": [
                {"kind": "user", "text": "Ship update"},
                {
                    "kind": "assistant",
                    "text": "\
**What changed?**
- Fixed the confirmation prompt \"Are you sure?\" when archiving tasks.
- Fetched team news (`?team={id}`) from https://example.com/api?q=open and [docs](https://example.com/docs?v=2).
- Uses a fallback timeout (maybe 10s?) when unset.
- Updated config parsing. Should `timeout_secs` default to 10 or 15?

**Should we also backfill existing records?**
- **Option A:** backfill now.
- **Option B:** leave old records alone.

## Open questions
- Whether to drop the deprecated `v0` flag in the next release
  - Option 1: keep for one cycle
- None

## Checks run
- Should this section be ignored? Yes.

All checks pass. Want me to /wrap?"
                },
                {"kind": "ask", "text": "Keep legacy v1 endpoint during rollout?"}
            ]
        });
        let brief = ExecutiveBrief::extract(&transcript, None, None, "settled", 601);
        assert_eq!(
            brief.open_questions,
            vec![
                "Target staging or production first?",
                "Keep legacy v1 endpoint during rollout?",
                "Should `timeout_secs` default to 10 or 15?",
                "**Should we also backfill existing records?**",
                "Whether to drop the deprecated `v0` flag in the next release",
            ]
        );
        // Standalone bold question + its options and Open questions section stay out of behavior_changed.
        assert!(
            !brief
                .behavior_changed
                .iter()
                .any(|b| b.contains("backfill") || b.contains("Option A") || b.contains("v0")),
            "{:?}",
            brief.behavior_changed
        );
    }

    #[test]
    fn extract_open_questions_ignores_answered_ask_and_excludes_ask_options() {
        // Real-world regression: an `ask_question` prompt was answered via tool
        // result (no `user` entry) and the agent then implemented the choice.
        let answered = json!({
            "entries": [
                {"kind": "user", "text": "Clean up bottom sheets"},
                {"kind": "assistant", "text": "Before changing anything, should we remove the grabber?"},
                {
                    "kind": "ask",
                    "text": "\
What should happen to the bottom-sheet grabber?
  - (Recommended) Remove the grabber pill from all sheets (keep × button, scrim click, and Escape)
  - Make it drag down to dismiss on both mobile and desktop
  - Hide it on desktop and wire touch drag-down to dismiss on mobile
  - Make it drag to resize sheet height (and dismiss when pulled down)"
                },
                {"kind": "tool", "text": "edit_file: index.html"},
                {
                    "kind": "assistant",
                    "text": "\
- Removed the decorative `.grabber` pill from all bottom sheets in index.html.
- Balanced top padding on `#sheet`."
                }
            ]
        });
        let brief = ExecutiveBrief::extract(&answered, None, None, "settled", 700);
        assert_eq!(brief.open_questions, Vec::<String>::new());
        assert_eq!(
            brief.behavior_changed,
            vec![
                "Removed the decorative `.grabber` pill from all bottom sheets in index.html.",
                "Balanced top padding on `#sheet`."
            ]
        );

        // Even if the post-answer reply is short boilerplate, do not reach back
        // across the answered `ask` into pre-answer assistant text.
        let answered_boilerplate = json!({
            "entries": [
                {"kind": "user", "text": "Clean up bottom sheets"},
                {"kind": "assistant", "text": "Should we remove the grabber?"},
                {"kind": "ask", "text": "Remove grabber?\n  - Yes\n  - No"},
                {"kind": "tool", "text": "edit_file: index.html"},
                {"kind": "assistant", "text": "Done."}
            ]
        });
        let brief_bp = ExecutiveBrief::extract(&answered_boilerplate, None, None, "settled", 701);
        assert_eq!(brief_bp.open_questions, Vec::<String>::new());

        // When an `ask` IS still pending (trailing), extract only the prompt
        // questions and never their indented multiple-choice options.
        let pending = json!({
            "entries": [
                {"kind": "user", "text": "Clean up bottom sheets"},
                {"kind": "ask", "text": "Old answered question?\n  - A\n  - B"},
                {"kind": "tool", "text": "edit_file: index.html"},
                {
                    "kind": "ask",
                    "text": "\
What should happen to the bottom-sheet grabber?
  - (Recommended) Remove the grabber pill from all sheets
  - Make it drag down to dismiss
Select rollout target:
  - Staging
  - Production"
                }
            ]
        });
        let brief_pending = ExecutiveBrief::extract(&pending, None, None, "settled", 702);
        assert_eq!(
            brief_pending.open_questions,
            vec![
                "What should happen to the bottom-sheet grabber?",
                "Select rollout target",
            ]
        );

        // Prose `## Open questions` with a non-bullet question and indented
        // option bullets also keeps only the question.
        let prose_indented = json!({
            "entries": [
                {"kind": "user", "text": "Review options"},
                {
                    "kind": "assistant",
                    "text": "\
## Open questions
What should happen to the bottom-sheet grabber?
  - (Recommended) Remove the grabber pill
  - Make it drag down to dismiss"
                }
            ]
        });
        let brief_prose = ExecutiveBrief::extract(&prose_indented, None, None, "settled", 703);
        assert_eq!(
            brief_prose.open_questions,
            vec!["What should happen to the bottom-sheet grabber?"]
        );
    }

    #[test]
    fn extract_open_questions_prepends_context_for_back_references_within_bullet_limit() {
        // Real-world regression (#1787): a closing question referring to "that"/"it"
        // keeps preceding sentence context from the same line within MAX_BULLET_CHARS,
        // while a self-contained question stays unchanged.
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Fix remote parent archive"},
                {
                    "kind": "assistant",
                    "text": "\
I haven't opened a review build in a Rex tab. Checking it for real means archiving a throwaway parent task on a remote host from the Mac. Should I set that up, or will you try it after it's deployed?
Updated config parsing. Should `timeout_secs` default to 10 or 15?"
                }
            ]
        });
        let brief = ExecutiveBrief::extract(&transcript, None, None, "settled", 704);
        assert_eq!(
            brief.open_questions,
            vec![
                "Checking it for real means archiving a throwaway parent task on a remote host from the Mac. Should I set that up, or will you try it after it's deployed?",
                "Should `timeout_secs` default to 10 or 15?",
            ]
        );
        assert!(brief.open_questions[0].chars().count() <= MAX_BULLET_CHARS);
    }
}
