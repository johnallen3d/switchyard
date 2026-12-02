//! Structured executive brief for settled and archived Switchyard tasks.
//!
//! Built deterministically from a task's transcript JSON, git changes JSON,
//! and optional handoff note. Serializes to the shared JSON contract consumed
//! by `cmd+i`, Switchyard MCP (`list_tasks`/`read_task`/`stop_task`), parent
//! callbacks, and downstream consumers such as Marvin.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_FILES: usize = 12;
const MAX_BEHAVIOR: usize = 4;
const MAX_CHECKS: usize = 8;
const MAX_RISKS: usize = 6;
const MAX_BULLET_CHARS: usize = 180;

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_touched: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behavior_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks_run: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shortcuts_risks: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub generated_at: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

impl ExecutiveBrief {
    /// Whether all four content sections are empty. An empty brief is omitted
    /// from task records and callback payloads.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files_touched.is_empty()
            && self.behavior_changed.is_empty()
            && self.checks_run.is_empty()
            && self.shortcuts_risks.is_empty()
    }

    /// Clean caller-supplied arrays (trimming whitespace and dropping empty
    /// items).
    #[must_use]
    pub fn cleaned(mut self) -> Self {
        for list in [
            &mut self.files_touched,
            &mut self.behavior_changed,
            &mut self.checks_run,
            &mut self.shortcuts_risks,
        ] {
            *list = list
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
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
        let files_touched = extract_files(valid_changes);
        let (checks_run, failed_checks) = extract_checks(transcript);
        let assistant_text = substantive_assistant_text(transcript);
        let behavior_changed = extract_behavior(handoff, assistant_text.as_deref(), valid_changes);
        let shortcuts_risks = extract_risks(
            handoff,
            assistant_text.as_deref(),
            valid_changes,
            &failed_checks,
        );
        Self {
            files_touched,
            behavior_changed,
            checks_run,
            shortcuts_risks,
            generated_at,
            source: source.to_string(),
        }
    }

    /// Merge an explicit caller-provided brief with a live auto-extracted brief
    /// and an optional previously saved brief (e.g. from `settled`).
    ///
    /// Explicit non-empty fields win. For `files_touched` and `behavior_changed`,
    /// an empty live extraction falls back to `existing`. `checks_run` and
    /// `shortcuts_risks` never carry over stale values from `existing`.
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
        Self {
            files_touched: pick(
                explicit.files_touched,
                extracted.files_touched,
                existing.map(|b| &b.files_touched),
            ),
            behavior_changed: pick(
                explicit.behavior_changed,
                extracted.behavior_changed,
                existing.map(|b| &b.behavior_changed),
            ),
            checks_run: pick(explicit.checks_run, extracted.checks_run, None),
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
        if !self.behavior_changed.is_empty() {
            if self.behavior_changed.len() == 1 {
                let _ = writeln!(out, "Changed: {}", self.behavior_changed[0]);
            } else {
                out.push_str("Changed:\n");
                for b in &self.behavior_changed {
                    let _ = writeln!(out, "- {b}");
                }
            }
        }
        if !self.files_touched.is_empty() {
            let _ = writeln!(out, "Files: {}", self.files_touched.join(", "));
        }
        if !self.checks_run.is_empty() {
            let _ = writeln!(out, "Checks: {}", self.checks_run.join(", "));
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

fn extract_files(changes: Option<&Value>) -> Vec<String> {
    let Some(files) = changes.and_then(|c| c["files"].as_array()) else {
        return Vec::new();
    };
    let mut rows: Vec<(u64, usize, String)> = files
        .iter()
        .enumerate()
        .filter_map(|(idx, f)| {
            let path = f["path"].as_str()?.trim();
            if path.is_empty() {
                return None;
            }
            let added = f["added"].as_u64().unwrap_or(0);
            let removed = f["removed"].as_u64().unwrap_or(0);
            let label = if f["binary"] == true {
                format!("{path} (binary)")
            } else if f["untracked"] == true {
                format!("{path} (untracked)")
            } else if added > 0 || removed > 0 {
                format!("{path} (+{added} -{removed})")
            } else {
                path.to_string()
            };
            Some((added + removed, idx, label))
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let labels: Vec<String> = rows.into_iter().map(|(_, _, l)| l).collect();
    cap_with_overflow(labels, MAX_FILES, "file", "files")
}

fn cap_with_overflow(
    mut items: Vec<String>,
    max: usize,
    singular: &str,
    plural: &str,
) -> Vec<String> {
    if items.len() > max {
        let extra = items.len() - max;
        items.truncate(max);
        let noun = if extra == 1 { singular } else { plural };
        items.push(format!("+{extra} more {noun}"));
    }
    items
}

fn extract_checks(transcript: &Value) -> (Vec<String>, Vec<String>) {
    let Some(arr) = transcript["checks"].as_array() else {
        return (Vec::new(), Vec::new());
    };
    let mut checks = Vec::new();
    let mut failed = Vec::new();
    for item in arr {
        let Some(cmd) = item["command"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let label = match item["passed"].as_bool() {
            Some(true) => format!("{cmd} (pass)"),
            Some(false) => {
                failed.push(cmd.to_string());
                format!("{cmd} (fail)")
            }
            None => cmd.to_string(),
        };
        checks.push(label);
    }
    if checks.len() > MAX_CHECKS {
        checks.drain(..checks.len() - MAX_CHECKS);
    }
    (checks, failed)
}

/// Walk backwards through assistant entries in the current turn (since the last
/// `user` entry) to find the last non-boilerplate assistant message.
fn substantive_assistant_text(transcript: &Value) -> Option<String> {
    let entries = transcript["entries"].as_array()?;
    let mut turn_start = 0;
    for (i, e) in entries.iter().enumerate() {
        if e["kind"] == "user" {
            turn_start = i + 1;
        }
    }
    entries[turn_start..]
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
        .map(|s| clip_markdown(s, MAX_BULLET_CHARS))
        .collect()
}

fn extract_prose_items(text: &str, max: usize) -> Vec<String> {
    extract_markdown_items(text, false, max)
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

fn extract_heading_risks(text: &str) -> Vec<String> {
    extract_markdown_items(text, true, MAX_RISKS)
}

fn extract_markdown_items(text: &str, want_risks: bool, max: usize) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut in_risk_section = false;
    let mut in_table = false;
    for (i, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            in_table = false;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            in_table = false;
            continue;
        }
        let line = strip_blockquote(trimmed);
        if line.is_empty() || is_horizontal_rule(line) {
            in_table = false;
            continue;
        }
        if is_table_separator(line) {
            in_table = true;
            continue;
        }
        if line.contains('|')
            && lines
                .get(i + 1)
                .is_some_and(|next| is_table_separator(strip_blockquote(next.trim())))
        {
            in_table = false;
            continue;
        }
        if let Some(heading) = heading_text(line) {
            in_risk_section = is_risk_heading(heading);
            in_table = false;
            continue;
        }
        let is_table_data = if in_table && has_unquoted_pipe(line) {
            true
        } else {
            in_table = false;
            looks_like_table_row(line)
        };
        if in_risk_section != want_risks {
            continue;
        }
        let cleaned = if is_table_data {
            let Some(row) = format_table_row(line) else {
                continue;
            };
            row
        } else {
            strip_bullet(line).to_string()
        };
        let keep = if want_risks {
            let lower = cleaned.to_ascii_lowercase();
            !cleaned.is_empty() && !matches!(lower.as_str(), "none" | "none." | "n/a" | "n/a.")
        } else {
            !cleaned.is_empty() && !is_generic_boilerplate(&cleaned)
        };
        if keep {
            out.push(clip_markdown(&cleaned, MAX_BULLET_CHARS));
            if out.len() >= max {
                break;
            }
        }
    }
    out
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
        if !text.is_empty() && !text.contains("**") {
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

fn strip_bullet(line: &str) -> &str {
    let s = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("• "))
        .unwrap_or(line);
    // Strip numbered list prefix like "1. " or "2) ".
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && let Some(rest) = s[digits..]
            .strip_prefix(". ")
            .or_else(|| s[digits..].strip_prefix(") "))
    {
        return rest.trim();
    }
    s.trim()
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !item.is_empty() && !list.iter().any(|existing| existing == &item) {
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
        } else {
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
    fn extract_walks_past_boilerplate_and_caps_files_and_risks() {
        let mut files: Vec<Value> = (0..14)
            .map(|i| json!({"path": format!("src/f{i}.rs"), "added": i + 1, "removed": 0}))
            .collect();
        files.push(json!({"path": "assets/icon.png", "binary": true}));
        let changes = json!({
            "dirty": 2,
            "files": files,
            "commits": [{"subject": "Fallback commit subject"}]
        });
        let transcript = json!({
            "entries": [
                {"kind": "user", "text": "Implement brief"},
                {"kind": "assistant", "text": "Wired executive brief extraction.\n\n## Validation gaps\n- Live float not tested locally"},
                {"kind": "assistant", "text": "All tests pass, ready to wrap!"}
            ],
            "checks": [
                {"command": "cargo test --workspace", "passed": true},
                {"command": "cargo clippy --workspace", "passed": false}
            ]
        });
        let brief = ExecutiveBrief::extract(&transcript, Some(&changes), None, "settled", 100);
        assert_eq!(brief.files_touched.len(), MAX_FILES + 1);
        assert_eq!(brief.files_touched[0], "src/f13.rs (+14 -0)");
        assert_eq!(brief.files_touched.last().unwrap(), "+3 more files");
        assert_eq!(
            brief.behavior_changed,
            vec!["Wired executive brief extraction."]
        );
        assert_eq!(
            brief.checks_run,
            vec![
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
        assert!(
            brief
                .format_compact()
                .contains("Changed: Wired executive brief extraction.")
        );
        assert!(
            brief
                .format_compact()
                .contains("Risks: 2 uncommitted files in worktree")
        );
    }

    #[test]
    fn docs_only_task_without_checks_reports_no_spurious_risk() {
        let changes = json!({
            "dirty": 0,
            "files": [{"path": "README.md", "added": 5, "removed": 1}],
            "commits": [{"subject": "Document executive brief"}]
        });
        let brief = ExecutiveBrief::extract(&json!({}), Some(&changes), None, "settled", 10);
        assert_eq!(brief.files_touched, vec!["README.md (+5 -1)"]);
        assert_eq!(brief.behavior_changed, vec!["Document executive brief"]);
        assert_eq!(brief.checks_run, Vec::<String>::new());
        assert_eq!(brief.shortcuts_risks, Vec::<String>::new());
    }

    #[test]
    fn merge_with_override_does_not_carry_stale_risks_or_checks() {
        let existing = ExecutiveBrief {
            files_touched: vec!["old.rs (+1 -0)".into()],
            behavior_changed: vec!["Old settled summary".into()],
            checks_run: vec!["cargo test (fail)".into()],
            shortcuts_risks: vec!["2 uncommitted files in worktree".into()],
            generated_at: 50,
            source: "settled".into(),
        };
        let extracted = ExecutiveBrief {
            files_touched: vec![],
            behavior_changed: vec![],
            checks_run: vec![],
            shortcuts_risks: vec![],
            generated_at: 100,
            source: "stop_task".into(),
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
        assert_eq!(merged.files_touched, vec!["old.rs (+1 -0)"]);
        assert_eq!(merged.checks_run, Vec::<String>::new());
        assert_eq!(merged.shortcuts_risks, Vec::<String>::new());
        assert_eq!(merged.source, "stop_task");
    }

    #[test]
    fn empty_brief_omits_empty_fields_in_json() {
        let empty = ExecutiveBrief::default();
        assert!(empty.is_empty());
        assert_eq!(serde_json::to_value(&empty).unwrap(), json!({}));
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
    }
}
