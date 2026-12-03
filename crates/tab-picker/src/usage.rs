//! Read-only Usage view, from the picker's usage pastes.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use switchyard_core::usage::{
    Autonomy, Quota, STALE, STALE_WORKTREE, Snapshot, StaleWorktree, Summary, Total, Window,
};
use switchyard_ui::{Palette, draw};

#[derive(Default)]
pub struct Usage {
    pub snapshot: Option<Summary>,
    pub error: Option<String>,
    pub offset: usize,
}

fn amount(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1}b", crate::approx(n) / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.1}m", crate::approx(n) / 1_000_000.0)
    } else if n >= 1000 {
        format!("{:.1}k", crate::approx(n) / 1000.0)
    } else {
        n.to_string()
    }
}

/// Cells of a `width`-cell bar for `part` of `whole`, rounded to the
/// nearest, and at least one for any part at all.
fn share_cells(part: u64, whole: u64, width: usize) -> usize {
    let (part, whole) = (u128::from(part), u128::from(whole.max(1)));
    let cells = (part * width as u128 * 2 + whole) / (whole * 2);
    usize::try_from(cells)
        .unwrap_or(width)
        .clamp(usize::from(part > 0), width)
}

fn duration(secs: u64) -> String {
    if secs < 60 {
        return "<1m".into();
    }
    if secs >= 86400 {
        format!("{}d {}h", secs / 86400, secs % 86400 / 3600)
    } else if secs >= 3600 {
        format!("{}h {}m", secs / 3600, secs % 3600 / 60)
    } else {
        format!("{}m", secs.div_ceil(60))
    }
}

fn matches(query: &str, profile: Option<&str>, row_profile: &str, text: &str) -> bool {
    profile.is_none_or(|p| p == row_profile)
        && query
            .to_lowercase()
            .split_whitespace()
            .all(|q| text.to_lowercase().contains(q))
}

fn span(text: impl Into<String>, color: Color) -> Span<'static> {
    Span::styled(text.into(), Style::new().fg(color))
}

fn bold(text: impl Into<String>, color: Color) -> Span<'static> {
    Span::styled(
        text.into(),
        Style::new().fg(color).add_modifier(Modifier::BOLD),
    )
}

/// Word-wrap without flattening spans: numbers, warnings, and bars retain their
/// contrast after wrapping, including long model names and collector errors.
fn wrap(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut row = Line::default().style(line.style);
    let mut used = 0;
    for s in line.spans {
        for word in s.content.split_inclusive(char::is_whitespace) {
            let len = draw::str_width(word.trim_end());
            if used > 0 && used + len > width {
                rows.push(row);
                row = Line::default().style(line.style);
                used = 0;
            }
            let mut part = String::new();
            for c in word.chars() {
                let len = draw::str_width(&c.to_string());
                if used + len > width {
                    row.spans
                        .push(Span::styled(std::mem::take(&mut part), s.style));
                    rows.push(row);
                    row = Line::default().style(line.style);
                    used = 0;
                }
                // Whitespace at a wrap boundary should not create a blank row.
                if used == 0 && c.is_whitespace() {
                    continue;
                }
                part.push(c);
                used += len;
            }
            if !part.is_empty() {
                row.spans.push(Span::styled(part, s.style));
            }
        }
    }
    if used > 0 || rows.is_empty() {
        rows.push(row);
    }
    rows
}

/// Split rows into profile groups (personal, work, …) in a stable order so the
/// two accounts never interleave. Unlabelled rows sort last.
fn by_profile<'a, T>(rows: &[&'a T], profile: impl Fn(&T) -> &str) -> Vec<(String, Vec<&'a T>)> {
    let mut groups: Vec<(String, Vec<&'a T>)> = Vec::new();
    for &row in rows {
        let name = profile(row);
        match groups.iter_mut().find(|(n, _)| n == name) {
            Some((_, items)) => items.push(row),
            None => groups.push((name.to_string(), vec![row])),
        }
    }
    groups.sort_by(|(a, _), (b, _)| (a.is_empty(), a).cmp(&(b.is_empty(), b)));
    groups
}

/// A full-width labelled rule that separates profile groups, with an
/// optional right-aligned summary (subtotals) at the end.
fn profile_rule(name: &str, summary: &str, p: &Palette, width: usize) -> Line<'static> {
    let label = if name.is_empty() {
        "OTHER".to_string()
    } else {
        name.to_uppercase()
    };
    let label = format!(" {label} ");
    let summary = if summary.is_empty() {
        String::new()
    } else {
        format!(" {summary} ")
    };
    let mut used = draw::str_width(&label) + 2;
    let tail = if used + draw::str_width(&summary) + 4 <= width {
        used += draw::str_width(&summary) + 2;
        summary
    } else {
        String::new()
    };
    let rest = width.saturating_sub(used);
    let mut spans = vec![
        span("──", p.hl_high),
        bold(label, p.rose),
        span("─".repeat(rest), p.hl_high),
    ];
    if !tail.is_empty() {
        spans.push(span(tail, p.subtle));
        spans.push(span("──", p.hl_high));
    }
    Line::from(spans)
}

fn stale(q: &Quota, now: u64) -> bool {
    q.fetched == 0 || now.saturating_sub(q.fetched) > STALE
}

fn attention(q: &Quota, now: u64) -> bool {
    stale(q, now)
        || q.status != "ok"
        || q.windows
            .iter()
            .any(|w| w.status != "ok" || w.used.is_some_and(|n| n >= 90.0))
}

/// Each card is a small quota table. RESET IN applies to every window, so the
/// values need no repeated prose. Unknown and expired resets are never zero.
/// Blank body rows stretch the card to at least `height` lines, so cards
/// sharing a grid row end on the same line.
fn quota_card(q: &Quota, p: &Palette, now: u64, width: usize, height: usize) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(4).max(1);
    let state = if stale(q, now) {
        "STALE".into()
    } else if q.status != "ok" {
        q.status.replace('_', " ")
    } else if q.windows.iter().any(|w| w.used.is_some_and(|n| n >= 100.0)) {
        "At limit".into()
    } else if q.windows.iter().any(|w| w.used.is_some_and(|n| n >= 90.0)) {
        "Near limit".into()
    } else {
        String::new()
    };
    let color = if q.windows.iter().any(|w| w.used.is_some_and(|n| n >= 100.0)) {
        p.love
    } else {
        p.gold
    };
    let mut title = Line::from(bold(&q.provider, p.text));
    if !state.is_empty() {
        title.spans.push(bold(format!(" · {state}"), color));
    }
    let mut body = Vec::new();
    let title_in_border = title.width() + 5 <= width;
    if !title_in_border {
        body.push(title.clone());
    }
    let meta = [&q.plan, &q.hosts.join(", ")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ");
    body.push(Line::from(vec![
        bold(&q.account, p.iris),
        span(
            if meta.is_empty() {
                String::new()
            } else {
                format!(" · {meta}")
            },
            p.subtle,
        ),
    ]));
    // The compact layout still leaves room for a meter at the grid breakpoint.
    let bar_width = inner.saturating_sub(24).clamp(4, 12);
    let left_width = 5 + bar_width + 6;
    let reset_width = inner.saturating_sub(left_width).max(8);
    body.push(Line::from(vec![
        span(format!("{:<left_width$}", "WINDOW / USED"), p.subtle),
        span(format!("{:>reset_width$}", "RESET IN"), p.subtle),
    ]));
    for w in &q.windows {
        body.push(window_row(w, q, p, now, bar_width, reset_width));
    }
    if q.windows.is_empty() {
        body.push(Line::from(span("No quota windows reported", p.gold)));
    }
    if let Some(credits) = &q.credits {
        body.push(Line::from(span(format!("Credits: {credits}"), p.subtle)));
    }
    let border = if attention(q, now) { p.gold } else { p.hl_med };
    let title = title_in_border.then_some(title);
    framed(title, body, border, p, width, height)
}

/// A quota window's meter row, with its status in place of its reset when
/// that isn't the card's.
fn window_row(
    w: &Window,
    q: &Quota,
    p: &Palette,
    now: u64,
    bar_width: usize,
    reset_width: usize,
) -> Line<'static> {
    let used = w.used.filter(|n| n.is_finite());
    let color = match used {
        Some(n) if n >= 100.0 => p.love,
        Some(n) if n >= 90.0 => p.gold,
        _ if w.status != "ok" => p.gold,
        _ => p.foam,
    };
    let filled = used
        .map(|n| crate::round_cells(n.clamp(0.0, 100.0) / 100.0 * crate::approx(bar_width as u64)));
    let meter = if let Some(n) = filled {
        // A heavy line on a light track, as the session table's share bars:
        // unbroken and readable, but a line, so adjacent quota rows don't
        // merge as solid blocks would.
        vec![
            span("━".repeat(n), color),
            span("─".repeat(bar_width - n), p.hl_high),
        ]
    } else {
        vec![span("·".repeat(bar_width), p.subtle)]
    };
    // A window's own trouble takes its RESET IN cell, keeping the table's
    // rows intact; the card's own status is in its title.
    let trouble = (w.status != "ok" && w.status != q.status).then(|| w.status.replace('_', " "));
    let reset = match (&trouble, w.reset) {
        (Some(t), _) => t.clone(),
        (None, Some(at)) if at > now => duration(at - now),
        (None, Some(_)) => "due ↻".into(),
        (None, None) => "unknown".into(),
    };
    let mut row = vec![span(format!("{:<4} ", w.label), p.text)];
    row.extend(meter);
    row.push(bold(
        used.map_or_else(|| "   ?  ".into(), |n| format!("{n:>4.0}% ")),
        color,
    ));
    row.push(span(
        format!("{reset:>reset_width$}"),
        if trouble.is_some() || w.reset.is_some_and(|at| at <= now) {
            p.gold
        } else {
            p.text
        },
    ));
    Line::from(row)
}

/// `body` in a card's rounded border `width` by at least `height`, with
/// `title` in the top border when it fits there.
fn framed(
    title: Option<Line<'static>>,
    body: Vec<Line<'static>>,
    border: Color,
    p: &Palette,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(4).max(1);
    let top = if let Some(title) = title {
        let remaining = width - title.width() - 5;
        let mut spans = vec![span("╭─ ", border)];
        spans.extend(title.spans);
        spans.push(span(format!(" {}╮", "─".repeat(remaining)), border));
        Line::from(spans)
    } else {
        Line::from(span(
            format!("╭{}╮", "─".repeat(width.saturating_sub(2))),
            border,
        ))
    };
    let mut rows = vec![top];
    // Fill only the cells between the border glyphs; a background on the
    // glyph cells themselves bleeds past the thin vertical rules.
    let fill = Style::new().bg(p.surface);
    for line in body.into_iter().flat_map(|line| wrap(line, inner)) {
        let padding = inner.saturating_sub(line.width());
        let mut spans = vec![span("│", border), Span::styled(" ", fill)];
        spans.extend(line.spans.into_iter().map(|s| {
            let style = fill.patch(s.style);
            s.style(style)
        }));
        spans.push(Span::styled(" ".repeat(padding + 1), fill));
        spans.push(span("│", border));
        rows.push(Line::from(spans));
    }
    while rows.len() + 1 < height {
        rows.push(Line::from(vec![
            span("│", border),
            Span::styled(" ".repeat(inner + 2), fill),
            span("│", border),
        ]));
    }
    rows.push(Line::from(span(
        format!("╰{}╯", "─".repeat(width.saturating_sub(2))),
        border,
    )));
    rows
}

/// Pad or truncate (with an ellipsis) to exactly `w` display cells.
fn fit(s: &str, w: usize) -> String {
    let len = draw::str_width(s);
    if len <= w {
        return format!("{s}{}", " ".repeat(w - len));
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = draw::str_width(&c.to_string());
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    if w > 0 {
        out.push('…');
        used += 1;
    }
    out + &" ".repeat(w.saturating_sub(used))
}

fn right(s: &str, w: usize) -> String {
    format!("{}{s}", " ".repeat(w.saturating_sub(draw::str_width(s))))
}

fn dollars(cost: f64) -> String {
    if cost > 0.0 && cost < 0.01 {
        "<$0.01".into()
    } else {
        format!("${cost:.2}")
    }
}

/// Unknown prices are never shown as zero: fully unpriced rows read "—" and
/// partially priced rows carry a "+" because the true figure is higher.
fn cost_cell(t: &Total, p: &Palette) -> Span<'static> {
    if t.unpriced == t.requests {
        span("—", p.subtle)
    } else if t.unpriced > 0 {
        span(format!("{}+", dollars(t.cost)), p.gold)
    } else {
        span(dollars(t.cost), p.foam)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Col {
    Model,
    Via,
    Tokens,
    Share,
    Requests,
    Input,
    Output,
    CacheRead,
    CacheWrite,
    Cost,
}

impl Col {
    fn header(self) -> &'static str {
        match self {
            Col::Model => "MODEL",
            Col::Via => "VIA",
            Col::Tokens => "TOKENS",
            Col::Share => "",
            Col::Requests => "REQS",
            Col::Input => "IN",
            Col::Output => "OUT",
            Col::CacheRead => "CACHE R",
            Col::CacheWrite => "CACHE W",
            Col::Cost => "COST",
        }
    }

    fn left(self) -> bool {
        matches!(self, Col::Model | Col::Via | Col::Share)
    }
}

/// Pick the columns that fit, in priority order: the essentials, then the
/// harness, a relative-size meter, and finally the token breakdown.
fn layout(model: usize, via: usize, width: usize) -> Option<Vec<(Col, usize)>> {
    const GAP: usize = 2;
    let total = |cols: &[(Col, usize)]| {
        cols.iter().map(|c| c.1).sum::<usize>() + GAP * cols.len().saturating_sub(1)
    };
    let mut cols = vec![
        (Col::Model, model),
        (Col::Tokens, 7),
        (Col::Requests, 5),
        (Col::Cost, 7),
    ];
    let fixed = total(&cols) - model;
    if fixed + 8 > width {
        return None;
    }
    cols[0].1 = model.min(width - fixed);
    let try_add = |cols: &mut Vec<(Col, usize)>, at: usize, add: &[(Col, usize)]| {
        let mut next = cols.clone();
        for (i, c) in add.iter().enumerate() {
            next.insert(at + i, *c);
        }
        if total(&next) <= width {
            *cols = next;
            true
        } else {
            false
        }
    };
    try_add(&mut cols, 1, &[(Col::Via, via)]);
    let at = cols.iter().position(|c| c.0 == Col::Tokens).unwrap() + 1;
    try_add(&mut cols, at, &[(Col::Share, 10)]);
    let at = cols.iter().position(|c| c.0 == Col::Requests).unwrap() + 1;
    try_add(
        &mut cols,
        at,
        &[
            (Col::Input, 7),
            (Col::Output, 7),
            (Col::CacheRead, 7),
            (Col::CacheWrite, 7),
        ],
    );
    // Give leftover room to the meter, within reason.
    let spare = width.saturating_sub(total(&cols));
    if let Some(c) = cols.iter_mut().find(|c| c.0 == Col::Share) {
        c.1 += spare.min(10);
    }
    Some(cols)
}

/// Session usage as one aligned table per profile, largest models first, so
/// models can be compared at a glance. Context shared by every row (hosts,
/// account = profile) is stated once rather than repeated.
fn session(totals: &[&Total], p: &Palette, width: usize, unfiltered: bool) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut hosts: Vec<String> = Vec::new();
    for t in totals {
        union(&mut hosts, &t.hosts);
    }
    let mut title = vec![
        bold("SESSION USAGE", p.iris),
        span("  rolling 7 days", p.subtle),
    ];
    if !hosts.is_empty() {
        title.push(span(format!(" · on {}", hosts.join(", ")), p.subtle));
    }
    lines.push(Line::from(title));
    if totals.is_empty() {
        lines.push(Line::from(span(
            if unfiltered {
                "No recorded usage in the last 7 days"
            } else {
                "No matching recorded usage · clear the search or change profile"
            },
            p.subtle,
        )));
        return lines;
    }
    lines.extend(session_summary(totals, p));
    lines.push(Line::default());

    let via = |t: &Total| {
        let mut s = format!("{}/{}", t.harness, t.provider);
        if t.account != t.profile {
            s = format!("{} · {s}", t.account);
        }
        let mut own = t.hosts.clone();
        own.sort();
        if own != hosts {
            s = format!("{s} @{}", t.hosts.join(","));
        }
        s
    };
    let model_w = totals
        .iter()
        .map(|t| draw::str_width(&t.model))
        .max()
        .unwrap_or(0)
        .clamp(8, 28);
    let via_w = totals
        .iter()
        .map(|t| draw::str_width(&via(t)))
        .max()
        .unwrap_or(0)
        .clamp(6, 24);
    let cols = layout(model_w, via_w, width);
    let max = totals
        .iter()
        .map(|t| t.tokens.total())
        .max()
        .unwrap_or(0)
        .max(1);

    for (name, mut group) in by_profile(totals, |t| &t.profile) {
        group.sort_by(|a, b| {
            b.tokens
                .total()
                .cmp(&a.tokens.total())
                .then(a.model.cmp(&b.model))
        });
        let sub_tokens: u64 = group.iter().map(|t| t.tokens.total()).sum();
        let sub_requests: usize = group.iter().map(|t| t.requests).sum();
        lines.push(profile_rule(
            &name,
            &format!(
                "{} tokens · {} req",
                amount(sub_tokens),
                amount(sub_requests as u64)
            ),
            p,
            width,
        ));
        let Some(cols) = &cols else {
            // Too narrow for a table: two short lines per model.
            for t in group {
                lines.push(Line::from(bold(&t.model, p.text)));
                lines.push(Line::from(vec![
                    bold(amount(t.tokens.total()), p.foam),
                    span(format!(" tok · {} req · ", t.requests), p.subtle),
                    cost_cell(t, p),
                ]));
            }
            lines.push(Line::default());
            continue;
        };
        lines.push(table_header(cols, p));
        for t in group {
            lines.push(table_row(t, cols, p, max, &via(t)));
        }
        lines.push(Line::default());
    }
    lines.pop();
    lines
}

/// The session table's totals line (tokens, requests, estimated cost) and
/// what the estimate is.
fn session_summary(totals: &[&Total], p: &Palette) -> [Line<'static>; 2] {
    let tokens: u64 = totals.iter().map(|t| t.tokens.total()).sum();
    let requests: usize = totals.iter().map(|t| t.requests).sum();
    let unpriced: usize = totals.iter().map(|t| t.unpriced).sum();
    let cost: f64 = totals.iter().map(|t| t.cost).sum();
    let mut summary = vec![
        bold(amount(tokens), p.text),
        span(" tokens · ", p.subtle),
        bold(amount(requests as u64), p.text),
        span(" requests · ", p.subtle),
    ];
    if unpriced == requests {
        summary.push(span("cost unknown", p.subtle));
    } else if unpriced > 0 {
        summary.push(bold(format!("{}+", dollars(cost)), p.gold));
        summary.push(span(
            format!(
                " ({} of {} req priced)",
                amount((requests - unpriced) as u64),
                amount(requests as u64)
            ),
            p.subtle,
        ));
    } else {
        summary.push(bold(dollars(cost), p.foam));
        summary.push(span(" est.", p.subtle));
    }
    [
        Line::from(summary),
        Line::from(span(
            if unpriced > 0 {
                "API-equivalent estimate, not a bill · — no price data · + partly priced"
            } else {
                "API-equivalent estimate, not a subscription bill"
            },
            p.subtle,
        )),
    ]
}

/// A model's row in the session table: `cols` of it, its share of the
/// bar against the largest model's `max` tokens, and `via` (where it ran).
fn table_row(t: &Total, cols: &[(Col, usize)], p: &Palette, max: u64, via: &str) -> Line<'static> {
    let mut row = Vec::new();
    for (i, &(col, w)) in cols.iter().enumerate() {
        if i > 0 {
            row.push(Span::raw("  "));
        }
        let num = |n: u64| span(right(&amount(n), w), p.subtle);
        match col {
            Col::Model => row.push(bold(fit(&t.model, w), p.text)),
            Col::Via => row.push(span(fit(via, w), p.subtle)),
            Col::Tokens => row.push(bold(right(&amount(t.tokens.total()), w), p.foam)),
            Col::Share => {
                let n = share_cells(t.tokens.total(), max, w);
                row.push(span("━".repeat(n), p.foam));
                row.push(span("─".repeat(w - n), p.hl_high));
            }
            Col::Requests => row.push(span(right(&t.requests.to_string(), w), p.text)),
            Col::Input => row.push(num(t.tokens.input)),
            Col::Output => row.push(num(t.tokens.output)),
            Col::CacheRead => row.push(num(t.tokens.cache_read)),
            Col::CacheWrite => row.push(num(t.tokens.cache_write)),
            Col::Cost => {
                let c = cost_cell(t, p);
                row.push(Span::styled(right(&c.content, w), c.style));
            }
        }
    }
    Line::from(row)
}

/// The session table's column headings.
fn table_header(cols: &[(Col, usize)], p: &Palette) -> Line<'static> {
    let mut header = Vec::new();
    for (i, &(col, w)) in cols.iter().enumerate() {
        if i > 0 {
            header.push(Span::raw("  "));
        }
        let h = col.header();
        header.push(span(
            if col.left() { fit(h, w) } else { right(h, w) },
            p.subtle,
        ));
    }
    Line::from(header)
}

fn union(into: &mut Vec<String>, add: &[String]) {
    for h in add {
        if !into.contains(h) {
            into.push(h.clone());
        }
    }
    into.sort();
}

/// The quota cards, a rule over each profile's, two abreast when they fit.
fn quota_grid(quotas: &[&Quota], p: &Palette, now: u64, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    // Two cards only when both can hold aligned meters and reset columns.
    let columns = if width >= 68 { 2 } else { 1 };
    let card_width = (width.saturating_sub((columns - 1) * 2) / columns).max(5);
    for (name, group) in by_profile(quotas, |q| &q.profile) {
        lines.push(profile_rule(&name, "", p, width));
        lines.push(Line::default());
        for chunk in group.chunks(columns) {
            // Every row needs content in every column: the final wrap
            // pass strips leading padding, which would slide a taller
            // neighbour's border under a shorter card.
            let height = chunk
                .iter()
                .map(|q| quota_card(q, p, now, card_width, 0).len())
                .max()
                .unwrap_or(0);
            let cards: Vec<_> = chunk
                .iter()
                .map(|q| quota_card(q, p, now, card_width, height))
                .collect();
            for row in 0..height {
                let mut spans = Vec::new();
                for (column, card) in cards.iter().enumerate() {
                    if column > 0 {
                        spans.push(Span::raw("  "));
                    }
                    if let Some(line) = card.get(row) {
                        spans.extend(line.spans.iter().cloned());
                    } else {
                        spans.push(Span::raw(" ".repeat(card_width)));
                    }
                }
                lines.push(Line::from(spans));
            }
            lines.push(Line::default());
        }
    }
    lines
}

fn clean_rate(clean: usize, settled: usize) -> Option<u64> {
    if settled == 0 {
        return None;
    }
    let pct = (clean as u128 * 100 * 2 + settled as u128) / (settled as u128 * 2);
    Some(u64::try_from(pct).unwrap_or(100).min(100))
}

fn clean_color(pct: u64, p: &Palette) -> Color {
    if pct >= 85 {
        p.foam
    } else if pct >= 60 {
        p.gold
    } else {
        p.love
    }
}

fn nudge_rate(nudges: u64, tasks: usize) -> String {
    if tasks == 0 {
        return "—".into();
    }
    format!("{:.1}", crate::approx(nudges) / crate::approx(tasks as u64))
}

#[derive(Clone, Copy, PartialEq)]
enum AutonomyCol {
    Model,
    Harness,
    Tasks,
    Nudges,
    PerTask,
    Clean,
    Share,
}

impl AutonomyCol {
    fn header(self) -> &'static str {
        match self {
            AutonomyCol::Model => "MODEL",
            AutonomyCol::Harness => "HARNESS",
            AutonomyCol::Tasks => "TASKS",
            AutonomyCol::Nudges => "NUDGES",
            AutonomyCol::PerTask => "NUDGE/T",
            AutonomyCol::Clean => "CLEAN",
            AutonomyCol::Share => "",
        }
    }

    fn left(self) -> bool {
        matches!(
            self,
            AutonomyCol::Model | AutonomyCol::Harness | AutonomyCol::Share
        )
    }
}

fn autonomy_layout(
    model: usize,
    harness: usize,
    width: usize,
) -> Option<Vec<(AutonomyCol, usize)>> {
    const GAP: usize = 2;
    let total = |cols: &[(AutonomyCol, usize)]| {
        cols.iter().map(|c| c.1).sum::<usize>() + GAP * cols.len().saturating_sub(1)
    };
    let mut cols = vec![
        (AutonomyCol::Model, model),
        (AutonomyCol::Tasks, 5),
        (AutonomyCol::Nudges, 6),
        (AutonomyCol::Clean, 6),
    ];
    let fixed = total(&cols) - model;
    if fixed + 8 > width {
        return None;
    }
    cols[0].1 = model.min(width - fixed);
    let try_add =
        |cols: &mut Vec<(AutonomyCol, usize)>, at: usize, add: &[(AutonomyCol, usize)]| {
            let mut next = cols.clone();
            for (i, c) in add.iter().enumerate() {
                next.insert(at + i, *c);
            }
            if total(&next) <= width {
                *cols = next;
                true
            } else {
                false
            }
        };
    try_add(&mut cols, 1, &[(AutonomyCol::Harness, harness)]);
    let at = cols.iter().position(|c| c.0 == AutonomyCol::Clean).unwrap() + 1;
    try_add(&mut cols, at, &[(AutonomyCol::Share, 10)]);
    let at = cols
        .iter()
        .position(|c| c.0 == AutonomyCol::Nudges)
        .unwrap()
        + 1;
    try_add(&mut cols, at, &[(AutonomyCol::PerTask, 7)]);
    let spare = width.saturating_sub(total(&cols));
    if let Some(c) = cols.iter_mut().find(|c| c.0 == AutonomyCol::Share) {
        c.1 += spare.min(10);
    }
    Some(cols)
}

fn autonomy_summary(rows: &[&Autonomy], p: &Palette) -> [Line<'static>; 2] {
    let tasks: usize = rows.iter().map(|a| a.tasks).sum();
    let settled: usize = rows.iter().map(|a| a.settled).sum();
    let clean: usize = rows.iter().map(|a| a.clean_settles).sum();
    let nudges: u64 = rows.iter().map(|a| a.nudges).sum();
    let mut summary = vec![
        bold(tasks.to_string(), p.text),
        span(
            if tasks == 1 {
                " task · "
            } else {
                " tasks · "
            },
            p.subtle,
        ),
    ];
    if let Some(pct) = clean_rate(clean, settled) {
        summary.push(bold(format!("{pct}% clean settle"), clean_color(pct, p)));
        summary.push(span(format!(" ({clean}/{settled}) · "), p.subtle));
    } else {
        summary.push(span("clean settle pending · ", p.subtle));
    }
    summary.push(bold(
        nudges.to_string(),
        if nudges > 0 { p.gold } else { p.text },
    ));
    summary.push(span(
        format!(
            " {} ({}/task)",
            if nudges == 1 { "nudge" } else { "nudges" },
            nudge_rate(nudges, tasks)
        ),
        p.subtle,
    ));
    [
        Line::from(summary),
        Line::from(span(
            "message_task corrections (excl. /wrap) · clean = settled or merged/archived with 0 nudges",
            p.subtle,
        )),
    ]
}

fn autonomy_header(cols: &[(AutonomyCol, usize)], p: &Palette) -> Line<'static> {
    let mut header = Vec::new();
    for (i, &(col, w)) in cols.iter().enumerate() {
        if i > 0 {
            header.push(Span::raw("  "));
        }
        let h = col.header();
        header.push(span(
            if col.left() { fit(h, w) } else { right(h, w) },
            p.subtle,
        ));
    }
    Line::from(header)
}

fn autonomy_row(a: &Autonomy, cols: &[(AutonomyCol, usize)], p: &Palette) -> Line<'static> {
    let mut row = Vec::new();
    let pct = clean_rate(a.clean_settles, a.settled);
    for (i, &(col, w)) in cols.iter().enumerate() {
        if i > 0 {
            row.push(Span::raw("  "));
        }
        match col {
            AutonomyCol::Model => {
                if a.model.is_empty() {
                    row.push(span(fit("(default)", w), p.subtle));
                } else {
                    row.push(bold(fit(&a.model, w), p.text));
                }
            }
            AutonomyCol::Harness => row.push(span(fit(&a.harness, w), p.subtle)),
            AutonomyCol::Tasks => row.push(span(right(&a.tasks.to_string(), w), p.text)),
            AutonomyCol::Nudges => {
                let color = if a.nudges > 0 { p.gold } else { p.subtle };
                row.push(span(right(&a.nudges.to_string(), w), color));
            }
            AutonomyCol::PerTask => {
                row.push(span(right(&nudge_rate(a.nudges, a.tasks), w), p.subtle));
            }
            AutonomyCol::Clean => match pct {
                Some(pct) => row.push(bold(right(&format!("{pct}%"), w), clean_color(pct, p))),
                None => row.push(span(right("—", w), p.subtle)),
            },
            AutonomyCol::Share => match pct {
                Some(pct) => {
                    let n = share_cells(a.clean_settles as u64, a.settled as u64, w);
                    row.push(span("━".repeat(n), clean_color(pct, p)));
                    row.push(span("─".repeat(w - n), p.hl_high));
                }
                None => row.push(span("·".repeat(w), p.subtle)),
            },
        }
    }
    Line::from(row)
}

/// Parent-to-child nudge counts and clean-settle rates per `(harness, model)`,
/// grouped by profile so hands-off models stand out immediately.
fn autonomy_section(
    rows: &[&Autonomy],
    p: &Palette,
    width: usize,
    unfiltered: bool,
) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::default(),
        Line::from(vec![
            bold("TASK AUTONOMY", p.iris),
            span("  rolling 7 days · child & nudged tasks", p.subtle),
        ]),
    ];
    if rows.is_empty() {
        lines.push(Line::from(span(
            if unfiltered {
                "No child or nudged tasks in the last 7 days"
            } else {
                "No matching task autonomy · clear the search or change profile"
            },
            p.subtle,
        )));
        return lines;
    }
    lines.extend(autonomy_summary(rows, p));
    lines.push(Line::default());

    let model_w = rows
        .iter()
        .map(|a| {
            let label = if a.model.is_empty() {
                "(default)"
            } else {
                a.model.as_str()
            };
            draw::str_width(label)
        })
        .max()
        .unwrap_or(0)
        .clamp(9, 28);
    let harness_w = rows
        .iter()
        .map(|a| draw::str_width(&a.harness))
        .max()
        .unwrap_or(0)
        .clamp(7, 12);
    let cols = autonomy_layout(model_w, harness_w, width);

    for (name, mut group) in by_profile(rows, |a| &a.profile) {
        group.sort_by(|a, b| {
            b.tasks
                .cmp(&a.tasks)
                .then(b.nudges.cmp(&a.nudges))
                .then(a.harness.cmp(&b.harness))
                .then(a.model.cmp(&b.model))
        });
        let sub_tasks: usize = group.iter().map(|a| a.tasks).sum();
        let sub_settled: usize = group.iter().map(|a| a.settled).sum();
        let sub_clean: usize = group.iter().map(|a| a.clean_settles).sum();
        let sub_nudges: u64 = group.iter().map(|a| a.nudges).sum();
        let clean_part = clean_rate(sub_clean, sub_settled)
            .map_or_else(String::new, |pct| format!(" · {pct}% clean"));
        lines.push(profile_rule(
            &name,
            &format!(
                "{sub_tasks} {} · {sub_nudges} {}{clean_part}",
                if sub_tasks == 1 { "task" } else { "tasks" },
                if sub_nudges == 1 { "nudge" } else { "nudges" },
            ),
            p,
            width,
        ));
        let Some(cols) = &cols else {
            for a in group {
                let model = if a.model.is_empty() {
                    "(default)"
                } else {
                    a.model.as_str()
                };
                lines.push(Line::from(vec![
                    bold(model, p.text),
                    span(format!(" · {}", a.harness), p.subtle),
                ]));
                let pct_span = match clean_rate(a.clean_settles, a.settled) {
                    Some(pct) => bold(format!("{pct}% clean"), clean_color(pct, p)),
                    None => span("— clean", p.subtle),
                };
                lines.push(Line::from(vec![
                    span(
                        format!("{} tasks · {} nudges · ", a.tasks, a.nudges),
                        p.subtle,
                    ),
                    pct_span,
                ]));
            }
            lines.push(Line::default());
            continue;
        };
        lines.push(autonomy_header(cols, p));
        for a in group {
            lines.push(autonomy_row(a, cols, p));
        }
        lines.push(Line::default());
    }
    lines.pop();
    lines
}

#[derive(Clone, Copy, PartialEq)]
enum StaleCol {
    Project,
    Branch,
    Host,
    State,
    Age,
    Git,
}

impl StaleCol {
    fn header(self) -> &'static str {
        match self {
            StaleCol::Project => "PROJECT",
            StaleCol::Branch => "BRANCH",
            StaleCol::Host => "HOST",
            StaleCol::State => "STATE",
            StaleCol::Age => "AGE",
            StaleCol::Git => "GIT",
        }
    }

    fn left(self) -> bool {
        !matches!(self, StaleCol::Age)
    }
}

fn stale_layout(
    project: usize,
    branch: usize,
    host: usize,
    git: usize,
    width: usize,
) -> Option<Vec<(StaleCol, usize)>> {
    const GAP: usize = 2;
    let total = |cols: &[(StaleCol, usize)]| {
        cols.iter().map(|c| c.1).sum::<usize>() + GAP * cols.len().saturating_sub(1)
    };
    let mut cols = vec![
        (StaleCol::Branch, branch),
        (StaleCol::State, 9),
        (StaleCol::Age, 7),
    ];
    let fixed = total(&cols) - branch;
    if fixed + 10 > width {
        return None;
    }
    cols[0].1 = branch.min(width - fixed);
    let try_add = |cols: &mut Vec<(StaleCol, usize)>, at: usize, add: &[(StaleCol, usize)]| {
        let mut next = cols.clone();
        for (i, c) in add.iter().enumerate() {
            next.insert(at + i, *c);
        }
        if total(&next) <= width {
            *cols = next;
            true
        } else {
            false
        }
    };
    try_add(&mut cols, 0, &[(StaleCol::Project, project)]);
    let at = cols.iter().position(|c| c.0 == StaleCol::State).unwrap();
    try_add(&mut cols, at, &[(StaleCol::Host, host)]);
    let at = cols.len();
    try_add(&mut cols, at, &[(StaleCol::Git, git)]);
    // Give spare room to Branch so long branch names aren't truncated.
    let spare = width.saturating_sub(total(&cols));
    if let Some(c) = cols.iter_mut().find(|c| c.0 == StaleCol::Branch) {
        c.1 = (c.1 + spare).min(branch.max(c.1));
    }
    Some(cols)
}

fn stale_state_color(reason: &str, p: &Palette) -> Color {
    match reason {
        "orphaned" | "abandoned" => p.love,
        _ => p.gold,
    }
}

fn stale_git_text(w: &StaleWorktree) -> String {
    let mut parts = Vec::new();
    if !w.merged.is_empty() {
        parts.push(w.merged.clone());
    }
    if let Some(d) = w.dirty {
        parts.push(if d == 0 {
            "clean".into()
        } else {
            format!("{d} dirty")
        });
    }
    if parts.is_empty() {
        "—".into()
    } else {
        parts.join(" · ")
    }
}

fn stale_git_color(w: &StaleWorktree, p: &Palette) -> Color {
    if w.dirty.is_some_and(|d| d > 0) || w.merged == "unmerged" {
        p.gold
    } else if w.merged == "merged" {
        p.foam
    } else {
        p.subtle
    }
}

fn stale_branch_label(w: &StaleWorktree) -> &str {
    if w.branch.is_empty() {
        &w.name
    } else {
        &w.branch
    }
}

fn stale_header(cols: &[(StaleCol, usize)], p: &Palette) -> Line<'static> {
    let mut header = Vec::new();
    for (i, &(col, w)) in cols.iter().enumerate() {
        if i > 0 {
            header.push(Span::raw("  "));
        }
        let h = col.header();
        header.push(span(
            if col.left() { fit(h, w) } else { right(h, w) },
            p.subtle,
        ));
    }
    Line::from(header)
}

fn stale_row(w: &StaleWorktree, cols: &[(StaleCol, usize)], p: &Palette) -> Line<'static> {
    let mut row = Vec::new();
    for (i, &(col, cw)) in cols.iter().enumerate() {
        if i > 0 {
            row.push(Span::raw("  "));
        }
        match col {
            StaleCol::Project => row.push(bold(fit(&w.project, cw), p.text)),
            StaleCol::Branch => row.push(span(fit(stale_branch_label(w), cw), p.text)),
            StaleCol::Host => row.push(span(fit(&w.host, cw), p.subtle)),
            StaleCol::State => {
                row.push(bold(fit(&w.reason, cw), stale_state_color(&w.reason, p)));
            }
            StaleCol::Age => {
                let color = if w.age_secs >= 7 * 86400 {
                    p.gold
                } else {
                    p.text
                };
                row.push(span(right(&duration(w.age_secs), cw), color));
            }
            StaleCol::Git => {
                row.push(span(fit(&stale_git_text(w), cw), stale_git_color(w, p)));
            }
        }
    }
    Line::from(row)
}

fn stale_compact_rows(group: &[&StaleWorktree], p: &Palette) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for w in group {
        lines.push(Line::from(vec![
            bold(&w.project, p.text),
            span(format!("/{}", stale_branch_label(w)), p.text),
        ]));
        lines.push(Line::from(vec![
            bold(&w.reason, stale_state_color(&w.reason, p)),
            span(
                format!(
                    " · {} · {} · {}",
                    duration(w.age_secs),
                    w.host,
                    stale_git_text(w)
                ),
                p.subtle,
            ),
        ]));
    }
    lines
}

fn stale_heading(count: usize, threshold_secs: u64, p: &Palette) -> Line<'static> {
    let hrs = (if threshold_secs == 0 {
        STALE_WORKTREE
    } else {
        threshold_secs
    }) / 3600;
    let count_span = if count == 0 {
        span("  0 branches", p.subtle)
    } else {
        bold(
            format!(
                "  {count} {}",
                if count == 1 { "branch" } else { "branches" }
            ),
            p.gold,
        )
    };
    Line::from(vec![
        bold("STALE WORKTREES", p.iris),
        count_span,
        span(
            format!(" · abandoned, orphaned, or idle/suspended ≥{hrs}h"),
            p.subtle,
        ),
    ])
}

/// Stale or abandoned worktrees across hosts, oldest first, grouped by profile.
fn stale_worktrees_section(
    rows: &[&StaleWorktree],
    threshold_secs: u64,
    p: &Palette,
    width: usize,
    unfiltered: bool,
) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::default(),
        stale_heading(rows.len(), threshold_secs, p),
    ];
    if rows.is_empty() {
        lines.push(Line::from(span(
            if unfiltered {
                "No stale or abandoned worktrees"
            } else {
                "No matching stale worktrees · clear the search or change profile"
            },
            if unfiltered { p.foam } else { p.subtle },
        )));
        return lines;
    }
    lines.push(Line::default());

    let project_w = rows
        .iter()
        .map(|w| draw::str_width(&w.project))
        .max()
        .unwrap_or(0)
        .clamp(7, 18);
    let branch_w = rows
        .iter()
        .map(|w| draw::str_width(stale_branch_label(w)))
        .max()
        .unwrap_or(0)
        .clamp(10, 34);
    let host_w = rows
        .iter()
        .map(|w| draw::str_width(&w.host))
        .max()
        .unwrap_or(0)
        .clamp(4, 12);
    let git_w = rows
        .iter()
        .map(|w| draw::str_width(&stale_git_text(w)))
        .max()
        .unwrap_or(0)
        .clamp(5, 22);
    let cols = stale_layout(project_w, branch_w, host_w, git_w, width);

    for (name, mut group) in by_profile(rows, |w| &w.profile) {
        group.sort_by(|a, b| {
            b.age_secs
                .cmp(&a.age_secs)
                .then(a.host.cmp(&b.host))
                .then(a.project.cmp(&b.project))
                .then(a.branch.cmp(&b.branch))
        });
        lines.push(profile_rule(
            &name,
            &format!("{} stale", group.len()),
            p,
            width,
        ));
        if let Some(cols) = &cols {
            lines.push(stale_header(cols, p));
            for w in group {
                lines.push(stale_row(w, cols, p));
            }
        } else {
            lines.extend(stale_compact_rows(&group, p));
        }
        lines.push(Line::default());
    }
    lines.pop();
    lines
}

/// What the usage covers, and the collectors' warnings about what it
/// missed.
fn coverage(warnings: &[String], p: &Palette) -> Vec<Line<'static>> {
    let secondary = |s: String| Line::from(span(s, p.subtle));
    let mut lines = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(bold("COVERAGE", p.iris)));
    lines.push(secondary(
        "Configured/active profiles only. Missing logs and unknown prices are not zero usage."
            .into(),
    ));
    lines.push(secondary(
        "Shared account labels deduplicate copied events; distinct accounts need distinct labels."
            .into(),
    ));
    lines.push(Line::default());
    lines.push(Line::from(bold(
        format!("! Partial coverage · {} collector warnings", warnings.len()),
        p.gold,
    )));
    lines.extend(
        warnings
            .iter()
            .map(|w| Line::from(span(format!("• {w}"), p.gold))),
    );
    lines
}

/// The subscriptions' heading: how many sources and how many need
/// attention, then how old the snapshot `fetched` at is.
fn subscriptions_header(
    quotas: &[&Quota],
    p: &Palette,
    now: u64,
    fetched: u64,
) -> [Line<'static>; 2] {
    let age = now.saturating_sub(fetched);
    let needs_attention = quotas.iter().filter(|q| attention(q, now)).count();
    [
        Line::from(vec![
            bold("SUBSCRIPTIONS", p.iris),
            span(format!("  {} sources", quotas.len()), p.subtle),
            bold(
                if needs_attention > 0 {
                    format!(
                        "  · {needs_attention} {} attention",
                        if needs_attention == 1 {
                            "needs"
                        } else {
                            "need"
                        }
                    )
                } else {
                    String::new()
                },
                p.gold,
            ),
        ]),
        Line::from(vec![
            span(format!("Updated {} ago", duration(age)), p.subtle),
            bold(if age > STALE { " · STALE" } else { "" }, p.gold),
            span(" · account limits, not summed across hosts", p.subtle),
        ]),
    ]
}

fn subscriptions_section(
    quotas: &[&Quota],
    p: &Palette,
    now: u64,
    fetched: u64,
    width: usize,
    unfiltered: bool,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.extend(subscriptions_header(quotas, p, now, fetched));
    lines.push(Line::default());
    lines.extend(quota_grid(quotas, p, now, width));
    if quotas.is_empty() {
        lines.push(Line::from(span(
            if unfiltered {
                "No quota data · configure usage.quotas for each account"
            } else {
                "No matching quota data · clear the search or change profile"
            },
            p.subtle,
        )));
        lines.push(Line::default());
    }
    if quotas.iter().any(|q| {
        q.windows
            .iter()
            .any(|w| w.reset.is_some_and(|at| at <= now))
    }) {
        lines.push(Line::from(span(
            "↻ Reset due · awaiting collector refresh",
            p.gold,
        )));
        lines.push(Line::default());
    }
    lines
}

fn filter_quotas<'a>(snap: &'a Summary, query: &str, profile: Option<&str>) -> Vec<&'a Quota> {
    snap.quotas
        .iter()
        .filter(|q| {
            matches(
                query,
                profile,
                &q.profile,
                &format!(
                    "{} {} {} {}",
                    q.account,
                    q.provider,
                    q.plan,
                    q.hosts.join(" ")
                ),
            )
        })
        .collect()
}

fn filter_totals<'a>(snap: &'a Summary, query: &str, profile: Option<&str>) -> Vec<&'a Total> {
    snap.totals
        .iter()
        .filter(|t| {
            matches(
                query,
                profile,
                &t.profile,
                &format!(
                    "{} {} {} {} {}",
                    t.account,
                    t.harness,
                    t.provider,
                    t.model,
                    t.hosts.join(" ")
                ),
            )
        })
        .collect()
}

fn filter_autonomy<'a>(snap: &'a Summary, query: &str, profile: Option<&str>) -> Vec<&'a Autonomy> {
    snap.autonomy
        .iter()
        .filter(|a| {
            matches(
                query,
                profile,
                &a.profile,
                &format!(
                    "{} {} {} {}",
                    a.profile,
                    a.harness,
                    a.model,
                    a.hosts.join(" ")
                ),
            )
        })
        .collect()
}

fn filter_stale<'a>(
    snap: &'a Summary,
    query: &str,
    profile: Option<&str>,
) -> Vec<&'a StaleWorktree> {
    snap.stale_worktrees
        .iter()
        .filter(|w| {
            matches(
                query,
                profile,
                &w.profile,
                &format!(
                    "{} {} {} {} {} {} {}",
                    w.profile, w.host, w.project, w.name, w.branch, w.reason, w.merged
                ),
            )
        })
        .collect()
}

impl Usage {
    /// Collectors send a summary; a raw snapshot from an older binary is
    /// still aggregated here rather than rejected.
    pub fn paste(&mut self, body: &str) {
        let summary = serde_json::from_str::<Summary>(body)
            .or_else(|_| serde_json::from_str::<Snapshot>(body).map(Snapshot::summary));
        match summary {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.error = None;
            }
            Err(_) => {
                self.error = Some("Incompatible usage data; keeping the last snapshot".into());
            }
        }
    }

    fn lines(
        &self,
        p: &Palette,
        now: u64,
        query: &str,
        profile: Option<&str>,
        width: usize,
    ) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if let Some(e) = &self.error {
            lines.push(Line::from(bold(format!("! {e}"), p.gold)));
        }
        let Some(snap) = &self.snapshot else {
            lines.push(Line::from(bold("Loading usage…", p.text)));
            lines.push(Line::from(span(
                "Reading subscription caches and session counters",
                p.subtle,
            )));
            return lines
                .into_iter()
                .flat_map(|line| wrap(line, width))
                .collect();
        };
        let quotas = filter_quotas(snap, query, profile);
        let totals = filter_totals(snap, query, profile);
        let autonomy = filter_autonomy(snap, query, profile);
        let stale_worktrees = filter_stale(snap, query, profile);
        let unfiltered = query.is_empty() && profile.is_none();
        lines.extend(subscriptions_section(
            &quotas,
            p,
            now,
            snap.fetched,
            width,
            unfiltered,
        ));
        lines.extend(session(&totals, p, width, unfiltered));
        lines.extend(autonomy_section(&autonomy, p, width, unfiltered));
        lines.extend(stale_worktrees_section(
            &stale_worktrees,
            snap.stale_after_secs,
            p,
            width,
            unfiltered,
        ));
        if !snap.warnings.is_empty() {
            lines.extend(coverage(&snap.warnings, p));
        }
        lines
            .into_iter()
            .flat_map(|line| wrap(line, width))
            .collect()
    }

    pub fn draw(
        &mut self,
        f: &mut Frame,
        area: Rect,
        p: &Palette,
        now: u64,
        query: &str,
        profile: Option<&str>,
    ) {
        if area.is_empty() {
            return;
        }
        // Reserve a gutter for the scrollbar so it cannot cover card borders.
        // Layout and wrapping happen before scrolling, in both delivery paths.
        let width = area.width.saturating_sub(2).max(1) as usize;
        let lines = self.lines(p, now, query, profile, width);
        self.offset = self
            .offset
            .min(lines.len().saturating_sub(area.height as usize));
        let overflow = lines.len() > area.height as usize;
        let body = Rect {
            width: crate::cells(width),
            ..area
        };
        let shown: Vec<_> = lines
            .iter()
            .skip(self.offset)
            .take(area.height as usize)
            .cloned()
            .collect();
        f.render_widget(Paragraph::new(shown), body);
        if overflow {
            draw::scrollbar(f, p, area, self.offset, lines.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn text(usage: &Usage, profile: Option<&str>, width: usize) -> String {
        usage
            .lines(&Palette::load(), 1000, "", profile, width)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn stale_and_missing_cost_are_not_zero() {
        let usage = Usage {
            snapshot: Some(Summary {
                fetched: 1,
                ..Summary::default()
            }),
            ..Usage::default()
        };
        let clean = text(&usage, None, 100);
        assert!(clean.contains("STALE"));
        assert!(clean.contains("No quota data"));
        assert!(!clean.contains("COVERAGE"));

        let mut warned = usage;
        warned.snapshot.as_mut().unwrap().warnings = vec!["host: logs unreadable".into()];
        let warned = text(&warned, None, 100);
        assert!(warned.contains("COVERAGE"));
        assert!(warned.contains("not zero usage"));
        assert!(warned.contains("Partial coverage"));
    }

    #[test]
    fn unknown_cost_is_visible_and_profile_filter_is_applied() {
        let mut usage = Usage::default();
        usage.paste(
            &serde_json::json!({"fetched":1000,"quotas":[],"warnings":[],"samples":[{
                "id":"request","harness":"pi","account":"work-login","profile":"work","model":"model",
                "provider":"subscription","at":999,"tokens":{"input":100,"output":10,"cache_read":20,"cache_write":0},
                "cost":null,"hosts":["mac"]
            }]})
            .to_string(),
        );
        assert!(text(&usage, Some("work"), 100).contains("cost unknown"));
        assert!(!text(&usage, Some("work"), 100).contains("$0.0000"));
        assert!(!text(&usage, Some("personal"), 100).contains("work-login"));
    }

    #[test]
    fn invalid_delivery_keeps_previous_data() {
        let mut usage = Usage::default();
        usage.paste(r#"{"fetched":123,"totals":[],"quotas":[],"warnings":[]}"#);
        usage.paste("broken");
        assert_eq!(usage.snapshot.unwrap().fetched, 123);
        assert!(usage.error.is_some());
    }

    fn quota(provider: &str, used: Option<f64>) -> Quota {
        Quota {
            account: "personal".into(),
            profile: "personal".into(),
            provider: provider.into(),
            plan: "Plus".into(),
            fetched: 1000,
            status: "ok".into(),
            credits: None,
            hosts: vec!["mac".into()],
            windows: vec![switchyard_core::usage::Window {
                label: "5h".into(),
                used,
                reset: Some(4600),
                status: "ok".into(),
            }],
        }
    }

    #[test]
    fn responsive_cards_keep_values_and_warning_styles() {
        let p = Palette::load();
        let usage = Usage {
            snapshot: Some(Summary {
                fetched: 1000,
                quotas: vec![quota("claude-code", Some(100.0)), quota("codex", None)],
                ..Summary::default()
            }),
            ..Usage::default()
        };
        let wide = usage.lines(&p, 1000, "", None, 100);
        assert!(
            wide.iter()
                .any(|l| l.to_string().contains("claude-code") && l.to_string().contains("codex"))
        );
        assert!(wide.iter().any(|l| {
            l.spans
                .iter()
                .any(|s| s.content.contains("100%") && s.style.fg == Some(p.love))
        }));
        assert!(text(&usage, None, 100).contains("At limit"));
        assert!(text(&usage, None, 100).contains('?'));
        for width in [1, 20, 40, 67, 68, 78, 100] {
            let lines = usage.lines(&p, 1000, "", None, width);
            assert!(lines.iter().all(|l| l.width() <= width), "width {width}");
            if width >= 40 {
                assert!(lines.iter().any(|l| l.to_string().contains("100%")));
            }
        }
    }

    #[test]
    fn an_unavailable_window_keeps_its_row() {
        let p = Palette::load();
        let mut q = quota("codex", None);
        q.windows[0].status = "unavailable".into();
        q.windows[0].reset = None;
        let mut month = q.windows[0].clone();
        month.label = "30d".into();
        month.used = Some(0.0);
        month.status = "ok".into();
        q.windows.push(month);
        let lines: Vec<String> = quota_card(&q, &p, 1000, 60, 0)
            .iter()
            .map(ToString::to_string)
            .collect();
        let at = lines.iter().position(|l| l.contains("5h")).unwrap();
        assert!(lines[at].contains("unavailable"), "{lines:?}");
        assert!(lines[at + 1].contains("30d"), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("5h:")), "{lines:?}");
    }

    #[test]
    fn cards_in_a_row_share_their_bottom_border() {
        let mut short = quota("claude-code", None);
        short.windows.clear();
        let mut tall = quota("codex", Some(2.0));
        tall.windows.push(tall.windows[0].clone());
        let usage = Usage {
            snapshot: Some(Summary {
                fetched: 1000,
                quotas: vec![short, tall],
                ..Summary::default()
            }),
            ..Usage::default()
        };
        let lines = usage.lines(&Palette::load(), 1000, "", None, 100);
        let text: Vec<_> = lines.iter().map(ToString::to_string).collect();
        let bottoms: Vec<_> = text.iter().filter(|l| l.contains('╰')).collect();
        assert_eq!(bottoms.len(), 1, "{text:#?}");
        assert_eq!(bottoms[0].matches('╰').count(), 2, "{text:#?}");
        assert!(text.iter().any(|l| l.contains("No quota windows reported")));
    }

    #[test]
    fn scrolling_reaches_wrapped_warnings_and_clamps_after_filtering() {
        let mut usage = Usage {
            snapshot: Some(Summary {
                fetched: 1000,
                quotas: vec![quota("codex", None)],
                warnings: vec![
                    "A long collector warning with unicode 主机 and an-unbroken-model-name-that-must-wrap-at-the-edge"
                        .into(),
                ],
                ..Summary::default()
            }),
            offset: usize::MAX,
            ..Usage::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(36, 8)).unwrap();
        terminal
            .draw(|f| usage.draw(f, f.area(), &Palette::load(), 1000, "", None))
            .unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(rendered.contains("at-the-edge"));
        assert!(usage.offset < usize::MAX);
        terminal
            .draw(|f| usage.draw(f, f.area(), &Palette::load(), 1000, "missing", None))
            .unwrap();
    }

    #[test]
    fn wrapping_preserves_unicode_and_semantic_colors() {
        let p = Palette::load();
        let lines = wrap(
            Line::from(vec![
                span("A readable heading ", p.text),
                bold("100% 主机", p.love),
            ]),
            12,
        );
        assert!(lines.iter().all(|l| l.width() <= 12));
        assert!(lines.iter().any(|l| {
            l.spans
                .iter()
                .any(|s| s.content.contains("100%") && s.style.fg == Some(p.love))
        }));
    }

    #[test]
    fn autonomy_and_stale_worktrees_render_filter_and_wrap() {
        let p = Palette::load();
        let usage = Usage {
            snapshot: Some(Summary {
                fetched: 1000,
                stale_after_secs: 48 * 3600,
                autonomy: vec![
                    Autonomy {
                        profile: "personal".into(),
                        harness: "agy".into(),
                        model: "gemini-4-neon-high".into(),
                        tasks: 10,
                        settled: 10,
                        clean_settles: 9,
                        nudges: 1,
                        nudged_tasks: 1,
                        hosts: vec!["omarchy".into()],
                    },
                    Autonomy {
                        profile: "work".into(),
                        harness: "claude".into(),
                        model: String::new(),
                        tasks: 4,
                        settled: 4,
                        clean_settles: 2,
                        nudges: 5,
                        nudged_tasks: 2,
                        hosts: vec!["drummer".into()],
                    },
                ],
                stale_worktrees: vec![
                    StaleWorktree {
                        profile: "work".into(),
                        host: "drummer".into(),
                        project: "dataops".into(),
                        name: "old-branch".into(),
                        branch: "feature/old-branch".into(),
                        worktree: "/repo/.worktrees/old-branch".into(),
                        reason: "abandoned".into(),
                        age_secs: 20 * 86400,
                        dirty: Some(0),
                        merged: "new".into(),
                    },
                    StaleWorktree {
                        profile: "personal".into(),
                        host: "omarchy".into(),
                        project: "switchyard".into(),
                        name: "stray".into(),
                        branch: String::new(),
                        worktree: "/repo/.worktrees/stray".into(),
                        reason: "orphaned".into(),
                        age_secs: 3 * 86400,
                        dirty: Some(2),
                        merged: "unmerged".into(),
                    },
                ],
                ..Summary::default()
            }),
            ..Usage::default()
        };

        let all = text(&usage, None, 110);
        assert!(all.contains("TASK AUTONOMY"), "{all}");
        assert!(all.contains("gemini-4-neon-high"), "{all}");
        assert!(all.contains("90%"), "{all}");
        assert!(all.contains("(default)"), "{all}");
        assert!(all.contains("50%"), "{all}");
        assert!(all.contains("STALE WORKTREES"), "{all}");
        assert!(all.contains("2 branches"), "{all}");
        assert!(all.contains("feature/old-branch"), "{all}");
        assert!(all.contains("abandoned"), "{all}");
        assert!(all.contains("stray"), "{all}");
        assert!(all.contains("2 dirty"), "{all}");

        // Profile filtering scopes both new sections.
        let personal = text(&usage, Some("personal"), 110);
        assert!(personal.contains("gemini-4-neon-high"), "{personal}");
        assert!(!personal.contains("dataops"), "{personal}");
        assert!(personal.contains("stray"), "{personal}");

        // Search filtering matches branch, host, and reason.
        let filtered: String = usage
            .lines(&p, 1000, "drummer", None, 110)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(filtered.contains("feature/old-branch"), "{filtered}");
        assert!(!filtered.contains("gemini-4-neon-high"), "{filtered}");
        assert!(!filtered.contains("stray"), "{filtered}");

        // Responsive wrapping never overflows any width, including narrow fallback.
        for width in [1, 20, 32, 50, 80, 110] {
            let lines = usage.lines(&p, 1000, "", None, width);
            assert!(lines.iter().all(|l| l.width() <= width), "width {width}");
        }
    }
}
