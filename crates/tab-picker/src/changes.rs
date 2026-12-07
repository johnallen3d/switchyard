//! What the highlighted task has changed, in Inbox's preview: ctrl-l turns
//! the transcript into its diff against the base branch, then its local
//! commits, then back (see `Lens`).
//!
//! A thread fetches them from core's `changes` for the tab the picker asks
//! for, only while a lens other than the transcript is on, and sends them
//! as a `changes` paste: `TARGET/SESSION/WINDOW`, a newline, then the JSON.
//! The diff starts at its top, a list of the changed files over the patch,
//! and stays where John scrolled it as fetches arrive.

use std::fmt::Write as _;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use switchyard_core::brief::{
    ExecutiveBrief, format_table_row, is_horizontal_rule, is_lead_in_label, is_table_separator,
    looks_like_table_row, strip_blockquote, strip_trailing_colon, unwrap_file_links,
};
use switchyard_core::workers_ai::TriageResult;
use switchyard_ui::Palette;
use switchyard_ui::draw::str_width;

use crate::model::age;
use crate::preview::{self, Pane};
use crate::scrollback::Nav;

/// How often the shown changes are fetched again: Git over SSH is slower
/// than a log read, and a diff changes less often than a transcript.
pub const REFRESH: Duration = Duration::from_secs(5);

/// What Inbox's preview shows of the highlighted agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lens {
    #[default]
    Transcript,
    Brief,
    Diff,
    Commits,
}

impl Lens {
    pub const ALL: [Lens; 4] = [Lens::Transcript, Lens::Brief, Lens::Diff, Lens::Commits];

    /// The one ctrl-l moves to.
    pub fn next(self) -> Lens {
        match self {
            Lens::Transcript => Lens::Brief,
            Lens::Brief => Lens::Diff,
            Lens::Diff => Lens::Commits,
            Lens::Commits => Lens::Transcript,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Lens::Transcript => "Transcript",
            Lens::Brief => "Brief",
            Lens::Diff => "Diff",
            Lens::Commits => "Commits",
        }
    }
}

struct File {
    path: String,
    added: u64,
    removed: u64,
    binary: bool,
    untracked: bool,
}

struct Commit {
    sha: String,
    subject: String,
    at: u64,
}

struct Data {
    base: String,
    branch: String,
    dirty: u64,
    commits: Vec<Commit>,
    files: Vec<File>,
    patch: String,
    truncated: bool,
}

/// A task's changes, or why there are none, and its lines as last drawn.
pub struct Changes {
    pub pane: Pane,
    data: Result<Data, String>,
    drawn: Option<(Lens, u16, Vec<Line<'static>>, Nav)>,
}

/// A `changes` paste's body: the tab's header line, then core's JSON.
pub fn parse(body: &str) -> Option<Changes> {
    let (header, json) = body.split_once('\n')?;
    let mut f = header.splitn(3, '/');
    let pane = Pane {
        target: f.next()?.into(),
        session: f.next()?.into(),
        window: f.next()?.trim_end().into(),
    };
    let data = match serde_json::from_str::<Value>(json) {
        Ok(v) => match v["error"].as_str() {
            Some(e) => Err(e.to_string()),
            None => Ok(data(&v)),
        },
        Err(_) => Err("unreadable changes".to_string()),
    };
    Some(Changes {
        pane,
        data,
        drawn: None,
    })
}

/// Changes from core's JSON with no tab: a pull request's, for the Work
/// view.
pub fn from_value(v: &Value) -> Changes {
    Changes {
        pane: Pane {
            target: String::new(),
            session: String::new(),
            window: String::new(),
        },
        data: match v["error"].as_str() {
            Some(e) => Err(e.to_string()),
            None => Ok(data(v)),
        },
        drawn: None,
    }
}

fn data(v: &Value) -> Data {
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    Data {
        base: s(v, "base"),
        branch: s(v, "branch"),
        dirty: v["dirty"].as_u64().unwrap_or(0),
        commits: list("commits")
            .iter()
            .map(|c| Commit {
                sha: s(c, "sha"),
                subject: s(c, "subject"),
                at: c["at"].as_u64().unwrap_or(0),
            })
            .collect(),
        files: list("files")
            .iter()
            .map(|f| File {
                path: s(f, "path"),
                added: f["added"].as_u64().unwrap_or(0),
                removed: f["removed"].as_u64().unwrap_or(0),
                binary: f["binary"].as_bool().unwrap_or(false),
                untracked: f["untracked"].as_bool().unwrap_or(false),
            })
            .collect(),
        patch: s(v, "patch"),
        truncated: v["truncated"].as_bool().unwrap_or(false),
    }
}

impl Changes {
    /// `lens`'s lines wrapped to `width`, or why there are none.
    pub fn lines(
        &mut self,
        lens: Lens,
        width: u16,
        now: u64,
        p: &Palette,
    ) -> Result<&[Line<'static>], &str> {
        let data = self.data.as_ref().map_err(String::as_str)?;
        if self
            .drawn
            .as_ref()
            .is_none_or(|(l, w, _, _)| *l != lens || *w != width)
        {
            let w = usize::from(width).max(1);
            let (lines, nav) = match lens {
                Lens::Commits => (commit_lines(data, w, now, p), Nav::default()),
                _ => diff_lines(data, w, p),
            };
            self.drawn = Some((lens, width, lines, nav));
        }
        Ok(self
            .drawn
            .as_ref()
            .map(|(_, _, l, _)| l.as_slice())
            .unwrap_or_default())
    }

    /// Where the lines last drawn by `lines` jump to: in the diff, each
    /// file's patch, from its row in the list too (see scrollback's `Nav`).
    pub fn nav(&self) -> Nav {
        self.drawn
            .as_ref()
            .map(|(_, _, _, n)| n.clone())
            .unwrap_or_default()
    }

    /// What the lens shows, in brief, for the line over it: the branch
    /// against its base, then the diff's size or the commits' count.
    pub fn summary(&self, lens: Lens) -> Option<String> {
        let d = self.data.as_ref().ok()?;
        let range = if d.branch.is_empty() {
            format!("{}…HEAD", d.base)
        } else {
            format!("{}…{}", d.base, d.branch)
        };
        if lens == Lens::Commits {
            let mut s = format!("{range} · {}", plural(d.commits.len() as u64, "commit"));
            if d.dirty > 0 {
                let _ = write!(s, " · {} uncommitted", d.dirty);
            }
            return Some(s);
        }
        let added: u64 = d.files.iter().map(|f| f.added).sum();
        let removed: u64 = d.files.iter().map(|f| f.removed).sum();
        Some(format!(
            "{range} · {} +{added} −{removed}",
            plural(d.files.len() as u64, "file")
        ))
    }
}

fn plural(n: u64, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// The changed files with their line counts, then the patch: a band per
/// file, hunk headers, and added and removed lines in their colors; with
/// each band's line as a section, which the file's row jumps to.
fn diff_lines(d: &Data, width: usize, p: &Palette) -> (Vec<Line<'static>>, Nav) {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut nav = Nav {
        what: "files",
        ..Nav::default()
    };
    if d.files.is_empty() {
        let what = if d.branch.is_empty() {
            "HEAD".to_string()
        } else {
            d.branch.clone()
        };
        out.push(Line::styled(
            format!("No changes on {what} since {}", d.base),
            Style::new().fg(p.muted),
        ));
        return (out, nav);
    }
    let num = |n: u64, sign: char| format!("{sign}{n}");
    let wa = d
        .files
        .iter()
        .map(|f| num(f.added, '+').len())
        .max()
        .unwrap_or(2);
    let wr = d
        .files
        .iter()
        .map(|f| num(f.removed, '-').len())
        .max()
        .unwrap_or(2);
    for f in &d.files {
        let mut spans = if f.binary {
            vec![Span::styled(
                format!("{:>w$} ", "bin", w = wa + wr + 1),
                Style::new().fg(p.muted),
            )]
        } else {
            vec![
                Span::styled(
                    format!("{:>wa$} ", num(f.added, '+')),
                    Style::new().fg(p.foam),
                ),
                Span::styled(
                    format!("{:>wr$} ", num(f.removed, '−')),
                    Style::new().fg(p.love),
                ),
            ]
        };
        spans.push(Span::styled(f.path.clone(), Style::new().fg(p.text)));
        if f.untracked {
            spans.push(Span::styled(" untracked", Style::new().fg(p.muted)));
        }
        out.push(Line::from(spans));
    }
    let band = Style::new()
        .fg(p.text)
        .bg(p.surface)
        .add_modifier(Modifier::BOLD);
    for line in d.patch.lines() {
        let line = line.replace('\t', "    ");
        if let Some(rest) = line.strip_prefix("diff --git ") {
            out.push(Line::default());
            let path = rest.rsplit_once(" b/").map_or(rest, |(_, b)| b);
            nav.marks.push(out.len());
            if let Some(row) = d.files.iter().position(|f| f.path == path) {
                nav.jumps.push((row, out.len()));
            }
            let pad = width.saturating_sub(str_width(path) + 1);
            out.push(Line::styled(format!(" {path}{}", " ".repeat(pad)), band));
            continue;
        }
        if ["index ", "--- ", "+++ "]
            .iter()
            .any(|pre| line.starts_with(pre))
        {
            continue;
        }
        let style = match line.chars().next() {
            Some('+') => Style::new().fg(p.foam),
            Some('-') => Style::new().fg(p.love),
            Some('@') => Style::new().fg(p.iris),
            Some(' ') => Style::new().fg(p.subtle),
            _ => Style::new().fg(p.muted),
        };
        out.extend(
            wrap(&line, width)
                .into_iter()
                .map(|l| Line::styled(l, style)),
        );
    }
    if d.truncated {
        out.push(Line::default());
        out.push(Line::styled(
            "… the diff goes on past what is shown",
            Style::new().fg(p.muted),
        ));
    }
    (out, nav)
}

/// The uncommitted changes, when there are any, then the commits on the
/// branch, newest first, each with its age.
fn commit_lines(d: &Data, width: usize, now: u64, p: &Palette) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    if d.dirty > 0 {
        out.push(Line::from(vec![
            Span::styled("●       ", Style::new().fg(p.gold)),
            Span::styled(
                plural(d.dirty, "uncommitted change"),
                Style::new().fg(p.gold),
            ),
        ]));
    }
    if d.commits.is_empty() {
        out.push(Line::styled(
            format!("No commits beyond {}", d.base),
            Style::new().fg(p.muted),
        ));
    }
    for c in &d.commits {
        let when = age(now.saturating_sub(c.at));
        let sha = format!("{:<8}", c.sha);
        let room = width.saturating_sub(str_width(&sha) + str_width(&when) + 2);
        let subject = preview::clip_width(&c.subject, room);
        let pad = room.saturating_sub(str_width(&subject));
        out.push(Line::from(vec![
            Span::styled(sha, Style::new().fg(p.gold)),
            Span::styled(subject, Style::new().fg(p.text)),
            Span::raw(" ".repeat(pad + 2)),
            Span::styled(when, Style::new().fg(p.muted)),
        ]));
    }
    out
}

/// `text` broken into rows of at most `width` columns, by character, as a
/// diff's lines have no words to wrap at.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    let mut used = 0;
    for c in text.chars() {
        let w = str_width(c.encode_utf8(&mut [0; 4]));
        if used + w > width && used > 0 {
            rows.push(String::new());
            used = 0;
        }
        rows.last_mut().unwrap_or(&mut String::new()).push(c);
        used += w;
    }
    rows
}

fn brief_counts_meta(brief: &ExecutiveBrief) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let questions = clean_prose_items(&brief.open_questions).len() as u64;
    if questions > 0 {
        parts.push(plural(questions, "question"));
    }
    if !brief.checks_run.is_empty() {
        parts.push(plural(brief.checks_run.len() as u64, "check"));
    }
    let risks = clean_prose_items(&brief.shortcuts_risks).len() as u64;
    if risks > 0 {
        parts.push(plural(risks, "risk"));
    }
    parts
}

/// Compact badge text for a confident calibrated Clef-flash triage verdict
/// (e.g. `ready-to-wrap 91%`), or `None` when unconfident.
#[must_use]
pub fn triage_summary(triage: &TriageResult) -> Option<String> {
    if !triage.confident {
        return None;
    }
    let pct = (triage.top_prob.clamp(0.0, 1.0) * 100.0).round();
    Some(format!("{} {pct:.0}%", triage.label.status_tag()))
}

/// Summary metadata for a brief's header line (e.g. `settled · 2m · 2 checks · 1 risk`).
#[must_use]
pub fn brief_summary(brief: &ExecutiveBrief, now: u64) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !brief.source.is_empty() {
        parts.push(brief.source.clone());
    }
    if brief.generated_at > 0 && now >= brief.generated_at {
        parts.push(age(now.saturating_sub(brief.generated_at)));
    }
    parts.extend(brief_counts_meta(brief));
    parts.join(" · ")
}

/// Full styled rendering of an `ExecutiveBrief` for `Lens::Brief` and tabless
/// or ended tasks (the pane's header line already displays [`brief_summary`]).
#[must_use]
pub fn brief_lines(brief: &ExecutiveBrief, width: usize, p: &Palette) -> Vec<Line<'static>> {
    let w = width.max(1);
    let mut out: Vec<Line<'static>> = Vec::new();
    render_brief_sections(&mut out, brief, w, p, SectionOrder::DescriptionFirst);
    out
}

/// Compact **Executive Brief** card appended at the bottom of the `Transcript`
/// lens when a task is settled (`idle` / `done`).
#[must_use]
pub fn brief_card_lines(brief: &ExecutiveBrief, width: usize, p: &Palette) -> Vec<Line<'static>> {
    let w = width.max(1);
    let mut out: Vec<Line<'static>> = Vec::new();
    out.push(Line::default());
    let mut header = vec![
        Span::styled("── ", Style::new().fg(p.overlay)),
        Span::styled(
            "Executive Brief",
            Style::new().fg(p.iris).add_modifier(Modifier::BOLD),
        ),
    ];
    let mut used = str_width("── Executive Brief");
    let meta = brief_counts_meta(brief).join(" · ");
    if !meta.is_empty() {
        let meta_w = str_width(" · ") + str_width(&meta);
        if used + meta_w + 3 <= w {
            header.push(Span::styled(" · ", Style::new().fg(p.overlay)));
            header.push(Span::styled(meta, Style::new().fg(p.muted)));
            used += meta_w;
        }
    }
    if used + 1 < w {
        header.push(Span::raw(" "));
        header.push(Span::styled(
            "─".repeat(w.saturating_sub(used + 1)),
            Style::new().fg(p.overlay),
        ));
    }
    out.push(Line::from(header));
    out.push(Line::default());
    render_brief_sections(&mut out, brief, w, p, SectionOrder::DescriptionLast);
    out
}

/// Section order for [`render_brief_sections`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum SectionOrder {
    /// Summary first (the top-anchored Brief lens).
    DescriptionFirst,
    /// Summary last, so the bottom-anchored transcript card never lets
    /// a long checks list push the description off screen.
    DescriptionLast,
}

fn render_brief_sections(
    out: &mut Vec<Line<'static>>,
    brief: &ExecutiveBrief,
    width: usize,
    p: &Palette,
    order: SectionOrder,
) {
    let mut first = true;
    let mut section = |out: &mut Vec<Line<'static>>, title: &str, head_color| {
        if !first {
            out.push(Line::default());
        }
        first = false;
        out.push(Line::styled(
            title.to_string(),
            Style::new().fg(head_color).add_modifier(Modifier::BOLD),
        ));
    };

    let summary = brief
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // Skip a bullet that only repeats the summary (answer-only tasks).
    let behavior: Vec<String> = clean_prose_items(&brief.behavior_changed)
        .into_iter()
        .filter(|b| summary.is_none_or(|s| !b.trim().eq_ignore_ascii_case(s)))
        .collect();
    let status = clean_prose_items(&brief.status);
    let push_behavior =
        |out: &mut Vec<Line<'static>>,
         section: &mut dyn FnMut(&mut Vec<Line<'static>>, &str, Color)| {
            if summary.is_some() || !behavior.is_empty() || !status.is_empty() {
                section(out, "Summary", p.iris);
                push_summary_block(out, summary, &behavior, &status, width, p);
            }
        };

    let open_questions = clean_prose_items(&brief.open_questions);
    let push_open_questions =
        |out: &mut Vec<Line<'static>>,
         section: &mut dyn FnMut(&mut Vec<Line<'static>>, &str, Color)| {
            if !open_questions.is_empty() {
                section(out, "Open questions", p.gold);
                push_markdown_bullets(
                    out,
                    "? ",
                    Style::new().fg(p.gold),
                    &open_questions,
                    width,
                    Style::new().fg(p.gold),
                    p,
                );
            }
        };

    if order == SectionOrder::DescriptionFirst {
        push_open_questions(out, &mut section);
        push_behavior(out, &mut section);
    }

    if !brief.checks_run.is_empty() {
        section(out, "Checks run", p.iris);
        for item in &brief.checks_run {
            push_check_item(out, item, width, p);
        }
    }

    let extra_failing = extra_failing_checks(brief);
    if !extra_failing.is_empty() {
        section(out, "Failing checks", p.love);
        for item in &extra_failing {
            push_check_item(out, &format!("{item} (fail)"), width, p);
        }
    }

    if let Some(rc) = brief
        .root_cause
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        section(out, "Root cause", p.rose);
        push_markdown_bullets(
            out,
            "• ",
            Style::new().fg(p.rose),
            &[rc.to_string()],
            width,
            Style::new().fg(p.text),
            p,
        );
    }

    let risks = clean_prose_items(&brief.shortcuts_risks);
    if !risks.is_empty() {
        section(out, "Shortcuts & risks", p.gold);
        push_markdown_bullets(
            out,
            "• ",
            Style::new().fg(p.gold),
            &risks,
            width,
            Style::new().fg(p.gold),
            p,
        );
    }

    if order == SectionOrder::DescriptionLast {
        push_behavior(out, &mut section);
        push_open_questions(out, &mut section);
    }
}

/// Summary paragraph, then the change bullets, then one compact Status line
/// (e.g. `Status  merged · pushed · #1772 closed`), each separated by a blank row.
fn push_summary_block(
    out: &mut Vec<Line<'static>>,
    summary: Option<&str>,
    behavior: &[String],
    status: &[String],
    width: usize,
    p: &Palette,
) {
    let mut gap = false;
    if let Some(s) = summary {
        for line in preview::inline_markdown(s, width, Style::new().fg(p.text), p) {
            out.push(line);
        }
        gap = true;
    }
    if !behavior.is_empty() {
        if gap {
            out.push(Line::default());
        }
        push_markdown_bullets(
            out,
            "• ",
            Style::new().fg(p.iris),
            behavior,
            width,
            Style::new().fg(p.text),
            p,
        );
        gap = true;
    }
    if !status.is_empty() {
        if gap {
            out.push(Line::default());
        }
        push_wrapped_spans(
            out,
            "Status  ",
            Style::new().fg(p.subtle).add_modifier(Modifier::BOLD),
            Line::styled(status.join(" · "), Style::new().fg(p.foam)),
            width,
        );
    }
}

fn extra_failing_checks(brief: &ExecutiveBrief) -> Vec<String> {
    brief
        .failing_checks
        .iter()
        .filter(|cmd| {
            let trimmed = cmd.trim();
            !trimmed.is_empty()
                && !brief.checks_run.iter().any(|c| {
                    c.strip_suffix(" (fail)")
                        .is_some_and(|existing| existing.trim().eq_ignore_ascii_case(trimmed))
                })
        })
        .cloned()
        .collect()
}

/// Clean legacy persisted bullets at render time: skip horizontal rules, table
/// divider rows, header rows immediately preceding a divider row, and pure
/// label/lead-in stubs; unwrap `file://` links, strip dangling trailing colons,
/// reformat raw pipe-delimited table rows, and strip blockquote markers.
fn clean_prose_items(items: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(items.len());
    for (i, raw) in items.iter().enumerate() {
        let line = strip_blockquote(raw.trim());
        if line.is_empty() || is_horizontal_rule(line) || is_table_separator(line) {
            continue;
        }
        if line.contains('|')
            && items
                .get(i + 1)
                .is_some_and(|next| is_table_separator(strip_blockquote(next.trim())))
        {
            continue;
        }
        let cleaned = if looks_like_table_row(line) {
            let Some(formatted) = format_table_row(line) else {
                continue;
            };
            unwrap_file_links(&formatted)
        } else {
            let unwrapped = unwrap_file_links(line);
            if is_lead_in_label(&unwrapped) {
                continue;
            }
            let next_is_url = items.get(i + 1).is_some_and(|next| {
                let n = strip_blockquote(next.trim());
                n.starts_with("http://") || n.starts_with("https://")
            });
            if next_is_url {
                unwrapped.trim().to_string()
            } else {
                strip_trailing_colon(&unwrapped)
            }
        };
        if !cleaned.is_empty() {
            out.push(cleaned);
        }
    }
    out
}

fn push_prefixed_rows(
    out: &mut Vec<Line<'static>>,
    prefix: &str,
    prefix_style: Style,
    rows: Vec<Line<'static>>,
) {
    let indent = " ".repeat(str_width(prefix));
    for (i, row) in rows.into_iter().enumerate() {
        let lead = if i == 0 {
            Span::styled(prefix.to_string(), prefix_style)
        } else {
            Span::raw(indent.clone())
        };
        let mut spans = Vec::with_capacity(row.spans.len() + 1);
        spans.push(lead);
        spans.extend(row.spans);
        out.push(Line::from(spans));
    }
}

fn push_markdown_bullets(
    out: &mut Vec<Line<'static>>,
    prefix: &str,
    prefix_style: Style,
    items: &[String],
    width: usize,
    base_style: Style,
    p: &Palette,
) {
    let body_w = width.saturating_sub(str_width(prefix)).max(1);
    let rendered: Vec<Vec<Line<'static>>> = items
        .iter()
        .map(|item| preview::inline_markdown(item, body_w, base_style, p))
        .filter(|rows| !rows.is_empty())
        .collect();
    let spaced = rendered.iter().any(|rows| rows.len() > 1);
    for (i, rows) in rendered.into_iter().enumerate() {
        if spaced && i > 0 {
            out.push(Line::default());
        }
        push_prefixed_rows(out, prefix, prefix_style, rows);
    }
}

fn push_wrapped_spans(
    out: &mut Vec<Line<'static>>,
    prefix: &str,
    prefix_style: Style,
    body: Line<'static>,
    width: usize,
) {
    let body_w = width.saturating_sub(str_width(prefix)).max(1);
    let rows = preview::wrap_line(body, body_w);
    push_prefixed_rows(out, prefix, prefix_style, rows);
}

fn push_check_item(out: &mut Vec<Line<'static>>, item: &str, width: usize, p: &Palette) {
    let trimmed = item.trim();
    if trimmed.is_empty() {
        return;
    }
    let (prefix, prefix_style, cmd) = if let Some(cmd) = trimmed.strip_suffix(" (pass)") {
        ("✓ ", Style::new().fg(p.foam), cmd.trim_end())
    } else if let Some(cmd) = trimmed.strip_suffix(" (fail)") {
        ("✗ ", Style::new().fg(p.love), cmd.trim_end())
    } else {
        ("• ", Style::new().fg(p.muted), trimmed)
    };
    let body = Line::from(Span::styled(cmd.to_string(), Style::new().fg(p.text)));
    push_wrapped_spans(out, prefix, prefix_style, body, width);
}

/// Fetch the changes the standalone picker wants (sent on `asks`), once
/// the highlight settles and every REFRESH after; see `preview::follow`.
pub fn follow(asks: &Receiver<Option<Pane>>, tx: &Sender<String>) {
    preview::follow_with(asks, tx, "changes", REFRESH, |p| {
        switchyard_core::changes::fetch(&p.target, &p.session, &p.window)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    const BODY: &str = r#"-/s/w
{"base":"main","branch":"feature/x","dirty":2,
 "commits":[{"sha":"abc1234","at":1000,"subject":"add two"}],
 "files":[{"path":"a.txt","added":2,"removed":1,"binary":false,"untracked":false},
          {"path":"new.txt","added":1,"removed":0,"binary":false,"untracked":true}],
 "patch":"diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,2 @@\n-one\n+uno\n+two\n",
 "truncated":false}"#;

    #[test]
    fn the_diff_lists_files_then_draws_the_patch_without_its_plumbing() {
        let p = Palette::load();
        let mut c = parse(BODY).unwrap();
        assert_eq!(c.pane.window, "w");
        let lines: Vec<String> = c
            .lines(Lens::Diff, 20, 0, &p)
            .unwrap()
            .iter()
            .map(text)
            .collect();
        assert_eq!(
            lines,
            [
                "+2 −1 a.txt",
                "+1 −0 new.txt untracked",
                "",
                " a.txt              ",
                "@@ -1 +1,2 @@",
                "-one",
                "+uno",
                "+two",
            ]
        );
        assert_eq!(
            c.summary(Lens::Diff).unwrap(),
            "main…feature/x · 2 files +3 −1"
        );
        // a.txt's band is a section, and its row in the list jumps there;
        // new.txt has no patch here.
        let nav = c.nav();
        assert_eq!((nav.marks, nav.jumps), (vec![3], vec![(0, 3)]));
    }

    #[test]
    fn commits_list_uncommitted_work_first_then_newest_first_with_ages() {
        let p = Palette::load();
        let mut c = parse(BODY).unwrap();
        let lines: Vec<String> = c
            .lines(Lens::Commits, 30, 1000 + 7200, &p)
            .unwrap()
            .iter()
            .map(text)
            .collect();
        assert_eq!(lines[0], "●       2 uncommitted changes");
        assert_eq!(lines[1], "abc1234 add two             2h");
        assert_eq!(
            c.summary(Lens::Commits).unwrap(),
            "main…feature/x · 1 commit · 2 uncommitted"
        );
    }

    #[test]
    fn long_diff_lines_wrap_by_character() {
        assert_eq!(wrap("+abcdef", 3), ["+ab", "cde", "f"]);
    }

    #[test]
    fn a_failed_read_says_why() {
        let p = Palette::load();
        let mut c = parse("-/s/w\n{\"error\":\"not a Git checkout\"}").unwrap();
        assert_eq!(
            c.lines(Lens::Diff, 20, 0, &p).err(),
            Some("not a Git checkout")
        );
    }

    #[test]
    fn ctrl_g_cycles_back_to_the_transcript() {
        assert_eq!(Lens::Transcript.next(), Lens::Brief);
        assert_eq!(Lens::Brief.next(), Lens::Diff);
        assert_eq!(Lens::Diff.next(), Lens::Commits);
        assert_eq!(Lens::Commits.next(), Lens::Transcript);
    }

    fn span_with<'a>(line: &'a Line<'static>, needle: &str) -> &'a Span<'static> {
        line.spans
            .iter()
            .find(|s| s.content.contains(needle))
            .unwrap_or_else(|| panic!("expected span containing {needle:?} in {:?}", line.spans))
    }

    #[test]
    fn brief_lines_and_card_render_sections() {
        let p = Palette::load();
        let brief = ExecutiveBrief {
            behavior_changed: vec!["Attach executive brief on settled".into()],
            checks_run: vec!["cargo test --workspace (pass)".into()],
            shortcuts_risks: vec!["1 uncommitted file in worktree".into()],
            generated_at: 1000,
            source: "settled".into(),
            ..Default::default()
        };
        assert_eq!(
            brief_summary(&brief, 1120),
            "settled · 2m · 1 check · 1 risk"
        );
        let rendered: Vec<String> = brief_lines(&brief, 60, &p).iter().map(text).collect();
        assert_eq!(rendered[0], "Summary");
        assert!(!rendered.iter().any(|l| l == "Files touched"));
        assert!(
            rendered
                .iter()
                .any(|l| l.contains("Attach executive brief on settled"))
        );
        assert!(rendered.iter().any(|l| l == "✓ cargo test --workspace"));
        assert!(
            rendered
                .iter()
                .any(|l| l.contains("1 uncommitted file in worktree"))
        );

        let card: Vec<String> = brief_card_lines(&brief, 60, &p).iter().map(text).collect();
        assert!(card[1].contains("Executive Brief"));
        assert!(card[1].contains("1 check · 1 risk"));
        assert!(!card[1].contains("file"));
        assert_eq!(card[2], "");
        assert!(card.iter().any(|l| l == "Checks run"));
        // Sections have breathing room between them.
        let checks_idx = card.iter().position(|l| l == "Checks run").unwrap();
        assert_eq!(card[checks_idx - 1], "");
        // The bottom-anchored card puts the description last so checks never
        // push it off screen; the Brief lens keeps it first.
        let card_behavior = card.iter().position(|l| l == "Summary").unwrap();
        let card_risks = card.iter().position(|l| l == "Shortcuts & risks").unwrap();
        assert!(
            checks_idx < card_risks && card_risks < card_behavior,
            "{card:?}"
        );
        let lens_behavior = rendered.iter().position(|l| l == "Summary").unwrap();
        let lens_checks = rendered.iter().position(|l| l == "Checks run").unwrap();
        assert!(lens_behavior < lens_checks, "{rendered:?}");
    }

    #[test]
    fn brief_renders_summary_paragraph_above_bullets_and_status_line() {
        let p = Palette::load();
        let brief = ExecutiveBrief {
            summary: Some("Briefs now explain the work in plain sentences.".into()),
            behavior_changed: vec![
                "Briefs now explain the work in plain sentences.".into(), // repeat dropped
                "Added a model-written summary".into(),
            ],
            status: vec!["merged".into(), "#1772 closed".into()],
            ..Default::default()
        };
        let rows: Vec<String> = brief_lines(&brief, 80, &p).iter().map(text).collect();
        assert_eq!(
            rows,
            vec![
                "Summary",
                "Briefs now explain the work in plain sentences.",
                "",
                "• Added a model-written summary",
                "",
                "Status  merged · #1772 closed",
            ],
        );
    }

    #[test]
    fn brief_renders_inline_markdown_with_wrapping_and_section_styles() {
        let p = Palette::load();
        let brief = ExecutiveBrief {
            behavior_changed: vec![
                "Updated **Switchyard** *briefs* on `main` for [#1659](https://app.fizzy.do/6284043/cards/1659) cleanly.".into(),
            ],
            shortcuts_risks: vec![
                "Check **deploy** of `switchyard-server` before rollout".into(),
            ],
            ..Default::default()
        };
        let lines = brief_lines(&brief, 34, &p);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert!(rows.iter().all(|r| str_width(r) <= 34), "{rows:?}");
        // Raw markdown syntax and link URLs must not leak.
        for r in &rows {
            assert!(!r.contains("**"), "{rows:?}");
            assert!(!r.contains('`'), "{rows:?}");
            assert!(!r.contains("https://"), "{rows:?}");
        }
        // First behavior line starts with bullet; wrapped continuations keep hanging indent.
        let bh_idx = rows.iter().position(|r| r == "Summary").unwrap();
        assert!(rows[bh_idx + 1].starts_with("• Updated "));
        assert!(rows[bh_idx + 2].starts_with("  "));

        let bold_line = lines
            .iter()
            .find(|l| text(l).contains("Switchyard"))
            .unwrap();
        let bold_style = span_with(bold_line, "Switchyard").style;
        assert!(bold_style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(bold_style.fg, Some(p.text));

        let italic_line = lines.iter().find(|l| text(l).contains("briefs")).unwrap();
        assert!(
            span_with(italic_line, "briefs")
                .style
                .add_modifier
                .contains(Modifier::ITALIC)
        );

        let code_line = lines.iter().find(|l| text(l).contains("main")).unwrap();
        assert_eq!(span_with(code_line, "main").style.fg, Some(p.foam));

        let link_line = lines.iter().find(|l| text(l).contains("#1659")).unwrap();
        let link_style = span_with(link_line, "#1659").style;
        assert_eq!(link_style.fg, Some(p.foam));
        assert!(link_style.add_modifier.contains(Modifier::UNDERLINED));

        // Risk section keeps p.gold base style on plain and bold spans, p.foam on inline code.
        let risk_bold = lines.iter().find(|l| text(l).contains("deploy")).unwrap();
        assert_eq!(span_with(risk_bold, "Check").style.fg, Some(p.gold));
        assert_eq!(span_with(risk_bold, "deploy").style.fg, Some(p.gold));
        assert!(
            span_with(risk_bold, "deploy")
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        let risk_code = lines
            .iter()
            .find(|l| text(l).contains("switchyard-server"))
            .unwrap();
        assert_eq!(
            span_with(risk_code, "switchyard-server").style.fg,
            Some(p.foam)
        );
    }

    #[test]
    fn brief_cleans_legacy_persisted_table_rows_and_dividers() {
        let p = Palette::load();
        let brief = ExecutiveBrief {
            behavior_changed: vec![
                "| Repo | Status |".into(),
                "| --- | --- |".into(),
                "| `switchyard` | deployed |".into(),
                "---".into(),
                "> Quoted takeaway".into(),
            ],
            shortcuts_risks: vec!["| --- | --- |".into(), "---".into()],
            ..Default::default()
        };
        let lines = brief_lines(&brief, 60, &p);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(
            rows,
            vec!["Summary", "• switchyard · deployed", "• Quoted takeaway",]
        );
        // Inline code inside the cleaned legacy table row still renders styled.
        assert_eq!(span_with(&lines[1], "switchyard").style.fg, Some(p.foam));
        // A section with only legacy divider noise is omitted completely.
        assert!(!rows.iter().any(|r| r == "Shortcuts & risks"));
    }

    #[test]
    fn brief_styles_checks_run() {
        let p = Palette::load();
        let brief = ExecutiveBrief {
            checks_run: vec![
                "cargo test --workspace (pass)".into(),
                "cargo clippy --workspace (fail)".into(),
                "nix flake check".into(),
            ],
            ..Default::default()
        };
        assert_eq!(brief_summary(&brief, 0), "3 checks");

        let lines = brief_lines(&brief, 60, &p);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert!(
            rows.contains(&"✓ cargo test --workspace".to_string()),
            "{rows:?}"
        );
        assert!(
            rows.contains(&"✗ cargo clippy --workspace".to_string()),
            "{rows:?}"
        );
        assert!(rows.contains(&"• nix flake check".to_string()), "{rows:?}");

        let pass_line = lines
            .iter()
            .find(|l| text(l).contains("cargo test"))
            .unwrap();
        assert_eq!(span_with(pass_line, "✓").style.fg, Some(p.foam));
        assert_eq!(span_with(pass_line, "cargo test").style.fg, Some(p.text));

        let fail_line = lines
            .iter()
            .find(|l| text(l).contains("cargo clippy"))
            .unwrap();
        assert_eq!(span_with(fail_line, "✗").style.fg, Some(p.love));
        assert_eq!(span_with(fail_line, "cargo clippy").style.fg, Some(p.text));

        let neutral_line = lines
            .iter()
            .find(|l| text(l).contains("nix flake check"))
            .unwrap();
        assert_eq!(span_with(neutral_line, "•").style.fg, Some(p.muted));
        assert_eq!(
            span_with(neutral_line, "nix flake check").style.fg,
            Some(p.text)
        );
    }

    #[test]
    fn brief_card_header_omits_meta_when_narrow() {
        let p = Palette::load();
        let brief = ExecutiveBrief {
            checks_run: vec!["cargo test (pass)".into()],
            shortcuts_risks: vec!["one risk".into()],
            ..Default::default()
        };
        let card: Vec<String> = brief_card_lines(&brief, 26, &p).iter().map(text).collect();
        assert!(card[1].starts_with("── Executive Brief"));
        assert_eq!(str_width(&card[1]), 26);
        assert!(!card[1].contains("1 check"));
    }

    #[test]
    fn brief_cleans_legacy_label_stubs_and_separates_wrapped_bullets() {
        let p = Palette::load();
        let brief = ExecutiveBrief {
            behavior_changed: vec![
                "Added fast status tags (`status_tags`) to MCP `read_task` for **[fizzy:1660](https://app.fizzy.do/6284043/cards/1660)**.".into(),
                "**[crates/core/src/status_tags.rs](file:///home/johna/dev/src/playground/switchyard/.worktrees/t/crates/core/src/status_tags.rs)** & **[crates/core/src/lib.rs](file:///home/johna/dev/src/playground/switchyard/.worktrees/t/crates/core/src/lib.rs)**:".into(),
                "What the helpers found:".into(),
                "Added zero-LLM deterministic `status_tags::classify(&task, &log)` returning ordered triage tags (highest urgency first):".into(),
            ],
            ..Default::default()
        };
        let lines = brief_lines(&brief, 56, &p);
        let rows: Vec<String> = lines.iter().map(text).collect();
        // Pure file-header and short lead-in stubs are dropped; no raw links/markdown leak.
        for r in &rows {
            assert!(!r.contains("file:///"), "{rows:?}");
            assert!(!r.contains("https://"), "{rows:?}");
            assert!(!r.contains("**"), "{rows:?}");
            assert!(!r.contains('`'), "{rows:?}");
            assert!(!r.contains("status_tags.rs"), "{rows:?}");
            assert!(!r.contains("What the helpers found"), "{rows:?}");
        }
        // Dangling trailing colon is stripped from the kept bullet.
        assert!(
            rows.last()
                .is_some_and(|r| r.ends_with("(highest urgency first)")),
            "{rows:?}"
        );
        // Wrapped bullets have a blank line between them for readability.
        let bullet_indices: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.starts_with("• ").then_some(i))
            .collect();
        assert_eq!(bullet_indices.len(), 2, "{rows:?}");
        assert_eq!(rows[bullet_indices[1] - 1], "", "{rows:?}");
    }

    #[test]
    fn brief_renders_clairic_root_cause_failing_checks_open_questions_and_triage_summary() {
        use std::collections::BTreeMap;
        use switchyard_core::workers_ai::{CLEF_FLASH_MODEL, TriageLabel};

        let p = Palette::load();
        let brief = ExecutiveBrief {
            behavior_changed: vec!["Added Workers AI integration".into()],
            checks_run: vec!["cargo clippy --workspace (fail)".into()],
            failing_checks: vec![
                "cargo clippy --workspace".into(), // already in checks_run -> deduplicated
                "nix flake check".into(),
            ],
            root_cause: Some("Missing doc comment on public fn".into()),
            open_questions: vec!["Should threshold default to 0.75?".into()],
            ..Default::default()
        };
        let rows: Vec<String> = brief_lines(&brief, 60, &p).iter().map(text).collect();
        assert_eq!(brief_summary(&brief, 0), "1 question · 1 check");
        assert!(rows.contains(&"Failing checks".to_string()), "{rows:?}");
        assert!(rows.contains(&"✗ nix flake check".to_string()), "{rows:?}");
        assert!(rows.contains(&"Root cause".to_string()), "{rows:?}");
        assert!(
            rows.iter()
                .any(|r| r.contains("Missing doc comment on public fn")),
            "{rows:?}"
        );
        assert!(rows.contains(&"Open questions".to_string()), "{rows:?}");
        assert!(
            rows.iter()
                .any(|r| r.contains("? Should threshold default to 0.75?")),
            "{rows:?}"
        );
        // In the top-anchored Brief lens, Open questions sits first (above Behavior changed and Checks run).
        let lens_oq = rows.iter().position(|r| r == "Open questions").unwrap();
        let lens_bh = rows.iter().position(|r| r == "Summary").unwrap();
        let lens_checks = rows.iter().position(|r| r == "Checks run").unwrap();
        assert!(lens_oq < lens_bh && lens_bh < lens_checks, "{rows:?}");

        // In the bottom-anchored transcript card, Open questions sits last (right above the input bar).
        let card: Vec<String> = brief_card_lines(&brief, 60, &p).iter().map(text).collect();
        assert!(card[1].contains("1 question · 1 check"), "{card:?}");
        let card_checks = card.iter().position(|r| r == "Checks run").unwrap();
        let card_bh = card.iter().position(|r| r == "Summary").unwrap();
        let card_oq = card.iter().position(|r| r == "Open questions").unwrap();
        assert!(card_checks < card_bh && card_bh < card_oq, "{card:?}");

        let confident = TriageResult {
            label: TriageLabel::NeedsHumanDecision,
            top_prob: 0.884,
            confidence: 0.65,
            probabilities: BTreeMap::from([("needs_human_decision".into(), 0.884)]),
            threshold: 0.75,
            confident: true,
            model: CLEF_FLASH_MODEL.into(),
            generated_at: 100,
        };
        assert_eq!(
            triage_summary(&confident).as_deref(),
            Some("needs-decision 88%")
        );
        let unconfident = TriageResult {
            confident: false,
            ..confident
        };
        assert_eq!(triage_summary(&unconfident), None);
    }
}
