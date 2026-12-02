//! 70% pre-verification checkpoint contract and prompt framing for spawned
//! Switchyard tasks.
//!
//! Spawned tasks with a parent are instructed to send one checkpoint via
//! `message_parent` (`kind: "checkpoint"`) right before slow verification
//! loops (`cargo clippy`, `cargo test`, `nix flake check`, etc.): up to 4
//! bullets on routes/UI/architecture built and why, plus a screenshot
//! (`voxl`/CDP) or Mermaid diagram so John or the spawning parent can
//! course-correct before burning minutes on builds.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Prompt note appended to spawned tasks when pre-verification checkpoints are
/// enabled (`--checkpoint` on `switchyard task run`).
pub const CHECKPOINT_PROMPT: &str = "\
Pre-verification checkpoint: Once implementation is ready (~70% done) and right before \
running slow verification loops (`cargo clippy`, `cargo test`, `nix flake check`, full test \
suites, or slow builds), send one checkpoint to your parent with `message_parent` \
(`kind: \"checkpoint\"` and a `checkpoint` object with up to 4 `bullets` on what routes, UI, \
or architecture you built and why, plus a `screenshot` via `voxl`/CDP or a `mermaid` diagram, \
and `next_checks`). This lets John or your parent course-correct before slow builds run. \
Only wait for a reply if you hit a real design question; otherwise continue into verification. \
Skip the checkpoint for trivial or doc-only changes that need no slow verification loop.";

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if requires &T
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Structured 70% pre-verification checkpoint sent via `message_parent` and
/// recorded on the task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Up to 4 concise bullets on routes, UI, or architecture built and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bullets: Vec<String>,
    /// Optional screenshot URL or host path (e.g. from `voxl` or CDP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<String>,
    /// Optional Mermaid diagram source (stored without redundant outer fences).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mermaid: Option<String>,
    /// Optional verification commands about to run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_checks: Vec<String>,
    /// Optional freeform note or fallback checkpoint text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Unix timestamp (seconds) when the checkpoint was recorded.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sent_at: u64,
}

impl Checkpoint {
    /// Whether all content sections are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bullets.is_empty()
            && self.screenshot.is_none()
            && self.mermaid.is_none()
            && self.next_checks.is_empty()
            && self.note.is_none()
    }

    /// Normalize caller-supplied fields: trim whitespace, drop empty items,
    /// strip redundant bullet prefixes, and unwrap optional Mermaid code
    /// fences.
    #[must_use]
    pub fn cleaned(mut self) -> Self {
        self.bullets = self
            .bullets
            .into_iter()
            .map(|b| strip_bullet_prefix(b.trim()).to_string())
            .filter(|b| !b.is_empty())
            .collect();
        self.screenshot = clean_opt(self.screenshot);
        self.mermaid = self
            .mermaid
            .as_deref()
            .and_then(unwrap_mermaid_fence)
            .map(String::from);
        self.next_checks = self
            .next_checks
            .into_iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        self.note = clean_opt(self.note);
        self
    }

    /// Combine an optional structured checkpoint with optional freeform `text`
    /// and stamp `sent_at`.
    #[must_use]
    pub fn from_parts(explicit: Option<Self>, text: Option<&str>, sent_at: u64) -> Self {
        let mut cp = explicit.map(Self::cleaned).unwrap_or_default();
        if cp.note.is_none()
            && let Some(t) = text.map(str::trim).filter(|s| !s.is_empty())
        {
            cp.note = Some(t.to_string());
        }
        cp.sent_at = sent_at;
        cp
    }

    /// Render the checkpoint as concise Markdown for Rex parent notices and
    /// callback payloads (e.g. Marvin mobile threads).
    #[must_use]
    pub fn format_markdown(&self, host: Option<&str>) -> String {
        let mut sections: Vec<String> = Vec::new();
        let mut lead = String::from("**70% Pre-Verification Checkpoint**");
        if !self.bullets.is_empty() {
            for bullet in &self.bullets {
                let _ = write!(lead, "\n- {bullet}");
            }
            sections.push(lead);
            if let Some(note) = self.note.as_deref() {
                sections.push(note.to_string());
            }
        } else if let Some(note) = self.note.as_deref() {
            let _ = write!(lead, "\n{note}");
            sections.push(lead);
        } else {
            sections.push(lead);
        }
        if let Some(shot) = self.screenshot.as_deref() {
            let is_url = shot.starts_with("http://") || shot.starts_with("https://");
            let line = match host.filter(|h| !h.is_empty() && !is_url) {
                Some(h) => format!("Screenshot ({h}): {shot}"),
                None => format!("Screenshot: {shot}"),
            };
            sections.push(line);
        }
        if let Some(diagram) = self.mermaid.as_deref() {
            sections.push(format!("```mermaid\n{diagram}\n```"));
        }
        if !self.next_checks.is_empty() {
            let formatted: Vec<String> = self
                .next_checks
                .iter()
                .map(|c| {
                    if c.contains('`') {
                        c.clone()
                    } else {
                        format!("`{c}`")
                    }
                })
                .collect();
            sections.push(format!("Next verification: {}", formatted.join(", ")));
        }
        sections.join("\n\n")
    }
}

fn clean_opt(val: Option<String>) -> Option<String> {
    val.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

fn strip_bullet_prefix(line: &str) -> &str {
    let s = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("• "))
        .unwrap_or(line);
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

/// Strip an optional outer triple-backtick fence (` ```mermaid ... ``` ` or
/// ` ``` ... ``` `) from a Mermaid diagram so rendering never double-fences.
fn unwrap_mermaid_fence(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = if let Some(after_open) = trimmed.strip_prefix("```") {
        let rest = after_open.split_once('\n').map_or("", |(_, body)| body);
        rest.trim_end().strip_suffix("```").unwrap_or(rest).trim()
    } else {
        trimmed
    };
    (!body.is_empty()).then_some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaned_normalizes_bullets_mermaid_fences_and_empty_fields() {
        let cp = Checkpoint {
            bullets: vec![
                " - Built checkpoint handler ".into(),
                "1. Added --checkpoint flag".into(),
                "   ".into(),
            ],
            screenshot: Some("  https://omarchy.taila14c2.ts.net/voxl/1.png  ".into()),
            mermaid: Some("```mermaid\nflowchart LR\n  A --> B\n```".into()),
            next_checks: vec![
                " cargo clippy ".into(),
                String::new(),
                "nix flake check".into(),
            ],
            note: Some("   ".into()),
            sent_at: 42,
        }
        .cleaned();

        assert_eq!(
            cp.bullets,
            ["Built checkpoint handler", "Added --checkpoint flag"]
        );
        assert_eq!(
            cp.screenshot.as_deref(),
            Some("https://omarchy.taila14c2.ts.net/voxl/1.png")
        );
        assert_eq!(cp.mermaid.as_deref(), Some("flowchart LR\n  A --> B"));
        assert_eq!(cp.next_checks, ["cargo clippy", "nix flake check"]);
        assert_eq!(cp.note, None);
        assert!(!cp.is_empty());
    }

    #[test]
    fn format_markdown_renders_structured_checkpoint_cleanly() {
        let cp = Checkpoint {
            bullets: vec![
                "Added checkpoint schema in core".into(),
                "Wired --checkpoint through task run".into(),
            ],
            screenshot: Some("/tmp/ui.png".into()),
            mermaid: Some("flowchart LR\n  Code --> Checkpoint --> Verify".into()),
            next_checks: vec!["cargo clippy".into(), "nix flake check".into()],
            note: None,
            sent_at: 100,
        }
        .cleaned();

        let rendered = cp.format_markdown(Some("miller"));
        assert!(rendered.starts_with("**70% Pre-Verification Checkpoint**\n- Added checkpoint"));
        assert!(rendered.contains("Screenshot (miller): /tmp/ui.png"));
        assert!(
            rendered.contains("```mermaid\nflowchart LR\n  Code --> Checkpoint --> Verify\n```")
        );
        assert!(rendered.contains("Next verification: `cargo clippy`, `nix flake check`"));
    }

    #[test]
    fn format_markdown_keeps_urls_unqualified_and_supports_text_only() {
        let with_url = Checkpoint::from_parts(
            Some(Checkpoint {
                screenshot: Some("https://example.ts.net/shot.png".into()),
                ..Default::default()
            }),
            Some("Ready for verification"),
            10,
        );
        let rendered = with_url.format_markdown(Some("omarchy"));
        assert!(rendered.contains("Ready for verification"));
        assert!(rendered.contains("Screenshot: https://example.ts.net/shot.png"));
        assert!(!rendered.contains("(omarchy)"));

        let empty = Checkpoint::from_parts(None, Some("   "), 10);
        assert!(empty.is_empty());
    }
}
