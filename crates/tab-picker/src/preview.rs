//! The preview in the Inbox view: what the highlighted agent has been
//! saying, from its session log (see core's `transcript`).
//!
//! A thread here fetches it for the tab the picker asks for (see `follow`)
//! and sends it as a `preview` paste: `TARGET/SESSION/WINDOW`, a newline,
//! then the transcript JSON, and the picker shows it only while that tab's row is
//! highlighted. Fetches wait for the highlight to settle and repeat every
//! REFRESH while it stays, one at a time. The picker wraps the entries to
//! the preview's width by word and scrolls them.

use std::ops::Range;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use switchyard_core::transcript::{self, PromptQuestion};
use switchyard_ui::Palette;
use switchyard_ui::draw::str_width;
use switchyard_ui::protocol::DATA;

use crate::scrollback::{ContentAnchor, Nav, proportional_index};

/// How often a highlighted agent's transcript is fetched again.
pub const REFRESH: Duration = Duration::from_secs(2);

/// How long the highlight must rest before a fetch.
const SETTLE: Duration = Duration::from_millis(150);

/// A tab, as a pick names it: TARGET (`-` for the config host, else the
/// hex-encoded host label), session and window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pane {
    pub target: String,
    pub session: String,
    pub window: String,
}

/// Where an agent runs: its host, profile, harness and folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Agent {
    pub host: String,
    pub profile: String,
    pub harness: String,
    pub dir: String,
}

impl Pane {
    pub fn header(&self) -> String {
        format!("{}/{}/{}", self.target, self.session, self.window)
    }
}

/// A transcript: its entries as (kind, text), or why there are none, and
/// its lines as last drawn, by width.
pub struct Preview {
    pub pane: Pane,
    /// Where the agent runs, when the transcript says (for the reply box's
    /// slash commands).
    pub agent: Option<Agent>,
    /// The context the agent's last turn used, in tokens, when its log says.
    pub tokens: Option<u64>,
    /// The model the agent's last turn ran on, when its log says.
    pub model: Option<String>,
    /// The prompt Claude Code suggests next, while its screen shows one
    /// (for the reply box's ghost text).
    pub suggestion: Option<String>,
    /// The agent's session log, as a path on its host, when the
    /// transcript says (ctrl-y copies it).
    pub log: Option<String>,
    /// The pending `ask_question` prompt an `agy` agent is currently blocked
    /// on, when live status confirms it is waiting on a question.
    pub question: Option<Vec<PromptQuestion>>,
    entries: Result<Vec<(String, String)>, String>,
    drawn: Option<(u16, Drawn)>,
}

/// A width-independent location within a rendered `Preview`, keyed by entry
/// and markdown block so re-wrapping keeps the line anchored without drift
/// from clipped tool lines or diagrams.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    entry: usize,
    range: Range<usize>,
    /// Which contiguous run of `(entry, range)` in the drawn lines (0 for
    /// normal blocks; 1 for a multi-block user message's bottom band).
    run: usize,
    pos: AnchorPos,
    old_idx: usize,
    old_len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AnchorPos {
    Before,
    After,
    Inside(ContentAnchor),
}

/// Drawn lines, and for each the entry and the bytes of its text it was
/// drawn from (none for the blank lines between turns and blocks).
#[derive(Default)]
struct Drawn {
    lines: Vec<Line<'static>>,
    from: Vec<Option<(usize, Range<usize>)>>,
    /// Where each of John's messages starts (its band's top row), for
    /// scrollback's `]`/`[`.
    marks: Vec<usize>,
}

impl Drawn {
    fn push(&mut self, line: Line<'static>, from: Option<(usize, Range<usize>)>) {
        self.lines.push(line);
        self.from.push(from);
    }

    fn anchor(&self, idx: usize) -> Option<Anchor> {
        if self.lines.is_empty() {
            return None;
        }
        let idx = idx.min(self.lines.len() - 1);
        let old_len = self.lines.len();
        if let Some(b) = run_bounds(&self.from, idx) {
            let inner = ContentAnchor::capture(&self.lines[b.start..b.end], idx - b.start, 2);
            return Some(Anchor {
                entry: b.entry,
                range: b.range,
                run: b.run,
                pos: AnchorPos::Inside(inner),
                old_idx: idx,
                old_len,
            });
        }
        if let Some(j) = (idx + 1..self.from.len()).find(|&j| self.from[j].is_some())
            && let Some(b) = run_bounds(&self.from, j)
        {
            return Some(Anchor {
                entry: b.entry,
                range: b.range,
                run: b.run,
                pos: AnchorPos::Before,
                old_idx: idx,
                old_len,
            });
        }
        if let Some(j) = (0..idx).rev().find(|&j| self.from[j].is_some())
            && let Some(b) = run_bounds(&self.from, j)
        {
            return Some(Anchor {
                entry: b.entry,
                range: b.range,
                run: b.run,
                pos: AnchorPos::After,
                old_idx: idx,
                old_len,
            });
        }
        None
    }

    fn resolve(&self, anchor: &Anchor) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let key = (anchor.entry, anchor.range.clone());
        let Some((start, end)) = find_run(&self.from, &key, anchor.run) else {
            return proportional_index(anchor.old_idx, anchor.old_len, self.lines.len());
        };
        match anchor.pos {
            AnchorPos::Before => start.saturating_sub(1),
            AnchorPos::After => end.min(self.lines.len() - 1),
            AnchorPos::Inside(inner) => start + inner.resolve(&self.lines[start..end], 2),
        }
    }
}

struct RunBounds {
    start: usize,
    end: usize,
    run: usize,
    entry: usize,
    range: Range<usize>,
}

/// Bounds, 0-based run index among identical keys, and key for the contiguous
/// run in `from` containing `idx`.
fn run_bounds(from: &[Option<(usize, Range<usize>)>], idx: usize) -> Option<RunBounds> {
    let key = from.get(idx)?.as_ref()?;
    let mut start = idx;
    while start > 0 && from[start - 1].as_ref() == Some(key) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < from.len() && from[end].as_ref() == Some(key) {
        end += 1;
    }
    let mut run = 0usize;
    let mut i = 0;
    while i < start {
        if from[i].as_ref() == Some(key) {
            run += 1;
            while i < start && from[i].as_ref() == Some(key) {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    Some(RunBounds {
        start,
        end,
        run,
        entry: key.0,
        range: key.1.clone(),
    })
}

/// Bounds `(start, end)` of the `target_run`-th contiguous run matching `key`
/// in `from`, or the last matching run if fewer exist.
fn find_run(
    from: &[Option<(usize, Range<usize>)>],
    key: &(usize, Range<usize>),
    target_run: usize,
) -> Option<(usize, usize)> {
    let mut run = 0usize;
    let mut last = None;
    let mut i = 0;
    while i < from.len() {
        if from[i].as_ref() == Some(key) {
            let start = i;
            while i < from.len() && from[i].as_ref() == Some(key) {
                i += 1;
            }
            let bounds = (start, i);
            if run == target_run {
                return Some(bounds);
            }
            last = Some(bounds);
            run += 1;
        } else {
            i += 1;
        }
    }
    last
}

impl Preview {
    /// The entries wrapped to `width`, or why there are none.
    pub fn lines(&mut self, width: u16, p: &Palette) -> Result<&[Line<'static>], &str> {
        let entries = self.entries.as_ref().map_err(String::as_str)?;
        if self.drawn.as_ref().is_none_or(|(w, _)| *w != width) {
            self.drawn = Some((width, render(entries, width as usize, p)));
        }
        Ok(self
            .drawn
            .as_ref()
            .map(|(_, d)| d.lines.as_slice())
            .unwrap_or_default())
    }

    /// The lines last rendered by `lines`, or empty if none.
    pub fn drawn_lines(&self) -> &[Line<'static>] {
        self.drawn
            .as_ref()
            .map(|(_, d)| d.lines.as_slice())
            .unwrap_or_default()
    }

    /// Capture a width-independent anchor for `idx` in the lines last drawn by
    /// `lines`.
    pub fn anchor_drawn(&self, idx: usize) -> Option<Anchor> {
        let (_, drawn) = self.drawn.as_ref()?;
        drawn.anchor(idx)
    }

    /// Resolve `anchor` against the lines last drawn by `lines`.
    pub fn resolve(&self, anchor: &Anchor) -> Option<usize> {
        let (_, drawn) = self.drawn.as_ref()?;
        Some(drawn.resolve(anchor))
    }

    /// Where John's messages start, as last drawn, for scrollback's
    /// `]`/`[`.
    pub fn nav(&self) -> Nav {
        Nav {
            marks: self
                .drawn
                .as_ref()
                .map(|(_, d)| d.marks.clone())
                .unwrap_or_default(),
            jumps: Vec::new(),
            what: "prompts",
        }
    }

    /// John's messages, oldest first, a repeat of the one before left out,
    /// for the reply box's history.
    pub fn user_messages(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (kind, text) in self.entries.iter().flatten() {
            if kind == "user" && out.last() != Some(text) {
                out.push(text.clone());
            }
        }
        out
    }

    /// The markdown lines `a..=b` (as last drawn) came from: for each entry
    /// they touch, its text from the first block they touch to the last,
    /// entries a blank line apart. A block is a paragraph, heading, table,
    /// code block, quote or top-level list item, so part of one copies all
    /// of it.
    pub fn source(&self, a: usize, b: usize) -> Option<String> {
        let entries = self.entries.as_ref().ok()?;
        let (_, drawn) = self.drawn.as_ref()?;
        let mut spans: Vec<(usize, Range<usize>)> = Vec::new();
        for (e, r) in drawn
            .from
            .get(a..=b.min(drawn.from.len().checked_sub(1)?))?
            .iter()
            .flatten()
        {
            match spans.last_mut() {
                Some((last, span)) if last == e => {
                    *span = span.start.min(r.start)..span.end.max(r.end);
                }
                _ => spans.push((*e, r.clone())),
            }
        }
        let parts: Vec<&str> = spans
            .iter()
            .map(|(e, r)| entries[*e].1[r.clone()].trim_end())
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}

/// A `preview` paste body.
pub fn parse(body: &str) -> Option<Preview> {
    let (header, json) = body.split_once('\n')?;
    let mut f = header.splitn(3, '/');
    let pane = Pane {
        target: f.next()?.into(),
        session: f.next()?.into(),
        window: f.next()?.trim_end().into(),
    };
    let v = serde_json::from_str::<serde_json::Value>(json);
    let agent = v.as_ref().ok().and_then(|v| {
        let a = &v["agent"];
        let f = |k: &str| a[k].as_str().map(String::from);
        Some(Agent {
            host: f("host")?,
            profile: f("profile")?,
            harness: f("harness")?,
            dir: f("dir")?,
        })
    });
    let tokens = v.as_ref().ok().and_then(|v| v["tokens"].as_u64());
    let model = v
        .as_ref()
        .ok()
        .and_then(|v| v["model"].as_str())
        .map(String::from);
    let suggestion = v
        .as_ref()
        .ok()
        .and_then(|v| v["suggestion"].as_str())
        .map(String::from);
    let log = v
        .as_ref()
        .ok()
        .and_then(|v| v["log"].as_str())
        .map(String::from);
    let question = v
        .as_ref()
        .ok()
        .and_then(|v| v.get("question"))
        .and_then(|q| serde_json::from_value::<Vec<PromptQuestion>>(q.clone()).ok())
        .filter(|qs| !qs.is_empty());
    let entries = match v {
        Ok(v) => match v["error"].as_str() {
            Some(e) => Err(e.to_string()),
            None => Ok(v["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| {
                    let text = e["text"].as_str().unwrap_or("").to_string();
                    let raw_kind = e["kind"].as_str().unwrap_or("");
                    let kind = if raw_kind == "user" && transcript::is_notice(&text) {
                        "notice".to_string()
                    } else {
                        raw_kind.to_string()
                    };
                    (kind, text)
                })
                .collect()),
        },
        Err(_) => Err("unreadable transcript".to_string()),
    };
    Some(Preview {
        pane,
        agent,
        tokens,
        model,
        suggestion,
        log,
        question,
        entries,
        drawn: None,
    })
}

/// A model as the reply box's foot shows it: Claude's without the family
/// prefix (`opus-5-5`), others as they are.
pub fn model_label(model: &str) -> &str {
    model.strip_prefix("claude-").unwrap_or(model)
}

/// A token count as the preview's rule shows it: `850 tokens`, `12.3k
/// tokens`, `1.2M tokens`.
pub fn tokens_label(n: u64) -> String {
    match n {
        0..1_000 => format!("{n} tokens"),
        1_000..1_000_000 => format!("{:.1}k tokens", crate::approx(n) / 1e3),
        _ => format!("{:.1}M tokens", crate::approx(n) / 1e6),
    }
}

/// The entries as lines `width` wide: John's messages after `›` on a
/// full-width band padded a row above and below, Switchyard/child notices after
/// `↳` in subtle text without a prompt band, the agent's after `●`, all drawn
/// from markdown, its tool calls dim, one line each, and questions for John in
/// gold. A blank line goes between turns, not between tool calls; blank lines
/// within a turn keep the gutter, so scrollback's `{`/`}` stop only between
/// turns.
///
/// Every line has a two-column gutter and fits the width, so scrollback
/// can count one line per screen row.
fn render(entries: &[(String, String)], width: usize, p: &Palette) -> Drawn {
    let mut out = Drawn::default();
    let mut last = "";
    let room = width.saturating_sub(2).max(1);
    for (e, (kind, text)) in entries.iter().enumerate() {
        let (mark, mark_style, style) = match kind.as_str() {
            "user" => (
                "› ",
                Style::new().fg(p.iris).add_modifier(Modifier::BOLD),
                Style::new().fg(p.text),
            ),
            "notice" => ("↳ ", Style::new().fg(p.foam), Style::new().fg(p.subtle)),
            "ask" => (
                "? ",
                Style::new().fg(p.gold).add_modifier(Modifier::BOLD),
                Style::new().fg(p.gold),
            ),
            "tool" => ("· ", Style::new().fg(p.muted), Style::new().fg(p.subtle)),
            _ => ("● ", Style::new().fg(p.pine), Style::new().fg(p.text)),
        };
        let between_tools = kind == "tool" && last == "tool";
        if !out.lines.is_empty() && !between_tools {
            out.push(Line::default(), None);
        }
        last = kind;
        if kind == "tool" {
            let line = Line::from(vec![
                Span::styled(mark, mark_style),
                Span::styled(clip_width(text, room), style),
            ]);
            out.push(line, Some((e, 0..text.len())));
            continue;
        }
        // The band's padding rows are spaces, not blank, so `{`/`}` pass
        // them, and copy the whole message.
        let band = || Line::from(" ".repeat(width)).style(Style::new().bg(p.overlay));
        if kind == "user" {
            out.marks.push(out.lines.len());
            out.push(band(), Some((e, 0..text.len())));
        }
        let mut first = true;
        for (row, from) in markdown(text, room, p) {
            let lead = if first {
                Span::styled(mark, mark_style)
            } else {
                Span::raw("  ")
            };
            first = false;
            let row_style = style.patch(row.style);
            let body = row
                .spans
                .into_iter()
                .map(|s| Span::styled(s.content, row_style.patch(s.style)));
            let mut line = Line::from(std::iter::once(lead).chain(body).collect::<Vec<_>>());
            if kind == "user" {
                // A full-width band; on the line, so the scrollback cursor
                // and selection, which replace the line's style, still show.
                let pad = width.saturating_sub(line.width());
                line.spans.push(Span::raw(" ".repeat(pad)));
                line = line.style(Style::new().bg(p.overlay));
            }
            out.push(line, from.map(|r| (e, r)));
        }
        if kind == "user" {
            out.push(band(), Some((e, 0..text.len())));
        }
    }
    out
}

/// Markdown drawn as lines `width` wide in the palette's colours, each
/// with the bytes of `text` it was drawn from. Each block (see `blocks`)
/// is drawn on its own so its lines know where they came from; a blank
/// line goes between blocks, except between the items of a tight list.
/// Rules are drawn across the width; quotes, code blocks and links as
/// `draw_line` draws them.
pub(crate) fn markdown(
    text: &str,
    width: usize,
    p: &Palette,
) -> Vec<(Line<'static>, Option<Range<usize>>)> {
    let sheet = Sheet(*p);
    let options = tui_markdown::Options::new(sheet.clone()).table_width(crate::cells(width));
    let mut out = Vec::new();
    let mut prev: Option<Range<usize>> = None;
    for block in blocks(text) {
        let range = block.range;
        if let Some(prev) = &prev {
            let gap_from = prev.start + text[prev.clone()].trim_end().len();
            let gap = text.get(gap_from..range.start).unwrap_or("");
            let tight = gap.matches('\n').count() < 2
                && is_item(&text[prev.clone()])
                && is_item(&text[range.clone()]);
            if !tight {
                out.push((Line::default(), None));
            }
        }
        prev = Some(range.clone());
        match block.kind {
            BlockKind::Rule => {
                out.push((
                    Line::styled("─".repeat(width), Style::new().fg(p.muted)),
                    Some(range),
                ));
                continue;
            }
            BlockKind::Mermaid(src) => {
                if let Some(lines) = crate::mermaid::render(&src, width, p) {
                    out.extend(lines.into_iter().map(|row| (row, Some(range.clone()))));
                    continue;
                }
            }
            BlockKind::Markdown => {}
        }
        let mut lines = tui_markdown::from_str_with_options(&text[range.clone()], &options).lines;
        while lines.last().is_some_and(|l| l.width() == 0) {
            lines.pop();
        }
        let lead = lines.iter().take_while(|l| l.width() == 0).count();
        for l in lines.into_iter().skip(lead) {
            out.extend(
                draw_line(l, width, &sheet)
                    .into_iter()
                    .map(|row| (row, Some(range.clone()))),
            );
        }
    }
    if out.is_empty() {
        out.push((Line::default(), Some(0..text.len())));
    }
    out
}

/// A line as tui-markdown drew it, as rows `width` wide with its style
/// on its spans. A quote's `>` markers become bars down every row, in
/// the quote's colour; an alert's body is in the text's colour, its
/// title and bar in the alert's. A code block's line sits on a band, so
/// it reads as a block rather than as inline code. A link shows its text
/// once, without its destination after it.
fn draw_line(l: Line<'_>, width: usize, sheet: &Sheet) -> Vec<Line<'static>> {
    use tui_markdown::StyleSheet as _;
    let base = l.style;
    let mut spans = l.spans;
    drop_link_targets(&mut spans, sheet.link());
    let depth = quote_depth(&spans);
    let code = base == sheet.code();
    let alert = depth > 0 && !code && base != sheet.blockquote();
    let body = if alert {
        Style { fg: None, ..base }
    } else {
        base
    };
    let rest: Vec<Span<'static>> = spans
        .into_iter()
        .skip(if depth > 0 { depth + 1 } else { 0 })
        .map(|s| Span::styled(s.content.into_owned(), body.patch(s.style)))
        .collect();
    let room = width.saturating_sub(2 * depth).max(1);
    let rows = if code {
        band(rest, room, sheet.0.surface)
    } else {
        wrap_line(Line::from(rest), room)
    };
    if depth == 0 {
        return rows;
    }
    let bar = Span::styled(
        "▎ ".repeat(depth),
        Style::new().fg(base.fg.unwrap_or(sheet.0.muted)),
    );
    rows.into_iter()
        .map(|mut row| {
            row.spans.insert(0, bar.clone());
            row
        })
        .collect()
}

/// How deep in quotes a line is, by the markers tui-markdown puts before
/// it: a `>` span for each level, then a space.
fn quote_depth(spans: &[Span<'_>]) -> usize {
    let depth = spans.iter().take_while(|s| s.content == ">").count();
    match spans.get(depth) {
        Some(s) if depth > 0 && s.content == " " => depth,
        _ => 0,
    }
}

/// Drops the ` (destination)` tui-markdown puts after a link's text: ` (` and
/// `)` in the enclosing inline style around the destination patched with the
/// link style.
fn drop_link_targets(spans: &mut Vec<Span<'_>>, link: Style) {
    let mut i = 0;
    while i + 2 < spans.len() {
        if spans[i].content == " ("
            && spans[i + 2].content == ")"
            && spans[i].style == spans[i + 2].style
            && spans[i + 1].style == spans[i].style.patch(link)
        {
            spans.drain(i..i + 3);
        } else {
            i += 1;
        }
    }
}

/// `spans` wrapped to a band `width` wide on `bg`, a column of padding
/// either side.
fn band(spans: Vec<Span<'static>>, width: usize, bg: Color) -> Vec<Line<'static>> {
    wrap_line(Line::from(spans), width.saturating_sub(2).max(1))
        .into_iter()
        .map(|row| {
            let pad = width.saturating_sub(row.width() + 1);
            let spans = std::iter::once(Span::raw(" "))
                .chain(row.spans)
                .chain(std::iter::once(Span::raw(" ".repeat(pad))))
                .map(|s| {
                    let style = s.style.bg(bg);
                    s.style(style)
                });
            Line::from(spans.collect::<Vec<_>>())
        })
        .collect()
}

/// Whether a block is a list item, by its marker.
fn is_item(block: &str) -> bool {
    let t = block.trim_start();
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    t.starts_with(['-', '*', '+']) || (digits > 0 && t[digits..].starts_with(['.', ')']))
}

enum BlockKind {
    Markdown,
    Rule,
    Mermaid(String),
}

struct Block {
    range: Range<usize>,
    kind: BlockKind,
}

fn is_mermaid_lang(info: &str) -> bool {
    info.split_whitespace()
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case("mermaid"))
}

/// The top-level blocks of `text` as byte ranges, with whether each is a
/// rule or fenced Mermaid block: paragraphs, headings, tables, code blocks,
/// quotes and so on, and each item of a top-level list on its own.
fn blocks(text: &str) -> Vec<Block> {
    use pulldown_cmark::{CodeBlockKind, Event, Options as Opts, Parser, Tag};
    // As tui-markdown parses.
    let opts = Opts::ENABLE_STRIKETHROUGH
        | Opts::ENABLE_TASKLISTS
        | Opts::ENABLE_HEADING_ATTRIBUTES
        | Opts::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Opts::ENABLE_SUPERSCRIPT
        | Opts::ENABLE_SUBSCRIPT
        | Opts::ENABLE_MATH
        | Opts::ENABLE_FOOTNOTES
        | Opts::ENABLE_DEFINITION_LIST
        | Opts::ENABLE_GFM
        | Opts::ENABLE_TABLES;
    let mut out = Vec::new();
    let mut depth = 0;
    let mut in_list = false;
    let mut in_mermaid = false;
    for (event, range) in Parser::new_ext(text, opts).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                match (depth, &tag) {
                    (0, Tag::List(_)) => in_list = true,
                    (0, Tag::CodeBlock(CodeBlockKind::Fenced(lang))) if is_mermaid_lang(lang) => {
                        in_mermaid = true;
                        out.push(Block {
                            range,
                            kind: BlockKind::Mermaid(String::new()),
                        });
                    }
                    (0, _) => out.push(Block {
                        range,
                        kind: BlockKind::Markdown,
                    }),
                    (1, Tag::Item) if in_list => out.push(Block {
                        range,
                        kind: BlockKind::Markdown,
                    }),
                    _ => {}
                }
                depth += 1;
            }
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    in_list = false;
                    in_mermaid = false;
                }
            }
            Event::Text(chunk) if in_mermaid => {
                if let Some(Block {
                    kind: BlockKind::Mermaid(src),
                    ..
                }) = out.last_mut()
                {
                    src.push_str(&chunk);
                }
            }
            Event::Rule if depth == 0 => out.push(Block {
                range,
                kind: BlockKind::Rule,
            }),
            _ if depth == 0 => out.push(Block {
                range,
                kind: BlockKind::Markdown,
            }),
            _ => {}
        }
    }
    out
}

/// Markdown styles from the palette. Inline code keeps the text's
/// background, so it reads as a colour; `draw_line` puts code blocks on
/// a band.
#[derive(Clone)]
struct Sheet(Palette);

impl tui_markdown::StyleSheet for Sheet {
    fn heading(&self, level: u8) -> Style {
        let s = Style::new().fg(self.0.iris).add_modifier(Modifier::BOLD);
        if level == 1 {
            s.add_modifier(Modifier::UNDERLINED)
        } else {
            s
        }
    }
    fn heading_marker(&self, _level: u8) -> &'static str {
        ""
    }
    fn code(&self) -> Style {
        // Removing HIDDEN, which nothing sets, changes nothing drawn but
        // tells a code block's lines from a Note's, which share the colour.
        Style::new()
            .fg(self.0.foam)
            .remove_modifier(Modifier::HIDDEN)
    }
    fn code_block_fence(&self) -> &'static str {
        ""
    }
    fn link(&self) -> Style {
        Style::new()
            .fg(self.0.foam)
            .add_modifier(Modifier::UNDERLINED)
    }
    fn blockquote(&self) -> Style {
        Style::new()
            .fg(self.0.subtle)
            .add_modifier(Modifier::ITALIC)
    }
    fn heading_meta(&self) -> Style {
        Style::new().fg(self.0.muted)
    }
    fn metadata_block(&self) -> Style {
        Style::new().fg(self.0.subtle)
    }
    fn html(&self) -> Style {
        Style::new().fg(self.0.muted)
    }
    fn math_inline(&self) -> Style {
        Style::new().fg(self.0.rose).add_modifier(Modifier::ITALIC)
    }
    fn math_display(&self) -> Style {
        Style::new().fg(self.0.rose)
    }
    fn footnote_ref(&self) -> Style {
        Style::new().fg(self.0.muted)
    }
    fn footnote_def(&self) -> Style {
        Style::new().fg(self.0.subtle)
    }
    fn alert(&self, kind: tui_markdown::AlertKind) -> Style {
        use tui_markdown::AlertKind::{Caution, Important, Note, Tip, Warning};
        Style::new().fg(match kind {
            Note => self.0.foam,
            Tip => self.0.pine,
            Important => self.0.iris,
            Warning => self.0.gold,
            Caution => self.0.love,
        })
    }
    fn alert_icon(&self, _kind: tui_markdown::AlertKind) -> &'static str {
        // The default's emoji are drawn wider than they measure; the bar
        // and the title's colour mark the alert.
        ""
    }
    fn table_header(&self) -> Style {
        Style::new().fg(self.0.foam).add_modifier(Modifier::BOLD)
    }
    fn table_border(&self) -> Style {
        Style::new().fg(self.0.muted)
    }
    fn list_marker(&self) -> Style {
        Style::new().fg(self.0.subtle)
    }
    fn image_alt(&self) -> Style {
        Style::new().fg(self.0.muted).add_modifier(Modifier::ITALIC)
    }
}

fn char_width(c: char) -> usize {
    str_width(c.encode_utf8(&mut [0; 4]))
}

/// How far a line's wrapped rows indent: past its leading spaces and any
/// list or quote marker (`- `, `* `, `+ `, `1. `, `> `), so a list item's
/// rows line up under its text; just the spaces if that is over half the
/// width, and nothing if they are too.
fn hang(text: &str, width: usize) -> usize {
    let spaces = text.chars().take_while(|c| *c == ' ').count();
    let rest = &text[spaces..];
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let marker = if rest.starts_with("- ")
        || rest.starts_with("* ")
        || rest.starts_with("+ ")
        || rest.starts_with("> ")
    {
        2
    } else if digits > 0 && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") ")) {
        digits + 2
    } else {
        0
    };
    [spaces + marker, spaces]
        .into_iter()
        .find(|n| n * 2 <= width)
        .unwrap_or(0)
}

/// `line` wrapped by word to `width` columns, keeping its spans' styles.
/// A line that fits comes back as it is (tables keep their spacing); a
/// longer one breaks at spaces, which are dropped at the break, its rows
/// indented past its leading spaces and list marker (see `hang`). A word
/// wider than a row is broken.
pub fn wrap_line(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    if line.width() <= width {
        return vec![line];
    }
    let base = line.style;
    let chars: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|s| s.content.chars().map(move |c| (c, base.patch(s.style))))
        .collect();
    let text: String = chars.iter().map(|(c, _)| *c).collect();
    let indent = hang(&text, width);

    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    let mut row: Vec<(char, Style)> = Vec::new();
    let mut used = 0;
    // Whether the row holds more than its indent, and the spaces waiting
    // to go before the next word.
    let mut filled = false;
    let mut gap: Vec<(char, Style)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].0 == ' ' {
            gap.push(chars[i]);
            i += 1;
            continue;
        }
        let end = (i..chars.len())
            .find(|&j| chars[j].0 == ' ')
            .unwrap_or(chars.len());
        let word = &chars[i..end];
        let word_w: usize = word.iter().map(|(c, _)| char_width(*c)).sum();
        let gap_w = gap.len();
        if filled && used + gap_w + word_w > width {
            rows.push(std::mem::take(&mut row));
            row.extend(std::iter::repeat_n((' ', Style::new()), indent));
            used = indent;
            gap.clear();
        } else {
            used += gap_w;
            row.append(&mut gap);
        }
        for &(c, s) in word {
            // A word longer than a row: break it.
            if used + char_width(c) > width && used > indent {
                rows.push(std::mem::take(&mut row));
                row.extend(std::iter::repeat_n((' ', Style::new()), indent));
                used = indent;
            }
            row.push((c, s));
            used += char_width(c);
        }
        filled = true;
        i = end;
    }
    rows.push(row);
    rows.into_iter().map(spans).collect()
}

/// Styled chars as a line, a span per run of one style.
fn spans(chars: Vec<(char, Style)>) -> Line<'static> {
    let mut out: Vec<Span<'static>> = Vec::new();
    for (c, s) in chars {
        match out.last_mut() {
            Some(last) if last.style == s => last.content.to_mut().push(c),
            _ => out.push(Span::styled(c.to_string(), s)),
        }
    }
    Line::from(out)
}

/// `text` wrapped by word to `width` columns, keeping its own line breaks
/// and indentation; a word wider than the width is broken.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    text.lines()
        .flat_map(|l| wrap_line(Line::from(l.to_string()), width))
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

pub fn clip_width(s: &str, room: usize) -> String {
    if str_width(s) <= room {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        if used + char_width(c) + 1 > room {
            break;
        }
        out.push(c);
        used += char_width(c);
    }
    out.push('…');
    out
}

/// Fetch the transcript the standalone picker wants (sent on `asks` as
/// it changes), once the highlight settles and every REFRESH after,
/// sending each as a paste on `tx`; returns once the picker has gone.
pub fn follow(asks: &Receiver<Option<Pane>>, tx: &Sender<String>) {
    follow_with(asks, tx, "preview", REFRESH, |p| {
        switchyard_core::transcript::fetch(&p.target, &p.session, &p.window)
    });
}

/// `follow` for any fetch: `fetch` what the picker wants once the highlight
/// settles and every `refresh` after, sending each as a `kind` paste.
pub fn follow_with(
    asks: &Receiver<Option<Pane>>,
    tx: &Sender<String>,
    kind: &str,
    refresh: Duration,
    fetch: impl Fn(&Pane) -> serde_json::Value,
) {
    let mut want: Option<Pane> = None;
    let mut last: Option<Instant> = None;
    loop {
        let timeout = match (&want, last) {
            (Some(_), Some(at)) => refresh.saturating_sub(at.elapsed()),
            _ => Duration::from_secs(3600),
        };
        match asks.recv_timeout(timeout) {
            Ok(w) => {
                want = w;
                // Let the highlight settle.
                loop {
                    match asks.recv_timeout(SETTLE) {
                        Ok(w) => want = w,
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let Some(pane) = &want else {
            last = None;
            continue;
        };
        let json = fetch(pane);
        if tx
            .send(format!("{DATA}{kind}\n{}\n{json}", pane.header()))
            .is_err()
        {
            return;
        }
        last = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn wrapping_goes_by_word_and_keeps_breaks_and_indents() {
        assert_eq!(wrap("one two three four", 9), ["one two", "three", "four"]);
        assert_eq!(wrap("a\n  - b c d", 6), ["a", "  - b", "  c d"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
    }

    #[test]
    fn a_transcript_draws_turns_apart_and_tool_calls_together() {
        let json = serde_json::json!({ "harness": "claude", "entries": [
            { "kind": "user", "text": "Fix it" },
            { "kind": "tool", "text": "Bash: Run the tests" },
            { "kind": "tool", "text": "Read: /a/very/long/path/that/goes/on" },
            { "kind": "assistant", "text": "Done and tested" },
        ]});
        let mut pv = parse(&format!("-/s/w\n{json}")).unwrap();
        let p = Palette::load();
        let lines: Vec<String> = pv.lines(14, &p).unwrap().iter().map(text).collect();
        assert_eq!(
            lines,
            [
                "              ",
                "› Fix it      ",
                "              ",
                "",
                "· Bash: Run t…",
                "· Read: /a/ve…",
                "",
                "● Done and",
                "  tested"
            ]
        );
    }

    #[test]
    fn johns_messages_are_scrollback_sections() {
        let json = serde_json::json!({ "entries": [
            { "kind": "user", "text": "one" },
            { "kind": "assistant", "text": "two" },
            { "kind": "user", "text": "three" },
        ]});
        let mut pv = parse(&format!("-/s/w\n{json}")).unwrap();
        let p = Palette::load();
        let lines: Vec<String> = pv.lines(10, &p).unwrap().iter().map(text).collect();
        let nav = pv.nav();
        assert_eq!(nav.marks, [0, 6]);
        assert!(lines[6].trim().is_empty() && !lines[6].is_empty());
        assert_eq!(lines[7].trim_end(), "› three");
        // A padding row copies the message it pads.
        assert_eq!(pv.source(6, 6).as_deref(), Some("three"));
    }

    #[test]
    fn child_notices_render_distinctly_and_stay_out_of_marks_and_history() {
        let child_msg = "[switchyard] From your child task app/fix: ready";
        let settled = "[switchyard] Your child task app/fix is done.";
        // Mix an explicit "notice" entry with a legacy "user"-typed notice
        // (from an older server) to verify both paths behave identically.
        let json = serde_json::json!({ "entries": [
            { "kind": "user", "text": "one" },
            { "kind": "notice", "text": child_msg },
            { "kind": "user", "text": settled },
            { "kind": "assistant", "text": "wrapping up" },
            { "kind": "user", "text": "two" },
        ]});
        let mut pv = parse(&format!("-/s/w\n{json}")).unwrap();
        assert_eq!(pv.user_messages(), vec!["one", "two"]);

        let p = Palette::load();
        let rendered = pv.lines(60, &p).unwrap().to_vec();
        let plain: Vec<String> = rendered.iter().map(text).collect();

        // Only John's messages ("one", "two") get scrollback section marks.
        let nav = pv.nav();
        assert_eq!(nav.marks.len(), 2);
        assert_eq!(plain[nav.marks[0] + 1].trim_end(), "› one");
        assert_eq!(plain[nav.marks[1] + 1].trim_end(), "› two");

        // Notices render with `↳ ` (no overlay band) and remain copyable.
        let first_notice = plain
            .iter()
            .position(|l| l.starts_with("↳ [switchyard] From your child"))
            .expect("explicit notice should render with ↳");
        let second_notice = plain
            .iter()
            .position(|l| l.starts_with("↳ [switchyard] Your child"))
            .expect("legacy user-typed notice should normalize and render with ↳");
        assert_ne!(rendered[first_notice].style.bg, Some(p.overlay));
        assert_ne!(rendered[second_notice].style.bg, Some(p.overlay));
        assert_eq!(
            pv.source(first_notice, first_notice).as_deref(),
            Some(child_msg)
        );
        assert_eq!(
            pv.source(second_notice, second_notice).as_deref(),
            Some(settled)
        );
    }

    #[test]
    fn token_counts_read_short() {
        assert_eq!(tokens_label(850), "850 tokens");
        assert_eq!(tokens_label(12_345), "12.3k tokens");
        assert_eq!(tokens_label(1_234_567), "1.2M tokens");
        let pv = parse("-/s/w\n{\"entries\":[],\"tokens\":4200}").unwrap();
        assert_eq!(pv.tokens, Some(4200));
    }

    #[test]
    fn models_read_short() {
        assert_eq!(model_label("claude-opus-5-5"), "opus-5-5");
        assert_eq!(model_label("gpt-6.1-sol"), "gpt-6.1-sol");
        let pv = parse("-/s/w\n{\"entries\":[],\"model\":\"claude-opus-5-5\"}").unwrap();
        assert_eq!(pv.model.as_deref(), Some("claude-opus-5-5"));
    }

    #[test]
    fn a_transcript_says_where_its_agent_runs() {
        let json = serde_json::json!({ "error": "no log yet", "agent": { "host": "miller", "profile": "work", "harness": "pi", "dir": "/w" } });
        let pv = parse(&format!("-/s/w\n{json}")).unwrap();
        let want = Agent {
            host: "miller".into(),
            profile: "work".into(),
            harness: "pi".into(),
            dir: "/w".into(),
        };
        assert_eq!(pv.agent, Some(want));
        assert_eq!(parse("-/s/w\n{\"entries\": []}").unwrap().agent, None);
    }

    fn agent(md: &str, width: u16) -> Vec<Line<'static>> {
        let json = serde_json::json!({ "entries": [{ "kind": "assistant", "text": md }] });
        let mut pv = parse(&format!("-/s/w\n{json}")).unwrap();
        pv.lines(width, &Palette::load()).unwrap().to_vec()
    }

    #[test]
    fn agent_markdown_draws_headings_lists_code_and_emphasis() {
        let p = Palette::load();
        let md = "# Plan\n\nSome **bold**, *slanted* and `code`.\n\n- one\n- two\n\n1. first\n\n```rust\nfn main() {}\n```";
        let lines = agent(md, 40);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(
            rows,
            [
                "● Plan",
                "  ",
                "  Some bold, slanted and code.",
                "  ",
                "  - one",
                "  - two",
                "  ",
                "  1. first",
                "  ",
                "   fn main() {}                         "
            ]
        );
        let style_of = |row: usize, word: &str| {
            lines[row]
                .spans
                .iter()
                .find(|s| s.content.contains(word))
                .unwrap()
                .style
        };
        assert_eq!(style_of(0, "Plan").fg, Some(p.iris));
        assert!(style_of(0, "Plan").add_modifier.contains(Modifier::BOLD));
        assert!(style_of(2, "bold").add_modifier.contains(Modifier::BOLD));
        assert!(
            style_of(2, "slanted")
                .add_modifier
                .contains(Modifier::ITALIC)
        );
        assert_eq!(style_of(2, "code").fg, Some(p.foam));
        assert_eq!(style_of(2, "Some").fg, Some(p.text));
        assert_eq!(style_of(9, "fn main").fg, Some(p.foam));
        // A code block sits on a band; inline code doesn't.
        assert_eq!(style_of(9, "fn main").bg, Some(p.surface));
        assert_eq!(style_of(2, "code").bg, None);
    }

    fn md_rows(md: &str, width: usize) -> Vec<Line<'static>> {
        markdown(md, width, &Palette::load())
            .into_iter()
            .map(|(l, _)| l)
            .collect()
    }

    fn span_with<'a>(line: &'a Line<'static>, word: &str) -> &'a Span<'static> {
        line.spans
            .iter()
            .find(|s| s.content.contains(word))
            .unwrap()
    }

    #[test]
    fn alerts_draw_as_callouts_with_a_bar_and_title() {
        let p = Palette::load();
        let lines = md_rows(
            "> [!WARNING]\n> Mind the gap between the train and the platform.",
            24,
        );
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(
            rows,
            [
                "▎ Warning",
                "▎ Mind the gap between",
                "▎ the train and the",
                "▎ platform."
            ]
        );
        // The bar and title in the alert's colour, the body in the text's.
        assert_eq!(lines[0].spans[0].style.fg, Some(p.gold));
        let title = span_with(&lines[0], "Warning").style;
        assert_eq!(title.fg, Some(p.gold));
        assert!(title.add_modifier.contains(Modifier::BOLD));
        assert_eq!(span_with(&lines[1], "Mind").style.fg, None);
        assert!(rows.iter().all(|r| str_width(r) <= 24));

        // A Note shares inline code's colour, but only its code blocks
        // sit on a band.
        let lines = md_rows("> [!NOTE]\n> Read this.\n>\n> ```\n> x\n> ```", 12);
        assert_eq!(
            lines.iter().map(text).collect::<Vec<_>>(),
            ["▎ Note", "▎ Read this.", "▎ ", "▎  x        "]
        );
        assert_eq!(span_with(&lines[0], "Note").style.fg, Some(p.foam));
        assert_eq!(span_with(&lines[1], "Read").style.bg, None);
        assert_eq!(span_with(&lines[3], "x").style.bg, Some(p.surface));
    }

    #[test]
    fn quotes_draw_a_bar_on_every_row_and_nest() {
        let p = Palette::load();
        let lines = md_rows("> a quote that wraps\n>\n> > nested", 12);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(rows, ["▎ a quote", "▎ that wraps", "▎ ", "▎ ▎ nested"]);
        assert_eq!(lines[0].spans[0].style.fg, Some(p.subtle));
        assert!(
            !lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::ITALIC)
        );
    }

    #[test]
    fn code_blocks_fill_a_band_and_wrap_inside_it() {
        let p = Palette::load();
        let lines = md_rows("```\nlet a = 1;\n\nlet long_name = 2;\n```", 14);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(
            rows,
            [
                " let a = 1;   ",
                "              ",
                " let          ",
                " long_name =  ",
                " 2;           "
            ]
        );
        assert!(
            lines
                .iter()
                .flat_map(|l| &l.spans)
                .all(|s| s.style.bg == Some(p.surface))
        );
    }

    #[test]
    fn links_show_their_text_once() {
        let p = Palette::load();
        let lines = md_rows(
            "See [the docs](https://example.com/docs) or <https://example.com>.",
            80,
        );
        assert_eq!(
            lines.iter().map(text).collect::<Vec<_>>(),
            ["See the docs or https://example.com."]
        );
        let link = span_with(&lines[0], "the docs").style;
        assert_eq!(link.fg, Some(p.foam));
        assert!(link.add_modifier.contains(Modifier::UNDERLINED));
        // Text in brackets after a link stays.
        assert_eq!(text(&md_rows("[a](b) (c)", 80)[0]), "a (c)");
    }

    #[test]
    fn agent_tables_draw_with_borders_and_fit_the_pane() {
        let md = "| Name | Count |\n|:--|--:|\n| apples and pears from the market | 3 |";
        let lines = agent(md, 24);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert!(rows[0].starts_with("● ┌"), "{rows:?}");
        assert!(rows.iter().any(|r| r.contains("│ Name")), "{rows:?}");
        assert!(rows.iter().all(|r| str_width(r) <= 24), "{rows:?}");
        // A cell too wide for the pane wraps inside the table.
        assert!(
            rows.iter().filter(|r| r.contains('│')).count() > 2,
            "{rows:?}"
        );
        assert_eq!(lines[0].spans[1].style.fg, Some(Palette::load().muted));
    }

    #[test]
    fn johns_messages_are_markdown_too() {
        let json = serde_json::json!({ "entries": [{ "kind": "user", "text": "one\n*two*" }] });
        let mut pv = parse(&format!("-/s/w\n{json}")).unwrap();
        let p = Palette::load();
        let lines = pv.lines(20, &p).unwrap();
        assert_eq!(
            lines.iter().map(text).collect::<Vec<_>>(),
            [
                "                    ",
                "› one two           ",
                "                    "
            ]
        );
        assert!(
            lines[1]
                .spans
                .iter()
                .any(|s| s.content == "two" && s.style.add_modifier.contains(Modifier::ITALIC))
        );
        // On a full-width band padded above and below, the text plain
        // and the mark in iris.
        assert!(lines.iter().all(|l| l.style.bg == Some(p.overlay)));
        assert_eq!(lines[1].spans[0].style.fg, Some(p.iris));
        assert!(
            lines[1]
                .spans
                .iter()
                .any(|s| s.content == "one" && s.style.fg == Some(p.text))
        );
    }

    #[test]
    fn rules_span_the_pane_and_lists_keep_their_spacing_and_numbers() {
        let rows = |md: &str| agent(md, 12).iter().map(text).collect::<Vec<_>>();
        assert_eq!(
            rows("a\n\n---\n\nb"),
            ["● a", "  ", "  ──────────", "  ", "  b"]
        );
        assert_eq!(rows("- one\n- two"), ["● - one", "  - two"]);
        assert_eq!(rows("- one\n\n- two"), ["● - one", "  ", "  - two"]);
        assert_eq!(rows("1. a\n2. b"), ["● 1. a", "  2. b"]);
    }

    #[test]
    fn copying_gives_the_markdown_the_lines_came_from() {
        let md = "# Plan\n\nSome **bold** text.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- x\n- `y`";
        let json = serde_json::json!({ "entries": [
            { "kind": "assistant", "text": md },
            { "kind": "user", "text": "do `it`" },
        ]});
        let mut pv = parse(&format!("-/s/w\n{json}")).unwrap();
        let rows: Vec<String> = pv
            .lines(30, &Palette::load())
            .unwrap()
            .iter()
            .map(text)
            .collect();
        let at = |s: &str| rows.iter().position(|r| r.contains(s)).unwrap();
        // One line of a table copies the table.
        assert_eq!(
            pv.source(at("│ 1"), at("│ 1")).unwrap(),
            "| a | b |\n|---|---|\n| 1 | 2 |"
        );
        assert_eq!(
            pv.source(at("bold"), at("bold")).unwrap(),
            "Some **bold** text."
        );
        assert_eq!(pv.source(at("- y"), at("- y")).unwrap(), "- `y`");
        // Across turns: each entry's part, a blank line apart.
        assert_eq!(
            pv.source(at("- x"), rows.len() - 1).unwrap(),
            "- x\n- `y`\n\ndo `it`"
        );
        // The blank line between turns copies nothing.
        assert_eq!(pv.source(at("- y") + 1, at("- y") + 1), None);
    }

    #[test]
    fn styled_wrapping_keeps_styles_and_hangs_list_items() {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let line = Line::from(vec![
            Span::raw("- a "),
            Span::styled("bold word", bold),
            Span::raw(" then more"),
        ]);
        let rows = wrap_line(line, 10);
        assert_eq!(
            rows.iter().map(text).collect::<Vec<_>>(),
            ["- a bold", "  word", "  then", "  more"]
        );
        assert!(rows.iter().all(|r| r.width() <= 10));
        assert_eq!(rows[0].spans.last().unwrap(), &Span::styled("bold", bold));
        assert_eq!(rows[1].spans[1], Span::styled("word", bold));
        // A line that fits keeps its spacing, as table rows need.
        let row = Line::from("│ a   │ b │");
        assert_eq!(wrap_line(row.clone(), 20), [row]);
        // Wide characters count two columns.
        assert_eq!(
            wrap_line(Line::from("主机主机 x"), 4)
                .iter()
                .map(text)
                .collect::<Vec<_>>(),
            ["主机", "主机", "x"]
        );
    }

    #[test]
    fn mermaid_fences_render_as_diagrams_and_copy_back_as_source() {
        let p = Palette::load();
        let fence = "```mermaid\nflowchart LR\n  A[Start] --> B[Done]\n```";
        let md = format!("Overview:\n\n{fence}\n\nAfter.");
        let json = serde_json::json!({ "entries": [{ "kind": "assistant", "text": md }] });
        let mut pv = parse(&format!("-/s/w\n{json}")).unwrap();
        let lines = pv.lines(46, &p).unwrap();
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert!(rows.iter().all(|r| str_width(r) <= 46), "{rows:?}");
        let start_row = rows.iter().position(|r| r.contains("Start")).unwrap();
        assert!(
            rows.iter().any(|r| r.contains('┌') || r.contains('─')),
            "{rows:?}"
        );
        assert!(
            lines[start_row]
                .spans
                .iter()
                .skip(1)
                .all(|s| s.style.bg == Some(p.surface)),
            "{:?}",
            lines[start_row]
        );
        // Copying a rendered diagram row yields the original mermaid fence.
        assert_eq!(pv.source(start_row, start_row).as_deref(), Some(fence));
    }

    #[test]
    fn invalid_mermaid_fence_falls_back_to_code_block() {
        let p = Palette::load();
        let md = "```mermaid\nnot valid mermaid {{{\n```";
        let lines = md_rows(md, 40);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(rows, [" not valid mermaid {{{                  "]);
        assert!(lines[0].spans.iter().all(|s| s.style.bg == Some(p.surface)));
    }

    #[test]
    fn a_failed_fetch_says_why() {
        let mut pv = parse("6869/s/w\n{\"error\":\"no agent in this tab\"}").unwrap();
        assert_eq!(
            pv.lines(20, &Palette::load()).unwrap_err(),
            "no agent in this tab"
        );
    }

    #[test]
    fn anchors_survive_rewrapping_across_paragraphs_tools_and_code() {
        let p = Palette::load();
        let json = serde_json::json!({
            "entries": [
                {
                    "kind": "user",
                    "text": "First paragraph of a user message that wraps at narrow widths.\n\nSecond paragraph of the same user message."
                },
                {
                    "kind": "tool",
                    "text": "bash: cargo test --workspace --all-targets --some-very-long-argument-that-gets-clipped"
                },
                {
                    "kind": "assistant",
                    "text": "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda.\n\n```rust\nfn example() {\n    let value = some_very_long_expression_name_that_wraps_narrow();\n\n    println!(\"{value}\");\n}\n```\n\nClosing sentence with unique marker ZEBRA."
                }
            ]
        });
        let mut pv = parse(&format!("-/s/w\n{json}")).unwrap();

        let narrow: Vec<String> = pv.lines(36, &p).unwrap().iter().map(text).collect();
        let closing_narrow = narrow
            .iter()
            .position(|l| l.contains("Closing sentence"))
            .unwrap();
        let zebra_narrow = narrow.iter().position(|l| l.contains("ZEBRA")).unwrap();
        let println_narrow = narrow.iter().position(|l| l.contains("println!")).unwrap();
        let tool_narrow = narrow.iter().position(|l| l.contains("bash:")).unwrap();
        let second_para_narrow = narrow
            .iter()
            .position(|l| l.contains("Second paragraph"))
            .unwrap();

        let a_closing = pv.anchor_drawn(closing_narrow).unwrap();
        let a_zebra = pv.anchor_drawn(zebra_narrow).unwrap();
        let a_println = pv.anchor_drawn(println_narrow).unwrap();
        let a_tool = pv.anchor_drawn(tool_narrow).unwrap();
        let a_second_para = pv.anchor_drawn(second_para_narrow).unwrap();
        let a_blank_before_closing = pv.anchor_drawn(closing_narrow - 1).unwrap();

        let wide: Vec<String> = pv.lines(90, &p).unwrap().iter().map(text).collect();
        assert!(wide.len() < narrow.len(), "wider layout should wrap less");

        let closing_wide = pv.resolve(&a_closing).unwrap();
        let zebra_wide = pv.resolve(&a_zebra).unwrap();
        let println_wide = pv.resolve(&a_println).unwrap();
        let tool_wide = pv.resolve(&a_tool).unwrap();
        let second_para_wide = pv.resolve(&a_second_para).unwrap();
        let blank_wide = pv.resolve(&a_blank_before_closing).unwrap();

        assert_eq!(closing_wide, zebra_wide);
        assert!(wide[zebra_wide].contains("ZEBRA"), "{:?}", wide[zebra_wide]);
        assert!(
            wide[println_wide].contains("println!"),
            "{:?}",
            wide[println_wide]
        );
        assert!(wide[tool_wide].contains("bash:"), "{:?}", wide[tool_wide]);
        assert!(
            wide[second_para_wide].contains("Second paragraph"),
            "{:?}",
            wide[second_para_wide]
        );
        assert_eq!(blank_wide, closing_wide - 1);

        // And wide -> narrow returns to the exact same lines.
        let back_closing = pv.anchor_drawn(closing_wide).unwrap();
        let back_println = pv.anchor_drawn(println_wide).unwrap();
        let _ = pv.lines(36, &p).unwrap();
        assert_eq!(pv.resolve(&back_closing).unwrap(), closing_narrow);
        assert_eq!(pv.resolve(&back_println).unwrap(), println_narrow);
    }
}
