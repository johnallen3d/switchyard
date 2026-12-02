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
        .map(|s| clip_chars(s, MAX_BULLET_CHARS))
        .collect()
}

fn extract_prose_items(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut in_risk_section = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || line.is_empty() {
            continue;
        }
        if let Some(heading) = heading_text(line) {
            in_risk_section = is_risk_heading(heading);
            continue;
        }
        if in_risk_section {
            continue;
        }
        let cleaned = strip_bullet(line);
        if !cleaned.is_empty() && !is_generic_boilerplate(cleaned) {
            out.push(clip_chars(cleaned, MAX_BULLET_CHARS));
            if out.len() >= max {
                break;
            }
        }
    }
    out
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
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut active = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || line.is_empty() {
            continue;
        }
        if let Some(heading) = heading_text(line) {
            active = is_risk_heading(heading);
            continue;
        }
        if active {
            let cleaned = strip_bullet(line);
            let lower = cleaned.to_ascii_lowercase();
            if !cleaned.is_empty() && !matches!(lower.as_str(), "none" | "none." | "n/a" | "n/a.") {
                out.push(clip_chars(cleaned, MAX_BULLET_CHARS));
            }
        }
    }
    out
}

fn heading_text(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix('#') {
        return Some(rest.trim_start_matches('#').trim());
    }
    if line.starts_with("**") && (line.ends_with("**") || line.ends_with("**:")) {
        return Some(line.trim_matches(['*', ':']).trim());
    }
    None
}

fn is_risk_heading(heading: &str) -> bool {
    let lower = heading.to_ascii_lowercase();
    ["risk", "caveat", "gap", "shortcut"]
        .iter()
        .any(|k| lower.contains(k))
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

fn clip_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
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
}
